//! Single-instance apps (Electron's `requestSingleInstanceLock` +
//! `second-instance`): [`single_instance`] makes the first process the
//! primary one; later launches hand their command line to it and exit, and
//! the primary receives it as
//! [`Event::SecondInstance`](crate::Event::SecondInstance).
//!
//! The handoff is a Unix-domain socket in the temporary directory (macOS,
//! and Windows since 10 1803): a launch that can connect is a second
//! instance and writes its working directory and arguments, NUL-separated;
//! one that cannot binds the socket and becomes the primary. The web has one
//! instance per page.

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

/// Forwarded launches not yet delivered, and how to wake the host for them.
#[cfg(not(target_arch = "wasm32"))]
struct Inbox {
	/// Launches waiting for the host.
	pending: Vec<Forwarded>,
	/// Schedules delivery on the main thread; set by the host at startup.
	wake:    Option<Box<dyn Fn() + Send + Sync>>,
}

#[cfg(not(target_arch = "wasm32"))]
static INBOX: Mutex<Inbox> = Mutex::new(Inbox { pending: Vec::new(), wake: None });

/// Claims the single-instance lock named `id` (a reverse-DNS app id such as
/// `so.stencil.example`).
///
/// Returns `true` in the primary instance (call it
/// before [`run`](crate::run)); in a later launch it forwards `args` (this
/// process's arguments without the program name, or what the app makes of
/// them) and its working directory to the primary and returns `false`: exit
/// then. Always `true` on the web.
///
/// The primary instance receives each forwarded launch as
/// [`Event::SecondInstance`](crate::Event::SecondInstance) on its key (or
/// first) window.
pub fn single_instance(id: &str, args: Vec<String>) -> bool {
	let launch = Forwarded { args, cwd: env::current_dir().unwrap_or_default() };
	imp::claim(id, &launch)
}

/// Registers the host's main-thread waker; any launch already forwarded
/// wakes it right away. Hosts then [`take`] the pending launches.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_waker(wake: Box<dyn Fn() + Send + Sync>) {
	let mut inbox = INBOX.lock();
	if !inbox.pending.is_empty() {
		wake();
	}
	inbox.wake = Some(wake);
}

/// Drains the forwarded launches waiting for delivery.
#[cfg(not(target_arch = "wasm32"))]
pub fn take() -> Vec<Forwarded> {
	std::mem::take(&mut INBOX.lock().pending)
}

/// Queues a forwarded launch and wakes the host.
#[cfg(not(target_arch = "wasm32"))]
fn deliver(launch: Forwarded) {
	let mut inbox = INBOX.lock();
	inbox.pending.push(launch);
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
	use std::os::unix::net::{UnixListener, UnixStream};
	#[cfg(windows)]
	use std::os::windows::net::{UnixListener, UnixStream};
	use std::{
		io::{Read, Write},
		path::PathBuf,
	};

	use super::{Forwarded, decode, deliver, encode};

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
		std::env::temp_dir().join(format!("{name}.instance.sock"))
	}

	/// Sends `launch` to a running primary; whether one took it.
	///
	/// macOS: a launch Launch Services started from a bundle to open URLs or
	/// files (the launcher bundle of
	/// [`register_associations`](crate::register_associations)) receives them
	/// as an Apple event rather than as arguments; they are appended as
	/// `--open-url`/`--open-file` arguments
	/// ([`launch_opens`](crate::mac::associations::launch_opens), which
	/// returns at once for unbundled processes).
	fn forward(path: &PathBuf, launch: &Forwarded) -> bool {
		let Ok(mut stream) = UnixStream::connect(path) else {
			return false;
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
		match stream.write_all(&encode(launch)) {
			Ok(()) => {
				tracing::debug!(args = launch.args.len(), "launch forwarded to the running instance");
				true
			},
			Err(error) => {
				tracing::warn!(error = %error, "cannot forward the launch to the running instance");
				false
			},
		}
	}

	/// See [`super::single_instance`].
	pub fn claim(id: &str, launch: &Forwarded) -> bool {
		let path = socket(id);
		if forward(&path, launch) {
			return false;
		}
		// Nobody answered: a stale socket from a crashed primary, or none.
		let _ = std::fs::remove_file(&path);
		let listener = match UnixListener::bind(&path) {
			Ok(listener) => listener,
			// Another launch won the race to bind: hand over to it.
			Err(_) if forward(&path, launch) => return false,
			// No lock possible (unwritable temp dir): run unlocked.
			Err(error) => {
				tracing::warn!(error = %error, "cannot bind the instance socket, running unlocked");
				return true;
			},
		};
		tracing::debug!("single instance acquired");
		// Without the thread later launches still find the socket and exit;
		// they are just not delivered, like a primary busy forever.
		let spawned = std::thread::Builder::new()
			.name(String::from("stencil-instance"))
			.spawn(move || {
				tracing::debug!("instance listener started");
				for mut stream in listener.incoming().flatten() {
					let mut bytes = Vec::new();
					match stream.read_to_end(&mut bytes) {
						Ok(_) => {
							let launch = decode(&bytes);
							tracing::debug!(args = launch.args.len(), "second instance launch received");
							deliver(launch);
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

	#[cfg(not(target_arch = "wasm32"))]
	#[test]
	fn the_second_claim_forwards_to_the_first() {
		let id = format!("so.stencil.test-{}", std::process::id());
		let launch = Forwarded { args: vec![String::from("x")], cwd: PathBuf::from("/") };
		assert!(imp::claim(&id, &launch));
		assert!(!imp::claim(&id, &launch));
		let start = std::time::Instant::now();
		while INBOX.lock().pending.is_empty() && start.elapsed().as_secs() < 5 {
			std::thread::sleep(std::time::Duration::from_millis(5));
		}
		assert_eq!(take(), vec![launch]);
	}
}
