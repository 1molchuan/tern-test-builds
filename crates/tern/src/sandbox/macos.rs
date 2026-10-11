//! The macOS sandbox: a Linux VM per tab made with Apple's `container`,
//! each pane a session in it.
//!
//! The VM (a container named after the sandbox) gets the tab's vCPUs and
//! memory, which its kernel enforces (`cpu.max`, `memory.max`), and mounts
//! the user's home at the same path (the cache with shell integration and
//! terminfo included), the state directory at `/run/tern` and the first
//! pane's directory when it lies outside the home. Its spec (ceilings and
//! image) is its `tern.spec` label: a launcher that finds another, or the VM
//! stopped, replaces it, which ends the sessions of the panes still in it
//! (the window restarts a tab's panes when its limits change). Launchers of
//! one sandbox take turns making it ([`super::lock`]).
//!
//! A pane is a `container exec` session as the host's user (made known to
//! the VM when it starts, `setup.sh`), its environment the terminal's
//! variables and the shell integration's (never the host's `PATH`). The
//! client leaves its process running when it ends, so the launcher stays its
//! parent and ends the session itself: when the client exits or the pane
//! closes (SIGHUP, SIGTERM, SIGINT) it kills every process of the session in
//! the VM. A launcher that dies without doing so (SIGKILL) stops beating: it
//! rewrites `<token>.beat` every 5 s, and the VM's main process (the reaper,
//! `reaper.sh`) ends sessions whose beat stopped for 30 s, then exits (the
//! VM with it, deleted) 60 s after its last session.

use std::{
	ffi::{OsStr, OsString},
	fmt::Write as _,
	fs,
	io::{self, IsTerminal as _, Read as _},
	num::{NonZeroU16, NonZeroU32},
	os::{
		fd::AsRawFd as _,
		unix::{fs::PermissionsExt as _, net::UnixStream, process::ExitStatusExt as _},
	},
	path::{Path, PathBuf},
	process::{Child, Command, ExitCode, ExitStatus, Stdio},
	sync::atomic::{AtomicI32, AtomicU32, Ordering},
	time::{Duration, Instant},
};

use serde::Deserialize;

use super::{Args, say};

/// The image a sandbox boots when [`IMAGE_ENV`] names none.
const DEFAULT_IMAGE: &str = "ubuntu:24.04";
/// The variable naming another image for sandboxes.
const IMAGE_ENV: &str = "TERN_SANDBOX_IMAGE";
/// The label holding a VM's spec ([`Spec::label`]).
const SPEC_LABEL: &str = "tern.spec";
/// Where the VM mounts the sandbox's state directory: the sessions' ids and
/// beats.
const GUEST_RUN: &str = "/run/tern";
/// How often a launcher beats.
const BEAT: Duration = Duration::from_secs(5);
/// How long a client that outlives its ended session gets to exit before
/// it is killed.
const CLIENT_GRACE: Duration = Duration::from_secs(2);

/// The VM's main process ([`super`]'s reaper).
const REAPER: &str = concat!(include_str!("sessions.sh"), include_str!("reaper.sh"));
/// Ends the session of the token in `$1` (a launcher's teardown).
const END: &str = concat!(include_str!("sessions.sh"), "end \"$1\"\n");
/// A pane's session: notes its id, then runs the program.
const WRAPPER: &str = include_str!("wrapper.sh");
/// Makes the host's user known to a new VM.
const SETUP: &str = include_str!("setup.sh");

/// Top-level directories of the VM's own system, never mounted over by a
/// pane's directory.
const SYSTEM_DIRS: [&str; 16] = [
	"bin", "boot", "dev", "etc", "lib", "lib32", "lib64", "libx32", "proc", "root", "run", "sbin",
	"sys", "tmp", "usr", "var",
];

/// The variables (exact names) a session gets from the pane: the terminal's,
/// the locale, the user, and shell integration's (a login bash's history
/// file among them).
const FORWARDED: [&str; 10] = [
	"TERM",
	"TERMINFO",
	"COLORTERM",
	"LANG",
	"HOME",
	"USER",
	"LOGNAME",
	"ENV",
	"ZDOTDIR",
	"HISTFILE",
];
/// Prefixes of the variable families a session gets from the pane.
const FORWARDED_PREFIXES: [&str; 4] = ["TERM_PROGRAM", "LC_", "KITTY_", "TERN_"];

