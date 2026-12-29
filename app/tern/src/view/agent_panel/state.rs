//! Subtask display state, status formatting, and available action matrix.

use std::borrow::Cow;

use stencil_i18n::{Arg, tr};

use super::standing::Group;
use crate::session::{
	Pane,
	orchestration::api::{Reason, State},
};

/// How long ago `since` was at `now`, short enough to end a row: `<1m`,
/// `4m`, `2h`, `6d`, `3mo`, `1y`.
pub(super) fn age(since: jiff::Timestamp, now: jiff::Timestamp) -> String {
	let mins = (now.as_second() - since.as_second()).max(0) / 60;
	let days = mins / 1440;
	match (mins, days) {
		(0, _) => String::from("<1m"),
		(1..60, _) => format!("{mins}m"),
		(_, 0) => format!("{}h", mins / 60),
		(_, 1..30) => format!("{days}d"),
		(_, 30..365) => format!("{}mo", days / 30),
		_ => format!("{}y", days / 365),
	}
}

/// Maximum characters shown in the anchored result preview before truncating.
#[cfg(native)]
pub(super) const PREVIEW_CHARS: usize = 1200;

/// What a subtask row displays: one of the 8 real orchestration states, or
/// quiet `Idle` for a legacy pane-only child with no ledger task record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SubtaskState {
	Task(State),
	Idle,
}

/// What `pane` is doing, for its row. A chat says itself when it works: one
/// that has not yet, opened again and waiting for the user, does not, where
/// [`Group::of`] goes by its command still running.
pub(super) fn group_of(pane: &Pane) -> Group {
	match Group::of(pane) {
		Group::Working if pane.chat_surface() && !pane.working() && !pane.agent.pending => {
			Group::Idle
		},
		group => group,
	}
}

/// Whether nobody has seen yet how `pane`'s last turn ended.
pub(super) const fn unseen(pane: &Pane) -> bool {
	pane.signals.alert.is_some()
}

impl SubtaskState {
	/// The state of a chat's own row, whose light calls for a look: a finish
	/// `seen` calls for none, though its program still tells of it.
	pub(super) const fn lit(self, seen: bool) -> Self {
		match self {
			Self::Task(State::Done) if seen => Self::Idle,
			state => state,
		}
	}

	/// How a task in `state`, for `reason` if it failed, shows. One its user
	/// stopped did not fail: it is over as one they cancelled is.
	pub(super) const fn of(state: State, reason: Option<Reason>) -> Self {
		match (state, reason) {
			(State::Failed, Some(Reason::UserStopped)) => Self::Task(State::Cancelled),
			_ => Self::Task(state),
		}
	}

