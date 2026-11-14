//! Process sessions' payloads ([`super::wire::Request::Procs`],
//! [`super::wire::Reply::Procs`]): JSON, as git sessions' are.
//!
//! A task-manager block showing a remote host's processes holds a session
//! with that host's daemon: the window tells it how often to sample
//! ([`ProcsRequest::Run`]; the first starts a `stencil_procs::Monitor` on
//! the host), hears every sample ([`ProcsReply::Sample`]), and has the host
//! signal processes there ([`ProcsRequest::Signal`], answered by
//! [`ProcsReply::Signaled`]).
//!
//! The widget bar's meters showing a remote host hold a session that samples
//! the host's vital signs instead ([`ProcsRequest::Vitals`]; the first starts
//! a `stencil_procs::VitalsMonitor` there), and hear each sample
//! ([`ProcsReply::Vitals`]).

use std::io;

use serde::{Deserialize, Serialize};
use stencil_procs::{Snapshot, Vitals};
use stencil_sys::process::Signal;

/// What a window asks a process session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcsRequest {
	/// Sample every `every_ms` milliseconds while `on`, else pause (the
	/// last sample stays). The first one that is `on` starts sampling, at
	/// once.
	Run {
		/// Sampling, or paused.
		on:       bool,
		/// The interval.
		every_ms: u64,
	},
	/// Sample the machine's vital signs (not its processes) every
	/// `every_ms` milliseconds while `on`, else pause, as [`Self::Run`] does
	/// ([`super::wire::VITALS_LEVEL`]).
	Vitals {
		/// Sampling, or paused.
		on:       bool,
		/// The interval.
		every_ms: u64,
	},
	/// Sample now, also while paused (after a signal).
	Refresh,
	/// Send `signal` to each of `targets` (id and name, the name only
	/// echoed back), answered by [`ProcsReply::Signaled`].
	Signal {
		/// The signal.
		signal:  Signal,
		/// The processes.
		targets: Vec<(u32, String)>,
	},
	/// End the session (its sampler stops).
	Close,
}

/// What a process session reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ProcsReply {
	/// The host's newest sample.
	Sample(Snapshot),
	/// The host's newest vital signs ([`ProcsRequest::Vitals`]).
	Vitals(Vitals),
	/// How [`ProcsRequest::Signal`] went, per target (`None`: sent).
	Signaled {
		/// The signal.
		signal:  Signal,
		/// Each target, with why it could not be signaled.
		results: Vec<(u32, String, Option<Refusal>)>,
	},
	/// The host samples nothing for this session (a machine without a
	/// process table, too many sessions), and why.
	Failed(String),
}

/// [`ProcsReply::Sample`] of `snapshot` as JSON, without copying the sample.
///
/// # Errors
/// When serde cannot encode it.
pub fn sample_json(snapshot: &Snapshot) -> serde_json::Result<String> {
	/// [`ProcsReply`]'s `Sample`, borrowed: the same JSON.
	#[derive(Serialize)]
	enum Borrowed<'a> {
		/// The sample.
		Sample(&'a Snapshot),
	}
	serde_json::to_string(&Borrowed::Sample(snapshot))
}

/// Why a host could not signal a process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
	/// The process already exited.
	Gone,
	/// It belongs to another user.
	Denied,
	/// The host cannot send that signal.
	Unsupported,
	/// Anything else, as the host's system said it.
	Other(String),
}

impl From<&io::Error> for Refusal {
	fn from(error: &io::Error) -> Self {
		match error.kind() {
			io::ErrorKind::NotFound => Self::Gone,
			io::ErrorKind::PermissionDenied => Self::Denied,
			io::ErrorKind::Unsupported => Self::Unsupported,
			_ => Self::Other(error.to_string()),
		}
	}
}

impl From<Refusal> for io::Error {
	fn from(refusal: Refusal) -> Self {
		match refusal {
			Refusal::Gone => io::ErrorKind::NotFound.into(),
			Refusal::Denied => io::ErrorKind::PermissionDenied.into(),
			Refusal::Unsupported => io::ErrorKind::Unsupported.into(),
			Refusal::Other(message) => Self::other(message),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use stencil_procs::{Proc, State, Totals};

	use super::*;

	#[test]
	fn a_borrowed_sample_reads_back_as_a_sample_reply() {
		let proc = Proc {
			pid:        42,
			parent:     Some(1),
			name:       String::from("zsh"),
			exe:        None,
			cwd:        None,
			cmd:        vec![String::from("-zsh")],
			user:       Some(String::from("me")),
			state:      State::Sleeping,
			cpu:        1.5,
			memory:     4096,
			gpu:        None,
			gpu_memory: None,
			disk_read:  0,
			disk_write: 0,
			threads:    Some(1),
			started:    7,
		};
		let snapshot = Snapshot {
			seq:    3,
			procs:  vec![proc.clone()],
			totals: Totals { cpu: 12.0, ..Totals::default() },
			took:   Duration::from_millis(5),
		};
		let json = sample_json(&snapshot).expect("encodes");
		let Ok(ProcsReply::Sample(back)) = serde_json::from_str::<ProcsReply>(&json) else {
			panic!("not a sample: {json}");
		};
		assert_eq!((back.seq, back.procs, back.totals), (3, vec![proc], snapshot.totals));
	}
}
