//! Single-instance apps (Electron's `requestSingleInstanceLock` +
//! `second-instance`): [`single_instance`] makes the first process the
//! primary one; later launches hand their command line to it and exit, and
//! the primary receives it as
//! [`Event::SecondInstance`](crate::Event::SecondInstance).
//!
//! The handover is a Unix-domain socket in the temporary directory (macOS,
//! and Windows since 10 1803): a launch that can connect is a second
//! instance and writes its working directory and arguments, NUL-separated;
//! one that cannot takes the lock file beside it, which the primary holds
//! for as long as it runs, then binds the socket and becomes the primary.
//! Of launches starting together, which all find nobody listening, the lock
//! picks the one that binds; the others hand over to it once it listens.
//!
//! # Handover
//!
//! A launch that connected shuts its writing side after the command line
//! and waits for one byte back:
//! - `TAKEN`: the primary's main thread took the launch for one of its windows
//!   (`Pending::accept`), and shows it next. The launch exits.
//! - `STARTING`, at once from a primary whose host does not take launches yet
//!   (`set_waker`): it still starts, and the launch waits longer for `TAKEN`
//!   (20 s instead of 3 s).
//! - Nothing: the primary closed the connection (it has no window left to show
//!   the launch, or it ends), or the wait passed (its main thread is stuck or
//!   gone, while its listener thread still accepts). The launch runs on its
//!   own, opening its own window, and takes the socket over: it binds it anew,
//!   so later launches come to it while the other process runs on unreached,
//!   holding the lock until it ends.
//!
//! The answer decides which process shows the launch: the primary shows it
//! only once `TAKEN` was written, and the launch, whose wait passed, shuts
//! its reading side before a last look for `TAKEN`, after which the
//! primary's late `TAKEN` fails to write and it drops the launch (exactly
//! on Linux; elsewhere the two can still cross within microseconds).
//!
//! The socket's name carries the handover's version (`.instance.v2.sock`):
//! a primary of a build speaking another one is never met. Builds before
//! the answer (`.instance.sock`) never answer; a launch of this build next
//! to one finds nobody at its own socket and becomes the primary there,
//! opening its window, while the older primary keeps its own build's
//! launches.
//!
//! The web has one instance per page.

#[cfg(not(target_arch = "wasm32"))]
use std::io::Write as _;
use std::{env, path::PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Mutex;

/// A second launch's command line, forwarded to the primary instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forwarded {
	/// Its arguments, without the program name.
	pub args: Vec<String>,
	/// Its working directory.
	pub cwd:  PathBuf,
}

/// A forwarded launch waiting for the host, its launcher waiting for the
/// answer (see the module docs): [`Pending::accept`] takes it; dropped
/// untaken, it is turned down and its launcher runs on its own.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Pending {
	/// The launch.
	launch:   Forwarded,
	/// The connection its launcher waits on.
	launcher: imp::UnixStream,
}

#[cfg(not(target_arch = "wasm32"))]
impl Pending {
	/// Takes the launch for the window that shows it, answering its launcher,
	/// which exits then. `None` when the launcher stopped waiting and runs
	/// on its own: shown here too, the launch would show twice.
	pub fn accept(mut self) -> Option<Forwarded> {
		match self.launcher.write_all(&[TAKEN]) {
			Ok(()) => Some(self.launch),
			Err(error) => {
				tracing::warn!(error = %error, "a forwarded launch's launcher stopped waiting");
				None
			},
		}
	}
}

/// The primary's answer that it took the launch ([`Pending::accept`]).
#[cfg(not(target_arch = "wasm32"))]
const TAKEN: u8 = 1;

/// The primary's answer that it still starts: the launch waits longer.
#[cfg(not(target_arch = "wasm32"))]
const STARTING: u8 = 2;

/// Forwarded launches not yet delivered, and how to wake the host for them.
#[cfg(not(target_arch = "wasm32"))]
struct Inbox {
	/// Launches waiting for the host.
	pending: Vec<Pending>,
	/// Schedules delivery on the main thread; set by the host at startup.
	wake:    Option<Box<dyn Fn() + Send + Sync>>,
}

#[cfg(not(target_arch = "wasm32"))]
static INBOX: Mutex<Inbox> = Mutex::new(Inbox { pending: Vec::new(), wake: None });

