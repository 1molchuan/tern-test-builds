//! A notebook kernel: a plain `python` process running the stdlib-only
//! `tern_kernel` package, driven over its stdin and stdout.
//!
//! [`Kernel::start`] installs the package (embedded in this crate) under the
//! runtime directory and spawns `python -u -m tern_kernel` in its own
//! process group. Requests go out as JSON lines from a writer thread; a
//! reader thread turns the kernel's JSON lines into [`Event`]s, queues them
//! and calls the [`Wake`] callback; [`Kernel::events`] drains the queue on
//! the caller's thread and derives the [`Status`]. Another thread keeps the
//! tail of the kernel's own stderr for the [`Event::Died`] message.
//!
//! The kernel itself (see `kernel/tern_kernel/protocol.py`) keeps private
//! copies of its original stdin and stdout for the protocol and points
//! fds 0, 1 and 2 at the null device and pipes it drains, so output from C
//! extensions and subprocesses lands in the running cell.

mod package;
mod wire;

use std::{
	collections::HashMap,
	ffi::OsString,
	io::{BufRead, BufReader, Read, Write},
	path::{Path, PathBuf},
	process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::nbformat::{MimeBundle, Output};

/// Wakes the front end after events were queued (same shape as
/// `stencil_window::Wake`).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Identifies one request; events carry the id of the request they answer
/// (outputs: the execute request that produced them).
pub type RequestId = u64;

/// How matplotlib figures are rendered by default (`%config
/// InlineBackend.figure_format` overrides it per kernel).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FigureFormat {
	/// PNG at the figure's dpi.
	Png,
	/// PNG at twice the figure's dpi, shown at half size (sharp on `HiDPI`
	/// screens).
	Retina,
	/// SVG.
	Svg,
}

impl FigureFormat {
	/// The name the kernel takes (`png`, `retina`, `svg`).
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Png => "png",
			Self::Retina => "retina",
			Self::Svg => "svg",
		}
	}
}

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
	/// The interpreter (any Python ≥ 3.8).
	pub python:        PathBuf,
	/// The kernel's working directory (the notebook's folder).
	pub cwd:           PathBuf,
	/// The kernel's environment; `None` inherits this process's.
	pub env:           Option<Vec<(String, String)>>,
	/// A writable directory; the kernel package installs under a
	/// content-hashed subdirectory of it.
	pub runtime:       PathBuf,
	/// The default figure format.
	pub figure_format: FigureFormat,
}

/// Options of one execute request (Jupyter's `execute_request` fields).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Execute {
	/// Run without outputs of the last expression, history or a count.
	pub silent:        bool,
	/// Count the run and record it in `In`/`Out`.
	pub store_history: bool,
	/// Whether `input()` may ask; when false it raises `EOFError`.
	pub allow_stdin:   bool,
	/// After an error, answer every execute already queued with
	/// [`Done::Aborted`].
	pub stop_on_error: bool,
}

impl Default for Execute {
	fn default() -> Self {
		Self { silent: false, store_history: true, allow_stdin: true, stop_on_error: true }
	}
}

/// The kernel's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
	/// Spawned, not answered yet.
	Starting,
	/// Ready, nothing running.
	Idle,
	/// Running an execute, completion or inspection request.
	Busy,
	/// The process exited.
	Dead,
}

/// What the kernel reported when it became ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
	/// Python's version (`3.14.7`).
	pub version:        String,
	/// `CPython`, `PyPy`, …
	pub implementation: String,
	/// `sys.executable`.
	pub executable:     PathBuf,
	/// The virtual or conda environment's name (`.venv`, `base`), if any.
	pub env_name:       Option<String>,
	/// The notebook's `metadata.language_info`.
	pub language_info:  Map<String, Value>,
	/// The kernel's process id.
	pub pid:            u32,
}

impl Info {
	/// `Python 3.14.7 · .venv` for the status chip.
	pub fn label(&self) -> String {
		label(&self.implementation, &self.version, self.env_name.as_deref())
	}
}