/// Why the sandbox couldn't be made or the session run.
#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
	/// No `container` on `PATH`.
	#[error(
		"tab limits run the tab in a Linux VM made with Apple's container, which isn't installed \
		 (brew install container)"
	)]
	NoContainer,
	/// No home directory to mount.
	#[error("no home directory (HOME is unset)")]
	NoHome,
	/// No cache directory for the sandbox's state.
	#[error("no cache directory for the sandbox's state")]
	NoCache,
	/// A system call or file operation failed.
	#[error("{what}: {source}")]
	Io {
		/// What was being done.
		what:   &'static str,
		/// Why it failed.
		#[source]
		source: io::Error,
	},
	/// A `container` step failed; it printed why.
	#[error("{0}")]
	Step(&'static str),
	/// `container inspect` printed what this launcher can't read.
	#[error("can't read the sandbox's description from container inspect: {0}")]
	Inspect(#[source] serde_json::Error),
	/// The pane closed while the sandbox was being made.
	#[error("stopped by signal {0}")]
	Stopped(i32),
}

impl Error {
	/// The launcher's exit code: 127 without `container`, 128 + the signal
	/// when one stopped it, else 1.
	pub(super) fn code(&self) -> u8 {
		match self {
			Self::NoContainer => 127,
			Self::Stopped(signal) => u8::try_from(128 + signal).unwrap_or(1),
			_ => 1,
		}
	}
}

/// `what` failed with `source`.
const fn io(what: &'static str) -> impl FnOnce(io::Error) -> Error {
	move |source| Error::Io { what, source }
}

/// Runs `args` as a session in its tab's VM, made (or remade) first.
pub(super) fn run(args: Args) -> Result<ExitCode, Error> {
	let container = which("container").ok_or(Error::NoContainer)?;
	let signals = Signals::install().map_err(io("can't watch for signals"))?;
	let home = stencil_platform::user::home().ok_or(Error::NoHome)?;
	let state = super::state_dir(&args.name).ok_or(Error::NoCache)?;
	let run_dir = state.join("run");
	let cwd = std::env::current_dir().ok();
	let room = crate::limits::this_room().ok_or(Error::Step("this Mac's capacity is unknown"))?;
	let spec = Spec {
		cpus:       args
			.limits
			.cpus
			.map_or_else(|| room.cpus.max(1), NonZeroU16::get),
		memory_mib: args
			.limits
			.memory_mib
			.map_or_else(|| room.memory_mib.max(1), NonZeroU32::get),
		image:      std::env::var(IMAGE_ENV)
			.ok()
			.filter(|image| !image.is_empty())
			.unwrap_or_else(|| String::from(DEFAULT_IMAGE)),
	};
	let vm = Vm { container: &container, name: &args.name, signals: &signals };
	vm.ensure_service()?;
	let mounts = {
		let _lock = super::lock(&state).map_err(io("can't lock the sandbox's state"))?;
		vm.ensure(&spec, &home, &run_dir, cwd.as_deref())?
	};
	let workdir = cwd
		.filter(|cwd| mounts.iter().any(|mount| cwd.starts_with(mount)))
		.unwrap_or_else(|| home.clone());
	vm.session(&run_dir, &workdir, &args)
}

/// What a VM is made with; a VM made with another is replaced.
struct Spec {
	/// Its vCPUs.
	cpus:       u16,
	/// Its memory, in MiB.
	memory_mib: u32,
	/// The image it boots.
	image:      String,
}

impl Spec {
	/// The VM's [`SPEC_LABEL`]: `<cpus>/<MiB>/<image>`.
	fn label(&self) -> String {
		format!("{}/{}/{}", self.cpus, self.memory_mib, self.image)
	}
}

/// What `container inspect` says of a VM (the fields read here).
#[derive(Deserialize)]
struct Inspected {
	/// How it was made.
	configuration: Configuration,
	/// What it is doing.
	status:        Status,
}

/// How a VM was made.
#[derive(Deserialize)]
struct Configuration {
	/// Its labels.
	#[serde(default)]
	labels: std::collections::HashMap<String, String>,
	/// What it mounts.
	#[serde(default)]
	mounts: Vec<Mount>,
}

/// One of a VM's mounts.
#[derive(Deserialize)]
struct Mount {
	/// Where it is in the VM (the host path too, as Tern mounts them).
	destination: PathBuf,
}

/// What a VM is doing.
#[derive(Deserialize)]
struct Status {
	/// `running`, `stopped`, …
	state: String,
}

/// A sandbox's VM, through the `container` CLI.
struct Vm<'a> {
	/// The `container` executable.
	container: &'a Path,
	/// The VM's (the sandbox's) name.
	name:      &'a str,
	/// The launcher's signals, checked between steps.
	signals:   &'a Signals,
}

