//! Restarting Tern for a command line (`tern restart`,
//! [`Request::Restart`](super::Request::Restart)).
//!
//! Every local window that starts Tern again when asked
//! ([`Request::Relaunches`](super::Request::Relaunches)) hears
//! [`Reply::Relaunch`]; then, when the executable this daemon started from
//! changed on disk since (a build installed over it), the daemon becomes
//! that build in place ([`Daemon::hand_over`]) once those windows left, so
//! none of them sees its daemon go away: the Tern each starts attaches only
//! after it exited. A window that lingers past [`RESTART_WAIT`] (its quit
//! held up) does not hold the daemon back; it reconnects as after any
//! upgrade.

use std::time::Instant;
#[cfg(unix)]
use std::{
	os::unix::fs::MetadataExt as _,
	path::{Path, PathBuf},
	time::SystemTime,
};

use super::{ClientKind, Daemon, Reply, wire::RESTART_WAIT};

/// A restart waiting for the windows it told to leave before the daemon
/// hands itself over.
pub(super) struct Restarting {
	/// The command line that asked.
	from:     u64,
	/// Its question's id.
	id:       u64,
	/// The windows told to start again.
	windows:  Vec<u64>,
	/// When the daemon hands over whether or not they left.
	deadline: Instant,
	/// The build to become.
	exe:      String,
}

impl Restarting {
	/// Whether the daemon hands over at `now`: no window told is
	/// `attached` any more, or the wait is over.
	fn due(&self, attached: impl Fn(u64) -> bool, now: Instant) -> bool {
		now >= self.deadline || !self.windows.iter().any(|&w| attached(w))
	}
}

impl Daemon {
	/// Client `from`'s [`Request::Restart`](super::Request::Restart) `id`:
	/// tells the windows, answers how many and whether the daemon follows,
	/// and leaves a [`Restarting`] for [`Daemon::restart_due`] when it does.
	/// Only a command line on this machine may, one restart at a time.
	pub(super) fn restart(&mut self, from: u64, id: u64) {
		let refused = if !self
			.clients
			.get(&from)
			.is_some_and(|c| c.kind == ClientKind::Cli)
		{
			Some("only a command line on this machine may restart Tern")
		} else if self.restarting.is_some() {
			Some("Tern is restarting already")
		} else {
			None
		};
		if let Some(error) = refused {
			self.send(from, &Reply::Error { id, error: error.to_owned() });
			return;
		}
		let windows: Vec<u64> = self
			.clients
			.iter()
			.filter(|(_, c)| c.ready && c.relaunches)
			.map(|(&conn, _)| conn)
			.collect();
		for &window in &windows {
			self.send(window, &Reply::Relaunch);
		}
		let installed = self.installed();
		tracing::info!(windows = windows.len(), kept = ?installed.as_ref().err(), "restarting Tern");
		self.send(from, &Reply::Restart {
			id,
			windows: u32::try_from(windows.len()).unwrap_or(u32::MAX),
			kept: installed.as_ref().err().cloned(),
		});
		if let Ok(exe) = installed {
			let deadline = Instant::now() + RESTART_WAIT;
			self.restarting = Some(Restarting { from, id, windows, deadline, exe });
		}
	}

	/// Hands the daemon over for the restart under way once it is due
	/// ([`Restarting`]). Back only when that failed: the command line that
	/// asked, and every window told to relaunch still attached, hear why.
	pub(super) fn restart_due(&mut self, now: Instant) {
		let clients = &self.clients;
		let Some(restarting) = self
			.restarting
			.take_if(|r| r.due(|w| clients.contains_key(&w), now))
		else {
			return;
		};
		let error = self.hand_over(&restarting.exe);
		tracing::warn!(error = %error, "cannot restart the daemon");
		let failed = Reply::RestartFailed { error: error.clone() };
		for &window in &restarting.windows {
			if self.clients.contains_key(&window) {
				self.send(window, &failed);
			}
		}
		self.send(restarting.from, &Reply::Error { id: restarting.id, error });
	}

	/// The build installed where this daemon started from, when it is
	/// another file than the one it runs; else why the daemon keeps its
	/// build.
	#[cfg(unix)]
	fn installed(&self) -> Result<String, String> {
		self.exe.as_ref().map_err(Clone::clone)?.replaced()
	}

	/// A daemon on Windows keeps its build: it cannot become another in
	/// place.
	#[cfg(windows)]
	#[expect(clippy::unused_self, reason = "the Unix `installed`'s signature")]
	fn installed(&self) -> Result<String, String> {
		Err(String::from("a daemon on Windows cannot upgrade in place"))
	}
}

/// The executable a `tern daemon` process started from, as it was on disk
/// then.
#[cfg(unix)]
pub(super) struct Exe {
	/// Where it is installed.
	path: PathBuf,
	/// The file it was.
	file: Stamp,
}

/// What tells one file at a path from another: a build copied, renamed or
/// unpacked into place is another file, or the same one rewritten.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
	/// The device and inode.
	node:     (u64, u64),
	/// Its size.
	len:      u64,
	/// When it was last written.
	modified: Option<SystemTime>,
}

