//! The direct address each host reached by endpoint id last answered at,
//! kept beside `known_hosts` ([`beside`]) so the next dial to it, in this
//! process or a later one, tries that address first: on the same network
//! a reconnect after the app or the phone restarted reaches the host
//! directly, without waiting for the relay.
//!
//! The file holds addresses only (the keys stay pinned in `known_hosts`,
//! and a direct dial checks the endpoint id's key as the relay's does): a
//! line per host, its endpoint id and the address, the most recent first,
//! at most [`MOST`]. A line this build cannot read is dropped. Each change
//! replaces the whole file (a temporary file renamed over it), so a reader
//! never sees half of one; two processes writing at once keep the later
//! one's.
//!
//! Each file is read once per process, on first use, and kept in memory.

use std::{
	collections::HashMap,
	fmt::Write as _,
	fs, io,
	net::SocketAddr,
	path::{Path, PathBuf},
	sync::atomic::{AtomicU64, Ordering},
};

use parking_lot::Mutex;
use stencil_net::NodeId;

/// The file's name, in `known_hosts`'s directory.
const FILE: &str = "direct_addresses";
/// The most hosts a file remembers: past it, the one that answered
/// directly longest ago goes.
const MOST: usize = 64;

/// A file's entries: each host and the direct address it last answered
/// at, the most recent first.
type Entries = Vec<(NodeId, SocketAddr)>;

/// Each file read so far.
static FILES: Mutex<Option<HashMap<PathBuf, Entries>>> = Mutex::new(None);

/// The file that goes with the `known_hosts` at `known_hosts`.
pub(super) fn beside(known_hosts: &Path) -> PathBuf {
	known_hosts.with_file_name(FILE)
}

/// The direct address host `id` last answered at, as `file` remembers it.
pub(super) fn remembered(file: &Path, id: NodeId) -> Option<SocketAddr> {
	with(file, |entries| {
		let found = entries
			.iter()
			.find(|(at, _)| *at == id)
			.map(|&(_, addr)| addr);
		(found, false)
	})
}

/// Remembers in `file` that host `id` answered directly at `addr`.
/// Blocks (it writes the file when that changed what it says).
pub(super) fn remember(file: &Path, id: NodeId, addr: SocketAddr) {
	with(file, |entries| {
		if entries.first() == Some(&(id, addr)) {
			return ((), false);
		}
		entries.retain(|(at, _)| *at != id);
		entries.insert(0, (id, addr));
		entries.truncate(MOST);
		((), true)
	});
}

/// Forgets in `file` the direct address of host `id` (a dial to it failed,
/// or lost to the relay). Blocks (it writes the file when it held one).
pub(super) fn forget(file: &Path, id: NodeId) {
	with(file, |entries| {
		let before = entries.len();
		entries.retain(|(at, _)| *at != id);
		((), entries.len() != before)
	});
}

/// Moves in `file` the direct address of host `old` to `new` (the host's
/// new key, which the old one vouched for), in its place; one `new` had
/// already goes. Blocks (it writes the file when it held `old`'s).
pub(super) fn rekey(file: &Path, old: NodeId, new: NodeId) {
	with(file, |entries| {
		let Some(at) = entries.iter().position(|(id, _)| *id == old) else {
			return ((), false);
		};
		entries[at].0 = new;
		let mut kept = false;
		entries.retain(|(id, _)| *id != new || !std::mem::replace(&mut kept, true));
		((), true)
	});
}

/// Runs `change` on `file`'s entries (read on first use), writing them back
/// when it says they changed. The lock is held throughout, so writes to a
/// file land in the order they were made.
fn with<T>(file: &Path, change: impl FnOnce(&mut Entries) -> (T, bool)) -> T {
	let mut files = FILES.lock();
	let entries = files
		.get_or_insert_with(HashMap::new)
		.entry(file.to_path_buf())
		.or_insert_with(|| read(file));
	let (out, changed) = change(entries);
	if changed && let Err(error) = write(file, entries) {
		tracing::debug!(path = %file.display(), error = %error, "cannot save the direct addresses");
	}
	out
}

