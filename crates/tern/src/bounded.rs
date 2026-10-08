//! Helper programs run with a deadline and an output cap: the `tailscale`
//! CLI, `git` and `gh` for kick off. A program that runs late or writes
//! too much is killed; either way it is reaped before [`output`] returns.
//! One that fails says so with the start of what it wrote to standard
//! error ([`head`]).

use std::{
	io::{Read as _, Write as _},
	process::{Command, Stdio},
	time::{Duration, Instant},
};

/// Why [`output`] has no output.
#[derive(Debug, PartialEq, Eq)]
pub enum Bounded {
	/// The program does not exist.
	NotFound,
	/// It failed (its exit status and the [`head`] of its standard error),
	/// ran late or wrote too much.
	Failed(String),
}

/// How much of a program's standard error is kept, for [`Bounded::Failed`].
const ERROR_HEAD: u64 = 4 << 10;
/// How many characters of a program's output [`head`] shows.
const HEAD_CHARS: usize = 200;
/// How long a failed program's standard error may stay open after it exited
/// (a child of its own holding it).
const ERROR_GRACE: Duration = Duration::from_millis(200);

/// The start of a program's output `out` for a message: its first
/// [`HEAD_CHARS`] characters, trimmed and quoted, control characters
/// escaped (`"usage: …"`; `""` when empty).
pub fn head(out: &[u8]) -> String {
	let text = String::from_utf8_lossy(out);
	let text = text.trim();
	match text.char_indices().nth(HEAD_CHARS) {
		Some((cut, _)) => format!("{:?}…", &text[..cut]),
		None => format!("{text:?}"),
	}
}

/// The standard output of `command` if it exits successfully by
/// `deadline` having written at most `limit` bytes; otherwise it is
/// killed. `input` is written to its standard input, which is then
/// closed; with `None` the input is null. Either way the child is reaped
/// before this returns.
pub fn output(
	mut command: Command,
	input: Option<&[u8]>,
	deadline: Instant,
	limit: usize,
) -> Result<Vec<u8>, Bounded> {
	let failed = |why: &str| Bounded::Failed(why.to_owned());
	let stdin = if input.is_some() {
		Stdio::piped()
	} else {
		Stdio::null()
	};
	let mut child = match command
		.stdin(stdin)
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
	{
		Ok(child) => child,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(Bounded::NotFound),
		Err(error) => return Err(Bounded::Failed(error.to_string())),
	};
	let Some(mut stdout) = child.stdout.take() else {
		let _ = child.kill();
		let _ = child.wait();
		return Err(failed("no output pipe"));
	};
	// Its head kept, the rest drained (a child blocked on a full pipe
	// would only run late); it ends as standard output does.
	let errors = child.stderr.take().map(|mut stderr| {
		let (tx, rx) = crossbeam_channel::bounded(1);
		std::thread::Builder::new()
			.name("tern-bounded-errors".into())
			.spawn(move || {
				let mut head = Vec::new();
				let _ = std::io::Read::take(&mut stderr, ERROR_HEAD).read_to_end(&mut head);
				let _ = std::io::copy(&mut stderr, &mut std::io::sink());
				let _ = tx.send(head);
			})
			.map(|_| rx)
	});
	let (tx, rx) = crossbeam_channel::unbounded();
	// The reader ends at end of output: at exit, or when the child is
	// killed below.
	let reader = std::thread::Builder::new()
		.name("tern-bounded-output".into())
		.spawn(move || {
			let mut out = Vec::new();
			let take = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
			let result = std::io::Read::take(&mut stdout, take)
				.read_to_end(&mut out)
				.map(|_| out);
			let _ = tx.send(result);
		});
	// Written on its own thread: a child that answers before reading all
	// of its input would otherwise deadlock against a full pipe.
	let writer = match (input, child.stdin.take()) {
		(Some(input), Some(mut stdin)) => {
			let input = input.to_vec();
			std::thread::Builder::new()
				.name("tern-bounded-input".into())
				.spawn(move || {
					let _ = stdin.write_all(&input);
					let _ = stdin.flush();
				})
				.map(Some)
		},
		_ => Ok(None),
	};
	let output = match (reader, writer) {
		(Err(error), _) | (_, Err(error)) => Err(Bounded::Failed(error.to_string())),
		(Ok(_), Ok(_)) => match remaining(deadline).map(|left| rx.recv_timeout(left)) {
			Some(Ok(Ok(out))) if out.len() <= limit => Ok(out),
			Some(Ok(Ok(_))) => Err(failed("too much output")),
			Some(Ok(Err(error))) => Err(Bounded::Failed(error.to_string())),
			Some(Err(_)) | None => Err(failed("timed out")),
		},
	};
	if output.is_err() {
		let _ = child.kill();
		let _ = child.wait();
		return output;
	}
	loop {
		match child.try_wait() {
			Ok(Some(status)) if status.success() => return output,
			Ok(Some(status)) => {
				let said = errors
					.and_then(Result::ok)
					.and_then(|rx| rx.recv_timeout(ERROR_GRACE).ok())
					.filter(|said| !said.trim_ascii().is_empty());
				return Err(Bounded::Failed(match said {
					Some(said) => format!("{status}: {}", head(&said)),
					None => status.to_string(),
				}));
			},
			Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
			Ok(None) | Err(_) => {
				let _ = child.kill();
				let _ = child.wait();
				return Err(failed("timed out"));
			},
		}
	}
}

