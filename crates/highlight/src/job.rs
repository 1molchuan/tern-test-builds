//! Background syntax highlighting for progressively rendered views.
//!
//! A [`Job`] is fed with up to two streams of lines (a diff's old and new
//! side, or one file) and highlighted by a few jobs of the shared user pool
//! (`stencil_thread::pool`) draining one run queue every job shares, started
//! on demand and bounded by the available parallelism. A drainer runs one
//! batch of [`BATCH`] lines of a job (alternating between its streams),
//! publishes it
//! as one shared slice of per-line spans and wakes the window, then puts
//! the job back at the end of the run queue, so a huge file never starves a
//! small one. The view pulls what arrived with [`Job::sync`] and re-renders
//! only the rows that gained spans. Lines can keep arriving while it runs
//! (a streaming diff), and dropping the handle cancels it after the batch in
//! progress. Every job started on a thread is registered there, so
//! [`wait_all`] can block until they are caught up (offscreen captures).

use std::{
	cell::RefCell,
	collections::VecDeque,
	ops::Range,
	sync::{Arc, LazyLock, Weak},
};

use parking_lot::{Condvar, Mutex};
use stencil_thread::{Qos, Wake};

use super::{Grammar, HighlightStream, Lang, Spans};

/// Lines highlighted per batch.
const BATCH: usize = 400;

/// Streams per job: old and new side (a file uses the first).
const STREAMS: usize = 2;

/// Input for one stream.
#[derive(Clone, Debug)]
enum Piece {
	/// Lines, continuing the stream.
	Lines(Arc<[String]>),
	/// Borrowed line slices of one source snapshot; no per-line strings.
	Source(Arc<str>, Arc<[Range<usize>]>),
	/// A discontinuity (a hunk boundary): parser state starts over.
	Reset,
}