/// Claims the single-instance lock named `id` (a reverse-DNS app id such as
/// `com.example.app`).
///
/// Returns `true` in the primary instance (call it
/// before [`run`](crate::run)); in a later launch it forwards `args` (this
/// process's arguments without the program name, or what the app makes of
/// them) and its working directory to the primary and returns `false` once
/// the primary took them: exit then. A primary that does not (no window
/// left, or no answer in time: see the module docs) is left behind, and
/// this process becomes the primary. Always `true` on the web.
///
/// The primary instance receives each forwarded launch as
/// [`Event::SecondInstance`](crate::Event::SecondInstance) on its key (or
/// first) window.
pub fn single_instance(id: &str, args: Vec<String>) -> bool {
	let launch = Forwarded { args, cwd: env::current_dir().unwrap_or_default() };
	imp::claim(id, &launch)
}

/// Makes this process the primary instance of lock `id` (see
/// [`single_instance`]) without forwarding a launch; whether it became it.
///
/// For a process that runs either way, such as an app's restart started
/// while the instance it replaces still quits: call it once that one exited.
/// False when another process is the primary, and where no lock can be taken.
#[cfg(not(target_arch = "wasm32"))]
pub fn claim_instance(id: &str) -> bool {
	imp::take_over(id)
}

/// Registers the host's main-thread waker once it takes launches; any
/// launch already forwarded wakes it right away. Hosts then [`take`] the
/// pending launches. Until then a launch hears that the primary still
/// starts.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_waker(wake: Box<dyn Fn() + Send + Sync>) {
	let mut inbox = INBOX.lock();
	if !inbox.pending.is_empty() {
		wake();
	}
	inbox.wake = Some(wake);
}

/// Drains the forwarded launches waiting for delivery: the host accepts
/// each it shows ([`Pending::accept`]) and drops one no window can show,
/// whose launcher then opens its own.
#[cfg(not(target_arch = "wasm32"))]
pub fn take() -> Vec<Pending> {
	std::mem::take(&mut INBOX.lock().pending)
}

/// Queues a forwarded launch and wakes the host, or tells its launcher
/// that the host does not take launches yet ([`set_waker`]).
#[cfg(not(target_arch = "wasm32"))]
fn deliver(mut pending: Pending) {
	let mut inbox = INBOX.lock();
	if inbox.wake.is_none() {
		// Unanswered, the launch only waits the shorter time.
		let _ = pending.launcher.write_all(&[STARTING]);
	}
	inbox.pending.push(pending);
	if let Some(wake) = &inbox.wake {
		wake();
	}
}

/// Serializes a launch: working directory then arguments, NUL-separated.
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "no handoff on the web"))]
fn encode(launch: &Forwarded) -> Vec<u8> {
	let mut out = launch.cwd.to_string_lossy().into_owned().into_bytes();
	for arg in &launch.args {
		out.push(0);
		out.extend_from_slice(arg.as_bytes());
	}
	out
}

