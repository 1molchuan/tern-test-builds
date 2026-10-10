//! The state file's format ([module docs](super)): a log each save is
//! appended to, so a save writes what changed since the one before rather
//! than every scrollback again.
//!
//! The file starts with the magic `TDS9`. A save appends the chunks it uses
//! that the file lacks, then its record (a `tern.daemon.Saved`) and the
//! record's trailer: its length (`u32`) and xxh3 checksum (`u64`), both
//! little-endian, and the magic again. The last record whose trailer checks
//! out is the state, so a save a crash cut short leaves the one before it.
//!
//! A chunk is bytes a record names by place: a piece of a pane's screen
//! ([`pieces`]), its scrollback but the cold pages, and each cold page
//! ([`stencil_term::split_history`]). The file keeps each once however many
//! saves use it, so a pane printing adds the pages it filled and the pieces
//! of its screen it changed (an agent's transcript growing at its end adds
//! its last pieces, not the transcript again), and one printing nothing adds
//! nothing. Once the bytes no save uses pass those the last one uses by
//! [`SLACK`], the next save writes the file anew (a temporary file renamed
//! over it), as a daemon's first save does.

use std::{
	fs::{File, OpenOptions},
	io::{self, Write as _},
	path::Path,
};

use bytes::Bytes;
use prost::Message as _;
use rustc_hash::FxHashMap;
use xxhash_rust::xxh3::{xxh3_64, xxh3_128};

use crate::{
	daemon::wire::{DecodeError, State},
	pb::daemon as pb,
};

/// The file's first bytes, and every trailer's last.
const MAGIC: &[u8; 4] = b"TDS9";
/// A trailer's bytes: the record's length and checksum, then [`MAGIC`].
const TRAILER: usize = 4 + 8 + MAGIC.len();
/// Bytes no save uses that the file may hold past those the last save
/// uses before the next save writes it anew.
const SLACK: u64 = 4 << 20;
/// Least bytes in a piece of a screen ([`pieces`]) but its last.
const PIECE_MIN: usize = 2 << 10;
/// Most bytes in a piece of a screen.
const PIECE_MAX: usize = 64 << 10;
/// The bits of the rolling hash that cut a piece where all of them are zero:
/// 12, so a piece runs about 4 KiB past [`PIECE_MIN`].
const PIECE_CUT: u64 = !(u64::MAX >> 12);
/// The rolling hash's value for each byte: splitmix64's sequence, fixed, so
/// every build cuts the same bytes in the same places.
const GEAR: [u64; 256] = gear();

/// The state file at a path, as the daemon's writer saves to it.
pub(super) struct Log<'a> {
	/// The file.
	path: &'a Path,
	/// The file as this log last wrote it (`None` before it has, and after
	/// a save failed).
	open: Option<Open>,
}

impl<'a> Log<'a> {
	/// A log saving to the file at `path`, which its first save writes anew.
	pub(super) const fn new(path: &'a Path) -> Self {
		Self { path, open: None }
	}

	/// Saves `state` ([module docs](self)); the bytes written, none when it
	/// is the state saved last.
	///
	/// # Errors
	/// When the file cannot be written; the next save writes it anew.
	pub(super) fn save(&mut self, state: &State) -> io::Result<usize> {
		let (open, written) = match self.open.take().filter(|open| !open.stale()) {
			Some(mut open) => {
				let written = open.append(state)?;
				(open, written)
			},
			None => Open::create(self.path, state)?,
		};
		self.open = Some(open);
		Ok(written)
	}
}

/// The state file open for appending, with what its last record uses.
struct Open {
	/// The file.
	file:   File,
	/// Its length.
	len:    u64,
	/// The chunks its last record uses, by their bytes' hash.
	chunks: FxHashMap<u128, pb::Chunk>,
	/// Their bytes.
	live:   u64,
	/// The last record's checksum.
	sum:    u64,
}

impl Open {
	/// Writes the file at `path` anew with `state` and opens it; the bytes
	/// written.
	fn create(path: &Path, state: &State) -> io::Result<(Self, usize)> {
		let mut out = MAGIC.to_vec();
		let laid = lay_out(state, 0, &FxHashMap::default(), &mut out);
		super::write(path, &out)?;
		let file = OpenOptions::new().append(true).open(path)?;
		let open =
			Self { file, len: out.len() as u64, chunks: laid.chunks, live: laid.live, sum: laid.sum };
		Ok((open, out.len()))
	}

	/// Whether the bytes no save uses passed those the last one uses by
	/// [`SLACK`].
	const fn stale(&self) -> bool {
		self.len.saturating_sub(self.live) > self.live.saturating_add(SLACK)
	}