/// A part of a batch: some lines of a queued chunk, or a reset.
enum Part {
	/// `lines[range]`.
	Lines(Arc<[String]>, Range<usize>),
	/// A batch of source-backed lines.
	Source(Arc<str>, Arc<[Range<usize>]>, Range<usize>),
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
				Piece::Source(text, rows) => {
					let end = rows.len().min(self.taken + BATCH - lines);
					parts.push(Part::Source(Arc::clone(text), Arc::clone(rows), self.taken..end));
					lines += end - self.taken;
					if end == rows.len() {
						self.queue.pop_front();
						self.taken = 0;
					} else {
						self.taken = end;
					}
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

/// Most drainers, whatever the parallelism.
const DRAINERS: usize = 4;

/// The state shared with the drainers.
struct State {
	/// Both streams.
	streams:  [Stream; STREAMS],
	/// The handle dropped: the job stops.
	canceled: bool,
	/// Batches published since the view last synced.
	fresh:    bool,
	/// A drainer holds a taken batch it has not published yet.
	busy:     bool,
	/// The job is in the run queue or on a drainer; input pushed meanwhile
	/// needs no scheduling.
	queued:   bool,
	/// The job stopped (no grammar, canceled, or its batch panicked): queued
	/// input stays unhighlighted.
	exited:   bool,
}

impl State {
	/// Whether queued input still waits for spans.
	fn pending(&self) -> bool {
		!self.exited && (self.busy || self.has_input())
	}

	/// Whether any stream has input not yet taken.
	fn has_input(&self) -> bool {
		self.streams.iter().any(|s| !s.queue.is_empty())
	}

	/// Stops the job for good; waiters see it idle.
	fn exit(&mut self, idle: &Condvar) {
		self.exited = true;
		self.queued = false;
		idle.notify_all();
	}
}

/// What only the drainer running a job touches.
struct Engine {
	/// The grammar, resolved on the first batch.
	grammar: Grammar,
	/// The resolved grammar and each stream's parser state.
	parsers: Option<(Lang, [HighlightStream; STREAMS])>,
	/// The stream to try first next batch.
	turn:    usize,
}

#[expect(clippy::non_send_fields_in_send_ty, reason = "see the safety comment")]
// SAFETY: the parsers' syntect `ParseState`s are `!Send` only through the
// Oniguruma `Region` of a backreferencing context's captures: a plain heap
// block each state owns exclusively, with no thread affinity and no interior
// mutability (the tracker's checkpoints rely on the same). An engine sits
// behind its job's mutex, so the one drainer running the job moves it.
unsafe impl Send for Engine {}

/// A job as the UI thread and the drainers share it.
struct Shared {
	/// Queues and results.
	state:  Mutex<State>,
	/// Signaled when the job stops being [`State::pending`].
	idle:   Condvar,
	/// Parser state; held by the one drainer running the job, never by the
	/// UI thread.
	engine: Mutex<Engine>,
	/// Woken after each published batch.
	wake:   Wake,
}

impl Shared {
	/// Blocks until no queued input waits for spans.
	fn wait_idle(&self) {
		let mut state = self.state.lock();
		while state.pending() {
			self.idle.wait(&mut state);
		}
	}

	/// Highlights and publishes the job's next batch; whether it has more
	/// input (it stays queued and goes back to the run queue).
	fn step(&self) -> bool {
		let mut engine = self.engine.lock();
		let Engine { grammar, parsers, turn } = &mut *engine;
		let (lang, parsers) = if let Some((lang, parsers)) = parsers {
			(*lang, parsers)
		} else {
			let Some(lang) = grammar.resolve() else {
				tracing::debug!(?grammar, "no grammar, the job leaves its lines plain");
				self.state.lock().exit(&self.idle);
				return false;
			};
			let (_, parsers) =
				parsers.insert((lang, std::array::from_fn(|_| HighlightStream::new(Some(lang)))));
			(lang, parsers)
		};
		let (stream, start, parts) = {
			let mut state = self.state.lock();
			if state.canceled {
				state.exit(&self.idle);
				return false;
			}
			// Alternate between the streams that have input.
			let ready = (0..STREAMS)
				.map(|i| (*turn + i) % STREAMS)
				.find(|&i| !state.streams[i].queue.is_empty());
			let Some(stream) = ready else {
				state.queued = false;
				self.idle.notify_all();
				return false;
			};
			let (start, parts) = state.streams[stream].take();
			state.busy = true;
			(stream, start, parts)
		};
		*turn = (stream + 1) % STREAMS;
		let span = tracing::trace_span!(
			"highlight_batch",
			stream,
			start,
			lines = parts
				.iter()
				.map(|p| match p {
					Part::Lines(_, range) | Part::Source(_, _, range) => range.len(),
					Part::Reset => 0,
				})
				.sum::<usize>()
		)
		.entered();
		let mut spans: Vec<Spans> = Vec::new();
		for part in parts {
			match part {
				Part::Reset => parsers[stream] = HighlightStream::new(Some(lang)),
				Part::Source(source, rows, range) => {
					let rows = &rows[range];
					let mut text = String::with_capacity(rows.iter().map(|r| r.len() + 1).sum());
					for row in rows {
						text.push_str(&source[row.clone()]);
						text.push('\n');
					}
					let mut got = parsers[stream].push(&text);
					got.resize_with(rows.len(), Vec::new);
					spans.extend(got);
				},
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
		drop(engine);
		// Built before taking the lock the UI thread queues input under.
		let batch: Option<Arc<[Spans]>> = (!spans.is_empty()).then(|| Arc::from(spans));
		let mut state = self.state.lock();
		state.busy = false;
		if state.canceled {
			state.exit(&self.idle);
			return false;
		}
		let published = batch.is_some();
		if let Some(batch) = batch {
			state.streams[stream].out.push((start, batch));
			state.fresh = true;
		}
		let more = state.has_input();
		state.queued = more;
		if !more {
			self.idle.notify_all();
		}
		drop(state);
		if published {
			self.wake.wake();
		}
		more
	}
}

/// The run queue every job shares.
struct Queue {
	/// Jobs with input to highlight, each at most once, in turn order; a
	/// dropped job's entry is skipped.
	jobs:     VecDeque<Weak<Shared>>,
	/// Pool jobs draining the queue ([`drain`]).
	drainers: usize,
}

/// The run queue, empty until the first job has input.
static QUEUE: Mutex<Queue> = Mutex::new(Queue { jobs: VecDeque::new(), drainers: 0 });

/// Most drainers at once: half the cores, at least one and at most
/// [`DRAINERS`], so highlighting a huge file leaves the rest of the user
/// pool to other work.
static LIMIT: LazyLock<usize> = LazyLock::new(|| {
	std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, DRAINERS))
});

/// Puts a job that just got input at the end of the run queue, starting a
/// drainer in the user pool (the user is reading the lines) while there are
/// fewer than [`LIMIT`].
fn schedule(job: Weak<Shared>) {
	let mut queue = QUEUE.lock();
	queue.jobs.push_back(job);
	if queue.drainers >= *LIMIT {
		return;
	}
	queue.drainers += 1;
	drop(queue);
	stencil_thread::pool(Qos::User).spawn(drain);
}

/// A drainer: runs the queued jobs one batch at a time, round-robin, until
/// the queue is empty.
fn drain() {
	let _drainer = Drainer;
	// The job just run, while it has more input: back to the end of the
	// run queue, behind the jobs that waited meanwhile.
	let mut again: Option<Weak<Shared>> = None;
	loop {
		let job = {
			let mut queue = QUEUE.lock();
			queue.jobs.extend(again.take());
			let Some(job) = queue.jobs.pop_front() else {
				// Under the lock: a job scheduled from now on starts another.
				queue.drainers -= 1;
				return;
			};
			job
		};
		let Some(job) = job.upgrade() else {
			continue;
		};
		let _running = Running(&job);
		if job.step() {
			again = Some(Arc::downgrade(&job));
		}
	}
}

/// Hands an unwinding drainer's place to a new one while jobs wait, so
/// the queue keeps draining.
struct Drainer;

impl Drop for Drainer {
	fn drop(&mut self) {
		if !std::thread::panicking() {
			return;
		}
		let mut queue = QUEUE.lock();
		if queue.jobs.is_empty() {
			queue.drainers -= 1;
			return;
		}
		drop(queue);
		stencil_thread::pool(Qos::User).spawn(drain);
	}
}

/// Stops a job whose batch panicked, so nothing waits for it forever.
struct Running<'a>(&'a Shared);

impl Drop for Running<'_> {
	fn drop(&mut self) {
		if std::thread::panicking() {
			let mut state = self.0.state.lock();
			state.busy = false;
			state.exit(&self.0.idle);
		}
	}
}