/// `Python 3.14.7 · .venv`, `PyPy 3.10.14`.
pub(crate) fn label(implementation: &str, version: &str, env_name: Option<&str>) -> String {
	let name = if implementation == "CPython" {
		"Python"
	} else {
		implementation
	};
	match env_name {
		Some(env) => format!("{name} {version} · {env}"),
		None => format!("{name} {version}"),
	}
}

/// How an execute request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Done {
	/// It ran to the end.
	Ok,
	/// It raised (the error is in its outputs).
	Error,
	/// It never ran: an earlier cell failed with `stop_on_error`, or the
	/// kernel died.
	Aborted,
}

/// Something the kernel did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	/// The kernel answered and takes requests.
	Ready(Info),
	/// The status changed.
	Status(Status),
	/// An execute request started running with this execution count.
	Started {
		/// The execute request.
		request: RequestId,
		/// Its execution count (`In[count]`).
		count:   u32,
	},
	/// A raw output chunk of a running cell; push it into
	/// [`crate::outputs::Outputs`].
	Output {
		/// The execute request it belongs to.
		request: RequestId,
		/// The output.
		output:  Output,
	},
	/// `clear_output()` in a running cell.
	Clear {
		/// The execute request.
		request: RequestId,
		/// Clear just before the next output instead of now.
		wait:    bool,
	},
	/// `update_display()`: replace every output with this display id, in any
	/// cell.
	Update {
		/// The display id.
		display_id: String,
		/// The new representations.
		data:       MimeBundle,
		/// The new metadata.
		metadata:   Map<String, Value>,
	},
	/// The cell called `input()` or `getpass()`; answer with
	/// [`Kernel::reply_input`].
	Input {
		/// The execute request.
		request:  RequestId,
		/// The prompt.
		prompt:   String,
		/// Hide what is typed.
		password: bool,
	},
	/// The cell asked for its next input (`set_next_input`, `%load`):
	/// `text` becomes the running cell's source when `replace`, else a new
	/// code cell below it (Jupyter's `set_next_input` payload).
	SetInput {
		/// The execute request.
		request: RequestId,
		/// The source.
		text:    String,
		/// Replace the running cell's source instead of adding a cell.
		replace: bool,
	},
	/// An execute request ended.
	Done {
		/// The execute request.
		request: RequestId,
		/// How.
		status:  Done,
		/// Its execution count when it was recorded in history.
		count:   Option<u32>,
	},
	/// Completions for a [`Kernel::complete`] request.
	Completions {
		/// The request.
		request:     RequestId,
		/// The matches.
		completions: Completions,
	},
	/// Help for a [`Kernel::inspect`] request.
	Inspection {
		/// The request.
		request: RequestId,
		/// Whether an object was found at the cursor.
		found:   bool,
		/// Its description (`text/plain` with ANSI headings).
		data:    MimeBundle,
	},
	/// The user's variables for a [`Kernel::variables`] request.
	Variables {
		/// The request.
		request:   RequestId,
		/// The variables, sorted by name.
		variables: Vec<Variable>,
	},
	/// The process exited without being asked to.
	Died {
		/// Its exit code (`None`: killed by a signal).
		code:    Option<i32>,
		/// The tail of its stderr, or a description of how it ended.
		message: String,
	},
}

/// The answer to a completion request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completions {
	/// The matches, best first.
	pub matches: Vec<Completion>,
	/// Start of the replaced text (chars into the code).
	pub start:   usize,
	/// End of the replaced text (chars into the code).
	pub end:     usize,
}

/// One completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
	/// The text replacing `start..end`.
	pub text:      String,
	/// `function`, `class`, `module`, `instance`, `keyword`, `param`, `path`,
	/// `property`, `magic`, `key`, `statement`.
	pub kind:      String,
	/// `name(params)` for functions and classes, when known.
	pub signature: Option<String>,
}

/// One user variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
	/// Its name.
	pub name:    String,
	/// Its type's name.
	pub kind:    String,
	/// Its length or shape (`3`, `100 × 4`), when it has one.
	pub size:    Option<String>,
	/// A one-line, truncated repr.
	pub summary: String,
}

