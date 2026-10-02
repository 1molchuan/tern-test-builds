//! What a front end and the engine say to each other.
//!
//! [`Request`]s in, [`Event`]s out, the same whether the engine runs in-process
//! ([`crate::worker::Worker`]) or in a daemon on another host. Both encode
//! to compact little-endian bytes ([`Request::encode`], [`Event::encode`])
//! for the daemon's wire.
//!
//! Paths below the root ([`RelPath`]) are raw bytes, `/`-separated, empty
//! for the root; paths in operations are absolute on the engine's host.

use std::path::{Path, PathBuf};

use stencil_platform::Trashed;
use stencil_vcs::WorktreeSummary;

use crate::{
	listing::Listing,
	ops::{Op, Outcome, UndoRecord},
	status::{Status, StatusDelta},
};

/// A path below the root: raw bytes, `/`-separated, empty for the root.
pub type RelPath = Vec<u8>;

/// Which entries the engine lists and indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
	/// Dotfiles are indexed (listings always carry them, flagged).
	pub hidden:         bool,
	/// Ignored folders are descended by the filter index.
	pub search_ignored: bool,
}

impl Default for Opts {
	fn default() -> Self {
		Self { hidden: true, search_ignored: false }
	}
}

/// How urgent a listing is (lower first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Prio {
	/// A folder the user opened.
	#[default]
	Visible  = 0,
	/// A folder on the way to a revealed file.
	Reveal   = 1,
	/// A folder under the pointer (hover prefetch).
	Prefetch = 2,
	/// A folder restored from the last session.
	Restore  = 3,
}

impl Prio {
	/// The priority stored as `byte`.
	const fn from_u8(byte: u8) -> Self {
		match byte {
			1 => Self::Reveal,
			2 => Self::Prefetch,
			3 => Self::Restore,
			_ => Self::Visible,
		}
	}
}

/// A file operation, or undoing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
	/// Run an operation.
	Run(Op),
	/// Revert a record (undo; reverting the result redoes).
	Revert(UndoRecord),
}

/// Front end → engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
	/// Finds the project of directory `dir`: its git or jj workspace root,
	/// else `dir` itself (answered by [`Event::Resolved`]).
	Resolve {
		/// The directory (a block's working directory).
		dir: PathBuf,
	},
	/// Shows the tree at `root` (replacing any other root).
	Open {
		/// The root folder.
		root: PathBuf,
		/// Listing and index options.
		opts: Opts,
	},
	/// Lists folder `dir` (again): expand, prefetch, reveal, restore.
	List {
		/// The folder.
		dir:  RelPath,
		/// How urgent.
		prio: Prio,
	},
	/// The front end dropped `dir`'s children: stop watching it and forget
	/// its cached listing.
	Forget {
		/// The folder.
		dir: RelPath,
	},
	/// Filters every path under the root by `query` (empty stops).
	Filter {
		/// Tags the answers ([`Event::Matches`]).
		generation: u32,
		/// The query.
		query:      String,
	},
	/// Changes files.
	Op {
		/// Tags the answer ([`Event::OpDone`]).
		id:     u32,
		/// What to do.
		change: Change,
	},
	/// New listing and index options.
	SetOpts(Opts),
	/// The pane showed (`true`) or hid: hidden, the watcher stops after a
	/// grace period and git status pauses.
	Shown(bool),
	/// Re-reads git status now (window focus, a command finished).
	Refresh,
	/// Watch for changes (`true`, the default) or poll shown folders every
	/// few seconds instead (volumes whose events can't be trusted).
	Watch(bool),
	/// Stops everything for this root.
	Close,
}

/// A filter result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
	/// Its path.
	pub path:  RelPath,
	/// A folder.
	pub dir:   bool,
	/// Its score (higher is better).
	pub score: i32,
}

