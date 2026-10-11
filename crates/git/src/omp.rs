//! omp as a long-lived inference server: one `omp auth-gateway stdio` child
//! speaking JSON lines, shared by every AI request of a window.
//!
//! [`Omp::post`] writes `{"id", "path", "body"}` to the child's stdin and
//! waits for the `{"id", "status", "body"}` line carrying the same id;
//! requests from any number of threads run concurrently in the one process,
//! which brings the user's omp sign-ins, model roles and fallback chains.
//! The child starts on the first request and again after it exits; it is
//! stopped once it has had nothing in flight for [`IDLE`] (it holds about
//! half a gigabyte) and when the last handle drops. It starts from the
//! command a [`Launcher`] builds (Tern's finds the user's omp), in an empty
//! directory so no project's omp settings apply. [`Local`] is it as the
//! window's AI [`Gateway`].

use std::{
	collections::{HashMap, HashSet, VecDeque},
	fmt,
	io::{BufRead as _, BufReader, Write as _},
	process::{Child, ChildStdin, Command, Stdio},
	sync::{
		Arc, Weak,
		atomic::{AtomicU64, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::ai::Gateway;

/// How long the child may sit with nothing in flight before it is stopped.
pub const IDLE: Duration = Duration::from_mins(5);

/// How often an idle child is looked at.
const IDLE_CHECK: Duration = Duration::from_secs(15);

/// The stderr lines kept to say why a child ended.
const STDERR_LINES: usize = 20;

/// Builds the omp command; `None` when no omp is installed.
///
/// It sets the program, its environment and how it is spawned; the server
/// adds the arguments, the directory and the pipes. It runs on the thread
/// about to start omp and may block, as finding omp on a login shell's `PATH`
/// does.
pub type Launcher = fn() -> Option<Command>;

/// A failed request to omp.
#[derive(Debug, thiserror::Error)]
pub enum OmpError {
	/// No omp installed: the [`Launcher`] found none.
	#[error("omp not found: AI help runs through omp, install it from omp.sh")]
	Missing,
	/// The child could not be started or written to.
	#[error("cannot run omp: {0}")]
	Start(std::io::Error),
	/// The child ended before answering (why, from its stderr).
	#[error("{0}")]
	Exited(String),
	/// No answer within the request's deadline.
	#[error("omp did not answer within {} s", .0.as_secs())]
	Timeout(Duration),
	/// omp answered with an error status (the provider's or gateway's message).
	#[error("omp: {message}")]
	Status {
		/// HTTP-style status.
		status:  u16,
		/// What went wrong.
		message: String,
	},
}

/// What a request gets: the response body, or why not.
type Answer = Result<Value, OmpError>;

/// A handle on the window's omp inference server; clones share the child.
#[derive(Clone)]
pub struct Omp(Arc<Shared>);

/// What every handle shares.
struct Shared {
	/// Builds the command omp starts from.
	launcher: Launcher,
	/// The running child, if any.
	process:  Mutex<Option<Process>>,
	/// The next request id.
	next:     AtomicU64,
}

/// One running `omp auth-gateway stdio`.
struct Process {
	/// The child (killed and reaped on drop).
	child: Child,
	/// Its request pipe.
	stdin: ChildStdin,
	/// Shared with its output reader and idle check.
	inbox: Arc<Mutex<Inbox>>,
}

/// A child's requests in flight and how it stands.
struct Inbox {
	/// Requests awaiting their answer, by id.
	waiting: HashMap<u64, crossbeam_channel::Sender<Answer>>,
	/// Why the child's output ended; `Some` once it has.
	ended:   Option<String>,
	/// Whether it printed its ready line.
	ready:   bool,
	/// When a request was last sent or answered.
	active:  Instant,
}

impl Omp {
	/// A handle that starts omp on its first request.
	pub fn new(launcher: Launcher) -> Self {
		Self(Arc::new(Shared { launcher, process: Mutex::new(None), next: AtomicU64::new(1) }))
	}

	/// `POST`s `body` to `path` (`/v1/chat/completions`, …); the response
	/// body. Blocks until the answer or `timeout`; starts omp first when it
	/// is not running.
	///
	/// # Errors
	/// [`OmpError::Missing`] or [`OmpError::Start`] when omp cannot be run,
	/// [`OmpError::Exited`] when it ends before answering,
	/// [`OmpError::Timeout`] past `timeout`, [`OmpError::Status`] when it
	/// answers with an error.
	pub fn post(&self, path: &str, body: &Value, timeout: Duration) -> Answer {
		let id = self.0.next.fetch_add(1, Ordering::Relaxed);
		let mut line = json!({ "id": id, "path": path, "body": body }).to_string();
		line.push('\n');
		let (sender, answer) = crossbeam_channel::bounded(1);
		let inbox = {
			let mut slot = self.0.process.lock();
			if slot
				.as_ref()
				.is_some_and(|p| p.inbox.lock().ended.is_some())
			{
				*slot = None;
			}
			let process = match slot.take() {
				Some(process) => process,
				None => self.start()?,
			};
			let process = slot.insert(process);
			{
				let mut inbox = process.inbox.lock();
				inbox.waiting.insert(id, sender);
				inbox.active = Instant::now();
			}
			if let Err(error) = process.stdin.write_all(line.as_bytes()) {
				// Its output reader answers anything else in flight once it ends.
				process.inbox.lock().waiting.remove(&id);
				*slot = None;
				return Err(OmpError::Start(error));
			}
			Arc::clone(&process.inbox)
		};
		let result = answer.recv_timeout(timeout);
		if result.is_err() {
			inbox.lock().waiting.remove(&id);
		}
		result.unwrap_or(Err(OmpError::Timeout(timeout)))
	}

	/// Starts omp, its output and stderr readers and its idle check.
	fn start(&self) -> Result<Process, OmpError> {
		let mut command = (self.0.launcher)().ok_or(OmpError::Missing)?;
		// omp reads project settings from its working directory; an empty one has
		// none.
		let dir = std::env::temp_dir().join("stencil-git-ai");
		std::fs::create_dir_all(&dir).map_err(OmpError::Start)?;
		command
			.args(["auth-gateway", "stdio"])
			.current_dir(&dir)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		let mut child = command.spawn().map_err(OmpError::Start)?;
		let (Some(stdin), Some(stdout), Some(stderr)) =
			(child.stdin.take(), child.stdout.take(), child.stderr.take())
		else {
			let _ = child.kill();
			let _ = child.wait();
			return Err(OmpError::Start(std::io::Error::other("omp's pipes are missing")));
		};
		tracing::debug!(
			pid = child.id(),
			program = %command.get_program().display(),
			"omp inference server started"
		);
		let inbox = Arc::new(Mutex::new(Inbox {
			waiting: HashMap::new(),
			ended:   None,
			ready:   false,
			active:  Instant::now(),
		}));
		let said = thread::Builder::new()
			.name(String::from("omp-stderr"))
			.spawn(move || {
				let mut lines = VecDeque::with_capacity(STDERR_LINES);
				for line in BufReader::new(stderr).lines().map_while(Result::ok) {
					if lines.len() == STDERR_LINES {
						lines.pop_front();
					}
					lines.push_back(line);
				}
				lines
			})
			.map_err(OmpError::Start)?;
		let reader_inbox = Arc::clone(&inbox);
		thread::Builder::new()
			.name(String::from("omp-reader"))
			.spawn(move || {
				for line in BufReader::new(stdout).lines().map_while(Result::ok) {
					deliver(&reader_inbox, &line);
				}
				let said = said.join().unwrap_or_default();
				let mut inbox = reader_inbox.lock();
				let why = exit_reason(inbox.ready, &said);
				tracing::debug!(reason = %why, "omp inference server ended");
				for (_, waiting) in inbox.waiting.drain() {
					let _ = waiting.send(Err(OmpError::Exited(why.clone())));
				}
				inbox.ended = Some(why);
			})
			.map_err(OmpError::Start)?;
		let (shared, watched) = (Arc::downgrade(&self.0), Arc::clone(&inbox));
		thread::Builder::new()
			.name(String::from("omp-idle"))
			.spawn(move || stop_when_idle(&shared, &watched))
			.map_err(OmpError::Start)?;
		Ok(Process { child, stdin, inbox })
	}
}

/// Answers a [`Local`] gateway has not handed out yet, and the tickets
/// canceled.
#[derive(Default)]
struct Answers {
	/// Arrived answers by ticket.
	arrived:  Vec<(u64, Result<Value, String>)>,
	/// Tickets whose answer is dropped.
	canceled: HashSet<u64>,
}

/// This machine's omp as an AI [`Gateway`]: each post blocks on a thread of
/// its own, and its answer wakes the window.
pub struct Local {
	/// The inference server.
	omp:     Omp,
	/// Answers not drained yet.
	answers: Arc<Mutex<Answers>>,
	/// Wakes the window after each answer.
	wake:    Arc<dyn Fn() + Send + Sync>,
}

impl Local {
	/// `omp` as a gateway whose answers call `wake`.
	pub fn new(omp: Omp, wake: impl Fn() + Send + Sync + 'static) -> Self {
		Self { omp, answers: Arc::default(), wake: Arc::new(wake) }
	}
}

impl Gateway for Local {
	fn post(&self, ticket: u64, path: &str, body: &Value, timeout: Duration) {
		let (omp, answers, wake) =
			(self.omp.clone(), Arc::clone(&self.answers), Arc::clone(&self.wake));
		let (path, body) = (path.to_owned(), body.clone());
		let started = thread::Builder::new()
			.name(String::from("git-ai"))
			.spawn(move || {
				let answer = omp
					.post(&path, &body, timeout)
					.map_err(|error| error.to_string());
				let mut answers = answers.lock();
				if !answers.canceled.remove(&ticket) {
					answers.arrived.push((ticket, answer));
				}
				drop(answers);
				wake();
			});
		if let Err(error) = started {
			tracing::warn!(%error, "cannot start an AI request thread");
			let answer = Err(format!("cannot ask omp: {error}"));
			self.answers.lock().arrived.push((ticket, answer));
			(self.wake)();
		}
	}

	fn cancel(&self, ticket: u64) {
		let mut answers = self.answers.lock();
		let before = answers.arrived.len();
		answers.arrived.retain(|(t, _)| *t != ticket);
		if answers.arrived.len() == before {
			answers.canceled.insert(ticket);
		}
	}

	fn drain(&self) -> Vec<(u64, Result<Value, String>)> {
		std::mem::take(&mut self.answers.lock().arrived)
	}
}

impl fmt::Debug for Omp {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Omp")
			.field("running", &self.0.process.lock().is_some())
			.finish_non_exhaustive()
	}
}

impl Drop for Process {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

/// Hands one output line of the child to the request it answers.
fn deliver(inbox: &Mutex<Inbox>, line: &str) {
	let Ok(mut frame) = serde_json::from_str::<Value>(line) else {
		tracing::warn!(bytes = line.len(), "omp printed a line that is not JSON");
		return;
	};
	let mut inbox = inbox.lock();
	if frame.get("ready").is_some() {
		inbox.ready = true;
		return;
	}
	let Some(id) = frame.get("id").and_then(Value::as_u64) else {
		tracing::warn!(status = ?frame.get("status"), "omp answered a request it could not read");
		return;
	};
	inbox.active = Instant::now();
	// A request that timed out is no longer waiting: its late answer is dropped.
	let Some(waiting) = inbox.waiting.remove(&id) else {
		return;
	};
	let status = frame
		.get("status")
		.and_then(Value::as_u64)
		.and_then(|s| u16::try_from(s).ok())
		.unwrap_or(500);
	let body = frame.get_mut("body").map_or_default(Value::take);
	let answer = if (200..300).contains(&status) {
		Ok(body)
	} else {
		Err(OmpError::Status { status, message: error_message(&body) })
	};
	let _ = waiting.send(answer);
}

/// The error text of a failed response body: `/error/message`, a string
/// `error`, or the body itself.
fn error_message(body: &Value) -> String {
	body
		.pointer("/error/message")
		.or_else(|| body.get("error"))
		.and_then(Value::as_str)
		.map_or_else(|| body.to_string(), str::to_owned)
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
			"omp could not start its inference server{}; AI help needs an omp with `auth-gateway \
			 stdio` (`omp update`)",
			line.map_or_default(|line| format!(": {line}"))
		),
	}
}

/// Stops the child watched through `inbox` once it has had nothing in flight
/// for [`IDLE`]; returns when it ended, was replaced, or every handle dropped.
fn stop_when_idle(shared: &Weak<Shared>, inbox: &Arc<Mutex<Inbox>>) {
	loop {
		thread::sleep(IDLE_CHECK);
		let Some(shared) = shared.upgrade() else {
			return;
		};
		let mut slot = shared.process.lock();
		let Some(process) = slot.as_ref().filter(|p| Arc::ptr_eq(&p.inbox, inbox)) else {
			return;
		};
		let idle = {
			let inbox = process.inbox.lock();
			if inbox.ended.is_some() {
				true
			} else if inbox.waiting.is_empty() && inbox.active.elapsed() >= IDLE {
				tracing::debug!("stopping the idle omp inference server");
				true
			} else {
				false
			}
		};
		if idle {
			*slot = None;
			return;
		}
	}
}

#[cfg(test)]
pub(crate) mod tests {
	#[cfg(unix)]
	use std::{path::PathBuf, sync::LazyLock};

	#[cfg(unix)]
	use super::*;

	/// A stand-in for `omp auth-gateway stdio` answering by the request's
	/// `model`: `fail` with a provider error, `slow` never, `crash` by
	/// exiting, `later` after a pause (out of order) with the request echoed,
	/// anything else at once with the request echoed and a chat reply
	/// `answer from <model>`.
	#[cfg(unix)]
	const FAKE_OMP: &str = r#"#!/bin/sh
[ "$1 $2" = "auth-gateway stdio" ] || { echo "Error: unexpected arguments: $*" >&2; exit 2; }
echo '{"ready":true}'
while IFS= read -r line; do
	id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
	model=$(printf '%s' "$line" | sed 's/.*"model":"\([^"]*\)".*/\1/')
	case $line in
	*'"model":"fail"'*) printf '{"id":%s,"status":402,"body":{"error":{"message":"Insufficient Balance"}}}\n' "$id" ;;
	*'"model":"slow"'*) ;;
	*'"model":"crash"'*) echo 'Error: boom' >&2; exit 3 ;;
	*'"model":"later"'*) (sleep 0.3; printf '{"id":%s,"status":200,"body":{"echo":%s}}\n' "$id" "$line") & ;;
	*) printf '{"id":%s,"status":200,"body":{"choices":[{"message":{"content":"answer from %s"}}],"echo":%s}}\n' "$id" "$model" "$line" ;;
	esac
