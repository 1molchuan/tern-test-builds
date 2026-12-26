//! Recordings agents send, kept as files because Tern's player reads one:
//! `<state_dir>/clips/<hash>.<ext>`, the user's alone. Loading a session writes
//! its recordings again, so old ones can go, but none a running chat shows:
//! the chat holds a shared lock on each until it ends.

use std::{
	fs::{self, File, TryLockError},
	io::{self, Read as _, Write as _},
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, SystemTime},
};

use parking_lot::Mutex;
use stencil_filetype::FileType;
use stencil_hash::HashMap;

/// The folder under the chats' state directory.
const DIR: &str = "clips";
/// The largest recording kept, in bytes.
const CLIP_MAX: u64 = 32 * 1024 * 1024;
/// The most all recordings take after a sweep, in bytes.
const TOTAL_MAX: u64 = 256 * 1024 * 1024;
/// How long a recording stays after a chat last loaded it.
const TTL: Duration = Duration::from_hours(7 * 24);

/// The folder recordings are kept in.
#[derive(Clone, Debug)]
pub struct Clips {
	dir:   PathBuf,
	/// The recordings this chat shows, locked so that no chat sweeps them.
	shown: Arc<Mutex<HashMap<PathBuf, File>>>,
}

impl Clips {
	/// The recordings under the chats' `state_dir`, old ones removed.
	pub fn open(state_dir: &Path) -> Self {
		let clips = Self { dir: state_dir.join(DIR), shown: Arc::default() };
		clips.sweep(SystemTime::now(), TOTAL_MAX);
		clips
	}

	/// Keeps base64 `data` of type `kind`, `size` bytes decoded: its file.
	/// `None` when it is too large, isn't base64 or can't be written.
	pub fn keep(&self, data: &str, size: u64, kind: Option<FileType>) -> Option<PathBuf> {
		if size > CLIP_MAX {
			tracing::warn!(size, "the agent's audio is too large to keep");
			return None;
		}
		let bytes = stencil_encoding::base64::decode_forgiving(data.as_bytes()).ok()?;
		let extension = kind.and_then(FileType::extension).unwrap_or("audio");
		let path = self
			.dir
			.join(format!("{:016x}.{extension}", stencil_hash::stable_hash(&bytes)));
		let file = match kept(&path, &bytes) {
			Some(file) => file,
			None => self
				.write(&path, &bytes)
				.inspect_err(|error| {
					tracing::warn!(path = %path.display(), %error, "the agent's audio can't be saved");
				})
				.ok()?,
		};
		self.shown.lock().insert(path.clone(), file);
		Some(path)
	}

	/// Puts `bytes` at `path`, there whole or not at all: the file, locked.
	fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<File> {
		static WRITES: AtomicU64 = AtomicU64::new(0);
		stencil_os::fs::private_dirs()
			.recursive(true)
			.create(&self.dir)?;
		let write = WRITES.fetch_add(1, Ordering::Relaxed);
		let part = path.with_added_extension(format!("{}-{write}.part", std::process::id()));
		stencil_os::fs::private_files()
			.write(true)
			.create_new(true)
			.open(&part)
			.and_then(|mut file| {
				file.write_all(bytes)?;
				hold(&file);
				fs::rename(&part, path)?;
				Ok(file)
			})
			.inspect_err(|_| {
				let _ = fs::remove_file(&part);
			})
	}

	/// Removes the files older than [`TTL`] at `now`, then the oldest until
	/// the rest take `total` bytes at most; never one a chat shows.
	fn sweep(&self, now: SystemTime, total: u64) {
		let Ok(entries) = fs::read_dir(&self.dir) else {
			return;
		};
		let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
			.filter_map(Result::ok)
			.filter_map(|entry| {
				let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
				Some((meta.modified().ok()?, meta.len(), entry.path()))
			})
			.collect();
		files.sort_unstable_by_key(|file| std::cmp::Reverse(file.0));
		let mut kept = 0;
		for (at, size, path) in files {
			let old = now.duration_since(at).is_ok_and(|age| age > TTL);
			if !old && kept + size <= total || is_shown(&path) {
				kept += size;
			} else if let Err(error) = fs::remove_file(&path) {
				tracing::warn!(path = %path.display(), %error, "cannot remove an old recording");
			}
		}
	}
}