/// Engine → front end.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
	/// The project of a directory ([`Request::Resolve`]).
	Resolved {
		/// The directory asked about.
		dir:  PathBuf,
		/// Its workspace root, or `dir`.
		root: PathBuf,
	},
	/// A root opened (or failed to).
	Opened {
		/// The root as the engine sees it (a remote `~` resolved).
		root:  PathBuf,
		/// The repository's root, when the root is in one.
		repo:  Option<PathBuf>,
		/// Why the root can't be shown (missing, not a folder, permission).
		error: Option<String>,
	},
	/// A folder's first listing (or a full replacement).
	Listed {
		/// The folder.
		dir:     RelPath,
		/// Its entries.
		listing: Listing,
	},
	/// What changed in a listed folder.
	Delta {
		/// The folder.
		dir:     RelPath,
		/// New or changed entries.
		added:   Listing,
		/// Names gone, with whether each was a folder.
		removed: Vec<(Vec<u8>, bool)>,
	},
	/// Listing a folder failed.
	Failed {
		/// The folder.
		dir:   RelPath,
		/// The OS's message.
		error: String,
	},
	/// A git status run finished: what changed since the last one (the
	/// first after `Opened` is relative to nothing).
	Status {
		/// The changes (often none).
		delta:   StatusDelta,
		/// The branch, upstream distance and counts (the header's git part).
		summary: WorktreeSummary,
		/// How long `git status` took.
		ms:      f32,
	},
	/// Filter results for `generation` (each replaces the previous).
	Matches {
		/// The query's generation.
		generation: u32,
		/// The best matches, best first.
		items:      Vec<Match>,
		/// Matches in total.
		total:      u32,
		/// Paths indexed so far.
		indexed:    u32,
		/// The index is complete (results are final for this query).
		done:       bool,
		/// How long matching took.
		ms:         f32,
	},
	/// An operation finished.
	OpDone {
		/// The request's id.
		id:      u32,
		/// What happened.
		outcome: Outcome,
	},
	/// Whether changes on disk arrive live (false: a watcher failed, so
	/// shown folders are re-listed every few seconds instead).
	Live(bool),
}

/// Bytes that didn't decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

impl std::fmt::Display for Malformed {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("malformed files message")
	}
}

impl std::error::Error for Malformed {}

impl Request {
	/// Appends the encoded request to `out`.
	pub fn encode(&self, out: &mut Vec<u8>) {
		let e = &mut Enc(out);
		match self {
			Self::Resolve { dir } => {
				e.u8(0);
				e.path(dir);
			},
			Self::Open { root, opts } => {
				e.u8(1);
				e.path(root);
				e.opts(*opts);
			},
			Self::List { dir, prio } => {
				e.u8(2);
				e.bytes(dir);
				e.u8(*prio as u8);
			},
			Self::Forget { dir } => {
				e.u8(3);
				e.bytes(dir);
			},
			Self::Filter { generation, query } => {
				e.u8(4);
				e.u32(*generation);
				e.bytes(query.as_bytes());
			},
			Self::Op { id, change } => {
				e.u8(5);
				e.u32(*id);
				match change {
					Change::Run(op) => {
						e.u8(0);
						e.op(op);
					},
					Change::Revert(record) => {
						e.u8(1);
						e.record(record);
					},
				}
			},
			Self::SetOpts(opts) => {
				e.u8(6);
				e.opts(*opts);
			},
			Self::Shown(on) => {
				e.u8(7);
				e.u8(u8::from(*on));
			},
			Self::Refresh => e.u8(8),
			Self::Close => e.u8(9),
			Self::Watch(on) => {
				e.u8(10);
				e.u8(u8::from(*on));
			},
		}
	}