/// Parses [`encode`]'s output (lossy UTF-8).
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "no handoff on the web"))]
fn decode(bytes: &[u8]) -> Forwarded {
	let mut parts = bytes
		.split(|&b| b == 0)
		.map(|part| String::from_utf8_lossy(part).into_owned());
	let cwd = PathBuf::from(parts.next().unwrap_or_default());
	Forwarded { args: parts.collect(), cwd }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
	#[cfg(unix)]
	pub(super) use std::os::unix::net::{UnixListener, UnixStream};
	#[cfg(windows)]
	pub(super) use std::os::windows::net::{UnixListener, UnixStream};
	use std::{
		fs::{File, TryLockError},
		io::{self, ErrorKind, Read, Write},
		net::Shutdown,
		path::{Path, PathBuf},
		time::{Duration, Instant},
	};

	use parking_lot::Mutex;
	use stencil_thread::{Builder, Qos};

	use super::{Forwarded, Pending, STARTING, TAKEN, decode, deliver, encode};

	/// The handover's version, in the socket's name: builds speaking another
	/// one never meet (see the module docs).
	const VERSION: u32 = 2;

	/// How long a launch waits for the primary to take it: a busy main
	/// thread answers late, a stuck or gone one never.
	const ANSWER_WAIT: Duration = Duration::from_secs(3);

	/// How long a launch waits for a primary that still starts ([`STARTING`]).
	const START_WAIT: Duration = Duration::from_secs(20);

	/// How long a launch that finds the lock held but nobody listening
	/// waits for its holder, which binds the socket right after it locks.
	const LISTEN_WAIT: Duration = Duration::from_secs(3);

	/// How often that launch tries the socket meanwhile.
	const LISTEN_POLL: Duration = Duration::from_millis(10);

	/// The lock files of the locks this process holds as the primary
	/// instance, open for as long as it runs: the system lets them go as it
	/// exits.
	static HELD: Mutex<Vec<File>> = Mutex::new(Vec::new());

	/// What became of a launch [`forward`] handed over.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub(super) enum Handover {
		/// The primary took it: this launch exits.
		Taken,
		/// A primary listens but did not take it: it turned it down, or did
		/// not answer in time.
		Refused,
		/// Nobody listens.
		Absent,
	}

	/// The socket of lock `id` in the temporary directory.
	fn socket(id: &str) -> PathBuf {
		let name: String = id
			.chars()
			.map(|ch| {
				if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
					ch
				} else {
					'_'
				}
			})
			.collect();
		std::env::temp_dir().join(format!("{name}.instance.v{VERSION}.sock"))
	}

	/// Sends `launch` to a running primary and waits for its answer (see the
	/// module docs).
	///
	/// macOS: a launch Launch Services started from a bundle to open URLs or
	/// files (the launcher bundle of
	/// [`register_associations`](crate::register_associations)) receives them
	/// as an Apple event rather than as arguments; they are appended as
	/// `--open-url`/`--open-file` arguments
	/// ([`launch_opens`](crate::mac::associations::launch_opens), which
	/// returns at once for unbundled processes).
	pub(super) fn forward(path: &Path, launch: &Forwarded) -> Handover {
		let Ok(mut stream) = UnixStream::connect(path) else {
			return Handover::Absent;
		};
		// Windows gives the foreground only to the process the user's input
		// started: this launch lets the primary take it to show the launch.
		#[cfg(windows)]
		{
			use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
			// SAFETY: plain call without pointers.
			unsafe { AllowSetForegroundWindow(ASFW_ANY) };
		}
		#[cfg(target_os = "macos")]
		let launch = &{
			let mut launch = launch.clone();
			launch.args.extend(crate::mac::associations::launch_opens());
			launch
		};
		// The writing side shut ends the command line.
		let sent = stream
			.write_all(&encode(launch))
			.and_then(|()| stream.shutdown(Shutdown::Write));
		if let Err(error) = sent {
			tracing::warn!(error = %error, "cannot forward the launch to the running instance");
			return Handover::Refused;
		}
		if taken(&mut stream) {
			tracing::debug!(args = launch.args.len(), "launch forwarded to the running instance");
			Handover::Taken
		} else {
			Handover::Refused
		}
	}

	/// Waits for the primary's answer on `stream`: whether it took the
	/// launch. Past the wait, the launch is this process's unless `TAKEN`
	/// is already here: the reading side shut fails the primary's later one.
	fn taken(stream: &mut UnixStream) -> bool {
		let start = Instant::now();
		let mut wait = ANSWER_WAIT;
		let mut answer = [0];
		loop {
			let left = (start + wait).saturating_duration_since(Instant::now());
			if left.is_zero() {
				break;
			}
			if let Err(error) = stream.set_read_timeout(Some(left)) {
				tracing::warn!(error = %error, "cannot wait for the running instance");
				break;
			}
			match stream.read(&mut answer) {
				Ok(1) if answer[0] == TAKEN => return true,
				Ok(1) if answer[0] == STARTING => wait = START_WAIT,
				Ok(_) => {
					tracing::warn!("the running instance turned the launch down, running on its own");
					return false;
				},
				Err(error) if error.kind() == ErrorKind::Interrupted => {},
				Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
					break;
				},
				Err(error) => {
					tracing::warn!(
						error = %error,
						"the running instance did not answer the launch, running on its own"
					);
					return false;
				},
			}
		}
		tracing::warn!(
			waited_ms = wait.as_millis(),
			"the running instance did not take the launch in time, running on its own"
		);
		let _ = stream.shutdown(Shutdown::Read);
		matches!(stream.read(&mut answer), Ok(1)) && answer[0] == TAKEN
	}

	/// The lock file beside socket `path`, which the primary instance holds
	/// for as long as it runs.
	fn lock_file(path: &Path) -> io::Result<File> {
		File::options()
			.write(true)
			.create(true)
			.truncate(false)
			.open(path.with_extension("lock"))
	}

	/// See [`super::single_instance`].
	pub fn claim(id: &str, launch: &Forwarded) -> bool {
		let path = socket(id);
		match forward(&path, launch) {
			Handover::Taken => return false,
			Handover::Refused => return supplant(&path),
			Handover::Absent => {},
		}
		// Nobody listens: none runs, or the socket is one a primary left.
		// Launches starting together all get here (removing and binding the
		// socket each, two would both listen, one of them at a path that is
		// gone); the lock picks the one that binds.
		let held = match lock_file(&path) {
			Ok(file) => {
				let deadline = Instant::now() + LISTEN_WAIT;
				loop {
					match file.try_lock() {
						Ok(()) => break Some(file),
						Err(TryLockError::WouldBlock) => {},
						Err(TryLockError::Error(error)) => {
							tracing::warn!(
								error = %error,
								"cannot take the instance lock, claiming without it"
							);
							break None;
						},
					}
					// Another launch holds it and binds right after: hand
					// over to it once it listens.
					match forward(&path, launch) {
						Handover::Taken => return false,
						Handover::Refused => return supplant(&path),
						Handover::Absent => {},
					}
					if Instant::now() >= deadline {
						tracing::warn!("the instance lock is held but nobody listens, taking the socket");
						return supplant(&path);
					}
					std::thread::sleep(LISTEN_POLL);
				}
			},
			// An unwritable temporary directory.
			Err(error) => {
				tracing::warn!(error = %error, "cannot open the instance lock, claiming without it");
				None
			},
		};
		if listen(&path, held) {
			return true;
		}
		// A launch taking the socket from a primary that did not answer
		// binds without the lock: hand over to one that did meanwhile, else
		// run on its own.
		forward(&path, launch) != Handover::Taken
	}

	/// Makes this process the primary at socket `path` in place of one that
	/// holds the lock but did not take the launch: binds the socket anew,
	/// so later launches come here while the other runs on unreached,
	/// taking the lock should it be free by now. The primary then,
	/// listening or not.
	fn supplant(path: &Path) -> bool {
		let lock = lock_file(path).ok().filter(|file| file.try_lock().is_ok());
		listen(path, lock);
		true
	}

	/// See [`super::claim_instance`].
	pub fn take_over(id: &str) -> bool {
		let path = socket(id);
		match lock_file(&path).map(|file| file.try_lock().map(|()| file)) {
			Ok(Ok(file)) => listen(&path, Some(file)),
			Ok(Err(TryLockError::WouldBlock)) => false,
			Ok(Err(TryLockError::Error(error))) | Err(error) => {
				tracing::warn!(error = %error, "cannot take the instance lock");
				false
			},
		}
	}

	/// Makes this process the primary instance at socket `path`, holding
	/// `lock` (the lock file it took; `None` where none can be) from now on:
	/// removes the socket a primary left (nothing removes it as one exits),
	/// binds it and delivers the launches forwarded to it from a thread of
	/// its own. Whether it listens; the lock is let go when it does not.
	fn listen(path: &Path, lock: Option<File>) -> bool {
		let _ = std::fs::remove_file(path);
		let listener = match UnixListener::bind(path) {
			Ok(listener) => listener,
			Err(error) => {
				tracing::warn!(error = %error, "cannot bind the instance socket");
				return false;
			},
		};
		HELD.lock().extend(lock);
		tracing::debug!("single instance acquired");
		// Without the thread later launches still connect, and wait in vain
		// for an answer: each then runs on its own.
		let spawned = Builder::new("stencil-instance", Qos::User).spawn(move || {
			tracing::debug!("instance listener started");
			for mut stream in listener.incoming().flatten() {
				let mut bytes = Vec::new();
				match stream.read_to_end(&mut bytes) {
					Ok(_) => {
						let launch = decode(&bytes);
						tracing::debug!(args = launch.args.len(), "second instance launch received");
						deliver(Pending { launch, launcher: stream });
					},
					Err(error) => {
						tracing::warn!(error = %error, "cannot read a forwarded launch");
					},
				}
			}
			tracing::debug!("instance listener exiting");
		});
		if let Err(error) = spawned {
			tracing::warn!(error = %error, "cannot start the instance listener thread");
		}
		true
	}
}