/// The recording at `path`, locked and as new, when it is there and holds
/// `bytes`: it stays the file other chats have locked.
fn kept(path: &Path, bytes: &[u8]) -> Option<File> {
	let mut file = File::options().read(true).write(true).open(path).ok()?;
	hold(&file);
	let mut there = Vec::with_capacity(bytes.len());
	file.read_to_end(&mut there).ok()?;
	file.set_modified(SystemTime::now()).ok()?;
	// A sweep may have removed it before the lock.
	(there == bytes && path.exists()).then_some(file)
}

/// Locks `file` against sweeps for as long as it is open.
fn hold(file: &File) {
	if let Err(error) = file.lock_shared() {
		tracing::warn!(%error, "a recording can't be locked; it may go while it is shown");
	}
}

/// Whether a chat shows the recording at `path`.
fn is_shown(path: &Path) -> bool {
	File::open(path).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_broken_recording_is_written_again_and_only_the_users() {
		let state = tempfile::tempdir().unwrap();
		let clips = Clips::open(state.path());
		let path = clips.keep("dGVybg==", 4, None).expect("a file");
		assert!(path.starts_with(state.path()));
		fs::write(&path, b"te").unwrap();
		assert_eq!(clips.keep("dGVybg==", 4, None).as_ref(), Some(&path));
		assert_eq!(fs::read(&path).unwrap(), b"tern");
		assert_eq!(fs::read_dir(&clips.dir).unwrap().count(), 1, "no part is left");
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt as _;
			let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
			assert_eq!((mode(&clips.dir), mode(&path)), (0o700, 0o600));
		}
		assert_eq!(clips.keep("dGVybg==", CLIP_MAX + 1, None), None);
	}

	/// Makes the recording at `path` `hours` old.
	fn age(path: &Path, hours: u64) {
		let file = File::options().write(true).open(path).unwrap();
		file
			.set_modified(SystemTime::now() - Duration::from_hours(hours))
			.unwrap();
	}

	#[test]
	fn a_recording_a_chat_still_shows_is_not_swept() {
		let state = tempfile::tempdir().unwrap();
		let one = Clips::open(state.path());
		let clip = one.keep("dGVybg==", 4, None).expect("a file");
		// Another chat loads the same session, and ends.
		let two = Clips::open(state.path());
		assert_eq!(two.keep("dGVybg==", 4, None).as_ref(), Some(&clip));
		drop(two);
		age(&clip, 8 * 24);
		let three = Clips::open(state.path());
		assert!(clip.exists(), "the first chat shows it");
		three.sweep(SystemTime::now(), 0);
		assert!(clip.exists(), "also over the limit");
		drop(one);
		three.sweep(SystemTime::now(), TOTAL_MAX);
		assert!(!clip.exists(), "nobody shows it any more");
	}

	#[test]
	fn a_sweep_drops_old_recordings_then_the_oldest_over_the_limit() {
		let state = tempfile::tempdir().unwrap();
		let clips = Clips::open(state.path());
		let now = SystemTime::now();
		let keep = |data: &str, hours: u64| {
			// The chat that showed it ended.
			let path = Clips::open(state.path()).keep(data, 4, None);
			let path = path.expect("a file");
			age(&path, hours);
			path
		};
		let expired = keep("b2xkMQ==", 8 * 24);
		let older = keep("b2xkMg==", 3);
		let newer = keep("bmV3MQ==", 1);
		clips.sweep(now, 1024);
		assert_eq!([&expired, &older, &newer].map(|p| p.exists()), [false, true, true]);
		clips.sweep(now, 7);
		assert_eq!([&older, &newer].map(|p| p.exists()), [false, true]);
	}
}
