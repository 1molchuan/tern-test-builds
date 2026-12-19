//! A small job queue: the golden fixture for code blocks.
//!
//! It exercises every token kind the highlighter knows: doc and line
//! comments, `/* block */` comments, keywords, types, lifetimes, generics,
//! attributes, macros, strings (plain, raw, byte, escaped), chars, numbers
//! (decimal, hex, binary, float, suffixed), operators and punctuation.

#![allow(dead_code)]

use std::{
	collections::{BTreeMap, HashMap, VecDeque},
	fmt::{self, Display},
	sync::{
		Arc, Mutex,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

/* A block comment
   spanning lines, with a /* nested */ part. */

/// How many jobs run at once.
pub const WORKERS: usize = 4;
/// The retry budget, in milliseconds.
pub const RETRY_MS: u64 = 1_500;
/// Flags packed into a byte.
const FLAGS: u8 = 0b1010_0101;
/// A mask in hex.
const MASK: u32 = 0xDEAD_BEEF;
/// A ratio.
static RATIO: f64 = 1.618_033_988_75e0;
/// Jobs created so far.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// What a job does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Task {
	/// Fetch a URL.
	Fetch { url: String, retries: u8 },
	/// Resize an image to a width.
	Resize(u32),
	/// Run a shell command.
	Shell(String),
	/// Nothing (a placeholder in tests).
	Noop,
}

/// Where a job stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
	/// Waiting in the queue.
	#[default]
	Queued,
	/// Running on a worker.
	Running,
	/// Finished; `true` when it succeeded.
	Done(bool),
}

/// One job.
#[derive(Debug)]
pub struct Job<'a> {
	/// Unique id.
	pub id:      u64,
	/// What to do.
	pub task:    Task,
	/// Where it stands.
	pub state:   State,
	/// Who asked.
	pub owner:   &'a str,
	/// When it was queued.
	pub queued:  Instant,
	/// Tags, in order.
	pub tags:    Vec<&'a str>,
}

impl<'a> Job<'a> {
	/// A queued job for `owner`.
	pub fn new(task: Task, owner: &'a str) -> Self {
		Self {
			id: NEXT.fetch_add(1, Ordering::Relaxed),
			task,
			state: State::Queued,
			owner,
			queued: Instant::now(),
			tags: Vec::new(),
		}
	}

	/// Adds a tag unless it is there.
	pub fn tag(mut self, tag: &'a str) -> Self {
		if !self.tags.contains(&tag) {
			self.tags.push(tag);
		}
		self
	}

	/// How long it has waited.
	pub fn waited(&self) -> Duration {
		self.queued.elapsed()
	}

	/// Whether it is finished.
	pub const fn is_done(&self) -> bool {
		matches!(self.state, State::Done(_))
	}
}

impl Display for Job<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let kind = match &self.task {
			Task::Fetch { url, .. } if url.starts_with("https://") => "fetch (tls)",
			Task::Fetch { .. } => "fetch",
			Task::Resize(w) if *w > 4096 => "resize (huge)",
			Task::Resize(_) => "resize",
			Task::Shell(_) => "shell",
			Task::Noop => "noop",
		};
		write!(f, "#{:<4} {kind:>12} by {}", self.id, self.owner)
	}
}

/// Why a job failed.
#[derive(Debug)]
pub enum Error {
	/// The queue is full.
	Full { capacity: usize },
	/// A worker panicked.
	Panicked(String),
	/// It took too long.
	Timeout(Duration),
}

impl std::error::Error for Error {}

impl Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Full { capacity } => write!(f, "queue full ({capacity} jobs)"),
			Self::Panicked(why) => write!(f, "worker panicked: {why:?}"),
			Self::Timeout(d) => write!(f, "timed out after {:.1}s", d.as_secs_f64()),
		}
	}
}

/// Something that runs tasks.
pub trait Runner: Send + Sync {
	/// Runs `task`; `Ok` with its output.
	fn run(&self, task: &Task) -> Result<String, Error>;

	/// A short name for logs.
	fn name(&self) -> &'static str {
		"runner"
	}
}

/// A runner that echoes.
pub struct Echo;

impl Runner for Echo {
	fn run(&self, task: &Task) -> Result<String, Error> {
		Ok(format!("{task:?}"))
	}
}

/// The queue.
pub struct Queue<'a, R: Runner + ?Sized = Echo> {
	/// Waiting jobs, oldest first.
	waiting:  VecDeque<Job<'a>>,
	/// Finished jobs by id.
	finished: BTreeMap<u64, Job<'a>>,
	/// Output by id.
	output:   HashMap<u64, String>,
	/// At most this many wait.
	capacity: usize,
	/// Who runs them.
	runner:   Arc<R>,
}

