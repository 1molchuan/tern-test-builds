//! Streaming one file's diff into a [`DiffStream`].
//!
//! Both sides are read in chunks (worktree files directly, index and commit
//! blobs through `git cat-file`); [`diff`] reports the complete lines seen so
//! far, so the UI can show a provisional file view (and highlight it) long
//! before a large file finishes loading, and the aligned [`DiffDoc`] follows
//! once both sides are in.
//!
//! Only lines both sides agree on from the top are stable before the end:
//! any later input can change the alignment after the first mismatch.

use std::{
	fs::File,
	io::Read,
	path::Path,
	process::Stdio,
	sync::atomic::{AtomicBool, Ordering},
	time::{Duration, Instant},
};

use parking_lot::Mutex;

use crate::{
	Encoding, GitError, Repo,
	asset::{self, MAX_FILE_BYTES, Source},
	diff,
	model::{DiffDoc, DiffRequest, Scope, Whitespace, short},
};

/// Bytes read per chunk.
const CHUNK: usize = 64 * 1024;

/// How many leading bytes are scanned for a NUL to call a side binary (as
/// git does).
const BINARY_PROBE: usize = 8000;

/// How often [`diff`] reports progress while the sides load.
const TICK: Duration = Duration::from_millis(16);

/// How often [`diff`] checks for finished readers and cancellation.
const POLL: Duration = Duration::from_millis(2);

/// Context lines around each change (as `git diff -U3`).
const CONTEXT: u32 = 3;

/// Changed lines past which the in-process differ hands over to git.
const MAX_EDIT: usize = 20_000;

/// One side of a streamed diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// The original (base) text.
	Old,
	/// The updated (target) text.
	New,
}

/// Observable ingestion state of a [`DiffStream`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Progress {
	/// Complete old-side lines.
	pub old_lines:           usize,
	/// Complete new-side lines.
	pub new_lines:           usize,
	/// Leading complete lines equal on both sides.
	pub stable_common_lines: usize,
	/// The old side finished loading.
	pub old_done:            bool,
	/// The new side finished loading.
	pub new_done:            bool,
	/// Either side has a NUL in its first 8000 bytes.
	pub binary:              bool,
	/// Either side exceeds [`MAX_FILE_BYTES`].
	pub too_large:           bool,
}

impl Progress {
	/// Both sides finished loading.
	pub const fn done(&self) -> bool {
		self.old_done && self.new_done
	}
}

/// Lines that completed since the last update, as display text (decoded,
/// CR dropped, tabs expanded — the text of the final [`DiffDoc`]'s lines).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Update {
	/// Index of the first old line in `old_lines`.
	pub old_offset: usize,
	/// New complete old-side lines.
	pub old_lines:  Vec<String>,
	/// Index of the first new line in `new_lines`.
	pub new_offset: usize,
	/// New complete new-side lines.
	pub new_lines:  Vec<String>,
	/// State after these lines.
	pub progress:   Progress,
}

/// One side's bytes and where its complete lines end.
#[derive(Debug, Default)]
struct SideState {
	/// Everything read so far.
	bytes:     Vec<u8>,
	/// End (exclusive, past the `\n`) of each complete line.
	line_ends: Vec<usize>,
	/// Finished: an unterminated last line counts as complete.
	done:      bool,
	/// A NUL within the probe window.
	binary:    bool,
	/// Over the size limit (no content kept).
	too_large: bool,
}

impl SideState {
	/// Appends `chunk`, recording line ends and a NUL in the probe window.
	fn append(&mut self, chunk: &[u8]) {
		let start = self.bytes.len();
		if start < BINARY_PROBE {
			self.binary |= chunk[..chunk.len().min(BINARY_PROBE - start)].contains(&0);
		}
		self.bytes.extend_from_slice(chunk);
		self.line_ends.extend(
			chunk
				.iter()
				.enumerate()
				.filter(|&(_, &b)| b == b'\n')
				.map(|(i, _)| start + i + 1),
		);
	}

	/// Marks the side complete; an unterminated last line becomes visible.
	fn finish(&mut self) {
		if self.done {
			return;
		}
		if self.line_ends.last().copied().unwrap_or(0) < self.bytes.len() {
			self.line_ends.push(self.bytes.len());
		}
		self.done = true;
	}

