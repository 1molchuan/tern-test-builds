//! macOS: `/usr/bin/sample` samples every thread of the process each
//! millisecond, then names the frames and writes its report, which is the
//! profile ([`super::sample`] reads it). Stopping early interrupts it:
//! `sample` takes `SIGINT` as "stop sampling" and still writes the report,
//! once it has begun sampling (with `-mayDie` it reads the symbols first and
//! says on `stderr` when it begins); interrupted before, it writes none.

use std::{
	io::{BufRead as _, BufReader},
	process::{ChildStderr, Command, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	time::{Duration, Instant},
};

use super::{Error, Job};

/// The tool.
const SAMPLE: &str = "/usr/bin/sample";
/// How long past the duration `sample` may still be sampling before it is
/// interrupted (it starts late by the time it takes to read symbols).
const GRACE: Duration = Duration::from_secs(3);
/// How often the child is checked on.
const STEP: Duration = Duration::from_millis(25);
/// The least it samples before a stop interrupts it, so the report has
/// something in it.
const LEAST: Duration = Duration::from_millis(250);
/// How long a stop waits for sampling to begin before interrupting anyway.
const BEGIN: Duration = Duration::from_secs(5);

/// Samples `job.pid` into `job.out` with `sample`.
pub(super) fn record(job: &Job) -> Result<(), Error> {
	let secs = job.duration.as_secs_f64().ceil().max(1.0);
	let mut child = Command::new(SAMPLE)
		.arg(job.pid.to_string())
		.arg(format!("{secs:.0}"))
		.arg("1")
		.arg("-mayDie")
		.arg("-file")
		.arg(&job.out)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|err| match err.kind() {
			std::io::ErrorKind::NotFound => {
				Error::Missing(format!("{SAMPLE} is missing; it comes with macOS."))
			},
			_ => Error::Failed(format!("Cannot start {SAMPLE}: {err}")),
		})?;
	let (begun, said) = watch(child.stderr.take());
	let spawned = Instant::now();
	let mut sampling: Option<Instant> = None;
	let status = loop {
		if let Some(status) = child.try_wait()? {
			break status;
		}
		if sampling.is_none() && begun.load(Ordering::Acquire) {
			sampling = Some(Instant::now());
		}
		let sampled = sampling.map_or(Duration::ZERO, |s| s.elapsed());
		if sampled >= job.duration {
			job.symbolicating();
		}
		let stop = job.stopping() && (sampled >= LEAST || spawned.elapsed() >= BEGIN);
		let late = spawned.elapsed() >= job.duration + BEGIN + GRACE;
		if stop || late || (sampling.is_some() && sampled >= job.duration + GRACE) {
			job.symbolicating();
			interrupt(child.id());
			break child.wait()?;
		}
		std::thread::sleep(STEP);
	};
	let stderr = said
		.and_then(|reader| reader.join().ok())
		.unwrap_or_default();
	if !status.success() {
		return Err(failure(&stderr, status.code()));
	}
	if !job.out.exists() {
		return Err(Error::Failed(String::from("sample wrote no report.")));
	}
	Ok(())
}

/// Reads `sample`'s `stderr` on a thread of its own (so it never blocks on
/// a full pipe): the flag turns on when it says it began sampling, and the
/// thread returns everything else it said (its errors).
fn watch(err: Option<ChildStderr>) -> (Arc<AtomicBool>, Option<std::thread::JoinHandle<String>>) {
	let begun = Arc::new(AtomicBool::new(false));
	let Some(err) = err else {
		begun.store(true, Ordering::Release);
		return (begun, None);
	};
	let flag = Arc::clone(&begun);
	let reader = std::thread::Builder::new()
		.name(String::from("sample-stderr"))
		.spawn(move || {
			let mut said = String::new();
			for line in BufReader::new(err).lines().map_while(Result::ok) {
				if line.starts_with("Sampling process") {
					flag.store(true, Ordering::Release);
				} else {
					said.push_str(&line);
					said.push('\n');
				}
			}
			said
		});
	if reader.is_err() {
		begun.store(true, Ordering::Release);
	}
	(begun, reader.ok())
}

/// Asks `sample` (process `pid`) to stop sampling and write its report.
fn interrupt(pid: u32) {
	let Ok(pid) = libc::pid_t::try_from(pid) else {
		return;
	};
	// SAFETY: kill only sends a signal to the child we spawned.
	unsafe {
		libc::kill(pid, libc::SIGINT);
	}
}

/// What `sample`'s `stderr` says went wrong.
fn failure(stderr: &str, code: Option<i32>) -> Error {
	// `sample[37889]: sample cannot examine process …`
	let message = stderr
		.lines()
		.map(|l| l.split_once("]: ").map_or(l, |(_, m)| m).trim())
		.find(|l| !l.is_empty())
		.unwrap_or_default();
	if message.contains("no longer appears to be running") {
		return Error::Gone;
	}
	if message.contains("[Interrupted]") {
		return Error::Empty;
	}
	if message.contains("appropriate privileges") {
		return Error::Denied(message.to_owned());
	}
	if message.is_empty() {
		return Error::Failed(format!(
			"sample exited with status {}.",
			code.map_or_else(|| String::from("unknown"), |c| c.to_string())
		));
	}
	Error::Failed(message.to_owned())
}
