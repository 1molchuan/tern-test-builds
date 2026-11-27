//! Handing the daemon on to a new process (Unix): a local window's
//! [`Request::Upgrade`](super::Request::Upgrade) with
//! [`Handover::Successor`](crate::daemon::wire::Handover::Successor) (on
//! macOS every upgrade, and `tern restart`'s: `Daemon::become_build`) has
//! the daemon start the newer build's daemon and pass it what an upgrade in
//! place keeps open across `exec` ([`super::handoff`]): its lock file, its
//! listening socket, every pane's controlling pseudoterminal and the
//! plugins' children's pipes, with the same [`Handoff`]. The programs keep
//! running and windows reconnect to the same socket, as after `exec`, but
//! the daemon is a new process: on macOS one that holds the new build's
//! code identity, which macOS privacy (TCC) holds against every program it
//! starts, and that runs as Tern's launch agent where the one before did
//! not. The programs it did not start are not its children: the system
//! tells it that one ended, not how (`stencil_term::Terminal::adopt`).
//!
//! # Rendezvous
//!
//! The old daemon listens on a socket beside the daemon's ([`rendezvous`])
//! and starts `tern daemon` of the new build ([`start`]). Every daemon
//! looks there before it claims the socket ([`receive`]); with nothing
//! there it starts as ever. The first connection from this user's process
//! running the build asked for ([`admits`]) gets, in turn:
//!
//! 1. [`HELLO`], then the count of descriptors (`u32`) and the handoff's length
//!    (`u64`), little-endian;
//! 2. the descriptors, at most [`MAX_FDS`] with each byte [`FDS`];
//! 3. the encoded [`Handoff`], each descriptor field naming one by its place
//!    among them ([`Handoff::descriptors_mut`]).
//!
//! The successor answers [`TAKEN`] once it holds all of it; the old daemon
//! stops its tray, answers [`GO`] and exits, running nothing more: nothing
//! hangs up on the programs, whose pseudoterminals the successor holds
//! open. The successor waits for that connection to close (the old process
//! is gone) before it starts anything of its own. Until [`GO`] either side
//! failing leaves the old daemon serving as it was, and the successor
//! finds the socket taken and exits.