	/// Line `index` without its `\n`.
	fn line(&self, index: usize) -> &[u8] {
		let start = index.checked_sub(1).map_or(0, |prev| self.line_ends[prev]);
		let line = &self.bytes[start..self.line_ends[index]];
		line.strip_suffix(b"\n").unwrap_or(line)
	}
}

/// Both sides and the stable prefix.
#[derive(Debug, Default)]
struct State {
	/// Old side.
	old:           SideState,
	/// New side.
	new:           SideState,
	/// Leading complete lines proven equal.
	stable_common: usize,
}

impl State {
	/// One side.
	const fn side(&self, side: Side) -> &SideState {
		match side {
			Side::Old => &self.old,
			Side::New => &self.new,
		}
	}

	/// One side, mutably.
	const fn side_mut(&mut self, side: Side) -> &mut SideState {
		match side {
			Side::Old => &mut self.old,
			Side::New => &mut self.new,
		}
	}

	/// Extends the stable prefix over newly completed equal lines.
	fn update_stable_common(&mut self) {
		let available = self.old.line_ends.len().min(self.new.line_ends.len());
		while self.stable_common < available
			&& self.old.line(self.stable_common) == self.new.line(self.stable_common)
		{
			self.stable_common += 1;
		}
	}

	/// The current progress.
	const fn progress(&self) -> Progress {
		Progress {
			old_lines:           self.old.line_ends.len(),
			new_lines:           self.new.line_ends.len(),
			stable_common_lines: self.stable_common,
			old_done:            self.old.done,
			new_done:            self.new.done,
			binary:              self.old.binary || self.new.binary,
			too_large:           self.old.too_large || self.new.too_large,
		}
	}
}

/// Two sides ingested incrementally from any threads; complete lines are
/// readable while the sides load.
#[derive(Debug, Default)]
pub struct DiffStream {
	/// Both sides.
	state: Mutex<State>,
}

impl DiffStream {
	/// An empty stream.
	pub fn new() -> Self {
		Self::default()
	}

	/// Appends a chunk of raw bytes to `side` (ignored once it finished).
	pub fn push(&self, side: Side, chunk: &[u8]) -> Progress {
		let mut state = self.state.lock();
		if !state.side(side).done {
			state.side_mut(side).append(chunk);
			state.update_stable_common();
		}
		state.progress()
	}

	/// Marks `side` complete.
	pub fn finish_side(&self, side: Side) -> Progress {
		let mut state = self.state.lock();
		state.side_mut(side).finish();
		state.update_stable_common();
		state.progress()
	}

	/// Marks `side` too large: its content is dropped and it is complete.
	pub fn mark_too_large(&self, side: Side) -> Progress {
		let mut state = self.state.lock();
		*state.side_mut(side) = SideState { too_large: true, ..SideState::default() };
		state.side_mut(side).finish();
		state.progress()
	}

	/// The current progress.
	pub fn progress(&self) -> Progress {
		self.state.lock().progress()
	}

	/// Complete lines of `side` from `from` on, as display text.
	pub fn lines(&self, side: Side, from: usize, encoding: Encoding) -> Vec<String> {
		side_lines(self.state.lock().side(side), from, encoding)
	}

	/// Everything read into the old and new side.
	pub fn into_bytes(self) -> [Vec<u8>; 2] {
		let state = self.state.into_inner();
		[state.old.bytes, state.new.bytes]
	}

	/// The lines completed since `sent` (advanced past them) as an update,
	/// or `None` when neither lines nor state changed since `last`.
	fn update(
		&self,
		sent: &mut [usize; 2],
		last: &mut Option<Progress>,
		encoding: Encoding,
	) -> Option<Update> {
		// One lock: the lines and the counts `sent` advances to agree.
		let state = self.state.lock();
		let progress = state.progress();
		let old_lines = side_lines(&state.old, sent[0], encoding);
		let new_lines = side_lines(&state.new, sent[1], encoding);
		drop(state);
		let changed = last.is_none_or(|l| {
			l.stable_common_lines != progress.stable_common_lines
				|| l.old_done != progress.old_done
				|| l.new_done != progress.new_done
				|| l.binary != progress.binary
				|| l.too_large != progress.too_large
		});
		let update = (changed || !old_lines.is_empty() || !new_lines.is_empty()).then(|| Update {
			old_offset: sent[0],
			old_lines,
			new_offset: sent[1],
			new_lines,
			progress,
		});
		*sent = [progress.old_lines, progress.new_lines];
		*last = Some(progress);
		update
	}
}