	/// Appends `state`'s new chunks and record; the bytes written, none
	/// when it is the state saved last.
	fn append(&mut self, state: &State) -> io::Result<usize> {
		let mut out = Vec::new();
		let laid = lay_out(state, self.len, &self.chunks, &mut out);
		if laid.fresh == 0 && laid.sum == self.sum {
			return Ok(0);
		}
		self.file.write_all(&out)?;
		self.file.sync_data()?;
		self.len += out.len() as u64;
		self.chunks = laid.chunks;
		self.live = laid.live;
		self.sum = laid.sum;
		Ok(out.len())
	}
}

/// What [`lay_out`] laid out.
struct Laid {
	/// The chunks the record uses, by their bytes' hash.
	chunks: FxHashMap<u128, pb::Chunk>,
	/// Their bytes.
	live:   u64,
	/// Bytes of chunks new to the file.
	fresh:  usize,
	/// The record's checksum.
	sum:    u64,
}

/// Appends `state`'s chunks that `known` (those in the file already) lacks
/// to `out`, which goes at `base` in the file, then its record and trailer.
fn lay_out(
	state: &State,
	base: u64,
	known: &FxHashMap<u128, pb::Chunk>,
	out: &mut Vec<u8>,
) -> Laid {
	let start = out.len();
	let mut chunks = FxHashMap::default();
	let mut put = |bytes: &[u8]| {
		let key = xxh3_128(bytes);
		*chunks.entry(key).or_insert_with(|| {
			known.get(&key).copied().unwrap_or_else(|| {
				let chunk = pb::Chunk { at: base + out.len() as u64, len: bytes.len() as u64 };
				out.extend_from_slice(bytes);
				chunk
			})
		})
	};
	let panes = state
		.panes
		.iter()
		.map(|pane| {
			let screen = pieces(&pane.screen).map(&mut put).collect();
			let parts = stencil_term::split_history(&pane.history);
			let history = pb::SavedHistory {
				rest:  Bytes::from(parts.rest),
				pages: parts.pages.into_iter().map(&mut put).collect(),
			};
			pb::SavedPane { screen, history: Some(put(&history.encode_to_vec())) }
		})
		.collect();
	let fresh = out.len() - start;
	let mut stored = pb::State::from(state);
	for pane in &mut stored.panes {
		pane.screen = Bytes::new();
		pane.history = Bytes::new();
	}
	let record = pb::Saved { state: Some(stored), panes }.encode_to_vec();
	let sum = xxh3_64(&record);
	out.extend_from_slice(&record);
	out.extend_from_slice(&(record.len() as u32).to_le_bytes());
	out.extend_from_slice(&sum.to_le_bytes());
	out.extend_from_slice(MAGIC);
	let live = chunks.values().map(|chunk| chunk.len).sum();
	Laid { chunks, live, fresh, sum }
}

/// `bytes` cut where their content says: after each point past [`PIECE_MIN`]
/// where a hash of the 64 bytes before it has the [`PIECE_CUT`] bits clear,
/// else at [`PIECE_MAX`]. An edit or a shift (a number growing a digit)
/// changes only the pieces around it; the rest keep their bytes, and so the
/// chunks a save before wrote.
fn pieces(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
	let mut rest = bytes;
	std::iter::from_fn(move || {
		if rest.is_empty() {
			return None;
		}
		let (piece, after) = rest.split_at(piece_end(rest));
		rest = after;
		Some(piece)
	})
}

/// Where the first of `bytes`' [`pieces`] ends.
fn piece_end(bytes: &[u8]) -> usize {
	let most = bytes.len().min(PIECE_MAX);
	if most <= PIECE_MIN {
		return most;
	}
	// The hash holds the last 64 bytes: start it that far before the first
	// point it may cut at.
	let mut hash = 0_u64;
	for (i, &byte) in bytes.iter().enumerate().take(most).skip(PIECE_MIN - 64) {
		hash = (hash << 1).wrapping_add(GEAR[usize::from(byte)]);
		if i >= PIECE_MIN && hash & PIECE_CUT == 0 {
			return i + 1;
		}
	}
	most
}

/// [`GEAR`]: the first 256 outputs of splitmix64 from zero.
const fn gear() -> [u64; 256] {
	let mut table = [0; 256];
	let mut x = 0_u64;
	let mut i = 0;
	while i < table.len() {
		x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = x;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		table[i] = z ^ (z >> 31);
		i += 1;
	}
	table
}