#[cfg(target_arch = "wasm32")]
mod imp {
	use super::Forwarded;

	/// Every page is its own instance.
	pub const fn claim(_id: &str, _launch: &Forwarded) -> bool {
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn launches_survive_the_wire_format() {
		let launch = Forwarded {
			args: vec![String::from("--repo"), String::from("/tmp/a b"), String::new()],
			cwd:  PathBuf::from("/Users/me/src"),
		};
		assert_eq!(decode(&encode(&launch)), launch);
		let bare = Forwarded { args: Vec::new(), cwd: PathBuf::from("/") };
		assert_eq!(decode(&encode(&bare)), bare);
	}

	/// The second launch waits for the first to take its launch, then
	/// exits.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn the_second_claim_forwards_to_the_first() {
		let id = format!("so.stencil.test-{}", std::process::id());
		let launch = Forwarded { args: vec![String::from("x")], cwd: PathBuf::from("/") };
		assert!(imp::claim(&id, &launch));
		let second = {
			let launch = launch.clone();
			stencil_thread::Builder::new("test-claim", stencil_thread::Qos::User)
				.spawn(move || imp::claim(&id, &launch))
				.expect("spawn")
		};
		let start = std::time::Instant::now();
		while INBOX.lock().pending.is_empty() && start.elapsed().as_secs() < 5 {
			std::thread::sleep(std::time::Duration::from_millis(5));
		}
		let taken: Vec<_> = take().into_iter().filter_map(Pending::accept).collect();
		assert_eq!(taken, vec![launch]);
		assert!(!second.join().expect("claim"), "the second launch exits");
	}