/// Complete lines of `s` from `from` on, as display text.
fn side_lines(s: &SideState, from: usize, encoding: Encoding) -> Vec<String> {
	(from.min(s.line_ends.len())..s.line_ends.len())
		.map(|i| diff::display(s.line(i), encoding))
		.collect()
}

/// Reads worktree file `path` into `side` in chunks: too large past
/// `max_bytes`, stopping early at binary content; a symlink reads as its
/// target path (as git stores it) and a missing file as empty.
pub fn read_file(
	stream: &DiffStream,
	side: Side,
	path: &Path,
	max_bytes: u64,
	cancel: &AtomicBool,
) -> std::io::Result<()> {
	let meta = match std::fs::symlink_metadata(path) {
		Ok(meta) => meta,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
			stream.finish_side(side);
			return Ok(());
		},
		Err(error) => return Err(error),
	};
	if meta.file_type().is_symlink() {
		let target = std::fs::read_link(path)?;
		stream.push(side, target.as_os_str().as_encoded_bytes());
		stream.finish_side(side);
		return Ok(());
	}
	if meta.len() > max_bytes {
		stream.mark_too_large(side);
		return Ok(());
	}
	let file = File::open(path)?;
	read_chunks(stream, side, file, max_bytes, cancel)?;
	stream.finish_side(side);
	Ok(())
}

/// Reads blob `spec` (`HEAD:path`, `:0:path`, `<id>:path`) into `side`
/// through `git cat-file blob`; a missing blob reads as empty.
pub fn read_blob(
	repo: &Repo,
	stream: &DiffStream,
	side: Side,
	spec: &str,
	max_bytes: u64,
	cancel: &AtomicBool,
) -> std::io::Result<()> {
	let started = Instant::now();
	let mut child = repo
		.command(&["cat-file", "blob", spec])
		.map_err(std::io::Error::other)?
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
		.inspect_err(|error| tracing::warn!(error = %error, "cannot start git cat-file"))?;
	let stdout = child.stdout.take().expect("piped stdout");
	let read = read_chunks(stream, side, stdout, max_bytes, cancel);
	// Stopped early (binary, too large, canceled): the rest is unwanted.
	let _ = child.kill();
	// A failed `cat-file` (no such blob) printed nothing: the side is empty.
	let status = child.wait()?;
	tracing::debug!(
		cmd = "cat-file",
		status = ?status.code(),
		elapsed = ?started.elapsed(),
		"git finished"
	);
	read?;
	stream.finish_side(side);
	Ok(())
}

/// Pushes `reader`'s bytes into `side` until EOF, binary content, the size
/// limit (the side becomes too large) or cancellation.
fn read_chunks(
	stream: &DiffStream,
	side: Side,
	mut reader: impl Read,
	max_bytes: u64,
	cancel: &AtomicBool,
) -> std::io::Result<()> {
	let mut buf = vec![0; CHUNK];
	let mut total = 0u64;
	loop {
		if cancel.load(Ordering::Relaxed) {
			return Ok(());
		}
		let n = match reader.read(&mut buf) {
			Ok(0) => return Ok(()),
			Ok(n) => n,
			Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
			Err(error) => return Err(error),
		};
		total += n as u64;
		if total > max_bytes {
			stream.mark_too_large(side);
			return Ok(());
		}
		if stream.push(side, &buf[..n]).binary {
			return Ok(());
		}
	}
}