use std::{
	io::{self, Read as _, Write as _},
	os::{
		fd::{AsRawFd as _, BorrowedFd, IntoRawFd as _, OwnedFd, RawFd},
		unix::{
			fs::PermissionsExt as _,
			net::{UnixListener, UnixStream},
		},
	},
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use stencil_os::fd::MAX_FDS;

use super::{
	Daemon,
	handoff::{Packed, inherit_open_files},
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::daemon::transport;
use crate::daemon::{client::spawn_daemon, wire::Handoff};

/// What the old daemon says first: the rendezvous' version.
const HELLO: [u8; 4] = *b"TDS1";
/// The byte each batch of descriptors comes with.
const FDS: u8 = b'd';
/// The successor holds everything passed.
const TAKEN: u8 = b't';
/// The old daemon is gone, or about to be: the successor serves.
const GO: u8 = b'g';
/// How long the successor gets to connect once started: launchd may hold
/// a spawn back a second, and a new build's first start is verified.
const ARRIVE: Duration = Duration::from_secs(10);
/// How long either side waits for the other at each step of the exchange.
const STEP: Duration = Duration::from_secs(10);
/// How long the successor waits for the old daemon to be gone after
/// [`GO`].
const GONE: Duration = Duration::from_secs(2);
/// The most descriptors a handoff may pass: a pane's master each, a pipe
/// pair per plugin child, the socket and its lock.
const MOST_FDS: u32 = 1 << 16;

impl Daemon {
	/// Hands every program to a new daemon process of the build at `exe`
	/// ([module docs](self)) and exits. Returns only when that failed, with
	/// why, everything as it was.
	pub(super) fn hand_on(&mut self, exe: &str) -> String {
		let Some((lock, listener)) = self.life.held else {
			return String::from("this daemon runs inside another program");
		};
		let path = rendezvous(&self.socket);
		let waiting = match listen(&path) {
			Ok(waiting) => waiting,
			Err(error) => return format!("cannot wait for the next daemon: {error}"),
		};
		let mut packed = match self.pack(lock, listener) {
			Ok(packed) => packed,
			Err(error) => {
				let _ = std::fs::remove_file(&path);
				return error;
			},
		};
		// The successor saves the state file from now on; the store starts
		// its writer again with its next save, should the handover fail.
		self.saves.store.close();
		let exe = Path::new(exe);
		let passed = start(exe, &self.socket)
			.map_err(|error| format!("cannot start {}: {error}", exe.display()))
			.and_then(|()| arrive(&waiting, &path, exe))
			.and_then(|stream| {
				offer(&stream, &mut packed)
					.map(|()| stream)
					.map_err(|error| format!("the next daemon did not take over: {error}"))
			});
		let error = match passed {
			Ok(stream) => {
				tracing::info!(
					exe = %exe.display(),
					count = packed.handoff.panes.len(),
					children = packed.handoff.children.len(),
					"daemon handed on"
				);
				// The successor starts its own build's.
				self.tray.stop();
				stencil_trace::flush();
				match (&stream).write_all(&[GO]) {
					// Nothing runs any more here: no destructor hangs up on a
					// program, and no thread touches what the successor
					// serves.
					Ok(()) => std::process::exit(0),
					Err(error) => format!("the next daemon left: {error}"),
				}
			},
			Err(error) => error,
		};
		let _ = std::fs::remove_file(&path);
		self.unpack(packed.children);
		error
	}
}

/// Where the daemon on `socket` waits for its successor:
/// `<socket>.successor`, in the socket's private directory.
fn rendezvous(socket: &Path) -> PathBuf {
	socket.with_added_extension("successor")
}

/// Listens at `path` for the successor, readable by this user alone; a
/// socket file left there (a daemon that died handing itself on) goes.
fn listen(path: &Path) -> io::Result<UnixListener> {
	let _ = std::fs::remove_file(path);
	let listener = UnixListener::bind(path)?;
	std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
	listener.set_nonblocking(true)?;
	Ok(listener)
}

/// Starts `exe`'s daemon on `socket` to take this one's programs over: as
/// Tern's launch agent where the agent serves the socket and runs no daemon
/// (this one is not its), else as this process's child, which outlives it
/// ([`spawn_daemon`]: its own process group, responsible for itself).
fn start(exe: &Path, socket: &Path) -> io::Result<()> {
	#[cfg(target_os = "macos")]
	if crate::daemon::client::agent_serves(exe, socket)
		&& stencil_platform::agent_process(&crate::daemon::AGENT)
			.is_ok_and(|running| running.is_none())
	{
		match stencil_platform::start_agent(&crate::daemon::AGENT) {
			Ok(()) => return Ok(()),
			Err(error) => {
				tracing::warn!(error = %error, "daemon launch agent did not start; spawning the next daemon");
			},
		}
	}
	spawn_daemon(exe, socket)
}

/// The successor's connection to `waiting` at `path`, within [`ARRIVE`];
/// any other process that comes first is turned away ([`admits`]). The
/// rendezvous goes once it came: nobody else is let in.
fn arrive(waiting: &UnixListener, path: &Path, exe: &Path) -> Result<UnixStream, String> {
	let deadline = Instant::now() + ARRIVE;
	loop {
		match waiting.accept() {
			Ok((stream, _)) if admits(&stream, exe) => {
				let _ = std::fs::remove_file(path);
				return stream
					.set_nonblocking(false)
					.and_then(|()| stream.set_read_timeout(Some(STEP)))
					.and_then(|()| stream.set_write_timeout(Some(STEP)))
					.map(|()| stream)
					.map_err(|error| format!("cannot talk to the next daemon: {error}"));
			},
			Ok(_) => tracing::warn!("a process other than the next daemon came for the programs"),
			Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
				if Instant::now() >= deadline {
					return Err(String::from("the next daemon did not come"));
				}
				std::thread::sleep(Duration::from_millis(10));
			},
			Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
			Err(error) => return Err(format!("cannot wait for the next daemon: {error}")),
		}
	}
}

/// Whether `stream` comes from this user's process running `exe`: the only
/// one the programs go to.
fn admits(stream: &UnixStream, exe: &Path) -> bool {
	if !stencil_sys::user::peer_uid(stream).is_ok_and(|peer| peer == stencil_sys::user::uid()) {
		return false;
	}
	#[cfg(any(target_os = "macos", target_os = "linux"))]
	{
		let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
		transport::peer_pid(stream)
			.ok()
			.and_then(crate::daemon::process::exe)
			.is_some_and(|peer| real(&peer) == real(exe))
	}
	#[cfg(not(any(target_os = "macos", target_os = "linux")))]
	{
		let _ = exe;
		true
	}
}

/// Passes `packed`'s descriptors and handoff over `stream` ([module
/// docs](self)) and waits for [`TAKEN`]. The handoff's descriptor fields
/// name places among those passed from here on.
fn offer(stream: &UnixStream, packed: &mut Packed) -> io::Result<()> {
	let fds: Vec<RawFd> = packed.handoff.descriptors().collect();
	for (at, field) in packed.handoff.descriptors_mut().enumerate() {
		*field = at as i32;
	}
	let payload = packed.handoff.encode();
	let mut head = Vec::with_capacity(16);
	head.extend_from_slice(&HELLO);
	head.extend_from_slice(&(fds.len() as u32).to_le_bytes());
	head.extend_from_slice(&(payload.len() as u64).to_le_bytes());
	(&*stream).write_all(&head)?;
	for batch in fds.chunks(MAX_FDS) {
		// SAFETY: the daemon's lock, listener, pane masters and plugin
		// children's pipes, which it keeps open while it runs.
		let batch: Vec<BorrowedFd<'_>> = batch
			.iter()
			.map(|&fd| unsafe { BorrowedFd::borrow_raw(fd) })
			.collect();
		stencil_os::fd::send(stream, &[FDS], &batch)?;
	}
	(&*stream).write_all(&payload)?;
	expect(stream, TAKEN)
}

/// Takes over what the daemon handing itself on at `socket`'s rendezvous
/// passes ([module docs](self)), its descriptors this process's now, once
/// that daemon is gone; `None` (logged when one was there) to claim the
/// socket afresh.
///
/// Programs this process starts get the open-file limit the daemon before
/// found ([`Handoff::open_files`]), as after an upgrade in place.
pub(super) fn receive(socket: &Path) -> Option<Handoff> {
	let stream = match UnixStream::connect(rendezvous(socket)) {
		Ok(stream) => stream,
		// Nothing there, a socket file left by a daemon that died handing
		// itself on, or a path too long for a socket (none could listen).
		Err(error)
			if matches!(
				error.kind(),
				io::ErrorKind::NotFound
					| io::ErrorKind::ConnectionRefused
					| io::ErrorKind::InvalidInput
			) =>
		{
			return None;
		},
		Err(error) => {
			tracing::warn!(error = %error, "cannot reach the daemon handing itself on");
			return None;
		},
	};
	let handoff = take(&stream)
		.inspect_err(|error| {
			tracing::error!(error = %error, "cannot take over from the daemon handing itself on");
		})
		.ok()?;
	gone(&stream);
	inherit_open_files(&handoff);
	Some(handoff)
}

/// Receives the descriptors and the handoff over `stream`, answers
/// [`TAKEN`] and waits for [`GO`]: the handoff, each descriptor field
/// naming a descriptor this process owns from then on. The descriptors
/// close again when anything fails first.
fn take(stream: &UnixStream) -> io::Result<Handoff> {
	if !stencil_sys::user::peer_uid(stream).is_ok_and(|peer| peer == stencil_sys::user::uid()) {
		return Err(io::Error::new(io::ErrorKind::PermissionDenied, "another user's daemon"));
	}
	stream.set_read_timeout(Some(STEP))?;
	stream.set_write_timeout(Some(STEP))?;
	let mut head = [0; 16];
	(&*stream).read_exact(&mut head)?;
	let (hello, rest) = head.split_first_chunk::<4>().ok_or_else(malformed)?;
	let (count, len) = rest.split_first_chunk::<4>().ok_or_else(malformed)?;
	let len: [u8; 8] = len.try_into().map_err(|_| malformed())?;
	let count = u32::from_le_bytes(*count);
	if *hello != HELLO || count > MOST_FDS {
		return Err(malformed());
	}
	let len = usize::try_from(u64::from_le_bytes(len)).map_err(|_| malformed())?;
	let mut fds: Vec<Option<OwnedFd>> = Vec::with_capacity(count as usize);
	while fds.len() < count as usize {
		let mut byte = [0];
		let (read, batch) = stencil_os::fd::recv(stream, &mut byte)?;
		if read == 0 {
			return Err(io::ErrorKind::UnexpectedEof.into());
		}
		if byte != [FDS] || fds.len() + batch.len() > count as usize {
			return Err(malformed());
		}
		fds.extend(batch.into_iter().map(Some));
	}
	let mut payload = vec![0; len];
	(&*stream).read_exact(&mut payload)?;
	let mut handoff = Handoff::decode(&payload)
		.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
	let mut taken = Vec::with_capacity(fds.len());
	for field in handoff.descriptors_mut() {
		let fd = usize::try_from(*field)
			.ok()
			.and_then(|at| fds.get_mut(at))
			.and_then(Option::take)
			.ok_or_else(malformed)?;
		*field = fd.as_raw_fd();
		taken.push(fd);
	}
	(&*stream).write_all(&[TAKEN])?;
	expect(stream, GO)?;
	// The handoff names them by number from here, as an `exec` keeps them.
	for fd in taken {
		let _ = fd.into_raw_fd();
	}
	Ok(handoff)
}

/// Waits for the daemon that handed itself on to be gone, its connection
/// `stream` closing as it exits, at most [`GONE`].
fn gone(stream: &UnixStream) {
	let _ = stream.set_read_timeout(Some(GONE));
	if !matches!((&*stream).read(&mut [0]), Ok(0)) {
		tracing::warn!("the daemon that handed itself on is still there");
	}
}

/// Reads one byte from `stream`, which must be `answer`.
fn expect(stream: &UnixStream, answer: u8) -> io::Result<()> {
	let mut byte = [0];
	(&*stream).read_exact(&mut byte)?;
	if byte == [answer] {
		Ok(())
	} else {
		Err(malformed())
	}
}

/// The other side does not follow the rendezvous.
fn malformed() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, "not a daemon handing itself on")
}