done
"#;

	/// Writes `body` as an executable `omp` in a temporary directory named
	/// after `name`.
	#[cfg(unix)]
	fn script(name: &str, body: &str) -> PathBuf {
		use std::os::unix::fs::PermissionsExt;
		let dir = std::env::temp_dir().join(format!("stencil-git-{name}-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let script = dir.join("omp");
		std::fs::write(&script, body).unwrap();
		std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
		script
	}

	/// [`FAKE_OMP`], written out.
	#[cfg(unix)]
	static FAKE: LazyLock<PathBuf> = LazyLock::new(|| script("fake-omp", FAKE_OMP));

	/// A handle on [`FAKE_OMP`].
	#[cfg(unix)]
	pub fn fake() -> Omp {
		Omp::new(|| Some(Command::new(&*FAKE)))
	}

	/// Posts a chat request for `model`.
	#[cfg(unix)]
	fn ask(omp: &Omp, model: &str, timeout: Duration) -> Answer {
		omp.post("/v1/chat/completions", &json!({ "model": model }), timeout)
	}

	#[test]
	#[cfg(unix)]
	fn concurrent_requests_get_their_own_answers_out_of_order() {
		let omp = fake();
		let later = {
			let omp = omp.clone();
			thread::spawn(move || ask(&omp, "later", Duration::from_secs(10)))
		};
		// Lets `later` reach omp first, so its answer usually comes second.
		thread::sleep(Duration::from_millis(50));
		let now = ask(&omp, "now", Duration::from_secs(10)).unwrap();
		assert_eq!(now["echo"]["path"], "/v1/chat/completions");
		assert_eq!(now["echo"]["body"]["model"], "now");
		assert_eq!(later.join().unwrap().unwrap()["echo"]["body"]["model"], "later");
	}

	#[test]
	#[cfg(unix)]
	fn the_local_gateway_answers_off_thread_and_wakes() {
		let (sender, woken) = crossbeam_channel::unbounded();
		let local = Local::new(fake(), move || {
			let _ = sender.send(());
		});
		let ai = crate::ai::Ai::new("@smol");
		let task = crate::ai::AiTask::Compose { patch: String::from("+x") };
		ai.post(&local, 7, &ai.request(&task));
		local.post(8, "/v1/chat/completions", &json!({ "model": "fail" }), Duration::from_secs(10));
		local.cancel(8);
		woken.recv_timeout(Duration::from_secs(10)).unwrap();
		woken.recv_timeout(Duration::from_secs(10)).unwrap();
		let mut answers = local.drain();
		assert_eq!(answers.len(), 1, "{answers:?}");
		let (ticket, answer) = answers.remove(0);
		assert_eq!(ticket, 7);
		assert_eq!(crate::ai::content(answer).unwrap(), "answer from @smol");
	}

	#[test]
	#[cfg(unix)]
	fn error_statuses_carry_the_gateway_message() {
		let error = ask(&fake(), "fail", Duration::from_secs(10)).unwrap_err();
		assert!(matches!(error, OmpError::Status { status: 402, .. }), "{error:?}");
		assert_eq!(error.to_string(), "omp: Insufficient Balance");
	}

	#[test]
	#[cfg(unix)]
	fn a_crash_answers_with_stderr_and_the_next_request_restarts_omp() {
		let omp = fake();
		let error = ask(&omp, "crash", Duration::from_secs(10)).unwrap_err();
		assert_eq!(error.to_string(), "omp stopped: boom");
		assert!(ask(&omp, "again", Duration::from_secs(10)).is_ok());
	}

	#[test]
	#[cfg(unix)]
	fn an_omp_without_the_server_says_so() {
		/// Answers every launch with omp's unknown-action error.
		static OLD: LazyLock<PathBuf> = LazyLock::new(|| {
			script(
				"old-omp",
				"#!/bin/sh\necho 'Error: Expected action to be one of: serve, token; got \"stdio\"' \
				 >&2\nexit 1\n",
			)
		});
		let omp = Omp::new(|| Some(Command::new(&*OLD)));
		let error = ask(&omp, "any", Duration::from_secs(10)).unwrap_err();
		assert!(matches!(error, OmpError::Exited(_)), "{error:?}");
		assert!(error.to_string().contains("got \"stdio\""), "{error}");
		assert!(error.to_string().contains("omp update"), "{error}");
	}

	#[test]
	#[cfg(unix)]
	fn a_late_answer_times_out_and_leaves_omp_serving() {
		let omp = fake();
		let error = ask(&omp, "slow", Duration::from_millis(200)).unwrap_err();
		assert!(matches!(error, OmpError::Timeout(_)), "{error:?}");
		assert!(ask(&omp, "now", Duration::from_secs(10)).is_ok());
	}
}