	/// Decodes a whole request.
	///
	/// # Errors
	/// Truncated, trailing or unknown bytes.
	pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
		let d = &mut Dec(bytes);
		let request = match d.u8()? {
			0 => Self::Resolve { dir: d.path()? },
			1 => Self::Open { root: d.path()?, opts: d.opts()? },
			2 => Self::List { dir: d.bytes()?, prio: Prio::from_u8(d.u8()?) },
			3 => Self::Forget { dir: d.bytes()? },
			4 => Self::Filter { generation: d.u32()?, query: d.string()? },
			5 => {
				let id = d.u32()?;
				let change = match d.u8()? {
					0 => Change::Run(d.op()?),
					1 => Change::Revert(d.record()?),
					_ => return Err(Malformed),
				};
				Self::Op { id, change }
			},
			6 => Self::SetOpts(d.opts()?),
			7 => Self::Shown(d.u8()? != 0),
			8 => Self::Refresh,
			9 => Self::Close,
			10 => Self::Watch(d.u8()? != 0),
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(request)
	}
}

impl Event {
	/// Appends the encoded event to `out`.
	pub fn encode(&self, out: &mut Vec<u8>) {
		let e = &mut Enc(out);
		match self {
			Self::Resolved { dir, root } => {
				e.u8(0);
				e.path(dir);
				e.path(root);
			},
			Self::Opened { root, repo, error } => {
				e.u8(1);
				e.path(root);
				e.opt(repo.as_ref(), |e, p| e.path(p));
				e.opt(error.as_ref(), |e, s| e.bytes(s.as_bytes()));
			},
			Self::Listed { dir, listing } => {
				e.u8(2);
				e.bytes(dir);
				e.listing(listing);
			},
			Self::Delta { dir, added, removed } => {
				e.u8(3);
				e.bytes(dir);
				e.listing(added);
				e.u32(removed.len() as u32);
				for (name, is_dir) in removed {
					e.bytes(name);
					e.u8(u8::from(*is_dir));
				}
			},
			Self::Failed { dir, error } => {
				e.u8(4);
				e.bytes(dir);
				e.bytes(error.as_bytes());
			},
			Self::Status { delta, summary, ms } => {
				e.u8(5);
				e.u32(ms.to_bits());
				e.summary(summary);
				for list in [&delta.changed, &delta.aggregates] {
					e.u32(list.len() as u32);
					for (path, status) in list {
						e.bytes(path);
						e.u8(*status as u8);
					}
				}
				e.u32(delta.dirs.len() as u32);
				for (path, on) in &delta.dirs {
					e.bytes(path);
					e.u8(u8::from(*on));
				}
			},
			Self::Matches { generation, items, total, indexed, done, ms } => {
				e.u8(6);
				e.u32(*generation);
				e.u32(items.len() as u32);
				for m in items {
					e.bytes(&m.path);
					e.u8(u8::from(m.dir));
					e.u32(m.score as u32);
				}
				e.u32(*total);
				e.u32(*indexed);
				e.u8(u8::from(*done));
				e.u32(ms.to_bits());
			},
			Self::OpDone { id, outcome } => {
				e.u8(7);
				e.u32(*id);
				e.opt(outcome.record.as_ref(), Enc::record);
				e.paths(&outcome.done);
				e.u32(outcome.errors.len() as u32);
				for (path, error) in &outcome.errors {
					e.path(path);
					e.bytes(error.as_bytes());
				}
				e.paths(&outcome.touched);
			},
			Self::Live(on) => {
				e.u8(8);
				e.u8(u8::from(*on));
			},
		}
	}