thread_local! {
	/// The jobs started on this thread, for [`wait_all`].
	static JOBS: RefCell<Vec<Weak<Shared>>> = const { RefCell::new(Vec::new()) };
}

/// Blocks until every live job started on this thread has highlighted all
/// its queued input; whether any still has its [`Job`] handle (its owner has
/// spans to pull).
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

/// A highlight job; dropping it cancels the job.
pub struct Job {
	/// Shared with the pool.
	shared: Arc<Shared>,
	/// Batches pulled by [`Self::sync`], per stream.
	seen:   [Vec<Batch>; STREAMS],
}

impl Job {
	/// Starts highlighting with `grammar` (resolved on a drainer); without a
	/// grammar nothing gets spans. `wake` is woken after each published batch.
	pub fn start(grammar: Grammar, wake: Wake) -> Self {
		let shared = Arc::new(Shared {
			state: Mutex::new(State {
				streams:  Default::default(),
				canceled: false,
				fresh:    false,
				busy:     false,
				queued:   false,
				exited:   false,
			}),
			idle: Condvar::new(),
			engine: Mutex::new(Engine { grammar, parsers: None, turn: 0 }),
			wake,
		});
		JOBS.with_borrow_mut(|jobs| jobs.push(Arc::downgrade(&shared)));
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

	/// Queues source-backed lines without making one heap string per line.
	pub fn push_source(&self, stream: usize, source: Arc<str>, rows: Arc<[Range<usize>]>) {
		if !rows.is_empty() {
			self.queue(stream, Piece::Source(source, rows));
		}
	}

	/// Queues a discontinuity on `stream`: later lines parse from scratch.
	pub fn reset(&self, stream: usize) {
		self.queue(stream, Piece::Reset);
	}

	/// Queues one piece, handing the job to the run queue unless it is
	/// already there.
	fn queue(&self, stream: usize, piece: Piece) {
		let mut state = self.shared.state.lock();
		state.streams[stream].queue.push_back(piece);
		let schedule = !state.queued && !state.exited;
		state.queued |= schedule;
		drop(state);
		if schedule {
			self::schedule(Arc::downgrade(&self.shared));
		}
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
	}
}

#[cfg(test)]
mod tests {
	use std::{
		sync::atomic::{AtomicUsize, Ordering},
		time::{Duration, Instant},
	};

