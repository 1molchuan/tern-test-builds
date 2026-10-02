//! omp as a long-lived inference server: one `omp auth-gateway stdio` child
//! speaking JSON lines, shared by every AI request of a window.
//!
//! [`Omp::post`] writes `{"id", "path", "body"}` to the child's stdin and
//! waits for the `{"id", "status", "body"}` line carrying the same id;
//! requests from any number of threads run concurrently in the one process,
//! which brings the user's omp sign-ins, model roles and fallback chains.
//! The child starts on the first request and again after it exits; it is
//! stopped once it has had nothing in flight for [`IDLE`] (it holds about
//! half a gigabyte) and when the last handle drops. It is found and run in
//! the environment an [`Env`] resolves (Tern: the login shell's `PATH`),
//! in an empty directory so no project's omp settings apply.

use std::{
	collections::{HashMap, VecDeque},
	ffi::OsString,
	fmt,
	io::{BufRead as _, BufReader, Write as _},
	path::PathBuf,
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

/// How long the child may sit with nothing in flight before it is stopped.
pub const IDLE: Duration = Duration::from_mins(5);

/// How often an idle child is looked at.
const IDLE_CHECK: Duration = Duration::from_secs(15);

/// The stderr lines kept to say why a child ended.
const STDERR_LINES: usize = 20;

/// Resolves the environment omp is found and run in, on the thread about to
/// start it (it may block: Tern asks a login shell for `PATH`); `None`
/// inherits this process's.
pub type Env = fn() -> Option<&'static [(String, String)]>;

/// A failed request to omp.
#[derive(Debug, thiserror::Error)]
pub enum OmpError {
	/// No omp executable on `PATH` or in omp's install directories.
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
	/// Where omp is found and run.
	env:     Env,
	/// The running child, if any.
	process: Mutex<Option<Process>>,
	/// The next request id.
	next:    AtomicU64,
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
	waiting: HashMap<u64, kanal::Sender<Answer>>,
	/// Why the child's output ended; `Some` once it has.
	ended:   Option<String>,
	/// Whether it printed its ready line.
	ready:   bool,
	/// When a request was last sent or answered.
	active:  Instant,
}

impl Omp {
	/// A handle that starts omp on its first request.
	pub fn new(env: Env) -> Self {
		Self(Arc::new(Shared { env, process: Mutex::new(None), next: AtomicU64::new(1) }))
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
		let (sender, answer) = kanal::bounded(1);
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
		let env = (self.0.env)();
		let program = find_omp(env).ok_or(OmpError::Missing)?;
		// omp reads project settings from its working directory; an empty one has
		// none.
		let dir = std::env::temp_dir().join("stencil-git-ai");
		std::fs::create_dir_all(&dir).map_err(OmpError::Start)?;
		let mut command = Command::new(&program);
		command
			.args(["auth-gateway", "stdio"])
			.current_dir(&dir)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		if let Some(env) = env {
			command
				.env_clear()
				.envs(env.iter().map(|(key, value)| (key, value)));
		}
		#[cfg(windows)]
		{
			use std::os::windows::process::CommandExt;
			/// `CREATE_NO_WINDOW`: no console window flashes up.
			const CREATE_NO_WINDOW: u32 = 0x0800_0000;
			command.creation_flags(CREATE_NO_WINDOW);
		}
		let mut child = command.spawn().map_err(OmpError::Start)?;
		let (Some(stdin), Some(stdout), Some(stderr)) =
			(child.stdin.take(), child.stdout.take(), child.stderr.take())
		else {
			let _ = child.kill();
			let _ = child.wait();
			return Err(OmpError::Start(std::io::Error::other("omp's pipes are missing")));
		};
		tracing::debug!(pid = child.id(), program = %program.display(), "omp inference server started");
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
	let body = frame.get_mut("body").map(Value::take).unwrap_or_default();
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
			line.map(|line| format!(": {line}")).unwrap_or_default()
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

/// The omp executable: the first on `env`'s `PATH`, else in omp's install
/// directories (`~/.local/bin` from its installer and `~/.bun/bin` from
/// `bun install -g`; `%LOCALAPPDATA%\omp` and `%USERPROFILE%\.bun\bin` on
/// Windows), which a login shell's `PATH` lacks when only an interactive
/// shell's profile adds them.
fn find_omp(env: Option<&[(String, String)]>) -> Option<PathBuf> {
	let var = |key: &str| match env {
		Some(env) => env
			.iter()
			.find(|(name, _)| name == key)
			.map(|(_, value)| OsString::from(value)),
		None => std::env::var_os(key),
	};
	let path: Vec<PathBuf> = var("PATH")
		.map(|path| std::env::split_paths(&path).collect())
		.unwrap_or_default();
	let under = |key: &str, dir: &[&str]| {
		var(key).map(|root| {
			dir.iter()
				.fold(PathBuf::from(root), |path, part| path.join(part))
		})
	};
	let installs = if cfg!(windows) {
		[under("LOCALAPPDATA", &["omp"]), under("USERPROFILE", &[".bun", "bin"])]
	} else {
		[under("HOME", &[".local", "bin"]), under("HOME", &[".bun", "bin"])]
	};
	let name = if cfg!(windows) { "omp.exe" } else { "omp" };
	path
		.into_iter()
		.filter(|dir| !dir.as_os_str().is_empty())
		.chain(installs.into_iter().flatten())
		.map(|dir| dir.join(name))
		.find(|file| file.is_file())
}

#[cfg(test)]
pub(crate) mod tests {
	#[cfg(unix)]
	use std::sync::LazyLock;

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

	/// The environment [`FAKE_OMP`] is found in: a directory of its own
	/// first on `PATH`.
	#[cfg(unix)]
	static FAKE_ENV: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
		use std::os::unix::fs::PermissionsExt;
		let dir = std::env::temp_dir().join(format!("stencil-git-fake-omp-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let script = dir.join("omp");
		std::fs::write(&script, FAKE_OMP).unwrap();
		std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
		vec![
			(String::from("PATH"), format!("{}:/usr/bin:/bin", dir.display())),
			(String::from("HOME"), dir.display().to_string()),
		]
	});

	/// A handle on [`FAKE_OMP`].
	#[cfg(unix)]
	pub fn fake() -> Omp {
		Omp::new(|| Some(FAKE_ENV.as_slice()))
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
		thread::sleep(Duration::from_millis(50));
		let started = Instant::now();
		let now = ask(&omp, "now", Duration::from_secs(10)).unwrap();
		assert!(started.elapsed() < Duration::from_millis(300), "answered after the slower request");
		assert_eq!(now["echo"]["path"], "/v1/chat/completions");
		assert_eq!(now["echo"]["body"]["model"], "now");
		assert_eq!(later.join().unwrap().unwrap()["echo"]["body"]["model"], "later");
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
		static OLD_ENV: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
			use std::os::unix::fs::PermissionsExt;
			let dir = std::env::temp_dir().join(format!("stencil-git-old-omp-{}", std::process::id()));
			std::fs::create_dir_all(&dir).unwrap();
			let script = dir.join("omp");
			std::fs::write(
				&script,
				"#!/bin/sh\necho 'Error: Expected action to be one of: serve, token; got \"stdio\"' \
				 >&2\nexit 1\n",
			)
			.unwrap();
			std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
			vec![(String::from("PATH"), dir.display().to_string())]
		});
		let omp = Omp::new(|| Some(OLD_ENV.as_slice()));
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

	#[test]
	fn missing_omp_is_reported() {
		// No `PATH` and no home: nowhere to find omp.
		let omp = Omp::new(|| Some(&[]));
		assert!(matches!(
			omp.post("/v1/models", &Value::Null, Duration::from_secs(1)),
			Err(OmpError::Missing)
		));
	}

	#[test]
	#[cfg(unix)]
	fn omp_off_path_is_found_where_it_installs() {
		let home = std::env::temp_dir().join(format!("stencil-git-omp-home-{}", std::process::id()));
		let bin = home.join(".bun").join("bin");
		std::fs::create_dir_all(&bin).unwrap();
		std::fs::write(bin.join("omp"), "").unwrap();
		let env = [
			(String::from("PATH"), String::from("/usr/bin:/bin")),
			(String::from("HOME"), home.display().to_string()),
		];
		assert_eq!(find_omp(Some(&env)), Some(bin.join("omp")));
		std::fs::remove_dir_all(&home).unwrap();
	}
}