/// The state in the file `bytes`: its last whole save, or the whole file a
/// build before the log wrote ([`State::decode`]).
///
/// # Errors
/// [`DecodeError::Malformed`] when the bytes hold no state.
pub(super) fn decode(bytes: &Bytes) -> Result<State, DecodeError> {
	if !bytes.starts_with(MAGIC) {
		return State::decode(bytes);
	}
	let (at, record) = last_record(bytes).ok_or(DecodeError::Malformed)?;
	let saved = pb::Saved::decode(record).map_err(|_| DecodeError::Malformed)?;
	let mut state = State::try_from(saved.state.ok_or(DecodeError::Malformed)?)?;
	if saved.panes.len() != state.panes.len() {
		return Err(DecodeError::Malformed);
	}
	let chunk = |chunk: Option<pb::Chunk>| chunk.and_then(|c| slice(bytes, at, c));
	for (pane, saved) in state.panes.iter_mut().zip(saved.panes) {
		let screen = saved
			.screen
			.into_iter()
			.map(|piece| slice(bytes, at, piece))
			.collect::<Option<Vec<_>>>()
			.ok_or(DecodeError::Malformed)?;
		pane.screen = match &screen[..] {
			[whole] => whole.clone(),
			parts => Bytes::from(parts.concat()),
		};
		let history = chunk(saved.history).ok_or(DecodeError::Malformed)?;
		let history = pb::SavedHistory::decode(history).map_err(|_| DecodeError::Malformed)?;
		let pages = history
			.pages
			.into_iter()
			.map(|page| slice(bytes, at, page))
			.collect::<Option<Vec<_>>>()
			.ok_or(DecodeError::Malformed)?;
		pane.history =
			Bytes::from(stencil_term::join_history(&history.rest, pages.iter().map(|page| &page[..])));
	}
	Ok(state)
}

/// The bytes of `chunk` in `bytes`, if it lies between the magic and `end`
/// (where the record naming it starts).
fn slice(bytes: &Bytes, end: usize, chunk: pb::Chunk) -> Option<Bytes> {
	let at = usize::try_from(chunk.at).ok()?;
	let to = at.checked_add(usize::try_from(chunk.len).ok()?)?;
	(at >= MAGIC.len() && to <= end).then(|| bytes.slice(at..to))
}

/// The last record in `bytes` whose trailer checks out, with where it
/// starts.
fn last_record(bytes: &[u8]) -> Option<(usize, &[u8])> {
	let mut end = bytes.len();
	loop {
		if let Some(found) = record_ending(bytes, end) {
			return Some(found);
		}
		// A save cut short: the trailer before it.
		let before = &bytes[..end.checked_sub(1)?];
		end = before.windows(MAGIC.len()).rposition(|w| w == MAGIC)? + MAGIC.len();
	}
}

/// The record whose trailer ends at `end` in `bytes`, with where it starts,
/// if the trailer checks out.
fn record_ending(bytes: &[u8], end: usize) -> Option<(usize, &[u8])> {
	let trailer = bytes.get(end.checked_sub(TRAILER)?..end)?;
	let (len, trailer) = trailer.split_first_chunk::<4>()?;
	let (sum, magic) = trailer.split_first_chunk::<8>()?;
	let start = (end - TRAILER).checked_sub(u32::from_le_bytes(*len) as usize)?;
	let record = &bytes[start..end - TRAILER];
	let whole =
		magic == MAGIC && start >= MAGIC.len() && xxh3_64(record) == u64::from_le_bytes(*sum);
	whole.then_some((start, record))
}

#[cfg(test)]
mod tests {
	use std::ops::Range;

	use stencil_term::{Config, Screen, Theme};

	use super::*;
	use crate::daemon::{
		state::{
			read_state,
			tests::{pane, saved},
		},
		wire::PaneState,
	};

	/// A state of `panes` under one structure.
	fn state(panes: Vec<PaneState>) -> State {
		State {
			next_block: 1,
			layouts: [(String::new(), String::from("{}"))].into(),
			theme: Theme::default(),
			surfaces: None,
			panes,
		}
	}

	/// `state` as the file gives it back: each scrollback taken apart and
	/// put together again.
	fn as_read(mut state: State) -> State {
		for pane in &mut state.panes {
			let parts = stencil_term::split_history(&pane.history);
			pane.history = Bytes::from(stencil_term::join_history(&parts.rest, parts.pages));
		}
		state
	}

	/// Feeds `screen` the numbered lines `lines`.
	fn feed(screen: &mut Screen, lines: Range<usize>) {
		for n in lines {
			// Varied text, so the pages do not deflate to nothing.
			let noise = n.wrapping_mul(2_654_435_761) % 1_000_003;
			screen.feed(format!("line {n} {noise:x}\r\n").as_bytes());
		}
	}

	/// `len` bytes of xorshift noise from `x`, which nothing compresses or
	/// shares.
	fn noise(x: &mut u64, len: usize) -> Vec<u8> {
		(0..len)
			.map(|_| {
				*x ^= *x << 13;
				*x ^= *x >> 7;
				*x ^= *x << 17;
				*x as u8
			})
			.collect()
	}