impl<'a, R> Queue<'a, R>
where
	R: Runner + ?Sized,
{
	/// An empty queue holding at most `capacity` jobs.
	pub fn with_capacity(runner: Arc<R>, capacity: usize) -> Self {
		Self {
			waiting: VecDeque::with_capacity(capacity),
			finished: BTreeMap::new(),
			output: HashMap::default(),
			capacity,
			runner,
		}
	}

	/// Queues `job`.
	///
	/// # Errors
	/// [`Error::Full`] when `capacity` jobs wait.
	pub fn push(&mut self, job: Job<'a>) -> Result<u64, Error> {
		if self.waiting.len() >= self.capacity {
			return Err(Error::Full { capacity: self.capacity });
		}
		let id = job.id;
		self.waiting.push_back(job);
		Ok(id)
	}

	/// Runs up to `n` jobs; returns how many succeeded.
	pub fn drain(&mut self, n: usize) -> usize {
		let mut ok = 0usize;
		for _ in 0..n {
			let Some(mut job) = self.waiting.pop_front() else {
				break;
			};
			job.state = State::Running;
			let result = self.runner.run(&job.task);
			let success = result.is_ok();
			if let Ok(out) = result {
				self.output.insert(job.id, out);
				ok += 1;
			}
			job.state = State::Done(success);
			self.finished.insert(job.id, job);
		}
		ok
	}

	/// The output of job `id`, if it succeeded.
	pub fn output(&self, id: u64) -> Option<&str> {
		self.output.get(&id).map(String::as_str)
	}

	/// Jobs still waiting.
	pub fn len(&self) -> usize {
		self.waiting.len()
	}

	/// Whether nothing waits.
	pub fn is_empty(&self) -> bool {
		self.waiting.is_empty()
	}
}

/// A shared, locked queue.
pub type Shared<'a> = Arc<Mutex<Queue<'a>>>;

/// Characters and escapes, for the highlighter.
fn literals() -> (char, char, &'static str, &'static [u8], &'static str) {
	let tab = '\t';
	let quote = '\'';
	let escaped = "line one\nline \"two\"\t\u{1F600} \\ end";
	let bytes = b"\x00\x7f bytes";
	let raw = r#"raw "string" with # signs"#;
	let _ = (tab, quote);
	(tab, quote, escaped, bytes, raw)
}

/// Integer and float forms.
fn numbers() -> [f64; 6] {
	let a = 42i32 as f64;
	let b = 0o755 as f64;
	let c = 3.25f32 as f64;
	let d = -1e-9;
	let e = u8::MAX as f64 / 2.0;
	let f = (FLAGS & 0x0F) as f64 + (MASK >> 28) as f64;
	[a, b, c, d, e, f * RATIO]
}

/// Operators, ranges and closures.
fn operators(xs: &[i64]) -> i64 {
	let sum: i64 = xs.iter().copied().filter(|&x| x % 2 == 0 || x < -10).sum();
	let max = xs.iter().max().copied().unwrap_or_default();
	let window = &xs[1..xs.len().saturating_sub(1)];
	let mut acc = sum << 2 | max ^ 0b11;
	acc += window.len() as i64;
	acc -= (acc != 0) as i64;
	acc *= if acc >= 0 && !window.is_empty() { 1 } else { -1 };
	acc
}

/// An async stand-in (no runtime here).
async fn later(ms: u64) -> Duration {
	Duration::from_millis(ms)
}

macro_rules! jobs {
	($owner:expr => $($task:expr),+ $(,)?) => {
		vec![$(Job::new($task, $owner)),+]
	};
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn drains_in_order() {
		let mut q = Queue::with_capacity(Arc::new(Echo), 8);
		for job in jobs!("ci" => Task::Noop, Task::Resize(640), Task::Shell("ls".into())) {
			q.push(job).unwrap();
		}
		assert_eq!(q.drain(10), 3);
		assert!(q.is_empty(), "every job ran");
	}

	#[test]
	fn refuses_when_full() {
		let mut q = Queue::with_capacity(Arc::new(Echo), 1);
		q.push(Job::new(Task::Noop, "a")).unwrap();
		let err = q.push(Job::new(Task::Noop, "b")).unwrap_err();
		assert_eq!(err.to_string(), "queue full (1 jobs)");
	}
}

fn main() {
	let runner: Arc<dyn Runner> = Arc::new(Echo);
	let mut queue: Queue<'_, dyn Runner> = Queue::with_capacity(runner, WORKERS * 4);
	let owners = ["ada", "grace", "linus"];
	for (i, owner) in owners.iter().enumerate() {
		let task = match i {
			0 => Task::Fetch { url: "https://example.com/data.json".to_owned(), retries: 3 },
			1 => Task::Resize(1 << 11),
			_ => Task::Shell(String::from("cargo build --release")),
		};
		let _ = queue.push(Job::new(task, owner).tag("demo"));
	}
	let ok = queue.drain(usize::MAX);
	println!("{ok}/{} jobs succeeded; literals: {:?}", owners.len(), literals());
	eprintln!("numbers: {:?}, ops: {}", numbers(), operators(&[1, -12, 4, 7, 10]));
	let _unused = later(RETRY_MS);
}