#[cfg(test)]
mod tests {
	use std::os::fd::FromRawFd as _;

	use bytes::Bytes;
	use stencil_thread::{Builder, Qos};

	use super::*;
	use crate::daemon::wire::{HandoffChild, HandoffPane, State};

	/// A handoff naming `lock`, `listener`, one pane's `master` and one
	/// plugin child's `stdout`, with no state to speak of.
	fn handoff(lock: RawFd, listener: RawFd, master: RawFd, stdout: RawFd) -> Handoff {
		Handoff {
			state: State {
				next_block: 3,
				layouts:    Default::default(),
				theme:      stencil_term::Theme::default(),
				surfaces:   None,
				panes:      Vec::new(),
			},
			panes: vec![HandoffPane {
				pane: 7,
				master,
				pid: 42,
				window: String::from("w"),
				resume_token: None,
			}],
			listener,
			lock,
			scrollback: 1000,
			open_files: None,
			children: vec![HandoffChild {
				plugin:      String::from("p"),
				pid:         43,
				stdout:      Some(stdout),
				stderr:      None,
				timeout_ms:  None,
				stdout_tail: Bytes::new(),
				stderr_tail: Bytes::new(),
				status:      None,
				timed_out:   false,
			}],
		}
	}

	/// What passes is the same open files, each field naming the
	/// successor's own descriptor for its file, whatever numbers the old
	/// daemon had: writing into the pane's master and the child's pipe as
	/// received reaches the old daemon's other ends.
	#[test]
	fn the_successor_takes_every_descriptor_by_its_field() {
		let (old, new) = UnixStream::pair().expect("socket pair");
		let pipes: Vec<_> = (0..4).map(|_| std::io::pipe().expect("pipe")).collect();
		let fd = |at: usize| pipes[at].1.as_raw_fd();
		let mut packed =
			Packed { handoff: handoff(fd(0), fd(1), fd(2), fd(3)), children: Vec::new() };
		let sent = packed.handoff.clone();
		let old = Builder::new("test-old-daemon", Qos::User)
			.spawn(move || {
				offer(&old, &mut packed).expect("taken");
				(&old).write_all(&[GO]).expect("go");
			})
			.expect("spawn");
		let mut taken = take(&new).expect("takes over");
		old.join().expect("the old side");
		let received: Vec<RawFd> = taken.descriptors().collect();
		let before: Vec<RawFd> = sent.descriptors().collect();
		assert_eq!(received.len(), before.len());
		for (at, &fd) in received.iter().enumerate() {
			assert_ne!(fd, before[at], "its own descriptor");
			// SAFETY: `take` handed this process the descriptors the fields
			// name.
			let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
			(&file).write_all(&[b'0' + at as u8]).expect("writes");
		}
		for (at, (reader, writer)) in pipes.into_iter().enumerate() {
			drop(writer);
			let mut got = Vec::new();
			(&reader).read_to_end(&mut got).expect("reads");
			assert_eq!(got, [b'0' + at as u8], "pipe {at}");
		}
		for field in taken.descriptors_mut() {
			*field = -1;
		}
		let mut expected = sent;
		for field in expected.descriptors_mut() {
			*field = -1;
		}
		assert_eq!(taken, expected, "the rest of the handoff as sent");
	}

	/// An old daemon that never says go (it failed, or left) leaves the
	/// successor without the socket, which the old daemon keeps serving.
	#[test]
	fn without_go_the_successor_takes_nothing() {
		let (old, new) = UnixStream::pair().expect("socket pair");
		let (_reader, writer) = std::io::pipe().expect("pipe");
		let fd = writer.as_raw_fd();
		let old = Builder::new("test-old-daemon", Qos::User)
			.spawn(move || {
				let mut packed = Packed { handoff: handoff(fd, fd, fd, fd), children: Vec::new() };
				offer(&old, &mut packed).expect("taken");
			})
			.expect("spawn");
		assert!(take(&new).is_err(), "the connection closed before go");
		old.join().expect("the old side");
	}
}
