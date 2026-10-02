//! Background syntax highlighting for progressively rendered views.
//!
//! A [`Job`] owns one `stencil-highlight` thread fed with up to two
//! streams of lines (a diff's old and new side, or one file). The thread
//! highlights each stream in batches of [`BATCH`] lines, alternating
//! between them, and publishes every batch as one shared slice of per-line
//! spans, then wakes the window; the view pulls what arrived with
//! [`Job::sync`] and re-renders only the rows that gained spans.
//! Lines can keep arriving while it runs (a streaming diff), and dropping
//! the handle cancels it after the batch in progress. Every job started on
//! a thread is registered there, so [`wait_all`] can block until they are
//! caught up (offscreen captures).

use std::{
	cell::RefCell,
	collections::VecDeque,
	ops::Range,
	sync::{Arc, Weak},
};

use parking_lot::{Condvar, Mutex};

use super::{Grammar, HighlightStream, Spans};

/// Lines highlighted per batch.
const BATCH: usize = 400;

/// Streams per job: old and new side (a file uses the first).
const STREAMS: usize = 2;

/// Input for one stream.
#[derive(Clone, Debug)]
enum Piece {
	/// Lines, continuing the stream.
	Lines(Arc<[String]>),
	/// A discontinuity (a hunk boundary): parser state starts over.
	Reset,
}

/// A part of a batch: some lines of a queued chunk, or a reset.
enum Part {
	/// `lines[range]`.
	Lines(Arc<[String]>, Range<usize>),
	/// Start over.
	Reset,
}

/// One published batch: the spans of lines `start..start + spans.len()`.
type Batch = (usize, Arc<[Spans]>);

/// One stream's queue and results.
#[derive(Default)]
struct Stream {
	/// Pieces not yet highlighted.
	queue: VecDeque<Piece>,
	/// Lines of the front piece already taken.
	taken: usize,
	/// Lines taken so far (the next batch's first line).
	next:  usize,
	/// Published batches, in line order.
	out:   Vec<Batch>,
}

impl Stream {
	/// Takes the next batch of at most [`BATCH`] lines (resets included);
	/// empty when nothing is queued.
	fn take(&mut self) -> (usize, Vec<Part>) {
		let start = self.next;
		let mut parts = Vec::new();
		let mut lines = 0;
		while lines < BATCH {
			let Some(front) = self.queue.front() else {
				break;
			};
			match front {
				Piece::Reset => {
					parts.push(Part::Reset);
					self.queue.pop_front();
				},
				Piece::Lines(chunk) => {
					let end = chunk.len().min(self.taken + BATCH - lines);
					parts.push(Part::Lines(Arc::clone(chunk), self.taken..end));
					lines += end - self.taken;
					if end == chunk.len() {
						self.queue.pop_front();
						self.taken = 0;
					} else {
						self.taken = end;
					}
				},
			}
		}
		self.next += lines;
		(start, parts)
	}
}

/// The state shared with the thread.
struct State {
	/// Both streams.
	streams:  [Stream; STREAMS],
	/// The handle dropped: the thread exits.
	canceled: bool,
	/// Batches published since the view last synced.
	fresh:    bool,
	/// The thread holds a taken batch it has not published yet.
	busy:     bool,
	/// The thread is gone (no grammar, canceled, or never started): queued
	/// input stays unhighlighted.
	exited:   bool,
}

impl State {
	/// Whether queued input still waits for spans.
	fn pending(&self) -> bool {
		!self.exited && (self.busy || self.streams.iter().any(|s| !s.queue.is_empty()))
	}
}

/// The thread's side of a job.
struct Shared {
	/// Queues and results.
	state: Mutex<State>,
	/// Signaled when input arrives or the job is canceled.
	ready: Condvar,
	/// Signaled when the job stops being [`State::pending`].
	idle:  Condvar,
}

impl Shared {
	/// Blocks until no queued input waits for spans.
	fn wait_idle(&self) {
		let mut state = self.state.lock();
		while state.pending() {
			self.idle.wait(&mut state);
		}
	}
}

thread_local! {
	/// The jobs started on this thread, for [`wait_all`].
	static JOBS: RefCell<Vec<Weak<Shared>>> = const { RefCell::new(Vec::new()) };
}

/// Blocks until every live job started on this thread has highlighted all
/// its queued input; whether any still has its [`Job`] handle (its owner has
/// spans to pull). A dropped handle's thread may briefly outlive it.
pub(super) fn wait_all() -> bool {
	let jobs: Vec<Arc<Shared>> = JOBS.with_borrow_mut(|jobs| {
		jobs.retain(|job| job.strong_count() > 0);
		jobs.iter().filter_map(Weak::upgrade).collect()
	});
	let _span = tracing::trace_span!("settle_jobs", jobs = jobs.len()).entered();
	let mut held = false;
	for job in &jobs {
		job.wait_idle();
		held |= !job.state.lock().canceled;
	}
	held
}