/// Loads one side from `source`.
fn read_source(
	repo: &Repo,
	stream: &DiffStream,
	side: Side,
	source: &Source,
	cancel: &AtomicBool,
) -> std::io::Result<()> {
	match source {
		Source::None => {
			stream.finish_side(side);
			Ok(())
		},
		Source::Worktree(path) => read_file(stream, side, &repo.abs(path), MAX_FILE_BYTES, cancel),
		Source::Blob(spec) => read_blob(repo, stream, side, spec, MAX_FILE_BYTES, cancel),
	}
}

/// Streams both sides of `req`, reporting complete lines through `emit`.
///
/// Reports come about every 16 ms and once more when both sides are in (so
/// every line arrives exactly once, and the last update is [`Progress::done`]),
/// then the aligned diff is returned. `canceled` is polled between chunks;
/// once it returns `true` the stream stops and the result is `None`.
///
/// A commit or range diff of two text sides with exact whitespace is
/// aligned in process from the streamed bytes ([`stencil_diff`], git's
/// default hunk function context); working-tree diffs (whose rows must
/// match what line staging applies), whitespace modes, binary, oversized,
/// image and LFS-pointer sides go through [`diff::diff`].
pub fn diff(
	repo: &Repo,
	req: &DiffRequest,
	canceled: &(dyn Fn() -> bool + Sync),
	emit: &mut dyn FnMut(Update),
) -> Result<Option<DiffDoc>, GitError> {
	let _span = tracing::debug_span!("diff_stream", path = %req.path).entered();
	let (old_source, new_source) = asset::sources(repo, req)?;
	let stream = DiffStream::new();
	let cancel = AtomicBool::new(false);
	let encoding = repo.config.encoding;
	let (mut sent, mut last) = ([0, 0], None);
	let (old, new) = std::thread::scope(|scope| {
		let old = scope.spawn(|| read_source(repo, &stream, Side::Old, &old_source, &cancel));
		let new = scope.spawn(|| read_source(repo, &stream, Side::New, &new_source, &cancel));
		let mut next = Instant::now() + TICK;
		while !(old.is_finished() && new.is_finished()) {
			std::thread::sleep(POLL);
			if canceled() {
				cancel.store(true, Ordering::Relaxed);
				break;
			}
			if Instant::now() >= next {
				next = Instant::now() + TICK;
				emit_update(&stream, &mut sent, &mut last, encoding, emit);
			}
		}
		(join(old), join(new))
	});
	if cancel.load(Ordering::Relaxed) {
		return Ok(None);
	}
	old?;
	new?;
	stream.finish_side(Side::Old);
	stream.finish_side(Side::New);
	let progress = stream.progress();
	emit_update(&stream, &mut sent, &mut last, encoding, emit);
	if canceled() {
		return Ok(None);
	}
	let in_process = matches!(req.scope, Scope::Commit(_) | Scope::Range { .. })
		&& req.whitespace == Whitespace::Exact
		&& !progress.binary
		&& !progress.too_large
		&& !asset::path_is_image(&req.path);
	let aligned = if in_process {
		let [old, new] = stream.into_bytes();
		let lfs =
			asset::parse_lfs_pointer(&old).is_some() || asset::parse_lfs_pointer(&new).is_some();
		if lfs {
			None
		} else {
			align(repo, req, &old, &new)?
		}
	} else {
		None
	};
	aligned.map_or_else(|| diff::diff(repo, req), Ok).map(Some)
}

/// Queues the lines completed since the last update, if anything changed.
fn emit_update(
	stream: &DiffStream,
	sent: &mut [usize; 2],
	last: &mut Option<Progress>,
	encoding: Encoding,
	emit: &mut dyn FnMut(Update),
) {
	if let Some(update) = stream.update(sent, last, encoding) {
		emit(update);
	}
}

/// A reader thread's result (its panic re-raised).
fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
	handle
		.join()
		.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The aligned diff of a commit or range from both sides' bytes, labeled