	/// The primary's answer decides which process shows a launch: taken, the
	/// launch exits; turned down or unanswered past the wait, it runs on its
	/// own, and the primary's late take fails.
	#[cfg(unix)]
	#[test]
	fn the_answer_decides_who_shows_a_launch() {
		use std::io::Read as _;

		use super::imp::{Handover, UnixListener};

		let path =
			std::env::temp_dir().join(format!("so.stencil.test-answer-{}.sock", std::process::id()));
		let _ = std::fs::remove_file(&path);
		let listener = UnixListener::bind(&path).expect("binds");
		let launch = Forwarded { args: vec![String::from("y")], cwd: PathBuf::from("/") };
		let forwarding = || {
			let (path, launch) = (path.clone(), launch.clone());
			stencil_thread::Builder::new("test-forward", stencil_thread::Qos::User)
				.spawn(move || imp::forward(&path, &launch))
				.expect("spawn")
		};
		// The primary's side of the next launch, read to its end.
		let next = || {
			let (mut launcher, _) = listener.accept().expect("accepts");
			let mut bytes = Vec::new();
			launcher.read_to_end(&mut bytes).expect("reads");
			Pending { launch: decode(&bytes), launcher }
		};

		let launcher = forwarding();
		assert_eq!(next().accept(), Some(launch.clone()));
		assert_eq!(launcher.join().expect("forward"), Handover::Taken);

		let launcher = forwarding();
		drop(next());
		assert_eq!(launcher.join().expect("forward"), Handover::Refused, "turned down");

		let launcher = forwarding();
		let late = next();
		assert_eq!(launcher.join().expect("forward"), Handover::Refused, "unanswered");
		assert_eq!(late.accept(), None, "taken too late");
		let _ = std::fs::remove_file(&path);
	}

	/// Of launches claiming together, all finding nobody listening, one
	/// becomes the primary: each primary opens a window of its own.
	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn launches_claiming_together_make_one_primary() {
		const LAUNCHES: usize = 8;
		let id = format!("so.stencil.test-race-{}", std::process::id());
		let start = std::sync::Arc::new(std::sync::Barrier::new(LAUNCHES));
		#[expect(
			clippy::needless_collect,
			reason = "every launch must start before any is joined: the barrier waits for all"
		)]
		let claims: Vec<_> = (0..LAUNCHES)
			.map(|_| {
				let (id, start) = (id.clone(), std::sync::Arc::clone(&start));
				stencil_thread::Builder::new("test-claim", stencil_thread::Qos::User)
					.spawn(move || {
						start.wait();
						imp::take_over(&id)
					})
					.expect("spawn")
			})
			.collect();
		let primaries = claims
			.into_iter()
			.map(|claim| claim.join().expect("claim"))
			.filter(|&primary| primary)
			.count();
		assert_eq!(primaries, 1);
	}
}