/// Marks the job exited when the thread returns, however it returns.
struct Exit(Weak<Shared>);

impl Drop for Exit {
	fn drop(&mut self) {
		if let Some(shared) = self.0.upgrade() {
			shared.state.lock().exited = true;
			shared.idle.notify_all();
		}
	}
}

/// A running highlight job; dropping it cancels the job.
pub struct Job {
	/// Shared with the thread.
	shared: Arc<Shared>,
	/// Batches pulled by [`Self::sync`], per stream.
	seen:   [Vec<Batch>; STREAMS],
}

impl Job {
	/// Starts highlighting with `grammar` (resolved on the thread); without
	/// a grammar nothing gets spans. `wake` runs after each published batch.
	pub fn start(grammar: Grammar, wake: impl Fn() + Send + Sync + 'static) -> Self {
		let shared = Arc::new(Shared {
			state: Mutex::new(State {
				streams:  Default::default(),
				canceled: false,
				fresh:    false,
				busy:     false,
				exited:   false,
			}),
			ready: Condvar::new(),
			idle:  Condvar::new(),
		});
		JOBS.with_borrow_mut(|jobs| jobs.push(Arc::downgrade(&shared)));
		let weak = Arc::downgrade(&shared);
		let spawned = std::thread::Builder::new()
			.name(String::from("stencil-highlight"))
			.spawn(move || run(&weak, &grammar, &wake));
		if let Err(e) = spawned {
			// Without the thread the rows just stay plain.
			tracing::warn!(error = %e, "cannot start the highlight thread");
			shared.state.lock().exited = true;
		}
		Self { shared, seen: Default::default() }
	}

	/// Whether queued input still waits for spans (`false` once everything
	/// pushed is published, or when there is no grammar). Batches published
	/// before a `false` answer are pulled by the next [`Self::sync`].
	pub fn pending(&self) -> bool {
		self.shared.state.lock().pending()
	}

	/// Queues `lines` on `stream`, continuing it.
	pub fn push(&self, stream: usize, lines: Arc<[String]>) {
		if lines.is_empty() {
			return;
		}
		self.queue(stream, Piece::Lines(lines));
	}

	/// Queues a discontinuity on `stream`: later lines parse from scratch.
	pub fn reset(&self, stream: usize) {
		self.queue(stream, Piece::Reset);
	}

	/// Queues one piece and wakes the thread.
	fn queue(&self, stream: usize, piece: Piece) {
		self.shared.state.lock().streams[stream]
			.queue
			.push_back(piece);
		self.shared.ready.notify_one();
	}

	/// Pulls the batches published since the last call; whether any arrived.
	pub fn sync(&mut self) -> bool {
		let mut state = self.shared.state.lock();
		if !std::mem::take(&mut state.fresh) {
			return false;
		}
		for (seen, stream) in self.seen.iter_mut().zip(&state.streams) {
			seen.extend(stream.out[seen.len()..].iter().cloned());
		}
		true
	}

	/// The spans of line `line` of `stream`, once highlighted (as of the
	/// last [`Self::sync`]).
	pub fn spans(&self, stream: usize, line: usize) -> Option<&Spans> {
		let batches = &self.seen[stream];
		let at = batches
			.partition_point(|(start, _)| *start <= line)
			.checked_sub(1)?;
		let (start, spans) = &batches[at];
		spans.get(line - start)
	}
}

impl Drop for Job {
	fn drop(&mut self) {
		self.shared.state.lock().canceled = true;
		self.shared.ready.notify_one();
	}
}