/// What `file` says: nothing when it is missing or unreadable.
fn read(file: &Path) -> Entries {
	let Ok(text) = fs::read_to_string(file) else {
		return Vec::new();
	};
	let mut entries = Entries::new();
	for line in text.lines() {
		let mut fields = line.split_whitespace();
		let (Some(id), Some(addr)) = (fields.next(), fields.next()) else {
			continue;
		};
		let (Ok(id), Ok(addr)) = (id.parse::<NodeId>(), addr.parse::<SocketAddr>()) else {
			continue;
		};
		if !entries.iter().any(|(at, _)| *at == id) {
			entries.push((id, addr));
		}
	}
	entries.truncate(MOST);
	entries
}

/// Replaces `file` with `entries`: a temporary file beside it, renamed over
/// it.
fn write(file: &Path, entries: &[(NodeId, SocketAddr)]) -> io::Result<()> {
	/// Tells apart the temporary files of one process's writes.
	static NEXT: AtomicU64 = AtomicU64::new(0);
	let mut text = String::new();
	for (id, addr) in entries {
		let _ = writeln!(text, "{id} {addr}");
	}
	if let Some(dir) = file.parent() {
		fs::create_dir_all(dir)?;
	}
	let n = NEXT.fetch_add(1, Ordering::Relaxed);
	let tmp = file.with_file_name(format!(".{FILE}.{}.{n}", std::process::id()));
	fs::write(&tmp, text)
		.and_then(|()| fs::rename(&tmp, file))
		.inspect_err(|_| {
			let _ = fs::remove_file(&tmp);
		})
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Host `n`'s endpoint id.
	fn host(n: usize) -> NodeId {
		NodeId::from_seed(&[u8::try_from(n % 256).expect("small"); 32])
	}

	/// An address on the LAN.
	fn addr(port: u16) -> SocketAddr {
		SocketAddr::from(([192, 168, 1, 2], port))
	}

	/// What one process remembers, a later one (reading the file afresh)
	/// finds; a forgotten host is gone for it too, and the file never
	/// holds more than [`MOST`] hosts, the oldest dropped first.
	#[test]
	fn addresses_outlive_the_process_and_stay_bounded() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = beside(&dir.path().join("known_hosts"));
		let ids: Vec<NodeId> = (0..=MOST).map(host).collect();
		remember(&file, ids[1], addr(1));
		remember(&file, ids[2], addr(2));
		remember(&file, ids[1], addr(3));
		forget(&file, ids[2]);
		let later = read(&file);
		assert_eq!(later, vec![(ids[1], addr(3))]);
		for (n, &id) in ids.iter().enumerate() {
			remember(&file, id, addr(u16::try_from(n).expect("small")));
		}
		let later = read(&file);
		assert_eq!(later.len(), MOST);
		assert!(!later.iter().any(|(at, _)| *at == ids[0]), "the oldest went");
		assert_eq!(remembered(&file, ids[1]), Some(addr(1)));
	}

	/// A host that moved to its new key keeps its direct address under the
	/// new id, in its place, and an address the new id had goes.
	#[test]
	fn a_rekeyed_host_keeps_its_address_under_the_new_id() {
		let dir = tempfile::tempdir().expect("tmp");
		let file = beside(&dir.path().join("known_hosts"));
		let (old, new) = (NodeId::legacy_from_seed(&[1; 32]), NodeId::from_seed(&[1; 32]));
		remember(&file, new, addr(1));
		remember(&file, old, addr(2));
		remember(&file, host(3), addr(3));
		rekey(&file, old, new);
		assert_eq!(read(&file), vec![(host(3), addr(3)), (new, addr(2))]);
	}
}
