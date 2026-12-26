//! Turns `OpenCode` starts on its own: a finished subagent or background
//! command wakes the session, whose updates then come with no prompt running
//! and nothing to mark where they start or end.

use std::time::{Duration, Instant};

use serde_json::json;
use stencil_acp::{acp, ext::opencode};

use super::{
	App, Turn, Ui,
	requests::{Cancel, Pending},
};
use crate::{
	osc,
	transcript::{End, Pause, now_ms},
};

/// How long such a turn may say nothing after its last words before it
/// counts as over.
const SAID: Duration = Duration::from_secs(4);
/// How long the model may take to go on after a thought or a call.
const THOUGHT: Duration = Duration::from_secs(30);

/// Whether `update` says that the agent began to work.
fn starts(update: &acp::SessionUpdate) -> bool {
	match update {
		acp::SessionUpdate::AgentMessageChunk(_)
		| acp::SessionUpdate::AgentThoughtChunk(_)
		| acp::SessionUpdate::ToolCall(_) => true,
		acp::SessionUpdate::CompactionUpdate(update) => {
			update.status == acp::CompactionStatus::InProgress
		},
		acp::SessionUpdate::SessionInfoUpdate(update) => {
			matches!(opencode::Retry::from_meta(update.meta.as_ref()), Some(Some(_)))
		},
		_ => false,
	}
}

/// Whether `update` tells a setting rather than work.
const fn sets(update: &acp::SessionUpdate) -> bool {
	matches!(
		update,
		acp::SessionUpdate::AvailableCommandsUpdate(_)
			| acp::SessionUpdate::ConfigOptionUpdate(_)
			| acp::SessionUpdate::CurrentModeUpdate(_)
	)
}

impl App {
	/// `note` arrived for the open session. With no turn running it starts
	/// one, or goes on with the one that ended a moment ago.
	pub(super) fn hear(&mut self, ui: &mut Ui, note: &acp::SessionNotification) {
		if !self.is_open_code()
			|| self.session.opening.is_some()
			|| self.session.id.as_ref() != Some(&note.session_id)
			|| self.halting()
		{
			return;
		}
		if let Some(turn) = &mut self.prompts.turn {
			if let Some(heard) = &mut turn.woken
				&& !sets(&note.update)
			{
				*heard = Instant::now();
			}
			return;
		}
		if !starts(&note.update) {
			return;
		}
		let now = now_ms();
		let ran = self.transcript.resume_agent_turn(now);
		if ran.is_none() {
			let goal = self.transcript.session.goal.as_ref();
			let source = if goal.is_some_and(|goal| goal.status == opencode::GoalStatus::Active) {
				"goal"
			} else {
				"background_notification"
			};
			self.transcript.agent_turn(source, now);
		}
		let heard = Instant::now();
		self.prompts.turn = Some(Turn {
			started:   heard
				.checked_sub(Duration::from_millis(ran.unwrap_or(0)))
				.unwrap_or(heard),
			age:       None,
			stopping:  false,
			preempted: false,
			agent:     true,
			woken:     Some(heard),
		});
		ui.raw(osc::BUSY);
	}

	/// Ends a turn the agent started without saying so once it went quiet.
	pub(super) fn settle_woken(&mut self, ui: &mut Ui) {
		let Some(heard) = self.prompts.turn.as_ref().and_then(|turn| turn.woken) else {
			return;
		};
		let wait = match self.transcript.pause() {
			_ if self.prompts.steering.is_some() => return,
			Pause::Busy => return,
			Pause::Thinking => THOUGHT,
			Pause::Ended => SAID,
		};
		let quiet = heard.elapsed();
		if quiet < wait {
			return;
		}
		// It ran until its last update, not until now.
		let quiet = u64::try_from(quiet.as_millis()).unwrap_or(u64::MAX);
		self
			.transcript
			.end_agent_turn(now_ms().saturating_sub(quiet));
		self.end_agent_turn(ui, (osc::State::Done, None));
		self.screen.dirty = true;
	}

	/// Stops a turn the agent started. `OpenCode` cancels only a prompt's
	/// turn; closing the session stops whatever runs in it, after which it
	/// is attached again ([`Self::reattach`]). That would lose track of
	/// subagents and commands still in the background, so with any of them
	/// the turn goes on.
	pub(super) fn halt(&mut self, ui: &mut Ui) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		self.watch_processes();
		let background = self.transcript.jobs().next().is_some()
			|| self
				.transcript
				.subagents()
				.iter()
				.any(|agent| !agent.status.settled());
		if background {
			self.hint(stencil_i18n::tr!("app_wake.cant_stop", agent = self.name()));
			return;
		}
		self.request(
			acp::AGENT_METHOD_NAMES.session_close,
			&acp::CloseSessionRequest::new(session.clone()),
			Pending::Halt,
		);
		self.cancel_scoped(&Cancel { session: Some(&*session.0), requests: &[] });
		self
			.transcript
			.end_turn(End::Response(json!({ "stopReason": "cancelled" })), now_ms());
		self.end_agent_turn(ui, (osc::State::Idle, None));
	}

	/// Whether the open session is let go to stop it.
	pub(super) fn halting(&self) -> bool {
		self
			.requests
			.in_flight(|p| matches!(p, Pending::Halt | Pending::Reattach))
	}

	/// `session/resume` of the open session once closing it stopped its turn.
	pub(super) fn reattach(&mut self) {
		let Some(session) = self.session.id.clone() else {
			return;
		};
		let dirs = self.launch.add_dirs.clone();
		let (servers, dirs) = self.extras(&dirs);
		let request = acp::ResumeSessionRequest::new(session, self.launch.cwd.clone())
			.mcp_servers(servers)
			.additional_directories(dirs)
			.meta(self.session_meta());
		self.request(acp::AGENT_METHOD_NAMES.session_resume, &request, Pending::Reattach);
	}
}
