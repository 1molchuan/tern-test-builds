//! The omp child Carly runs: `omp --mode rpc`, one JSON object per line each
//! way.
//!
//! [`Process::start`] returns at once: a starter thread resolves the command
//! (the [`Launcher`] may block on a login shell), spawns it and then writes
//! every line [`Process::send`] queued, in order, to its stdin. A reader
//! thread parses stdout into frames and wakes the window; [`Process::take`]
//! drains them on the window's thread. Dropping the handle closes stdin
//! (omp ends its live session and exits) and kills the child if it is still
//! there after [`GRACE`].

use std::{
	collections::VecDeque,
	io::{BufRead as _, BufReader, Write as _},
	path::PathBuf,
	process::{Child, Command, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::Value;

/// Pokes the window's thread to call [`Process::take`] (the runtime's wake).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Builds the omp command: the program and its environment (Carly adds the
/// arguments, the directory and the pipes). Runs on the starter thread: it
/// may block, as finding omp on a login shell's `PATH` does.
pub type Launcher = Arc<dyn Fn() -> Result<Command, String> + Send + Sync>;

/// How long a dropped child gets to exit after its stdin closes.
pub const GRACE: Duration = Duration::from_secs(3);

/// The stderr lines kept to say why a child ended.
const STDERR_LINES: usize = 20;

/// A running (or starting) `omp --mode rpc`.
pub struct Process {
	/// Lines for its stdin, written by the starter thread.
	out:    crossbeam_channel::Sender<String>,
	/// What the reader and starter threads hand over.
	shared: Arc<Shared>,
}

/// Shared with the threads.
struct Shared {
	/// Frames and the end.
	inbox:   Mutex<Inbox>,
	/// The child, once spawned (taken on drop).
	child:   Mutex<Option<Child>>,
	/// Pokes the window.
	wake:    Wake,
	/// Set when the handle drops: the writer stops, leaving queued lines
	/// unsent.
	dropped: AtomicBool,
}

/// What the child said since the last [`Process::take`].
#[derive(Default)]
struct Inbox {
	/// Parsed stdout lines, in order.
	frames: VecDeque<Value>,
	/// Why it ended; `Some` once it has (or could not start).
	ended:  Option<String>,
}

/// What [`Process::take`] drains.
#[derive(Debug, Default)]
pub struct Taken {
	/// Frames, in the order omp wrote them.
	pub frames: Vec<Value>,
	/// Why the child ended, once it has: the frames before it still count.
	pub ended:  Option<String>,
}

impl Process {
	/// Starts `omp` (from `launcher`) with `args` in `cwd`; `wake` is called
	/// whenever frames arrive or the child ends.
	pub fn start(launcher: Launcher, args: Vec<String>, cwd: PathBuf, wake: Wake) -> Self {
		let (out, lines) = crossbeam_channel::unbounded::<String>();
		let shared = Arc::new(Shared {
			inbox: Mutex::new(Inbox::default()),
			child: Mutex::new(None),
			wake,
			dropped: AtomicBool::new(false),
		});
		let starter = Arc::clone(&shared);
		let started = thread::Builder::new()
			.name(String::from("carly-omp"))
			.spawn(move || {
				if let Err(why) = run(&starter, &launcher, &args, &cwd, &lines) {
					starter.end(why);
				}
			});
		if let Err(e) = started {
			shared.end(format!("cannot start omp: {e}"));
		}
		Self { out, shared }
	}

	/// Queues `frame` for omp's stdin.
	pub fn send(&self, frame: &Value) {
		let mut line = frame.to_string();
		line.push('\n');
		// The starter thread is gone only once the child ended, which the
		// inbox reports.
		let _ = self.out.send(line);
	}

	/// The frames since the last call, and the end once it came.
	pub fn take(&self) -> Taken {
		let mut inbox = self.shared.inbox.lock();
		Taken { frames: inbox.frames.drain(..).collect(), ended: inbox.ended.clone() }
	}
}

impl Drop for Process {
	fn drop(&mut self) {
		// The writer ends at its next line, or once `out` goes with the
		// handle, and closes stdin; a writer stuck on a full pipe is unstuck
		// by the kill.
		self.shared.dropped.store(true, Ordering::Release);
		let child = self.shared.child.lock().take();
		if let Some(child) = child {
			let _ = thread::Builder::new()
				.name(String::from("carly-omp-reap"))
				.spawn(move || reap(child));
		}
	}
}

/// Waits up to [`GRACE`] for `child` to exit, then kills it.
fn reap(mut child: Child) {
	let deadline = Instant::now() + GRACE;
	while Instant::now() < deadline {
		if !matches!(child.try_wait(), Ok(None)) {
			return;
		}
		thread::sleep(Duration::from_millis(50));
	}
	let _ = child.kill();
	let _ = child.wait();
}

impl Shared {
	/// Records the end (the first reason wins) and wakes the window.
	fn end(&self, why: String) {
		self.inbox.lock().ended.get_or_insert(why);
		(self.wake)();
	}
}

/// The starter thread: spawns omp, starts its readers, then writes `lines`
/// to its stdin until the handle drops or the pipe breaks.
fn run(
	shared: &Arc<Shared>,
	launcher: &Launcher,
	args: &[String],
	cwd: &PathBuf,
	lines: &crossbeam_channel::Receiver<String>,
) -> Result<(), String> {
	let mut command = launcher()?;
	command
		.args(args)
		.current_dir(cwd)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	let mut child = command
		.spawn()
		.map_err(|e| format!("cannot run omp: {e}"))?;
	let (Some(mut stdin), Some(stdout), Some(stderr)) =
		(child.stdin.take(), child.stdout.take(), child.stderr.take())
	else {
		let _ = child.kill();
		let _ = child.wait();
		return Err(String::from("omp's pipes are missing"));
	};
	tracing::debug!(pid = child.id(), "carly's omp started");
	*shared.child.lock() = Some(child);
	let said = thread::Builder::new()
		.name(String::from("carly-omp-stderr"))
		.spawn(move || {
			let mut kept = VecDeque::with_capacity(STDERR_LINES);
			for line in BufReader::new(stderr).lines().map_while(Result::ok) {
				if kept.len() == STDERR_LINES {
					kept.pop_front();
				}
				kept.push_back(line);
			}
			kept
		})
		.map_err(|e| format!("cannot start omp: {e}"))?;
	let reader = Arc::clone(shared);
	thread::Builder::new()
		.name(String::from("carly-omp-reader"))
		.spawn(move || {
			let mut ready = false;
			for line in BufReader::new(stdout).lines().map_while(Result::ok) {
				let Ok(frame) = serde_json::from_str::<Value>(&line) else {
					tracing::warn!(bytes = line.len(), "carly's omp printed a line that is not JSON");
					continue;
				};
				ready |= frame.get("type").and_then(Value::as_str) == Some("ready");
				reader.inbox.lock().frames.push_back(frame);
				(reader.wake)();
			}
			let said = said.join().unwrap_or_default();
			reader.end(exit_reason(ready, &said));
		})
		.map_err(|e| format!("cannot start omp: {e}"))?;
	while let Ok(line) = lines.recv() {
		if shared.dropped.load(Ordering::Acquire) {
			break;
		}
		if stdin
			.write_all(line.as_bytes())
			.and_then(|()| stdin.flush())
			.is_err()
		{
			// The reader reports the end with omp's own words.
			break;
		}
	}
	// The child ended, or the handle dropped before it could take the child:
	// stdin closes here and the child is reaped either way.
	drop(stdin);
	let child = shared.child.lock().take();
	if let Some(child) = child {
		reap(child);
	}
	Ok(())
}

/// Why a child's output ended, from the last lines of its stderr: the first
/// meaningful one, with what to do when it never got ready.
fn exit_reason(ready: bool, said: &VecDeque<String>) -> String {
	let line = said
		.iter()
		.map(|line| line.trim())
		.find(|line| !line.is_empty())
		.map(|line| line.strip_prefix("Error: ").unwrap_or(line));
	match (ready, line) {
		(true, Some(line)) => format!("omp stopped: {line}"),
		(true, None) => String::from("omp stopped"),
		(false, line) => format!(
			"omp could not start{}; Carly needs an omp with RPC mode (`omp update`)",
			line.map_or_default(|line| format!(": {line}"))
		),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exit_reason_names_the_first_said_line_and_the_fix_before_ready() {
		let said: VecDeque<String> = ["", "Error: unknown flag --mode", "usage"]
			.into_iter()
			.map(String::from)
			.collect();
		assert_eq!(
			exit_reason(false, &said),
			"omp could not start: unknown flag --mode; Carly needs an omp with RPC mode (`omp \
			 update`)"
		);
		assert_eq!(exit_reason(true, &said), "omp stopped: unknown flag --mode");
		assert_eq!(exit_reason(true, &VecDeque::new()), "omp stopped");
	}
}