impl Vm<'_> {
	/// A `container` command.
	fn command(&self) -> Command {
		let mut command = Command::new(self.container);
		command.stdin(Stdio::null());
		command
	}

	/// Runs `command` (its output on the pane unless silenced), then fails
	/// with `why` when it did; a signal that came meanwhile stops the
	/// launcher either way.
	fn step(&self, command: &mut Command, why: &'static str) -> Result<(), Error> {
		let status = command.status().map_err(io(why));
		self.check()?;
		if status?.success() {
			Ok(())
		} else {
			Err(Error::Step(why))
		}
	}

	/// Fails when a signal stopping the launcher came.
	fn check(&self) -> Result<(), Error> {
		match self.signals.take().stopping() {
			Some(signal) => Err(Error::Stopped(signal)),
			None => Ok(()),
		}
	}

	/// Starts Apple's container service when it isn't running.
	fn ensure_service(&self) -> Result<(), Error> {
		let running = self
			.command()
			.args(["system", "status"])
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status()
			.is_ok_and(|status| status.success());
		if running {
			return Ok(());
		}
		say(format_args!("Starting Apple's container service…"));
		self.step(
			self
				.command()
				.args(["system", "start", "--enable-kernel-install"]),
			"Apple's container service didn't start",
		)
	}

	/// Makes sure the VM runs with `spec` and returns what it mounts.
	fn ensure(
		&self,
		spec: &Spec,
		home: &Path,
		run_dir: &Path,
		cwd: Option<&Path>,
	) -> Result<Vec<PathBuf>, Error> {
		let label = spec.label();
		if let Some(found) = self.inspect()? {
			let same = found.configuration.labels.get(SPEC_LABEL) == Some(&label);
			if same && found.status.state == "running" {
				return Ok(found
					.configuration
					.mounts
					.into_iter()
					.map(|mount| mount.destination)
					.collect());
			}
			if !same {
				say(format_args!("The tab's limits changed: replacing its sandbox…"));
			}
			self.step(
				self
					.command()
					.args(["rm", "-f", self.name])
					.stdout(Stdio::null()),
				"the sandbox's old VM couldn't be removed",
			)?;
		}
		self.create(spec, &label, home, run_dir, cwd)
	}

	/// What `container inspect` says of the VM; `None` when there is none.
	fn inspect(&self) -> Result<Option<Inspected>, Error> {
		let output = self
			.command()
			.args(["inspect", self.name])
			.stderr(Stdio::null())
			.output()
			.map_err(io("container inspect failed"))?;
		if !output.status.success() {
			return Ok(None);
		}
		let found: Vec<Inspected> = serde_json::from_slice(&output.stdout).map_err(Error::Inspect)?;
		Ok(found.into_iter().next())
	}

	/// Boots the VM with `spec` (labeled `label`), pulling its image first
	/// when it isn't here, and makes the host's user known to it; returns
	/// what it mounts.
	fn create(
		&self,
		spec: &Spec,
		label: &str,
		home: &Path,
		run_dir: &Path,
		cwd: Option<&Path>,
	) -> Result<Vec<PathBuf>, Error> {
		say(format_args!("Starting the sandbox ({})…", super::describe(spec.cpus, spec.memory_mib)));
		let present = self
			.command()
			.args(["image", "inspect", &spec.image])
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status()
			.is_ok_and(|status| status.success());
		if !present {
			say(format_args!("Pulling {}…", spec.image));
			self.step(
				self.command().args(["image", "pull", &spec.image]),
				"the sandbox's image couldn't be pulled",
			)?;
		}
		// Sessions of a VM before this one are gone; their ids would name
		// this one's processes.
		match fs::remove_dir_all(run_dir) {
			Err(error) if error.kind() != io::ErrorKind::NotFound => {
				return Err(io("can't clear the sandbox's state")(error));
			},
			_ => {},
		}
		fs::create_dir_all(run_dir).map_err(io("can't make the sandbox's state"))?;
		let mut mounts = vec![home.to_owned()];
		let mut command = self.command();
		command
			.args(["run", "--detach", "--rm", "--init", "--name", self.name, "--label"])
			.arg(format!("{SPEC_LABEL}={label}"))
			.arg("--cpus")
			.arg(spec.cpus.to_string())
			.arg("--memory")
			.arg(format!("{}M", spec.memory_mib))
			.arg("--volume")
			.arg(volume(home, home))
			.arg("--volume")
			.arg(volume(run_dir, Path::new(GUEST_RUN)));
		if let Some(cwd) = cwd.filter(|cwd| !cwd.starts_with(home) && mountable(cwd)) {
			command.arg("--volume").arg(volume(cwd, cwd));
			mounts.push(cwd.to_owned());
		}
		command
			.arg(&spec.image)
			.args(["/bin/sh", "-c", REAPER])
			.stdout(Stdio::null());
		self.step(&mut command, "the sandbox's VM didn't start")?;
		let mut setup = self.command();
		setup
			.args(["exec", self.name, "/bin/sh", "-c", SETUP, "sh"])
			.arg(uid().to_string())
			.arg(gid().to_string())
			.arg(user_name())
			.arg(home)
			.stdout(Stdio::null());
		self.step(&mut setup, "your user couldn't be set up in the sandbox")?;
		Ok(mounts)
	}

	/// Runs `args`' program as a session in the VM, in `workdir`, until it
	/// ends or the pane closes; exits as it exits.
	fn session(&self, run_dir: &Path, workdir: &Path, args: &Args) -> Result<ExitCode, Error> {
		let token = token().map_err(io("can't make the session's token"))?;
		let beat = run_dir.join(format!("{token}.beat"));
		let mut beats = 0_u64;
		fs::write(&beat, beats.to_string()).map_err(io("can't start the session's heartbeat"))?;
		let mut command = Command::new(self.container);
		command.args(["exec", "--interactive"]);
		if io::stdin().is_terminal() {
			command.arg("--tty");
		}
		command
			.arg("--uid")
			.arg(uid().to_string())
			.arg("--gid")
			.arg(gid().to_string())
			.arg("--workdir")
			.arg(workdir);
		// Named alone, the client passes each on from its environment.
		for (key, _) in std::env::vars_os() {
			if forwarded(&key) {
				command.arg("--env").arg(key);
			}
		}
		// The shell names this Mac in the directories it reports (OSC 7):
		// they are its paths, the VM mounting them where they are here, so
		// the window keeps treating them as this machine's. Bash takes the
		// host name from `HOSTNAME` when it is set.
		if let Some(host) = stencil_platform::user::host_name() {
			command.env("HOSTNAME", host).args(["--env", "HOSTNAME"]);
		}
		command
			.args([self.name, "/bin/sh", "-c", WRAPPER, "sh", &token])
			.arg(&args.program)
			.args(&args.arguments);
		let mut client = match command.spawn() {
			Ok(client) => client,
			Err(error) => {
				let _ = fs::remove_file(&beat);
				return Err(io("container exec didn't start")(error));
			},
		};
		let mut next_beat = Instant::now() + BEAT;
		let ended = loop {
			let caught = self
				.signals
				.wait(next_beat.saturating_duration_since(Instant::now()));
			if let Some(signal) = caught.stopping() {
				break Err(signal);
			}
			if caught.child() {
				match client.try_wait() {
					Ok(Some(status)) => break Ok(exit_code(status)),
					Ok(None) => {},
					// Unwaitable, so gone as far as the launcher can tell.
					Err(_) => break Ok(ExitCode::FAILURE),
				}
			}
			if Instant::now() >= next_beat {
				beats += 1;
				let _ = fs::write(&beat, beats.to_string());
				next_beat += BEAT;
			}
		};
		self.end(&token, run_dir);
		Ok(match ended {
			Ok(code) => code,
			Err(signal) => {
				self.stop(&mut client);
				ExitCode::from(u8::try_from(128 + signal).unwrap_or(1))
			},
		})
	}

	/// Ends session `token` in the VM (every process of it) and forgets it.
	fn end(&self, token: &str, run_dir: &Path) {
		let _ = self
			.command()
			.args(["exec", self.name, "/bin/sh", "-c", END, "sh", token])
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status();
		let _ = fs::remove_file(run_dir.join(format!("{token}.sid")));
		let _ = fs::remove_file(run_dir.join(format!("{token}.beat")));
	}

	/// Waits for `client`, whose session ended, a moment; kills it when it
	/// is still there.
	fn stop(&self, client: &mut Child) {
		let deadline = Instant::now() + CLIENT_GRACE;
		while matches!(client.try_wait(), Ok(None)) {
			let left = deadline.saturating_duration_since(Instant::now());
			if left.is_zero() {
				let _ = client.kill();
				let _ = client.wait();
				return;
			}
			self.signals.wait(left);
		}
	}
}