/// as [`diff::diff`] labels it; `None` past [`MAX_EDIT`] changed lines.
fn align(
	repo: &Repo,
	req: &DiffRequest,
	old: &[u8],
	new: &[u8],
) -> Result<Option<DiffDoc>, GitError> {
	let (oldest, newest, range) = match &req.scope {
		Scope::Commit(id) => (id.as_str(), id.as_str(), false),
		Scope::Range { oldest, newest } => (oldest.as_str(), newest.as_str(), true),
		Scope::Staged | Scope::Unstaged => return Ok(None),
	};
	let old_label = match diff::first_parent(repo, oldest)? {
		None => String::from("empty"),
		Some(_) if range => format!("{}^", short(oldest)),
		Some(parent) => short(&parent).to_owned(),
	};
	let Some(patch) = unified(old, new) else {
		return Ok(None);
	};
	let parsed = diff::parse(&patch);
	let (rows, hunks) = diff::align(&parsed.hunks, repo.config.encoding);
	let (adds, dels) = parsed.counts();
	Ok(Some(DiffDoc {
		request: req.clone(),
		old_label,
		new_label: short(newest).to_owned(),
		rows,
		hunks,
		binary: false,
		adds,
		dels,
		patchable: false,
		assets: None,
	}))
}

/// The hunks of `old` → `new` as `git diff -U3` body text (headers with
/// git's default function context), or `None` past [`MAX_EDIT`] changed
/// lines.
fn unified(old: &[u8], new: &[u8]) -> Option<Vec<u8>> {
	let runs = stencil_diff::line_runs_bytes(old, new, MAX_EDIT)?;
	let old_tokens = stencil_diff::line_tokens_bytes(old);
	let new_tokens = stencil_diff::line_tokens_bytes(new);
	let hunks = stencil_diff::structured_patch_hunks_from_runs(
		Some(CONTEXT),
		&old_tokens,
		&new_tokens,
		&runs,
	);
	let mut out = Vec::new();
	for hunk in hunks {
		let range = |start: u32, lines: u32| match lines {
			0 => format!("{},0", start.saturating_sub(1)),
			1 => start.to_string(),
			_ => format!("{start},{lines}"),
		};
		out.extend_from_slice(
			format!(
				"@@ -{} +{} @@",
				range(hunk.old_start, hunk.old_lines),
				range(hunk.new_start, hunk.new_lines)
			)
			.as_bytes(),
		);
		if let Some(context) = funcname(&old_tokens, hunk.old_start as usize) {
			out.push(b' ');
			out.extend_from_slice(context);
		}
		out.push(b'\n');
		for line in hunk.lines {
			out.extend_from_slice(&line);
			out.push(b'\n');
		}
	}
	Some(out)
}

