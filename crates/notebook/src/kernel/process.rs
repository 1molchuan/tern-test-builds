//! The kernel process on process targets: spawn, pipes, threads, SIGINT
//! and a graceful stop, plus [`Kernel`], the process with its [`Driver`].

use std::{
	ffi::OsString,
	io::{BufRead, BufReader, Read, Write},
	path::Path,
	process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::Mutex;

use super::{
	Driver, Engine, Error, Event, Execute, Info, Request, RequestId, Spec, Status, Wake, package,
	wire,
};

/// Bytes of the kernel's stderr kept for [`Event::Died`].
const STDERR_TAIL: usize = 16 * 1024;
/// How long [`Process::shutdown`] waits before killing.
const GRACE: Duration = Duration::from_secs(1);
/// The inline matplotlib backend inside the package.
const MPL_BACKEND: &str = "module://tern_kernel.mpl_backend";
/// Plotly's renderer: one self-contained HTML document per figure (plotly.js
/// from its CDN), no notebook-wide activation output.
const PLOTLY_RENDERER: &str = "colab";

/// State the threads share with the [`Process`].
struct Shared {
	events:  Mutex<Vec<Event>>,
	stderr:  Mutex<Vec<u8>>,
	child:   Mutex<Child>,
	/// The kernel installed its SIGINT handler (it sends `ready` after).
	ready:   AtomicBool,
	/// Shutting down on purpose: no [`Event::Died`].
	closing: AtomicBool,
	wake:    Wake,
}

/// A running kernel process: sends requests as they are and yields raw
/// events (never [`Event::Status`]).
pub struct Process {
	shared:   Arc<Shared>,
	requests: Option<crossbeam_channel::Sender<Vec<u8>>>,
	pid:      u32,
}

impl Process {
	/// Installs the kernel package and spawns the interpreter; [`Event::Ready`]
	/// follows once it answers. Requests sent before then queue.
	pub fn start(spec: Spec, wake: Wake) -> Result<Self, Error> {
		let root = package::install(&spec.runtime)
			.and_then(std::path::absolute)
			.map_err(|source| Error::Install { path: spec.runtime.clone(), source })?;
		if !spec.cwd.is_dir() {
			return Err(Error::Spawn {
				python: spec.python,
				source: std::io::Error::new(
					std::io::ErrorKind::NotFound,
					format!("the working directory {} doesn't exist", spec.cwd.display()),
				),
			});
		}
		let mut child = command(&spec, &root)
			.spawn()
			.map_err(|source| Error::Spawn { python: spec.python.clone(), source })?;
		let (Some(stdin), Some(stdout), Some(stderr)) =
			(child.stdin.take(), child.stdout.take(), child.stderr.take())
		else {
			let _ = child.kill();
			let _ = child.wait();
			return Err(Error::Spawn {
				python: spec.python,
				source: std::io::Error::other("the kernel's pipes are missing"),
			});
		};
		let pid = child.id();
		let shared = Arc::new(Shared {
			events: Mutex::new(Vec::new()),
			stderr: Mutex::new(Vec::new()),
			child: Mutex::new(child),
			ready: AtomicBool::new(false),
			closing: AtomicBool::new(false),
			wake,
		});
		let (requests, outbox) = crossbeam_channel::unbounded::<Vec<u8>>();
		let (stderr_done, stderr_closed) = crossbeam_channel::bounded::<()>(1);
		let spawned = spawn("notebook-kernel-writer", move || {
			let mut stdin = stdin;
			while let Ok(bytes) = outbox.recv() {
				if stdin
					.write_all(&bytes)
					.and_then(|()| stdin.flush())
					.is_err()
				{
					break;
				}
			}
		})
		.and_then(|()| {
			let shared = Arc::clone(&shared);
			spawn("notebook-kernel-stderr", move || {
				keep_tail(stderr, &shared);
				let _ = stderr_done.send(());
			})
		})
		.and_then(|()| {
			let shared = Arc::clone(&shared);
			spawn("notebook-kernel-reader", move || read_events(stdout, &shared, &stderr_closed))
		});
		let process = Self { shared, requests: Some(requests), pid };
		match spawned {
			Ok(()) => Ok(process),
			// Dropping the process kills it.
			Err(source) => Err(Error::Spawn { python: spec.python, source }),
		}
	}

	/// Sends a request.
	pub fn send(&self, request: &Request) {
		self.send_bytes(wire::encode(request));
	}

	/// Interrupts the running cell (`KeyboardInterrupt`): SIGINT to the
	/// kernel's process group on Unix (subprocesses stop too), a protocol
	/// message elsewhere. Does nothing until the kernel is ready.
	pub fn interrupt(&self) {
		if !self.shared.ready.load(Ordering::Acquire) {
			return;
		}
		#[cfg(unix)]
		signal_group(self.pid, libc::SIGINT);
		#[cfg(not(unix))]
		self.send_bytes(wire::interrupt());
	}

	/// The raw events since the last call, in order.
	pub fn take(&self) -> Vec<Event> {
		std::mem::take(&mut *self.shared.events.lock())
	}

	/// The process id.
	pub const fn pid(&self) -> u32 {
		self.pid
	}

	/// Calls the [`Wake`] callback.
	fn wake(&self) {
		(self.shared.wake)();
	}

	/// Asks the kernel to exit, waits up to a second, then kills its process
	/// group.
	pub fn shutdown(mut self) {
		self.shared.closing.store(true, Ordering::Release);
		if let Some(requests) = self.requests.take() {
			let _ = requests.send(wire::shutdown());
		}
		let deadline = Instant::now() + GRACE;
		while Instant::now() < deadline {
			if !matches!(self.shared.child.lock().try_wait(), Ok(None)) {
				break;
			}
			thread::sleep(Duration::from_millis(10));
		}
		// Drop kills whatever is left of the process group.
	}

	fn send_bytes(&self, bytes: Vec<u8>) {
		if let Some(requests) = &self.requests {
			let _ = requests.send(bytes);
		}
	}
}

impl Drop for Process {
	fn drop(&mut self) {
		self.shared.closing.store(true, Ordering::Release);
		self.requests = None;
		#[cfg(unix)]
		signal_group(self.pid, libc::SIGKILL);
		let mut child = self.shared.child.lock();
		let _ = child.kill();
		let _ = child.wait();
	}
}

/// A kernel process on this machine with its request bookkeeping.
pub struct Kernel {
	driver:  Driver,
	process: Process,
}

impl Kernel {
	/// Installs the kernel package and spawns the interpreter; [`Event::Ready`]
	/// follows once it answers. Requests made before then queue.
	pub fn start(spec: Spec, wake: Wake) -> Result<Self, Error> {
		Ok(Self { driver: Driver::new(), process: Process::start(spec, wake)? })
	}

	/// Runs code; its events carry the returned id.
	pub fn execute(&mut self, code: &str, options: Execute) -> RequestId {
		let (id, request) = self.driver.execute(code, options);
		self.send(request.as_ref());
		id
	}

	/// Asks for completions at `cursor` (in chars).
	pub fn complete(&mut self, code: &str, cursor: usize) -> RequestId {
		let (id, request) = self.driver.complete(code, cursor);
		self.send(request.as_ref());
		id
	}

	/// Asks for help on the object at `cursor` (in chars); `detail` 0 is
	/// `obj?`, 1 is `obj??` (with source).
	pub fn inspect(&mut self, code: &str, cursor: usize, detail: u8) -> RequestId {
		let (id, request) = self.driver.inspect(code, cursor, detail);
		self.send(request.as_ref());
		id
	}

	/// Asks for the user's variables.
	pub fn variables(&mut self) -> RequestId {
		let (id, request) = self.driver.variables();
		self.send(request.as_ref());
		id
	}

	/// Answers the pending [`Event::Input`].
	pub fn reply_input(&mut self, value: &str) {
		self
			.process
			.send(&Request::InputReply { value: value.to_owned() });
	}

	/// Interrupts the running cell (see [`Process::interrupt`]).
	pub fn interrupt(&mut self) {
		if self.driver.status() != Status::Dead {
			self.process.interrupt();
		}
	}

	/// The events since the last call, in order, with [`Event::Status`]
	/// changes in between.
	pub fn events(&mut self) -> Vec<Event> {
		self.driver.take(self.process.take())
	}

	/// The current status (as of the last [`Self::events`] or request).
	pub const fn status(&self) -> Status {
		self.driver.status()
	}

	/// What the kernel reported when ready.
	pub const fn info(&self) -> Option<&Info> {
		self.driver.info()
	}

	/// The kernel's process id while it runs.
	pub fn pid(&self) -> Option<u32> {
		(self.driver.status() != Status::Dead).then_some(self.process.pid())
	}

	/// Asks the kernel to exit, waits up to a second, then kills its process
	/// group.
	pub fn shutdown(self) {
		self.process.shutdown();
	}

	/// Sends `request`, or wakes the front end for the driver's own answer
	/// when there is none (the kernel is dead).
	fn send(&self, request: Option<&Request>) {
		match request {
			Some(request) => self.process.send(request),
			None => self.process.wake(),
		}
	}
}

impl From<Process> for Kernel {
	/// Drives a started process (requests numbered from 1).
	fn from(process: Process) -> Self {
		Self { driver: Driver::new(), process }
	}
}

impl Engine for Kernel {
	fn execute(&mut self, code: &str, options: Execute) -> RequestId {
		Self::execute(self, code, options)
	}

	fn complete(&mut self, code: &str, cursor: usize) -> RequestId {
		Self::complete(self, code, cursor)
	}

	fn inspect(&mut self, code: &str, cursor: usize, detail: u8) -> RequestId {
		Self::inspect(self, code, cursor, detail)
	}

	fn variables(&mut self) -> RequestId {
		Self::variables(self)
	}

	fn reply_input(&mut self, value: &str) {
		Self::reply_input(self, value);
	}

	fn interrupt(&mut self) {
		Self::interrupt(self);
	}

	fn events(&mut self) -> Vec<Event> {
		Self::events(self)
	}

	fn status(&self) -> Status {
		Self::status(self)
	}

	fn info(&self) -> Option<&Info> {
		Self::info(self)
	}

	fn pid(&self) -> Option<u32> {
		Self::pid(self)
	}

	fn shutdown(self: Box<Self>) {
		Self::shutdown(*self);
	}
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
	thread::Builder::new()
		.name(name.to_owned())
		.spawn(body)
		.map(|_| ())
}

/// A variable from the kernel's environment (`spec.env` or inherited).
fn lookup(env: Option<&[(String, String)]>, key: &str) -> Option<OsString> {
	match env {
		Some(env) => env
			.iter()
			.rev()
			.find(|(name, _)| {
				if cfg!(windows) {
					name.eq_ignore_ascii_case(key)
				} else {
					name == key
				}
			})
			.map(|(_, value)| OsString::from(value)),
		None => std::env::var_os(key),
	}
}

fn command(spec: &Spec, root: &Path) -> Command {
	let mut command = Command::new(&spec.python);
	command
		.args(["-u", "-m", package::PACKAGE, "--figure-format", spec.figure_format.as_str()])
		.current_dir(&spec.cwd)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let env = spec.env.as_deref();
	if let Some(env) = env {
		command.env_clear();
		command.envs(env.iter().map(|(key, value)| (key, value)));
	}
	let mut paths = vec![root.to_path_buf()];
	if let Some(existing) = lookup(env, "PYTHONPATH") {
		paths.extend(std::env::split_paths(&existing).filter(|path| !path.as_os_str().is_empty()));
	}
	if let Ok(joined) = std::env::join_paths(paths) {
		command.env("PYTHONPATH", joined);
	}
	for (key, value) in [
		("PYTHONUNBUFFERED", "1"),
		("PYTHONIOENCODING", "utf-8"),
		("TERM", "xterm-color"),
		("CLICOLOR", "1"),
		("FORCE_COLOR", "1"),
		("PAGER", "cat"),
		("GIT_PAGER", "cat"),
	] {
		command.env(key, value);
	}
	for (key, value) in [("MPLBACKEND", MPL_BACKEND), ("PLOTLY_RENDERER", PLOTLY_RENDERER)] {
		if lookup(env, key).is_none() {
			command.env(key, value);
		}
	}
	#[cfg(unix)]
	{
		use std::os::unix::process::CommandExt;
		command.process_group(0);
	}
	crate::python::windowless(&mut command);
	command
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: libc::c_int) {
	let Ok(group) = libc::pid_t::try_from(pid) else {
		return;
	};
	// SAFETY: `killpg` only sends a signal. The kernel was spawned with
	// `process_group(0)`, so its pid is the id of a group holding just the
	// kernel and the processes it started.
	unsafe {
		libc::killpg(group, signal);
	}
}

/// Keeps the last [`STDERR_TAIL`] bytes of the kernel's own stderr.
fn keep_tail(mut stderr: ChildStderr, shared: &Shared) {
	let mut buffer = [0_u8; 8192];
	loop {
		match stderr.read(&mut buffer) {
			Ok(0) => return,
			Ok(read) => {
				let mut tail = shared.stderr.lock();
				tail.extend_from_slice(&buffer[..read]);
				if tail.len() > STDERR_TAIL {
					let cut = tail.len() - STDERR_TAIL;
					tail.drain(..cut);
				}
			},
			Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {},
			Err(_) => return,
		}
	}
}

/// Turns the kernel's stdout into events until it closes, then reports the
/// exit unless it was asked for.
fn read_events(
	stdout: ChildStdout,
	shared: &Shared,
	stderr_closed: &crossbeam_channel::Receiver<()>,
) {
	let mut reader = BufReader::new(stdout);
	let mut line = Vec::new();
	loop {
		line.clear();
		match reader.read_until(b'\n', &mut line) {
			Ok(0) | Err(_) => break,
			Ok(_) => {},
		}
		let trimmed = line.trim_ascii();
		if trimmed.is_empty() {
			continue;
		}
		if let Some(event) = wire::parse(trimmed) {
			if matches!(event, Event::Ready(_)) {
				shared.ready.store(true, Ordering::Release);
			}
			shared.events.lock().push(event);
			(shared.wake)();
		}
	}
	let _ = stderr_closed.recv_timeout(Duration::from_secs(1));
	let deadline = Instant::now() + Duration::from_secs(2);
	let status = loop {
		let exited = shared.child.lock().try_wait();
		match exited {
			Ok(Some(status)) => break Some(status),
			Ok(None) => {},
			Err(_) => break None,
		}
		if Instant::now() >= deadline {
			break None;
		}
		thread::sleep(Duration::from_millis(10));
	};
	if shared.closing.load(Ordering::Acquire) {
		return;
	}
	let message = died_message(&shared.stderr.lock(), status);
	shared
		.events
		.lock()
		.push(Event::Died { code: status.and_then(|status| status.code()), message });
	(shared.wake)();
}

fn died_message(tail: &[u8], status: Option<ExitStatus>) -> String {
	let text = String::from_utf8_lossy(tail).trim().to_owned();
	if !text.is_empty() {
		return text;
	}
	let Some(status) = status else {
		return "The kernel closed its output and stopped responding.".to_owned();
	};
	if let Some(code) = status.code() {
		return format!("The kernel exited with status {code}.");
	}
	#[cfg(unix)]
	{
		use std::os::unix::process::ExitStatusExt;
		if let Some(signal) = status.signal() {
			return format!("The kernel was killed by signal {signal}.");
		}
	}
	"The kernel exited.".to_owned()
}