/// The launcher's exit code for the client's `status`: its code, or 128 +
/// the signal that ended it.
fn exit_code(status: ExitStatus) -> ExitCode {
	let code = status
		.code()
		.or_else(|| status.signal().map(|signal| 128 + signal))
		.unwrap_or(1);
	ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// `container`'s `--volume` for host path `host` at `guest`.
fn volume(host: &Path, guest: &Path) -> OsString {
	let mut volume = OsString::from(host);
	volume.push(":");
	volume.push(guest);
	volume
}

/// Whether a pane's directory `dir` can be mounted at the same path: not
/// over the VM's own system, and nothing `--volume` would misread.
fn mountable(dir: &Path) -> bool {
	let top = dir
		.components()
		.nth(1)
		.and_then(|top| top.as_os_str().to_str());
	let plain = dir.to_str().is_some_and(|dir| !dir.contains([':', ',']));
	plain && top.is_some_and(|top| !SYSTEM_DIRS.contains(&top))
}

/// Whether the session gets variable `key` from the pane.
fn forwarded(key: &OsStr) -> bool {
	key.to_str().is_some_and(|key| {
		FORWARDED.contains(&key)
			|| FORWARDED_PREFIXES
				.iter()
				.any(|prefix| key.starts_with(prefix))
	})
}

/// The first executable `program` on `PATH`.
fn which(program: &str) -> Option<PathBuf> {
	let path = std::env::var_os("PATH")?;
	std::env::split_paths(&path)
		.map(|dir| dir.join(program))
		.find(|file| {
			fs::metadata(file)
				.is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
		})
}

/// A fresh session token: 16 random hex digits.
fn token() -> io::Result<String> {
	let mut bytes = [0_u8; 8];
	getrandom::fill(&mut bytes).map_err(io::Error::other)?;
	Ok(bytes
		.iter()
		.fold(String::with_capacity(16), |mut hex, byte| {
			let _ = write!(hex, "{byte:02x}");
			hex
		}))
}

/// This process's user id.
fn uid() -> u32 {
	// SAFETY: getuid takes nothing and can't fail.
	unsafe { libc::getuid() }
}

/// This process's group id.
fn gid() -> u32 {
	// SAFETY: getgid takes nothing and can't fail.
	unsafe { libc::getgid() }
}

/// The user's name for the VM's password file: the host's, `tern` when it
/// has none that fits there.
fn user_name() -> String {
	stencil_platform::user::name()
		.filter(|name| {
			!name.is_empty()
				&& !name.starts_with('-')
				&& name
					.bytes()
					.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
		})
		.unwrap_or_else(|| String::from("tern"))
}

/// The signals that stop the launcher (the pane closing) or tell it the
/// client changed (`SIGCHLD`), each noted by an async-signal-safe handler
/// ([`on_signal`]) that also wakes [`Signals::wait`] through a socket.
struct Signals {
	/// The waking end.
	wake: UnixStream,
}

/// The signals [`Signals`] catches.
const CAUGHT: [libc::c_int; 4] = [libc::SIGHUP, libc::SIGTERM, libc::SIGINT, libc::SIGCHLD];
/// The signals caught since [`Signals::take`] last looked, one bit each.
static CAUGHT_BITS: AtomicU32 = AtomicU32::new(0);
/// The socket [`on_signal`] writes to, `-1` before [`Signals::install`].
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);