	/// Stable `data-task-state` attribute value for CSS and tests.
	pub(super) const fn key(self) -> &'static str {
		match self {
			Self::Task(State::Queued) => "queued",
			Self::Task(State::Starting) => "starting",
			Self::Task(State::Running) => "running",
			Self::Task(State::AwaitingApproval) => "awaiting_approval",
			Self::Task(State::Offline) => "offline",
			Self::Task(State::Done) => "done",
			Self::Task(State::Failed) => "failed",
			Self::Task(State::Cancelled) => "cancelled",
			Self::Idle => "idle",
		}
	}

	/// Whether this subtask counts as completed for the hide-completed toggle.
	pub(super) const fn is_completed(self) -> bool {
		matches!(self, Self::Task(State::Done))
	}

	/// Whether its turn is over, however it ended.
	pub(super) const fn is_over(self) -> bool {
		matches!(self, Self::Task(state) if state.ended())
	}

	/// Derives a display state from a pane and its host's link state when no
	/// ledger task record is available (or on web where `api::ops` is absent).
	pub(super) fn from_pane(pane: &Pane, connected: bool) -> Self {
		if !connected {
			return Self::Task(State::Offline);
		}
		match group_of(pane) {
			Group::Waiting => Self::Task(State::AwaitingApproval),
			Group::Failed => Self::Task(State::Failed),
			Group::Working => Self::Task(State::Running),
			Group::Done => Self::Task(State::Done),
			Group::Idle => Self::Idle,
		}
	}

	/// Full localized status label (used in popovers, phone subtitles, and
	/// ARIA).
	pub(super) fn label(self, reason: Option<Reason>) -> Cow<'static, str> {
		match self {
			Self::Task(State::Queued) => tr!("stage.tasks.state_queued"),
			Self::Task(State::Starting) => tr!("stage.tasks.state_starting"),
			Self::Task(State::Running) => tr!("stage.tasks.state_running"),
			Self::Task(State::AwaitingApproval) => tr!("stage.tasks.state_approval"),
			Self::Task(State::Offline) => tr!("stage.tasks.state_offline"),
			Self::Task(State::Done) => tr!("stage.tasks.state_done"),
			Self::Task(State::Failed) if reason == Some(Reason::Interrupted) => {
				tr!("stage.tasks.state_interrupted")
			},
			Self::Task(State::Failed) if reason == Some(Reason::NotAllowed) => {
				tr!("stage.tasks.state_not_allowed")
			},
			Self::Task(State::Failed) => tr!("stage.tasks.state_failed"),
			Self::Task(State::Cancelled) if reason == Some(Reason::UserStopped) => {
				tr!("stage.tasks.state_user_stopped")
			},
			Self::Task(State::Cancelled) => tr!("stage.tasks.state_cancelled"),
			Self::Idle => Cow::Borrowed(""),
		}
	}

	/// Concise single-carrier right-hand meta text for a subtask row.
	/// Avoids duplicating status words where the leading icon + duration already
	/// communicate the state cleanly (Running -> `42s`, Done -> `1m`).
	pub(super) fn row_meta(
		self,
		reason: Option<Reason>,
		since_ms: Option<u64>,
		ended_ms: Option<u64>,
		now_ms: u64,
		phone: bool,
	) -> String {
		match self {
			Self::Task(State::Running) => since_ms
				.and_then(|ts| elapsed_active(ts, now_ms))
				.unwrap_or_else(|| tr!("stage.tasks.state_running").into_owned()),
			Self::Task(State::Done) => ended_ms
				.or(since_ms)
				.and_then(|ts| elapsed_done(ts, now_ms, phone))
				.unwrap_or_else(|| tr!("stage.tasks.state_done").into_owned()),
			Self::Task(State::AwaitingApproval) => {
				if phone {
					tr!("stage.tasks.state_approval").into_owned()
				} else {
					tr!("stage.tasks.state_approval_short").into_owned()
				}
			},
			Self::Idle => String::new(),
			other => other.label(reason).into_owned(),
		}
	}

	/// Status header text for anchored popovers and phone action sheets.
	#[cfg(native)]
	pub(super) fn popover_status(
		self,
		reason: Option<Reason>,
		since_ms: Option<u64>,
		ended_ms: Option<u64>,
		now_ms: u64,
	) -> String {
		let label = self.label(reason);
		let span = match self {
			Self::Task(State::Running) => since_ms.and_then(|ts| elapsed_active(ts, now_ms)),
			Self::Task(State::Done) => ended_ms
				.or(since_ms)
				.and_then(|ts| elapsed_done(ts, now_ms, false)),
			_ => None,
		};
		match (label.is_empty(), span) {
			(true, Some(span)) => span,
			(true, None) => String::new(),
			(false, Some(span)) => format!("{label} · {span}"),
			(false, None) => label.into_owned(),
		}
	}
}

/// Which existing `session::orchestration::api` operations are valid for a
/// subtask in its current state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TaskOps {
	pub approve:     bool,
	pub view_result: bool,
	pub follow_up:   bool,
	pub cancel:      bool,
	pub archive:     bool,
	pub open_pane:   bool,
}

impl TaskOps {
	#[cfg(native)]
	pub(super) const fn compute(
		state: SubtaskState,
		reason: Option<Reason>,
		has_task: bool,
		has_pane: bool,
	) -> Self {
		let none = Self {
			approve:     false,
			view_result: false,
			follow_up:   false,
			cancel:      false,
			archive:     false,
			open_pane:   has_pane,
		};
		if !has_task {
			return none;
		}
		let SubtaskState::Task(s) = state else {
			return none;
		};
		let approve = matches!(s, State::AwaitingApproval);
		let view_result = matches!(
			s,
			State::Running
				| State::AwaitingApproval
				| State::Offline
				| State::Done
				| State::Failed
				| State::Cancelled
		);
		let follow_up = match s {
			State::Queued | State::Starting | State::Running | State::AwaitingApproval => true,
			State::Done | State::Cancelled => has_pane,
			State::Failed => {
				has_pane
					&& !matches!(
						reason,
						Some(Reason::Gone | Reason::LaunchTimeout | Reason::Unsupported)
					)
			},
			State::Offline => false,
		};
		let archive = s.ended();
		Self { approve, view_result, follow_up, cancel: !archive, archive, open_pane: has_pane }
	}