#[cfg(unix)]
impl Stamp {
	/// The file at `path` now.
	fn of(path: &Path) -> std::io::Result<Self> {
		let meta = std::fs::metadata(path)?;
		Ok(Self {
			node:     (meta.dev(), meta.ino()),
			len:      meta.len(),
			modified: meta.modified().ok(),
		})
	}
}

#[cfg(unix)]
impl Exe {
	/// This process's executable as it is on disk now.
	///
	/// # Errors
	/// When the process cannot tell where it is installed, or the file
	/// there does not read.
	pub(super) fn current() -> Result<Self, String> {
		let path = std::env::current_exe()
			.map_err(|e| format!("the daemon cannot tell where it is installed: {e}"))?;
		Self::at(path)
	}

	/// The executable at `path` as it is on disk now.
	///
	/// # Errors
	/// When the file there does not read.
	fn at(path: PathBuf) -> Result<Self, String> {
		let file = Stamp::of(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		Ok(Self { path, file })
	}

	/// The build installed at this path since, else why there is none to
	/// become: the same file is there, or none is.
	fn replaced(&self) -> Result<String, String> {
		match Stamp::of(&self.path) {
			Ok(file) if file == self.file => {
				Err(String::from("its executable has not changed since it started"))
			},
			Ok(_) => Ok(self.path.to_string_lossy().into_owned()),
			Err(error) => Err(format!("nothing to run at {}: {error}", self.path.display())),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use bytes::Bytes;

	use super::{
		super::{
			Note, Store, channel,
			tests::{heard, join},
		},
		*,
	};
	#[cfg(unix)]
	use crate::daemon::wire::{Handoff, PaneState, State};
	use crate::daemon::{
		identity::{Hop, Identity, Method},
		wire::{self, Request},
	};

	#[test]
	fn a_restart_waits_for_its_windows_until_the_deadline() {
		let now = Instant::now();
		let restarting = Restarting {
			from:     1,
			id:       1,
			windows:  vec![2, 3],
			deadline: now + RESTART_WAIT,
			exe:      String::new(),
		};
		assert!(!restarting.due(|w| w == 3, now), "window 3 is still there");
		assert!(restarting.due(|_| false, now), "both left");
		assert!(restarting.due(|_| true, now + RESTART_WAIT), "out of time");
		let alone = Restarting { windows: Vec::new(), ..restarting };
		assert!(alone.due(|_| true, now), "no window to wait for");
	}

	#[test]
	#[cfg(unix)]
	fn only_another_file_at_the_path_is_a_build_to_become() {
		let dir = tempfile::tempdir().expect("temp dir");
		let path = dir.path().join("tern");
		std::fs::write(&path, b"old build").expect("write");
		let exe = Exe::at(path.clone()).expect("reads");
		assert!(exe.replaced().is_err(), "the file it started from");
		// Installed over it as an update or `ditto` does: another file.
		let staged = dir.path().join("tern.new");
		std::fs::write(&staged, b"new build").expect("write");
		std::fs::rename(&staged, &path).expect("rename");
		assert_eq!(exe.replaced(), Ok(path.to_string_lossy().into_owned()));
		std::fs::remove_file(&path).expect("remove");
		assert!(exe.replaced().is_err(), "nothing installed there");
	}

	/// Connection `conn` of `daemon` says hello as `kind` (with an
	/// `identity`: through the network service) and, when `relaunches`, that
	/// it starts again when asked; its frames arrive on the receiver.
	fn client(
		daemon: &mut Daemon,
		conn: u64,
		kind: ClientKind,
		identity: Option<Identity>,
		relaunches: bool,
	) -> flume::Receiver<Bytes> {
		let rx = join(daemon, conn);
		let hello = Request::Hello {
			version: wire::VERSION,
			identity,
			kind,
			window: String::new(),
			fresh: false,
		};
		daemon.note(Note::Request(conn, hello));
		if relaunches {
			daemon.note(Note::Request(conn, Request::Relaunches));
		}
		heard(&rx);
		rx
	}

	#[test]
	fn a_restart_tells_only_local_windows_that_relaunch_and_hands_over_once_they_left() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let remote = Identity {
			hops: vec![Hop::new("alice@github", Method::Tailscale, "laptop", "desk", "alice")],
		};
		let relaunching = client(&mut daemon, 1, ClientKind::Window, None, true);
		let staying = client(&mut daemon, 2, ClientKind::Window, None, false);
		let network = client(&mut daemon, 3, ClientKind::Window, Some(remote), true);
		let cli = client(&mut daemon, 4, ClientKind::Cli, None, false);

		// A window may not restart Tern.
		daemon.note(Note::Request(1, Request::Restart { id: 7 }));
		assert!(matches!(&heard(&relaunching)[..], [Reply::Error { id: 7, .. }]));

		// In process the daemon has nothing to become: the windows restart
		// alone.
		daemon.note(Note::Request(4, Request::Restart { id: 8 }));
		assert_eq!(heard(&relaunching), [Reply::Relaunch]);
		assert!(heard(&staying).is_empty(), "it never said it relaunches");
		assert!(heard(&network).is_empty(), "another machine's window");
		let kept = Some(String::from("this daemon runs inside another program"));
		assert_eq!(heard(&cli), [Reply::Restart { id: 8, windows: 1, kept }]);
		assert!(daemon.restarting.is_none());

		// A build installed over the one it started from: it hands over once
		// the window it told left (in process the handover fails, and the
		// command line hears why).
		#[cfg(unix)]
		{
			let dir = tempfile::tempdir().expect("temp dir");
			let path = dir.path().join("tern");
			std::fs::write(&path, b"old build").expect("write");
			daemon.exe = Exe::at(path.clone());
			let staged = dir.path().join("tern.new");
			std::fs::write(&staged, b"new build").expect("write");
			std::fs::rename(&staged, &path).expect("rename");
			daemon.note(Note::Request(4, Request::Restart { id: 9 }));
			heard(&relaunching);
			assert_eq!(heard(&cli), [Reply::Restart { id: 9, windows: 1, kept: None }]);
			daemon.note(Note::Request(4, Request::Restart { id: 10 }));
			assert!(matches!(&heard(&cli)[..], [Reply::Error { id: 10, .. }]), "one at a time");
			daemon.restart_due(Instant::now());
			assert!(heard(&cli).is_empty(), "the window is still there");
			daemon.note(Note::Gone(1));
			daemon.restart_due(Instant::now());
			assert!(matches!(&heard(&cli)[..], [Reply::Error { id: 9, .. }]));
			assert!(daemon.restarting.is_none());
		}
	}

	#[test]
	fn a_failed_handover_tells_the_windows_still_waiting_to_relaunch() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let lingering = client(&mut daemon, 1, ClientKind::Window, None, true);
		let cli = client(&mut daemon, 4, ClientKind::Cli, None, false);
		let now = Instant::now();
		daemon.restarting = Some(Restarting {
			from:     4,
			id:       9,
			windows:  vec![1, 2],
			deadline: now,
			exe:      String::from("tern"),
		});
		daemon.restart_due(now);
		let error = String::from("this daemon runs inside another program");
		assert_eq!(heard(&lingering), [Reply::RestartFailed { error: error.clone() }]);
		assert_eq!(heard(&cli), [Reply::Error { id: 9, error }]);
	}

	#[test]
	#[cfg(unix)]
	fn the_state_file_is_still_saved_after_the_handoff_cannot_be_written() {
		let dir = tempfile::tempdir().expect("temp dir");
		let path = dir.path().join("daemon.state");
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(Some(path.clone())), notes);
		// A directory where the handoff goes: it cannot be written.
		let handoff = daemon.store.handoff().expect("a handoff path");
		std::fs::create_dir_all(handoff.join("in the way")).expect("dir");
		daemon.held = Some((-1, -1));
		daemon
			.layouts
			.insert(String::new(), String::from(r#"{"panes":[]}"#));
		let error = daemon.hand_over("tern");
		assert!(error.starts_with("cannot write the handoff"), "{error}");
		daemon.held = None;
		daemon.store.close();
		std::fs::remove_file(&path).expect("saved before the handoff");
		let saved = daemon.state().expect("a structure to keep");
		daemon.store.save(saved);
		daemon.store.close();
		assert!(crate::daemon::state::read_state(&path).is_ok(), "saving goes on");
	}

	#[test]
	#[cfg(unix)]
	fn a_pane_not_taken_over_leaves_the_structure() {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(None), notes);
		let pane = |pane: u64| PaneState {
			pane,
			program: String::from("/bin/sh"),
			args: Vec::new(),
			omp_session_file: None,
			omp_restore: false,
			acp_session: None,
			command: None,
			cwd: String::from("/"),
			width: 0,
			height: 0,
			identity: Identity { hops: Vec::new() },
			cols: 80,
			rows: 24,
			exited: None,
			keep_open: false,
			prompt: None,
			screen: Bytes::new(),
			history: Bytes::new(),
			plugin: None,
			limits: None,
		};
		let layout = r#"{"panes":[{"id":7},{"id":9}],"space":1}"#;
		let state = State {
			next_block: 0,
			layouts:    [(String::new(), String::from(layout))].into(),
			theme:      stencil_term::Theme::default(),
			surfaces:   None,
			// Pane 7's program did not come over (its master is gone).
			panes:      vec![pane(7)],
		};
		daemon.take_over(Handoff {
			state,
			panes: Vec::new(),
			listener: -1,
			lock: -1,
			scrollback: 1000,
			open_files: None,
			children: Vec::new(),
		});
		assert!(!daemon.panes.contains_key(&7));
		let kept: serde_json::Value = serde_json::from_str(&daemon.layouts[""]).expect("JSON");
		assert_eq!(kept["panes"], serde_json::json!([{ "id": 9 }]), "its leaf goes");
		assert_eq!(kept["space"], 1, "the rest stays");
	}
}
