//! macOS: `/usr/bin/sample` samples every thread of the process each
//! millisecond, then names the frames and writes its report, which is the
//! profile ([`super::sample`] reads it). Stopping early interrupts it:
//! `sample` takes `SIGINT` as "stop sampling" and still writes the report.

use std::{
	io::Read as _,
	process::{Command, Stdio},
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
	let started = Instant::now();
	let status = loop {
		if let Some(status) = child.try_wait()? {
			break status;
		}
		let elapsed = started.elapsed();
		if elapsed >= job.duration {
			job.symbolicating();
		}
		if job.stopping() || elapsed >= job.duration + GRACE {
			job.symbolicating();
			interrupt(child.id());
			break child.wait()?;
		}
		std::thread::sleep(STEP);
	};
	let mut stderr = String::new();
	if let Some(mut pipe) = child.stderr.take() {
		let _ = pipe.read_to_string(&mut stderr);
	}
	if !status.success() {
		return Err(failure(&stderr, status.code()));
	}
	if !job.out.exists() {
		return Err(Error::Failed(String::from("sample wrote no report.")));
	}
	Ok(())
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