	/// Decodes a whole event.
	///
	/// # Errors
	/// Truncated, trailing or unknown bytes.
	pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
		let d = &mut Dec(bytes);
		let event = match d.u8()? {
			0 => Self::Resolved { dir: d.path()?, root: d.path()? },
			1 => {
				Self::Opened { root: d.path()?, repo: d.opt(Dec::path)?, error: d.opt(Dec::string)? }
			},
			2 => Self::Listed { dir: d.bytes()?, listing: d.listing()? },
			3 => {
				let dir = d.bytes()?;
				let added = d.listing()?;
				let n = d.len()?;
				let mut removed = Vec::with_capacity(n);
				for _ in 0..n {
					removed.push((d.bytes()?, d.u8()? != 0));
				}
				Self::Delta { dir, added, removed }
			},
			4 => Self::Failed { dir: d.bytes()?, error: d.string()? },
			5 => {
				let ms = f32::from_bits(d.u32()?);
				let summary = d.summary()?;
				let mut lists = [Vec::new(), Vec::new()];
				for list in &mut lists {
					let n = d.len()?;
					for _ in 0..n {
						list.push((d.bytes()?, Status::from_u8(d.u8()?)));
					}
				}
				let n = d.len()?;
				let mut dirs = Vec::with_capacity(n);
				for _ in 0..n {
					dirs.push((d.bytes()?, d.u8()? != 0));
				}
				let [changed, aggregates] = lists;
				Self::Status { delta: StatusDelta { changed, dirs, aggregates }, summary, ms }
			},
			6 => {
				let generation = d.u32()?;
				let n = d.len()?;
				let mut items = Vec::with_capacity(n);
				for _ in 0..n {
					items.push(Match { path: d.bytes()?, dir: d.u8()? != 0, score: d.u32()? as i32 });
				}
				Self::Matches {
					generation,
					items,
					total: d.u32()?,
					indexed: d.u32()?,
					done: d.u8()? != 0,
					ms: f32::from_bits(d.u32()?),
				}
			},
			7 => {
				let id = d.u32()?;
				let record = d.opt(Dec::record)?;
				let done = d.paths()?;
				let n = d.len()?;
				let mut errors = Vec::with_capacity(n);
				for _ in 0..n {
					errors.push((d.path()?, d.string()?));
				}
				let touched = d.paths()?;
				Self::OpDone { id, outcome: Outcome { record, done, errors, touched } }
			},
			8 => Self::Live(d.u8()? != 0),
			_ => return Err(Malformed),
		};
		d.end()?;
		Ok(event)
	}
}

/// The encoder.
struct Enc<'a>(&'a mut Vec<u8>);

impl Enc<'_> {
	fn u8(&mut self, v: u8) {
		self.0.push(v);
	}

	fn u32(&mut self, v: u32) {
		self.0.extend_from_slice(&v.to_le_bytes());
	}

	fn bytes(&mut self, v: &[u8]) {
		self.u32(v.len() as u32);
		self.0.extend_from_slice(v);
	}

	fn path(&mut self, p: &Path) {
		self.bytes(&path_bytes(p));
	}

	fn paths(&mut self, ps: &[PathBuf]) {
		self.u32(ps.len() as u32);
		for p in ps {
			self.path(p);
		}
	}

	fn opt<T>(&mut self, v: Option<&T>, f: impl FnOnce(&mut Self, &T)) {
		match v {
			Some(v) => {
				self.u8(1);
				f(self, v);
			},
			None => self.u8(0),
		}
	}

	fn opts(&mut self, o: Opts) {
		self.u8(u8::from(o.hidden) | u8::from(o.search_ignored) << 1);
	}

	fn text_opt(&mut self, s: Option<&String>) {
		self.opt(s, |e, s| e.bytes(s.as_bytes()));
	}

	fn summary(&mut self, s: &WorktreeSummary) {
		self.text_opt(s.branch.as_ref());
		self.text_opt(s.commit.as_ref());
		self.text_opt(s.upstream.as_ref());
		for n in [s.ahead, s.behind, s.staged, s.modified, s.untracked, s.conflicted] {
			self.u32(n);
		}
	}

	fn listing(&mut self, l: &Listing) {
		let (names, entries) = l.parts();
		self.bytes(names);
		self.u32(entries.len() as u32);
		for (len, kind, flags) in entries {
			self.u32(len);
			self.u8(kind);
			self.u8(flags);
		}
	}

	fn op(&mut self, op: &Op) {
		match op {
			Op::Rename { from, to } => {
				self.u8(0);
				self.path(from);
				self.path(to);
			},
			Op::Create { path, dir } => {
				self.u8(1);
				self.path(path);
				self.u8(u8::from(*dir));
			},
			Op::Move { items, into } => {
				self.u8(2);
				self.paths(items);
				self.path(into);
			},
			Op::Copy { items, into } => {
				self.u8(3);
				self.paths(items);
				self.path(into);
			},
			Op::Trash { items } => {
				self.u8(4);
				self.paths(items);
			},
			Op::Delete { items } => {
				self.u8(5);
				self.paths(items);
			},
		}
	}

	fn record(&mut self, r: &UndoRecord) {
		match r {
			UndoRecord::Renamed { from, to } => {
				self.u8(0);
				self.path(from);
				self.path(to);
			},
			UndoRecord::Created { paths } => {
				self.u8(1);
				self.paths(paths);
			},
			UndoRecord::Moved { pairs } => {
				self.u8(2);
				self.u32(pairs.len() as u32);
				for (a, b) in pairs {
					self.path(a);
					self.path(b);
				}
			},
			UndoRecord::Copied { created } => {
				self.u8(3);
				self.paths(created);
			},
			UndoRecord::Trashed { items } => {
				self.u8(4);
				self.u32(items.len() as u32);
				for t in items {
					self.path(&t.from);
					self.path(&t.to);
				}
			},
			UndoRecord::Restored { paths } => {
				self.u8(5);
				self.paths(paths);
			},
		}
	}
}