/// The thread: highlights queued batches until the job is canceled (or
/// its handle is gone).
fn run(weak: &Weak<Shared>, grammar: &Grammar, wake: &dyn Fn()) {
	let _exit = Exit(weak.clone());
	let Some(lang) = grammar.resolve() else {
		tracing::debug!(?grammar, "no grammar, the job leaves its lines plain");
		return;
	};
	let mut parsers: [HighlightStream; STREAMS] =
		std::array::from_fn(|_| HighlightStream::new(Some(lang)));
	let mut turn = 0;
	loop {
		let Some(shared) = weak.upgrade() else {
			return;
		};
		let (stream, start, parts) = {
			let mut state = shared.state.lock();
			loop {
				if state.canceled {
					return;
				}
				// Alternate between the streams that have input.
				let ready = (0..STREAMS)
					.map(|i| (turn + i) % STREAMS)
					.find(|&i| !state.streams[i].queue.is_empty());
				if let Some(stream) = ready {
					let (start, parts) = state.streams[stream].take();
					state.busy = true;
					break (stream, start, parts);
				}
				shared.ready.wait(&mut state);
			}
		};
		turn = (stream + 1) % STREAMS;
		let span = tracing::trace_span!(
			"highlight_batch",
			stream,
			start,
			lines = parts
				.iter()
				.map(|p| match p {
					Part::Lines(_, range) => range.len(),
					Part::Reset => 0,
				})
				.sum::<usize>()
		)
		.entered();
		let mut spans: Vec<Spans> = Vec::new();
		for part in parts {
			match part {
				Part::Reset => parsers[stream] = HighlightStream::new(Some(lang)),
				Part::Lines(chunk, range) => {
					let lines = &chunk[range];
					let mut text = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
					for line in lines {
						text.push_str(line);
						text.push('\n');
					}
					let mut got = parsers[stream].push(&text);
					// One entry per line even if a line held a stray break.
					got.resize_with(lines.len(), Vec::new);
					spans.extend(got);
				},
			}
		}
		drop(span);
		let mut state = shared.state.lock();
		state.busy = false;
		if state.canceled {
			return;
		}
		let published = !spans.is_empty();
		if published {
			state.streams[stream].out.push((start, Arc::from(spans)));
			state.fresh = true;
		}
		if !state.pending() {
			shared.idle.notify_all();
		}
		drop(state);
		drop(shared);
		if published {
			wake();
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{
		sync::atomic::{AtomicUsize, Ordering},
		time::{Duration, Instant},
	};

	use super::*;
	use crate::highlight::{Token, lookup};

	/// Syncs `h` until `done` holds (10 s cap).
	fn until(h: &mut Job, done: impl Fn(&Job) -> bool) {
		let deadline = Instant::now() + Duration::from_secs(10);
		while !done(h) {
			assert!(Instant::now() < deadline, "timed out");
			h.sync();
			std::thread::sleep(Duration::from_millis(2));
		}
	}

	/// TypeScript lines with a template literal spanning batches.
	fn source(n: usize) -> Vec<String> {
		let mut lines: Vec<String> = (0..n)
			.map(|i| format!("const v{i}: number = {i}; // c"))
			.collect();
		lines[BATCH - 2] = String::from("const t = `open");
		lines[BATCH + 3] = String::from("close`;");
		lines
	}

	#[test]
	fn progressive_batches_match_one_pass() {
		use std::fmt::Write as _;

		let lines = source(3 * BATCH + 17);
		let mut whole = String::new();
		for l in &lines {
			let _ = writeln!(whole, "{l}");
		}
		let want = HighlightStream::new(lookup("ts")).push(&whole);
		let mut h = Job::start(Grammar::Path(String::from("a.ts")), || {});
		// Arriving in uneven chunks, as a streamed file does.
		for part in [&lines[..5], &lines[5..=BATCH], &lines[BATCH + 1..]] {
			h.push(1, Arc::from(part.to_vec()));
		}
		let last = lines.len() - 1;
		until(&mut h, |h| h.spans(1, last).is_some());
		for (i, want) in want.iter().enumerate() {
			assert_eq!(h.spans(1, i), Some(want), "line {i}");
		}
		assert!(h.spans(0, 0).is_none());
		assert!(h.spans(1, lines.len()).is_none());
	}

	#[test]
	fn resets_start_the_parser_over() {
		let mut h = Job::start(Grammar::Name(String::from("rust")), || {});
		h.push(0, Arc::from(vec![String::from("/* open")]));
		h.reset(0);
		h.push(0, Arc::from(vec![String::from("let x = 1;")]));
		until(&mut h, |h| h.spans(0, 1).is_some());
		let first = h.spans(0, 1).and_then(|s| s.first()).map(|s| s.0);
		assert_eq!(first, Some(Token::Keyword));
	}

	#[test]
	fn wait_all_returns_once_every_line_is_published() {
		let mut h = Job::start(Grammar::Name(String::from("ts")), || {});
		let lines = source(2 * BATCH + 5);
		h.push(0, Arc::from(lines.clone()));
		wait_all();
		assert!(!h.pending());
		h.sync();
		assert!(h.spans(0, lines.len() - 1).is_some());
	}

	#[test]
	fn a_missing_grammar_is_never_pending() {
		let h = Job::start(Grammar::Name(String::from("no-such-language")), || {});
		h.push(0, Arc::from(vec![String::from("x")]));
		wait_all();
		assert!(!h.pending());
	}

	#[test]
	fn dropping_cancels_the_job() {
		let batches = Arc::new(AtomicUsize::new(0));
		let counter = Arc::clone(&batches);
		let mut h = Job::start(Grammar::Path(String::from("a.ts")), move || {
			counter.fetch_add(1, Ordering::SeqCst);
		});
		let total = 500;
		h.push(0, Arc::from(source(total * BATCH)));
		until(&mut h, |h| h.spans(0, 0).is_some());
		let weak = Arc::downgrade(&h.shared);
		drop(h);
		let deadline = Instant::now() + Duration::from_secs(10);
		while weak.strong_count() > 0 {
			assert!(Instant::now() < deadline, "the thread kept running");
			std::thread::sleep(Duration::from_millis(2));
		}
		let done = batches.load(Ordering::SeqCst);
		assert!(done < total, "all {done} batches ran");
		std::thread::sleep(Duration::from_millis(50));
		assert_eq!(batches.load(Ordering::SeqCst), done);
	}
}