/// Git's default hunk function context: the nearest line above old line
/// `start` (1-based) that begins with a letter, `_` or `$`, trailing
/// whitespace dropped, at most 80 bytes.
fn funcname<'a>(old: &[&'a [u8]], start: usize) -> Option<&'a [u8]> {
	let above = start.saturating_sub(1).min(old.len());
	old[..above].iter().rev().find_map(|&line| {
		let first = *line.first()?;
		if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
			return None;
		}
		Some(line[..line.len().min(80)].trim_ascii_end())
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::diff::tests::TempRepo;

	/// Feeds `chunks` to `side`, then finishes it.
	fn feed(stream: &DiffStream, side: Side, chunks: &[&str]) {
		for chunk in chunks {
			stream.push(side, chunk.as_bytes());
		}
		stream.finish_side(side);
	}

	#[test]
	fn progress_exposes_only_the_stable_complete_prefix() {
		let stream = DiffStream::new();
		stream.push(Side::Old, b"same\nold");
		let p = stream.push(Side::New, b"same\nnew");
		assert_eq!((p.stable_common_lines, p.old_lines, p.new_lines), (1, 1, 1));
		stream.finish_side(Side::Old);
		let p = stream.finish_side(Side::New);
		assert_eq!((p.stable_common_lines, p.old_lines, p.new_lines), (1, 2, 2));
		assert!(p.done());
	}

	#[test]
	fn a_char_split_across_chunks_decodes_whole() {
		let stream = DiffStream::new();
		let bytes = "a🚀b\tc\r\n".as_bytes();
		for chunk in [&bytes[..3], &bytes[3..5], &bytes[5..]] {
			stream.push(Side::New, chunk);
		}
		stream.finish_side(Side::New);
		assert_eq!(stream.lines(Side::New, 0, Encoding::Utf8), vec!["a🚀b c"]);
	}

	#[test]
	fn binary_is_a_nul_in_the_probe_window() {
		let stream = DiffStream::new();
		let late = [vec![b'x'; BINARY_PROBE], vec![0]].concat();
		assert!(!stream.push(Side::Old, &late).binary);
		assert!(stream.push(Side::New, b"a\0b").binary);
	}

	#[test]
	fn too_large_drops_the_side() {
		let stream = DiffStream::new();
		let cancel = AtomicBool::new(false);
		read_chunks(&stream, Side::New, &b"one\ntwo\nthree\n"[..], 8, &cancel).unwrap();
		let p = stream.progress();
		assert!(p.too_large && p.new_done);
		assert_eq!(p.new_lines, 0);
	}

	#[test]
	fn updates_deliver_every_line_once() {
		let stream = DiffStream::new();
		let (mut sent, mut last) = ([0, 0], None);
		feed(&stream, Side::Old, &["a\nb\n"]);
		stream.push(Side::New, b"a\nx");
		let first = stream.update(&mut sent, &mut last, Encoding::Utf8).unwrap();
		assert_eq!((first.old_lines.len(), first.new_lines), (2, vec![String::from("a")]));
		assert!(
			stream
				.update(&mut sent, &mut last, Encoding::Utf8)
				.is_none()
		);
		stream.finish_side(Side::New);
		let second = stream.update(&mut sent, &mut last, Encoding::Utf8).unwrap();
		assert_eq!((second.new_offset, second.new_lines), (1, vec![String::from("x")]));
		assert!(second.progress.done());
	}

	#[test]
	fn worktree_file_streams_in_chunks() {
		use std::fmt::Write as _;

		let temp = TempRepo::new();
		let mut text = String::new();
		for i in 0..20_000 {
			let _ = writeln!(text, "line {i}");
		}
		temp.write("big.txt", &text);
		let stream = DiffStream::new();
		read_file(
			&stream,
			Side::New,
			&temp.dir.join("big.txt"),
			MAX_FILE_BYTES,
			&AtomicBool::new(false),
		)
		.unwrap();
		let lines = stream.lines(Side::New, 0, Encoding::Utf8);
		assert_eq!(lines.len(), 20_000);
		assert_eq!(lines[19_999], "line 19999");
	}

	/// A request for `path` in `scope`.
	fn request(path: &str, scope: Scope) -> DiffRequest {
		DiffRequest { path: path.to_owned(), old_path: None, scope, whitespace: Whitespace::Exact }
	}

	/// Streams `req`, collecting the updates.
	fn run(temp: &TempRepo, req: &DiffRequest) -> (DiffDoc, Vec<Update>) {
		let mut updates = Vec::new();
		let doc = diff(&temp.repo(), req, &|| false, &mut |u| updates.push(u))
			.unwrap()
			.unwrap();
		(doc, updates)
	}

	/// Replays updates into the sides' full line lists.
	fn replay(updates: &[Update]) -> [Vec<String>; 2] {
		let mut sides = [Vec::new(), Vec::new()];
		for u in updates {
			assert_eq!(u.old_offset, sides[0].len());
			assert_eq!(u.new_offset, sides[1].len());
			sides[0].extend(u.old_lines.iter().cloned());
			sides[1].extend(u.new_lines.iter().cloned());
		}
		sides
	}

	#[test]
	fn a_large_worktree_file_streams_several_updates_before_done() {
		let temp = TempRepo::new();
		let line = |i: usize| format!("fn item_{i}() -> usize {{ {i} }} // {}\n", "x".repeat(40));
		let old: String = (0..20_000).map(line).collect();
		temp.write("big.rs", &old);
		temp.commit("base");
		let new: String = (0..20_000)
			.map(|i| {
				if i == 10_000 {
					String::from("changed\n")
				} else {
					line(i)
				}
			})
			.collect();
		temp.write("big.rs", &new);
		// A slow reader: the new side arrives through a pipe in small writes.
		let stream = DiffStream::new();
		let cancel = AtomicBool::new(false);
		let (mut sent, mut last) = ([0, 0], None);
		let mut updates = Vec::new();
		std::thread::scope(|scope| {
			let reader = scope.spawn(|| {
				for part in new.as_bytes().chunks(64 * 1024) {
					read_chunks(&stream, Side::New, part, MAX_FILE_BYTES, &cancel).unwrap();
					std::thread::sleep(Duration::from_millis(20));
				}
				stream.finish_side(Side::New);
			});
			feed(&stream, Side::Old, &[old.as_str()]);
			while !reader.is_finished() {
				std::thread::sleep(TICK);
				updates.extend(stream.update(&mut sent, &mut last, Encoding::Utf8));
			}
		});
		updates.extend(stream.update(&mut sent, &mut last, Encoding::Utf8));
		let before_done = updates.iter().filter(|u| !u.progress.done()).count();
		assert!(before_done >= 3, "only {before_done} updates before done");
		assert!(updates.last().unwrap().progress.done());
		assert_eq!(updates.last().unwrap().progress.stable_common_lines, 10_000);
		let [o, n] = replay(&updates);
		assert_eq!((o.len(), n.len()), (20_000, 20_000));
		assert_eq!(n[10_000], "changed");

		// The whole job: every line exactly once, a done update, then the doc.
		let (doc, updates) = run(&temp, &request("big.rs", Scope::Unstaged));
		assert!(updates.last().unwrap().progress.done());
		let [o, n] = replay(&updates);
		assert_eq!((o.len(), n.len()), (20_000, 20_000));
		assert_eq!((doc.adds, doc.dels), (1, 1));
	}

	#[test]
	fn in_process_commit_diff_matches_git() {
		let temp = TempRepo::new();
		temp.write(
			"a.rs",
			"fn one() {\n\tlet a = 1;\n\tlet b = 2;\n}\n\nfn two() {\n\tlet c = 3;\n\tlet d = \
			 4;\n\tlet e = 5;\n\tlet f = 6;\n}\n",
		);
		temp.commit("base");
		temp.write(
			"a.rs",
			"fn one() {\n\tlet a = 1;\n\tlet b = 20;\n}\n\nfn two() {\n\tlet c = 3;\n\tlet d = \
			 4;\n\tlet e = 5;\n\tlet f = 60;\n\tlet g = 7;\n}\n",
		);
		let id = temp.commit("change");
		let req = request("a.rs", Scope::Commit(id));
		let (streamed, updates) = run(&temp, &req);
		let git = diff::diff(&temp.repo(), &req).unwrap();
		assert_eq!(streamed.rows, git.rows);
		assert_eq!(streamed.hunks, git.hunks);
		assert_eq!((streamed.old_label, streamed.new_label), (git.old_label, git.new_label));
		assert_eq!((streamed.adds, streamed.dels), (git.adds, git.dels));
		let [o, n] = replay(&updates);
		assert_eq!((o.len(), n.len()), (11, 12));

		// A root commit's file: all added, against the empty tree.
		let temp = TempRepo::new();
		temp.write("n.txt", "x\ny");
		let id = temp.commit("root");
		let req = request("n.txt", Scope::Commit(id));
		let (streamed, _) = run(&temp, &req);
		let git = diff::diff(&temp.repo(), &req).unwrap();
		assert_eq!((streamed.rows, streamed.hunks), (git.rows, git.hunks));
		assert_eq!(streamed.old_label, git.old_label);
	}

	#[test]
	fn binary_and_missing_sides() {
		let temp = TempRepo::new();
		temp.write("b.bin", b"\0\x01\x02");
		let (doc, updates) = run(&temp, &request("b.bin", Scope::Unstaged));
		assert!(updates.last().unwrap().progress.binary);
		assert!(doc.binary);
		temp.write("t.txt", "one\n");
		let (_, updates) = run(&temp, &request("t.txt", Scope::Unstaged));
		let [o, n] = replay(&updates);
		assert_eq!((o.len(), n), (0, vec![String::from("one")]));
	}

	#[test]
	fn cancelling_stops_without_a_doc() {
		let temp = TempRepo::new();
		temp.write("c.txt", "c\n".repeat(1000));
		let out =
			diff(&temp.repo(), &request("c.txt", Scope::Unstaged), &|| true, &mut |_| {}).unwrap();
		assert!(out.is_none());
	}
}