	use super::*;
	use crate::{Token, lookup};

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
		let lines = source(3 * BATCH + 17);
		let want = one_pass(&lines);
		let mut h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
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
	fn source_backed_batches_keep_absolute_ranges_and_mixed_stream_context() {
		let lines = source(3 * BATCH + 17);
		let want = one_pass(&lines);
		let prefix = "not part of the code\n";
		let text: Arc<str> = Arc::from(format!("{prefix}{}\nnot code either", lines.join("\n")));
		let mut at = prefix.len();
		let rows: Vec<_> = lines
			.iter()
			.map(|line| {
				let row = at..at + line.len();
				at = row.end + 1;
				row
			})
			.collect();
		let mut h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
		h.push_source(1, Arc::clone(&text), Arc::from(&rows[..5]));
		h.push(1, Arc::from(lines[5..=BATCH].to_vec()));
		h.push_source(1, text, Arc::from(&rows[BATCH + 1..]));
		until(&mut h, |h| h.spans(1, lines.len() - 1).is_some());
		for (i, want) in want.iter().enumerate() {
			assert_eq!(h.spans(1, i), Some(want), "source-backed line {i}");
		}
		assert!(h.spans(0, 0).is_none());
	}

	#[test]
	fn a_push_after_the_job_caught_up_continues_its_parse() {
		let lines = source(BATCH + 50);
		let want = one_pass(&lines);
		let text: Arc<str> = Arc::from(lines.join("\n"));
		let mut at = 0;
		let rows: Vec<_> = lines
			.iter()
			.map(|line| {
				let row = at..at + line.len();
				at = row.end + 1;
				row
			})
			.collect();
		// The template literal opens in the first push and closes in the second.
		let split = BATCH - 1;
		let mut h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
		h.push_source(0, Arc::clone(&text), Arc::from(&rows[..split]));
		until(&mut h, |h| h.spans(0, split - 1).is_some());
		assert!(!h.pending());
		h.push_source(0, text, Arc::from(&rows[split..]));
		until(&mut h, |h| h.spans(0, lines.len() - 1).is_some());
		for (i, want) in want.iter().enumerate() {
			assert_eq!(h.spans(0, i), Some(want), "line {i}");
		}
	}

	#[test]
	fn resets_start_the_parser_over() {
		let mut h = Job::start(Grammar::Name(String::from("rust")), Wake::Noop);
		h.push(0, Arc::from(vec![String::from("/* open")]));
		h.reset(0);
		h.push(0, Arc::from(vec![String::from("let x = 1;")]));
		until(&mut h, |h| h.spans(0, 1).is_some());
		let first = h.spans(0, 1).and_then(|s| s.first()).map(|s| s.0);
		assert_eq!(first, Some(Token::Keyword));
	}