/// The time left until `deadline`; none once it passed.
fn remaining(deadline: Instant) -> Option<Duration> {
	deadline
		.checked_duration_since(Instant::now())
		.filter(|d| !d.is_zero())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(unix)]
	const TIMEOUT: Duration = Duration::from_secs(3);
	#[cfg(unix)]
	const LIMIT: usize = 4 << 20;

	#[cfg(unix)]
	fn sh(script: &str) -> Command {
		let mut command = Command::new("/bin/sh");
		command.args(["-c", script]);
		command
	}

	#[test]
	#[cfg(unix)]
	fn helper_programs_are_killed_when_late_or_flooding() {
		let start = Instant::now();
		assert_eq!(output(sh("echo hi"), None, start + TIMEOUT, LIMIT), Ok(b"hi\n".to_vec()));
		assert_eq!(
			output(sh("exit 3"), None, start + TIMEOUT, LIMIT),
			Err(Bounded::Failed(String::from("exit status: 3")))
		);
		assert_eq!(
			output(
				sh("echo out; printf 'no daemon\\n\\033[1m' >&2; exit 1"),
				None,
				start + TIMEOUT,
				LIMIT
			),
			Err(Bounded::Failed(String::from(r#"exit status: 1: "no daemon\n\u{1b}[1m""#))),
			"a failure says what the program wrote to standard error, escaped"
		);
		assert_eq!(
			output(Command::new("/no/such/tailscale"), None, start + TIMEOUT, LIMIT),
			Err(Bounded::NotFound)
		);
		// One that never exits: late, killed and reaped.
		let pid_file = tempfile::NamedTempFile::new().expect("tmp");
		let script = format!("echo $$ > {}; exec sleep 60", pid_file.path().display());
		let begun = Instant::now();
		let late = output(sh(&script), None, begun + Duration::from_millis(300), LIMIT);
		assert_eq!(late, Err(Bounded::Failed(String::from("timed out"))));
		assert!(
			begun.elapsed() < Duration::from_secs(3),
			"the deadline holds: {:?}",
			begun.elapsed()
		);
		let pid: libc::pid_t = std::fs::read_to_string(pid_file.path())
			.expect("pid")
			.trim()
			.parse()
			.expect("a pid");
		// SAFETY: kill with signal 0 only checks the process exists.
		let alive = unsafe { libc::kill(pid, 0) } == 0;
		assert!(!alive, "the child is gone (killed and reaped)");
		// One that floods its output: stopped at the cap, well before the
		// deadline.
		let begun = Instant::now();
		assert_eq!(
			output(Command::new("yes"), None, begun + Duration::from_secs(20), LIMIT),
			Err(Bounded::Failed(String::from("too much output")))
		);
		assert!(begun.elapsed() < Duration::from_secs(10));
	}

	#[test]
	fn heads_are_trimmed_quoted_and_cut() {
		assert_eq!(head(b"  usage: x\n"), r#""usage: x""#);
		assert_eq!(head(b""), r#""""#);
		let long = "é".repeat(HEAD_CHARS + 5);
		assert_eq!(head(long.as_bytes()), format!("\"{}\"…", "é".repeat(HEAD_CHARS)));
	}

	#[test]
	#[cfg(unix)]
	fn input_reaches_the_program_and_its_end_is_seen() {
		let big = vec![b'x'; 256 << 10];
		let out = output(sh("wc -c"), Some(&big), Instant::now() + TIMEOUT, LIMIT).expect("wc");
		assert_eq!(String::from_utf8_lossy(&out).trim(), "262144");
		assert_eq!(
			output(sh("cat"), Some(b""), Instant::now() + TIMEOUT, LIMIT),
			Ok(Vec::new()),
			"empty input still closes stdin"
		);
	}
}