/// Starting a kernel or probing an interpreter failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The kernel package couldn't be written.
	#[error("couldn't install the notebook kernel into {}: {source}", .path.display())]
	Install {
		/// The runtime directory.
		path:   PathBuf,
		/// Why.
		source: std::io::Error,
	},
	/// The interpreter couldn't be started.
	#[error("couldn't run {}: {source}", .python.display())]
	Spawn {
		/// The interpreter.
		python: PathBuf,
		/// Why.
		source: std::io::Error,
	},
	/// The interpreter ran but isn't usable.
	#[error("{}: {message}", .python.display())]
	Probe {
		/// The interpreter.
		python:  PathBuf,
		/// What went wrong.
		message: String,
	},
}

/// Bytes of the kernel's stderr kept for [`Event::Died`].
const STDERR_TAIL: usize = 16 * 1024;
/// How long [`Kernel::shutdown`] waits before killing.
const GRACE: Duration = Duration::from_secs(1);
/// The inline matplotlib backend inside the package.
const MPL_BACKEND: &str = "module://tern_kernel.mpl_backend";
/// Plotly's renderer: one self-contained HTML document per figure (plotly.js
/// from its CDN), no notebook-wide activation output.
const PLOTLY_RENDERER: &str = "colab";

/// State the threads share with the [`Kernel`].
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

/// What an outstanding request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	Execute,
	Complete,
	Inspect,
	Variables,
}

/// A running kernel process.
pub struct Kernel {
	shared:   Arc<Shared>,
	requests: Option<crossbeam_channel::Sender<Vec<u8>>>,
	pid:      u32,
	next:     RequestId,
	status:   Status,
	info:     Option<Info>,
	pending:  HashMap<RequestId, Kind>,
	/// Events the driver made up itself (status changes, answers while dead).
	local:    Vec<Event>,
}

