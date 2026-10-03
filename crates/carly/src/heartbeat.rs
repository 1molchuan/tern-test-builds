//! The heartbeat: a periodic turn in which Carly goes through
//! `HEARTBEAT.md` and speaks up only when something needs the user.
//!
//! openclaw's contract: a reply that is just [`ACK`] (or [`NO_REPLY`]), or
//! that carries one at its start or end with at most [`ACK_SLACK`]
//! characters beside it, is an all-clear and stays silent; anything else is
//! an alert. The last beat's time is kept in a small state file, so a
//! relaunch waits out the interval instead of beating at once.

use std::{fs, io, path::Path, time::Duration};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// The all-clear reply.
pub const ACK: &str = "HEARTBEAT_OK";

/// The other silent reply (also what a memory flush ends with).
pub const NO_REPLY: &str = "NO_REPLY";

/// Most characters an all-clear may carry beside [`ACK`].
pub const ACK_SLACK: usize = 300;

/// The default interval.
pub const DEFAULT_EVERY: Duration = Duration::from_mins(30);

/// The heartbeat's prompt for `checklist` (`HEARTBEAT.md`).
pub fn prompt(checklist: &str) -> String {
	format!(
		"[heartbeat] Go through the checklist below against the current state of Tern (read the \
		 blocks it concerns). Recurring checks only; don't revive old tasks from earlier \
		 conversations. If nothing needs the user's attention, reply exactly {ACK}. Otherwise reply \
		 with only the alert, one or two short sentences, and no \
		 {ACK}.\n\n<checklist>\n{checklist}\n</checklist>"
	)
}

/// Whether `reply` is an all-clear (see the module docs).
pub fn is_ack(reply: &str) -> bool {
	let reply = reply.trim();
	if reply.is_empty() || reply == NO_REPLY {
		return true;
	}
	let rest = if let Some(rest) = reply.strip_prefix(ACK) {
		rest
	} else if let Some(rest) = reply.strip_suffix(ACK) {
		rest
	} else {
		return false;
	};
	rest.trim().chars().count() <= ACK_SLACK
}

/// When the heartbeat last ran, as kept on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beats {
	/// The last beat's start.
	pub last: Option<Timestamp>,
}

impl Beats {
	/// The state in `file`; none when missing or unreadable.
	pub fn load(file: &Path) -> Self {
		fs::read(file)
			.ok()
			.and_then(|bytes| serde_json::from_slice(&bytes).ok())
			.unwrap_or_default()
	}

	/// Writes the state to `file`.
	pub fn save(self, file: &Path) -> io::Result<()> {
		if let Some(dir) = file.parent() {
			fs::create_dir_all(dir)?;
		}
		let json = serde_json::to_vec(&self).map_err(io::Error::other)?;
		fs::write(file, json)
	}

	/// How long after `now` the next beat is due with `every` between beats
	/// (zero: due now); a last beat in the future (a clock set back) counts
	/// as now.
	pub fn due_in(self, every: Duration, now: Timestamp) -> Duration {
		let Some(last) = self.last.map(|last| last.min(now)) else {
			return Duration::ZERO;
		};
		let since = Duration::try_from(now.duration_since(last)).unwrap_or_default();
		every.saturating_sub(since)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn acks_are_silent_and_alerts_are_not() {
		for silent in [
			"HEARTBEAT_OK",
			"  NO_REPLY ",
			"",
			"HEARTBEAT_OK — all builds green.",
			"Nothing new. HEARTBEAT_OK",
		] {
			assert!(is_ack(silent), "{silent:?} is an all-clear");
		}
		for alert in [
			"The release build in tab 2 failed: missing symbol `foo`.",
			"Build failed. HEARTBEAT_OK is not the answer here, the tests in `cargo` broke",
			&format!("HEARTBEAT_OK {}", "x".repeat(ACK_SLACK + 1)),
		] {
			assert!(!is_ack(alert), "{alert:?} is an alert");
		}
	}

	#[test]
	fn due_waits_out_the_interval_from_the_last_beat() {
		let now: Timestamp = "2026-10-03T10:00:00Z".parse().unwrap();
		let every = Duration::from_mins(30);
		assert_eq!(Beats::default().due_in(every, now), Duration::ZERO);
		let ten_ago = Beats { last: Some("2026-10-03T09:50:00Z".parse().unwrap()) };
		assert_eq!(ten_ago.due_in(every, now), Duration::from_mins(20));
		let long_ago = Beats { last: Some("2026-10-03T08:00:00Z".parse().unwrap()) };
		assert_eq!(long_ago.due_in(every, now), Duration::ZERO);
		let future = Beats { last: Some("2026-10-03T11:00:00Z".parse().unwrap()) };
		assert_eq!(future.due_in(every, now), every);
	}

	#[test]
	fn beats_round_trip_through_their_file() {
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("state").join("heartbeat.json");
		assert_eq!(Beats::load(&file), Beats::default());
		let beats = Beats { last: Some("2026-10-03T09:50:00Z".parse().unwrap()) };
		beats.save(&file).unwrap();
		assert_eq!(Beats::load(&file), beats);
	}
}