	/// The length of the file at `path`.
	fn len(path: &Path) -> u64 {
		std::fs::metadata(path).expect("stat").len()
	}

	#[test]
	fn a_save_writes_only_what_changed_since_the_one_before() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("daemon.state");
		let mut log = Log::new(&path);
		let mut busy =
			Screen::with_config(80, 5, Config { scrollback_lines: 20_000, ..Config::default() });
		feed(&mut busy, 0..5000);
		let mut state = state(vec![saved(1, &busy), pane(2, 3000)]);
		let whole = log.save(&state).expect("saves");
		assert_eq!(len(&path), whole as u64, "the first save writes the file anew");
		assert_eq!(read_state(&path).expect("reads"), as_read(state.clone()));
		assert_eq!(log.save(&state).expect("saves"), 0, "nothing changed, nothing written");
		// One pane printed: the pages it filled and its screen go, not the
		// scrollbacks again.
		feed(&mut busy, 5000..5300);
		state.panes[0] = saved(1, &busy);
		let appended = log.save(&state).expect("saves");
		let history = state.panes[0].history.len();
		assert!(appended > 0 && appended < history / 4, "{appended} of {history} bytes");
		assert_eq!(len(&path), (whole + appended) as u64, "appended");
		assert_eq!(read_state(&path).expect("reads"), as_read(state.clone()));
		// A new structure alone appends a record.
		state.layouts.insert(String::from("2"), String::from("{}"));
		assert!(log.save(&state).expect("saves") < 4096);
		assert_eq!(read_state(&path).expect("reads"), as_read(state));
	}

	#[test]
	fn a_save_cut_short_leaves_the_one_before() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("daemon.state");
		let mut log = Log::new(&path);
		let mut busy = Screen::with_config(80, 5, Config::default());
		feed(&mut busy, 0..1000);
		let before = state(vec![saved(1, &busy)]);
		log.save(&before).expect("saves");
		let saved_len = len(&path);
		feed(&mut busy, 1000..1500);
		let after = state(vec![saved(1, &busy)]);
		let appended = log.save(&after).expect("saves") as u64;
		// A crash cut the save short: one byte before its end, or one after
		// it began.
		for cut in [saved_len + appended - 1, saved_len + 1] {
			let file = OpenOptions::new().write(true).open(&path).expect("opens");
			file.set_len(cut).expect("truncates");
			assert_eq!(read_state(&path).expect("reads"), as_read(before.clone()), "cut at {cut}");
		}
		// The next daemon writes it anew.
		let mut next = Log::new(&path);
		assert_eq!(next.save(&after).expect("saves") as u64, len(&path));
		assert_eq!(read_state(&path).expect("reads"), as_read(after));
		std::fs::write(&path, MAGIC).expect("writes");
		assert_eq!(
			read_state(&path).map_err(|e| e.kind()),
			Err(io::ErrorKind::InvalidData),
			"no save is no state"
		);
	}

	#[test]
	fn chunks_no_save_uses_leave_when_they_pile_up() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("daemon.state");
		let mut log = Log::new(&path);
		// A screen of noise each save, none of it written before.
		let screen = 1 << 19;
		let mut state = state(vec![pane(1, 300)]);
		let mut x = 0x9e37_79b9_7f4a_7c15_u64;
		let mut most = 0;
		for _ in 0..24 {
			state.panes[0].screen = noise(&mut x, screen).into();
			log.save(&state).expect("saves");
			most = most.max(len(&path));
		}
		// 12 MiB went through; the file held little past `SLACK`.
		assert!(most < SLACK + 4 * screen as u64, "{most} bytes");
		assert_eq!(read_state(&path).expect("reads"), as_read(state));
	}

	#[test]
	fn a_screen_changed_in_one_place_appends_only_the_pieces_around_it() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("daemon.state");
		let mut log = Log::new(&path);
		let mut screen = noise(&mut 0x2545_f491_4f6c_dd1d, 1 << 20);
		let mut state = state(vec![pane(1, 10)]);
		state.panes[0].screen = Bytes::from(screen.clone());
		log.save(&state).expect("saves");
		// A byte changed and a digit more in the middle: everything after it
		// shifts.
		screen[1 << 18] ^= 1;
		screen.insert(1 << 19, b'7');
		state.panes[0].screen = Bytes::from(screen.clone());
		let appended = log.save(&state).expect("saves");
		assert!(appended < 4 * PIECE_MAX, "{appended} of {} bytes", screen.len());
		assert_eq!(read_state(&path).expect("reads"), as_read(state));
	}
}