	/// On web, `api::ops` is unavailable: show status only and keep pane jump.
	#[cfg(not(native))]
	pub(super) const fn compute(
		_state: SubtaskState,
		_reason: Option<Reason>,
		_has_task: bool,
		has_pane: bool,
	) -> Self {
		Self {
			approve:     false,
			view_result: false,
			follow_up:   false,
			cancel:      false,
			archive:     false,
			open_pane:   has_pane,
		}
	}

	/// Whether the subtask has any task-level action buttons to swap in on
	/// desktop hover/focus or open in the phone action sheet.
	pub(super) const fn has_actions(self, has_task: bool) -> bool {
		has_task
			&& (self.approve || self.view_result || self.follow_up || self.cancel || self.open_pane)
	}
}

/// Why a task failed, on one line: what its chat or program said, else what
/// its reason means.
pub(super) fn failure_note(error: Option<&str>, reason: Option<Reason>) -> String {
	error
		.and_then(|error| error.lines().map(str::trim).find(|line| !line.is_empty()))
		.map(str::to_owned)
		.or_else(|| Some(reason_note(reason?).into_owned()))
		.unwrap_or_default()
}

/// Human explanation for a task's failure [`Reason`].
pub(super) fn reason_note(reason: Reason) -> Cow<'static, str> {
	match reason {
		Reason::Gone => tr!("stage.tasks.reason_gone"),
		Reason::LaunchTimeout => tr!("stage.tasks.reason_timeout"),
		Reason::Unsupported => tr!("stage.tasks.reason_unsupported"),
		Reason::Interrupted => tr!("stage.tasks.reason_interrupted"),
		Reason::AgentError => tr!("stage.tasks.reason_error"),
		Reason::NotAllowed => tr!("stage.tasks.reason_not_allowed"),
		Reason::NotStarted => tr!("stage.tasks.reason_not_started"),
		Reason::UserStopped => tr!("stage.tasks.reason_user_stopped"),
	}
}

/// Truncates `text` to at most `max_chars` characters on a UTF-8 boundary,
/// returning the prefix and whether truncation happened.
#[cfg(native)]
pub(super) fn truncate_preview(text: &str, max_chars: usize) -> (&str, bool) {
	match text.char_indices().nth(max_chars) {
		Some((byte_idx, _)) => (&text[..byte_idx], true),
		None => (text, false),
	}
}

/// Rejects synthetic/zero timestamps (such as test clocks at 0 against a real
/// wall clock) so rows never display nonsensical multi-decade spans.
fn valid_delta_secs(ts_ms: u64, now_ms: u64) -> Option<u64> {
	const MAX_SANE_SECS: u64 = 365 * 24 * 3600;
	if ts_ms == 0 || ts_ms > now_ms + 60_000 {
		return None;
	}
	let secs = now_ms.saturating_sub(ts_ms) / 1000;
	(secs <= MAX_SANE_SECS).then_some(secs)
}

fn elapsed_active(since_ms: u64, now_ms: u64) -> Option<String> {
	let secs = valid_delta_secs(since_ms, now_ms)?;
	if secs < 60 {
		return Some(format!("{}s", secs.max(1)));
	}
	let mins = secs / 60;
	let (h, m) = (mins / 60, mins % 60);
	Some(match mins {
		1..60 => format!("{m}m"),
		60..1440 => format!("{h}h {m:02}m"),
		_ => format!("{}d", h / 24),
	})
}

fn elapsed_done(ended_ms: u64, now_ms: u64, ago: bool) -> Option<String> {
	let secs = valid_delta_secs(ended_ms, now_ms)?;
	if secs < 60 {
		return Some(tr!("stage.standing.just_now").into_owned());
	}
	let mins = secs / 60;
	let (h, m) = (mins / 60, mins % 60);
	let length = match mins {
		1..60 => format!("{m}m"),
		60..1440 => format!("{h}h"),
		_ => format!("{}d", h / 24),
	};
	if ago {
		Some(tr!("stage.standing.time_ago", length = Arg::display(&length)))
	} else {
		Some(length)
	}
}

#[cfg(all(test, desktop))]
mod tests {
	use super::*;

	#[test]
	fn a_task_not_allowed_reads_neither_as_failed_nor_as_interrupted() {
		let failed = SubtaskState::Task(State::Failed);
		let label = failed.label(Some(Reason::NotAllowed));
		assert_eq!(label, tr!("stage.tasks.state_not_allowed"));
		assert_eq!(failed.row_meta(Some(Reason::NotAllowed), None, None, 0, false), label);
		for other in [Some(Reason::Interrupted), Some(Reason::AgentError), None] {
			assert_ne!(failed.label(other), label);
		}
		assert_eq!(reason_note(Reason::NotAllowed), tr!("stage.tasks.reason_not_allowed"));
	}
}