/// The decoder.
struct Dec<'a>(&'a [u8]);

impl Dec<'_> {
	const fn take(&mut self, n: usize) -> Result<&[u8], Malformed> {
		if self.0.len() < n {
			return Err(Malformed);
		}
		let (head, rest) = self.0.split_at(n);
		self.0 = rest;
		Ok(head)
	}

	fn u8(&mut self) -> Result<u8, Malformed> {
		Ok(self.take(1)?[0])
	}

	fn u32(&mut self) -> Result<u32, Malformed> {
		let b = self.take(4)?;
		Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
	}

	/// A count, bounded by the bytes left (each item takes at least one).
	fn len(&mut self) -> Result<usize, Malformed> {
		let n = self.u32()? as usize;
		if n > self.0.len() {
			return Err(Malformed);
		}
		Ok(n)
	}

	fn bytes(&mut self) -> Result<Vec<u8>, Malformed> {
		let n = self.u32()? as usize;
		Ok(self.take(n)?.to_vec())
	}

	fn string(&mut self) -> Result<String, Malformed> {
		String::from_utf8(self.bytes()?).map_err(|_| Malformed)
	}

	fn path(&mut self) -> Result<PathBuf, Malformed> {
		Ok(bytes_path(self.bytes()?))
	}

	fn paths(&mut self) -> Result<Vec<PathBuf>, Malformed> {
		let n = self.len()?;
		(0..n).map(|_| self.path()).collect()
	}

	fn opt<T>(
		&mut self,
		f: impl FnOnce(&mut Self) -> Result<T, Malformed>,
	) -> Result<Option<T>, Malformed> {
		match self.u8()? {
			0 => Ok(None),
			1 => f(self).map(Some),
			_ => Err(Malformed),
		}
	}

	fn opts(&mut self) -> Result<Opts, Malformed> {
		let bits = self.u8()?;
		Ok(Opts { hidden: bits & 1 != 0, search_ignored: bits & 2 != 0 })
	}

	fn summary(&mut self) -> Result<WorktreeSummary, Malformed> {
		Ok(WorktreeSummary {
			branch:     self.opt(Dec::string)?,
			commit:     self.opt(Dec::string)?,
			upstream:   self.opt(Dec::string)?,
			ahead:      self.u32()?,
			behind:     self.u32()?,
			staged:     self.u32()?,
			modified:   self.u32()?,
			untracked:  self.u32()?,
			conflicted: self.u32()?,
		})
	}

	fn listing(&mut self) -> Result<Listing, Malformed> {
		let names = self.bytes()?;
		let n = self.len()?;
		let mut entries = Vec::with_capacity(n);
		for _ in 0..n {
			entries.push((self.u32()?, self.u8()?, self.u8()?));
		}
		Listing::from_parts(names, entries).ok_or(Malformed)
	}

	fn op(&mut self) -> Result<Op, Malformed> {
		Ok(match self.u8()? {
			0 => Op::Rename { from: self.path()?, to: self.path()? },
			1 => Op::Create { path: self.path()?, dir: self.u8()? != 0 },
			2 => Op::Move { items: self.paths()?, into: self.path()? },
			3 => Op::Copy { items: self.paths()?, into: self.path()? },
			4 => Op::Trash { items: self.paths()? },
			5 => Op::Delete { items: self.paths()? },
			_ => return Err(Malformed),
		})
	}

	fn record(&mut self) -> Result<UndoRecord, Malformed> {
		Ok(match self.u8()? {
			0 => UndoRecord::Renamed { from: self.path()?, to: self.path()? },
			1 => UndoRecord::Created { paths: self.paths()? },
			2 => {
				let n = self.len()?;
				let mut pairs = Vec::with_capacity(n);
				for _ in 0..n {
					pairs.push((self.path()?, self.path()?));
				}
				UndoRecord::Moved { pairs }
			},
			3 => UndoRecord::Copied { created: self.paths()? },
			4 => {
				let n = self.len()?;
				let mut items = Vec::with_capacity(n);
				for _ in 0..n {
					items.push(Trashed { from: self.path()?, to: self.path()? });
				}
				UndoRecord::Trashed { items }
			},
			5 => UndoRecord::Restored { paths: self.paths()? },
			_ => return Err(Malformed),
		})
	}

	const fn end(&self) -> Result<(), Malformed> {
		if self.0.is_empty() {
			Ok(())
		} else {
			Err(Malformed)
		}
	}
}

