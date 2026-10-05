//! Git sessions' payloads ([`super::wire::Request::Git`],
//! [`super::wire::Reply::Git`]): JSON, so that the wire stays independent of
//! the git engine's types.
//!
//! A window's repository on a remote host runs in a
//! [`stencil_git::worker::Worker`] on that host's daemon: the window finds
//! the worktree ([`GitRequest::Find`]), starts the engine
//! ([`GitRequest::Open`]), hands it jobs ([`GitRequest::Job`]) under tickets
//! it numbers itself and hears their events ([`GitReply::Event`]).

use serde::{Deserialize, Serialize};
use stencil_git::{
	GitConfig,
	worker::{Event, Job},
};

/// What a window asks a git session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRequest {
	/// Find the worktree holding `dir` (answered by [`GitReply::Found`]).
	Find {
		/// The directory, as the host spells it.
		dir:    String,
		/// Call settings.
		config: GitConfig,
	},
	/// Start the engine of the repository at worktree root `root` (a live
	/// session's engine is replaced) and run `Job::Open` as `ticket`.
	Open {
		/// The worktree root on the host.
		root:   String,
		/// Call settings.
		config: GitConfig,
		/// The ticket of its `Job::Open`.
		ticket: u64,
		/// Commits its snapshots read until a `Job::Snapshot` says
		/// otherwise (a reopened engine keeps the history paged in).
		limit:  usize,
	},
	/// Run `job` as `ticket`.
	Job {
		/// The ticket its events carry.
		ticket: u64,
		/// The job.
		job:    Job,
	},
	/// End the session (its engine stops).
	Close,
}

/// What a git session reports.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitReply {
	/// The worktree root on the host, or why there is none.
	Found(Result<String, String>),
	/// An event of the job `ticket`.
	Event {
		/// The job's ticket.
		ticket: u64,
		/// The event.
		event:  Event,
	},
}

#[cfg(test)]
mod tests {
	use stencil_git::ops::Op;

	use super::*;

	#[test]
	fn payloads_round_trip_as_json() {
		let requests = [
			GitRequest::Find { dir: String::from("/srv/x"), config: GitConfig::default() },
			GitRequest::Open {
				root:   String::from("/srv/x"),
				config: GitConfig::default(),
				ticket: 1,
				limit:  800,
			},
			GitRequest::Job { ticket: 2, job: Job::Refresh },
			GitRequest::Close,
		];
		for request in requests {
			let json = serde_json::to_string(&request).expect("encode");
			assert_eq!(serde_json::from_str::<GitRequest>(&json).expect("decode"), request);
		}
		let replies = [
			GitReply::Found(Ok(String::from("/srv/x"))),
			GitReply::Found(Err(String::from("not a repository"))),
			GitReply::Event {
				ticket: 3,
				event:  Event::Done { op: Op::StageAll, result: Err(String::from("no")) },
			},
		];
		for reply in replies {
			let json = serde_json::to_string(&reply).expect("encode");
			assert_eq!(serde_json::from_str::<GitReply>(&json).expect("decode"), reply);
		}
	}
}