/// Notes `signal` and wakes [`Signals::wait`]; only async-signal-safe calls,
/// `errno` left as found.
extern "C" fn on_signal(signal: libc::c_int) {
	if let Ok(bit) = u32::try_from(signal)
		&& bit < 32
	{
		CAUGHT_BITS.fetch_or(1 << bit, Ordering::SeqCst);
	}
	let errno = crate::errno::location();
	// SAFETY: this thread's `errno` location, read in the handler that runs
	// on it.
	let saved = errno.map(|errno| unsafe { *errno });
	let byte = 0_u8;
	// SAFETY: write(2) is async-signal-safe; the socket is nonblocking (a
	// full one drops the byte, the bits above still tell) and stays open for
	// the process's life.
	unsafe { libc::write(WAKE_FD.load(Ordering::SeqCst), (&raw const byte).cast(), 1) };
	if let (Some(errno), Some(saved)) = (errno, saved) {
		// SAFETY: as above.
		unsafe { *errno = saved };
	}
}

/// The signals [`Signals::wait`] or [`Signals::take`] found.
#[derive(Clone, Copy)]
struct Caught(u32);

impl Caught {
	/// Whether `signal` is among them.
	const fn has(self, signal: libc::c_int) -> bool {
		self.0 & (1 << signal) != 0
	}