/// A path's raw bytes (lossless on unix).
pub fn path_bytes(p: &std::path::Path) -> std::borrow::Cow<'_, [u8]> {
	#[cfg(unix)]
	{
		use std::os::unix::ffi::OsStrExt as _;
		std::borrow::Cow::Borrowed(p.as_os_str().as_bytes())
	}
	#[cfg(not(unix))]
	{
		match p.to_string_lossy() {
			std::borrow::Cow::Borrowed(s) => std::borrow::Cow::Borrowed(s.as_bytes()),
			std::borrow::Cow::Owned(s) => std::borrow::Cow::Owned(s.into_bytes()),
		}
	}
}

/// The path of raw bytes (the inverse of [`path_bytes`]).
pub fn bytes_path(bytes: Vec<u8>) -> PathBuf {
	#[cfg(unix)]
	{
		use std::os::unix::ffi::OsStringExt as _;
		PathBuf::from(std::ffi::OsString::from_vec(bytes))
	}
	#[cfg(not(unix))]
	{
		PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
	}
}

/// `root` joined with `/`-separated relative path `rel`.
///
/// On Windows the separators become `\`: a verbatim root (`\\?\C:\…`, what
/// `fs::canonicalize` returns) disables `/` normalization, so `\\?\C:\a/b`
/// fails with `ERROR_INVALID_NAME`.
pub fn join(root: &std::path::Path, rel: &[u8]) -> PathBuf {
	if rel.is_empty() {
		return root.to_path_buf();
	}
	#[cfg(unix)]
	{
		let mut path = path_bytes(root).into_owned();
		if path.last() != Some(&b'/') {
			path.push(b'/');
		}
		path.extend_from_slice(rel);
		bytes_path(path)
	}
	#[cfg(not(unix))]
	{
		root.join(String::from_utf8_lossy(rel).replace('/', "\\"))
	}
}