	#[test]
	fn wait_all_returns_once_every_line_is_published() {
		let mut h = Job::start(Grammar::Name(String::from("ts")), Wake::Noop);
		let lines = source(2 * BATCH + 5);
		h.push(0, Arc::from(lines.clone()));
		wait_all();
		assert!(!h.pending());
		h.sync();
		assert!(h.spans(0, lines.len() - 1).is_some());
	}

	#[test]
	fn a_missing_grammar_is_never_pending() {
		let h = Job::start(Grammar::Name(String::from("no-such-language")), Wake::Noop);
		h.push(0, Arc::from(vec![String::from("x")]));
		wait_all();
		assert!(!h.pending());
	}

	/// TypeScript highlighting of `lines` in one pass.
	fn one_pass(lines: &[String]) -> Vec<Spans> {
		let mut whole = String::new();
		for l in lines {
			whole.push_str(l);
			whole.push('\n');
		}
		HighlightStream::new(lookup("ts")).push(&whole)
	}

	#[test]
	fn many_concurrent_jobs_complete_on_a_bounded_pool() {
		let lines: Arc<[String]> = Arc::from(source(BATCH + 10));
		let want = one_pass(&lines);
		let mut jobs: Vec<Job> = (0..64)
			.map(|i| {
				let h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
				h.push(i % STREAMS, Arc::clone(&lines));
				h
			})
			.collect();
		wait_all();
		let drainers = QUEUE.lock().drainers;
		assert!(drainers <= *LIMIT, "{drainers} drainers");
		for (i, h) in jobs.iter_mut().enumerate() {
			assert!(!h.pending(), "job {i}");
			h.sync();
			for (line, want) in want.iter().enumerate() {
				assert_eq!(h.spans(i % STREAMS, line), Some(want), "job {i} line {line}");
			}
		}
	}

	#[test]
	fn a_small_job_finishes_before_huge_ones_saturating_the_pool() {
		let huge: Arc<[String]> = Arc::from(source(100 * BATCH));
		let jobs: Vec<Job> = (0..=*LIMIT)
			.map(|_| {
				let h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
				h.push(0, Arc::clone(&huge));
				h
			})
			.collect();
		let mut small = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
		small.push(0, Arc::from(source(BATCH + 10)));
		until(&mut small, |h| !h.pending());
		for (i, h) in jobs.iter().enumerate() {
			assert!(h.pending(), "huge job {i} finished first");
		}
	}

	#[test]
	fn dropped_jobs_stop_consuming_the_pool() {
		let batches = Arc::new(AtomicUsize::new(0));
		let total = 200;
		let lines: Arc<[String]> = Arc::from(source(total * BATCH));
		let mut jobs: Vec<Job> = (0..=*LIMIT)
			.map(|_| {
				let counter = Arc::clone(&batches);
				let h = Job::start(
					Grammar::Path(String::from("a.ts")),
					Wake::new(move || {
						counter.fetch_add(1, Ordering::SeqCst);
					}),
				);
				h.push(0, Arc::clone(&lines));
				h
			})
			.collect();
		until(&mut jobs[0], |h| h.spans(0, 0).is_some());
		let weak: Vec<Weak<Shared>> = jobs.iter().map(|h| Arc::downgrade(&h.shared)).collect();
		drop(jobs);
		let deadline = Instant::now() + Duration::from_secs(10);
		while weak.iter().any(|w| w.strong_count() > 0) {
			assert!(Instant::now() < deadline, "a dropped job kept running");
			std::thread::sleep(Duration::from_millis(2));
		}
		let done = batches.load(Ordering::SeqCst);
		assert!(done < total, "all {done} batches ran");
		std::thread::sleep(Duration::from_millis(50));
		assert_eq!(batches.load(Ordering::SeqCst), done);
		// The pool is free for the next job.
		let h = Job::start(Grammar::Path(String::from("a.ts")), Wake::Noop);
		h.push(0, Arc::from(source(BATCH + 10)));
		wait_all();
		assert!(!h.pending());
	}
}