	/// The signal that stops the launcher, when one came.
	fn stopping(self) -> Option<i32> {
		[libc::SIGHUP, libc::SIGTERM, libc::SIGINT]
			.into_iter()
			.find(|&signal| self.has(signal))
	}

	/// Whether a child changed state.
	const fn child(self) -> bool {
		self.has(libc::SIGCHLD)
	}
}

impl Signals {
	/// Installs the handler for [`CAUGHT`].
	fn install() -> io::Result<Self> {
		let (wake, notify) = UnixStream::pair()?;
		notify.set_nonblocking(true)?;
		wake.set_nonblocking(true)?;
		// The handler's end stays open for the process's life.
		WAKE_FD.store(std::os::fd::IntoRawFd::into_raw_fd(notify), Ordering::SeqCst);
		for signal in CAUGHT {
			// SAFETY: a zeroed sigaction is a valid empty one, filled in
			// before use; the handler only makes async-signal-safe calls.
			unsafe {
				let mut action: libc::sigaction = std::mem::zeroed();
				action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
				action.sa_flags = libc::SA_RESTART;
				libc::sigemptyset(&raw mut action.sa_mask);
				if libc::sigaction(signal, &raw const action, std::ptr::null_mut()) != 0 {
					return Err(io::Error::last_os_error());
				}
			}
		}
		Ok(Self { wake })
	}

	/// The signals caught since the last look, without waiting.
	fn take(&self) -> Caught {
		let mut drain = [0_u8; 64];
		while (&self.wake).read(&mut drain).is_ok_and(|read| read > 0) {}
		Caught(CAUGHT_BITS.swap(0, Ordering::SeqCst))
	}

	/// Waits up to `timeout` for a signal; the signals caught meanwhile
	/// (none on a timeout).
	fn wait(&self, timeout: Duration) -> Caught {
		let caught = self.take();
		if caught.0 != 0 {
			return caught;
		}
		let mut poll =
			libc::pollfd { fd: self.wake.as_raw_fd(), events: libc::POLLIN, revents: 0 };
		let millis =
			libc::c_int::try_from(timeout.as_millis().saturating_add(1)).unwrap_or(libc::c_int::MAX);
		// SAFETY: one valid pollfd, alive for the call. An interrupted poll
		// is a signal, which `take` finds.
		unsafe { libc::poll(&raw mut poll, 1, millis) };
		self.take()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A pane's directory is mounted unless it would cover the VM's own
	/// system or confuse `--volume`.
	#[test]
	fn only_plain_user_directories_are_mounted() {
		assert!(mountable(Path::new("/work/stencil")));
		assert!(mountable(Path::new("/Volumes/Data/src")));
		assert!(!mountable(Path::new("/")));
		assert!(!mountable(Path::new("/usr/local/src")));
		assert!(!mountable(Path::new("/private/tmp/a:b")));
	}
}