/// `path` relative to `root` as raw bytes, when it is under it.
pub fn rel_of(root: &std::path::Path, path: &std::path::Path) -> Option<RelPath> {
	let rel = path.strip_prefix(root).ok()?;
	let mut out = Vec::new();
	for part in rel.components() {
		if !out.is_empty() {
			out.push(b'/');
		}
		out.extend_from_slice(&path_bytes(std::path::Path::new(part.as_os_str())));
	}
	Some(out)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::listing::{Flags, Kind};

	#[test]
	fn every_message_round_trips() {
		let mut listing = Listing::default();
		listing.push(b"src", Kind::Dir, Flags(0));
		listing.push(b"a\xff.rs", Kind::File, Flags(Flags::EXEC));
		listing.sort();
		let requests = [
			Request::Resolve { dir: "/w".into() },
			Request::Open { root: "/w/p".into(), opts: Opts { hidden: false, search_ignored: true } },
			Request::List { dir: b"src/x".to_vec(), prio: Prio::Prefetch },
			Request::Forget { dir: b"src".to_vec() },
			Request::Filter { generation: 7, query: "carg".into() },
			Request::Op {
				id:     3,
				change: Change::Run(Op::Move {
					items: vec!["/a".into(), "/b".into()],
					into:  "/c".into(),
				}),
			},
			Request::Op {
				id:     4,
				change: Change::Revert(UndoRecord::Trashed {
					items: vec![Trashed { from: "/a".into(), to: "/t/a".into() }],
				}),
			},
			Request::SetOpts(Opts::default()),
			Request::Shown(true),
			Request::Refresh,
			Request::Close,
			Request::Watch(false),
		];
		for r in requests {
			let mut out = Vec::new();
			r.encode(&mut out);
			assert_eq!(Request::decode(&out), Ok(r));
			out.push(0);
			assert_eq!(Request::decode(&out), Err(Malformed));
		}
		let events = [
			Event::Resolved { dir: "/w/p/src".into(), root: "/w/p".into() },
			Event::Opened { root: "/w".into(), repo: Some("/w".into()), error: None },
			Event::Listed { dir: Vec::new(), listing: listing.clone() },
			Event::Delta {
				dir:     b"src".to_vec(),
				added:   listing,
				removed: vec![(b"old".to_vec(), true)],
			},
			Event::Failed { dir: b"x".to_vec(), error: "No permission".into() },
			Event::Status {
				delta:   StatusDelta {
					changed:    vec![(b"a.rs".to_vec(), Status::Modified)],
					dirs:       vec![(b"new".to_vec(), true)],
					aggregates: vec![(Vec::new(), Status::Modified)],
				},
				summary: WorktreeSummary {
					branch: Some("main".into()),
					ahead: 2,
					modified: 1,
					..WorktreeSummary::default()
				},
				ms:      12.5,
			},
			Event::Matches {
				generation: 2,
				items:      vec![Match { path: b"Cargo.toml".to_vec(), dir: false, score: -3 }],
				total:      40,
				indexed:    1000,
				done:       false,
				ms:         3.25,
			},
			Event::OpDone {
				id:      1,
				outcome: Outcome {
					record:  Some(UndoRecord::Moved { pairs: vec![("/a".into(), "/b/a".into())] }),
					done:    vec!["/b/a".into()],
					errors:  vec![("/c".into(), "\"c\" already exists".into())],
					touched: vec!["/".into(), "/b".into()],
				},
			},
			Event::Live(false),
		];
		for ev in events {
			let mut out = Vec::new();
			ev.encode(&mut out);
			assert_eq!(Event::decode(&out), Ok(ev));
			assert_eq!(Event::decode(&out[..out.len() - 1]), Err(Malformed));
		}
	}
}