impl Kernel {
	/// Installs the kernel package and spawns the interpreter; [`Event::Ready`]
	/// follows once it answers. Requests made before then queue.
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
		let kernel = Self {
			shared,
			requests: Some(requests),
			pid,
			next: 1,
			status: Status::Starting,
			info: None,
			pending: HashMap::new(),
			local: Vec::new(),
		};
		match spawned {
			Ok(()) => Ok(kernel),
			// Dropping the kernel kills the process.
			Err(source) => Err(Error::Spawn { python: spec.python, source }),
		}
	}

	/// Runs code; its events carry the returned id.
	pub fn execute(&mut self, code: &str, options: Execute) -> RequestId {
		let id = self.request(Kind::Execute);
		if self.status == Status::Dead {
			self.answer_dead(id, Kind::Execute);
		} else {
			self.send(wire::execute(id, code, options));
		}
		id
	}

	/// Asks for completions at `cursor` (in chars).
	pub fn complete(&mut self, code: &str, cursor: usize) -> RequestId {
		let id = self.request(Kind::Complete);
		if self.status == Status::Dead {
			self.answer_dead(id, Kind::Complete);
		} else {
			self.send(wire::complete(id, code, cursor));
		}
		id
	}

	/// Asks for help on the object at `cursor` (in chars); `detail` 0 is
	/// `obj?`, 1 is `obj??` (with source).
	pub fn inspect(&mut self, code: &str, cursor: usize, detail: u8) -> RequestId {
		let id = self.request(Kind::Inspect);
		if self.status == Status::Dead {
			self.answer_dead(id, Kind::Inspect);
		} else {
			self.send(wire::inspect(id, code, cursor, detail));
		}
		id
	}

	/// Asks for the user's variables.
	pub fn variables(&mut self) -> RequestId {
		let id = self.request(Kind::Variables);
		if self.status == Status::Dead {
			self.answer_dead(id, Kind::Variables);
		} else {
			self.send(wire::variables(id));
		}
		id
	}

	/// Answers the pending [`Event::Input`].
	pub fn reply_input(&mut self, value: &str) {
		self.send(wire::input_reply(value));
	}

	/// Interrupts the running cell (`KeyboardInterrupt`): SIGINT to the
	/// kernel's process group on Unix (subprocesses stop too), a protocol
	/// message elsewhere. Does nothing until the kernel is ready.
	pub fn interrupt(&mut self) {
		if self.status == Status::Dead || !self.shared.ready.load(Ordering::Acquire) {
			return;
		}
		#[cfg(unix)]
		signal_group(self.pid, libc::SIGINT);
		#[cfg(not(unix))]
		self.send(wire::interrupt());
	}

	/// The events since the last call, in order, with [`Event::Status`]
	/// changes in between.
	pub fn events(&mut self) -> Vec<Event> {
		let raw = std::mem::take(&mut *self.shared.events.lock());
		let mut out = std::mem::take(&mut self.local);
		for event in raw {
			match &event {
				Event::Ready(info) => {
					self.info = Some(info.clone());
					out.push(event);
					self.status = Status::Idle;
					let before = out.len();
					self.refresh(&mut out);
					if out.len() == before {
						out.push(Event::Status(Status::Idle));
					}
				},
				Event::Done { request, .. }
				| Event::Completions { request, .. }
				| Event::Inspection { request, .. }
				| Event::Variables { request, .. } => {
					self.pending.remove(request);
					out.push(event);
					self.refresh(&mut out);
				},
				Event::Died { .. } => {
					let mut pending: Vec<_> = self.pending.drain().collect();
					pending.sort_unstable_by_key(|(id, _)| *id);
					for (id, kind) in pending {
						out.push(dead_answer(id, kind));
					}
					if self.status != Status::Dead {
						self.status = Status::Dead;
						out.push(Event::Status(Status::Dead));
					}
					out.push(event);
				},
				_ => out.push(event),
			}
		}
		out
	}

	/// The current status (as of the last [`Self::events`] or request).
	pub const fn status(&self) -> Status {
		self.status
	}

	/// What the kernel reported when ready.
	pub const fn info(&self) -> Option<&Info> {
		self.info.as_ref()
	}

	/// The kernel's process id while it runs.
	pub fn pid(&self) -> Option<u32> {
		(self.status != Status::Dead).then_some(self.pid)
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

	fn request(&mut self, kind: Kind) -> RequestId {
		let id = self.next;
		self.next += 1;
		self.pending.insert(id, kind);
		let mut local = std::mem::take(&mut self.local);
		self.refresh(&mut local);
		self.local = local;
		id
	}

	fn send(&self, bytes: Vec<u8>) {
		if let Some(requests) = &self.requests {
			let _ = requests.send(bytes);
		}
	}

	/// Answers a request made after the kernel died at once.
	fn answer_dead(&mut self, id: RequestId, kind: Kind) {
		self.pending.remove(&id);
		self.local.push(dead_answer(id, kind));
		(self.shared.wake)();
	}

	/// Busy while executes, completions or inspections are outstanding.
	fn refresh(&mut self, out: &mut Vec<Event>) {
		if !matches!(self.status, Status::Idle | Status::Busy) {
			return;
		}
		let busy = self.pending.values().any(|kind| *kind != Kind::Variables);
		let status = if busy { Status::Busy } else { Status::Idle };
		if status != self.status {
			self.status = status;
			out.push(Event::Status(status));
		}
	}
}

impl Drop for Kernel {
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

/// The answer an outstanding request gets when the kernel is gone.
fn dead_answer(request: RequestId, kind: Kind) -> Event {
	match kind {
		Kind::Execute => Event::Done { request, status: Done::Aborted, count: None },
		Kind::Complete => Event::Completions { request, completions: Completions::default() },
		Kind::Inspect => Event::Inspection { request, found: false, data: MimeBundle::default() },
		Kind::Variables => Event::Variables { request, variables: Vec::new() },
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
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt;
		/// `CREATE_NO_WINDOW`: no console window flashes up.
		const CREATE_NO_WINDOW: u32 = 0x0800_0000;
		command.creation_flags(CREATE_NO_WINDOW);
	}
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
