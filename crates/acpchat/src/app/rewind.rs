//! Rewinding the chat to a prompt (a user card's Edit, Esc Esc): the chat
//! goes on from right before it, the prompt's text back in the composer to
//! edit and send again.

use super::{App, CLAUDE};
use crate::{
	model::{Entry, Tone},
	transcript::Rewind,
};

/// The adapters that cut a forked session after a message
/// (`session/fork._meta.jetbrains.air.fork`); other agents fork whole
/// sessions.
const CUTS: [&str; 2] = [CLAUDE, "codex"];

impl App {
	/// Whether the chat can rewind to any prompt: the agent forks sessions
	/// cut after a message and replays them (`session/load`). Every agent can
	/// rewind to the first prompt (a new session).
	pub(super) fn can_rewind(&self) -> bool {
		CUTS.contains(&self.launch.agent.id.as_str())
			&& self.agent.can_fork()
			&& self.agent.caps().is_some_and(|c| c.load_session)
	}

	/// Rewinds to user entry `entry`: the chat goes on in a copy of the
	/// session cut right before its prompt (`session/fork`, then the copy
	/// replays), or in a new session for the first prompt, and the prompt's
	/// text replaces the draft. The session it leaves stays in the agent's
	/// history. While a turn runs, or where the agent can't cut, a notice
	/// says why nothing happened.
	pub(super) fn rewind(&mut self, entry: usize) {
		let Some(text) = self.transcript.user_text(entry).map(str::to_owned) else {
			return;
		};
		if self.prompts.turn.is_some() {
			self
				.transcript
				.notice(Tone::Info, stencil_i18n::tr!("app_rewind.stop_the_turn_first").into_owned());
			return;
		}
		match self.transcript.rewind_point(entry) {
			Some(Rewind::Start) => {
				self.session.observer = None;
				self.transcript.clear();
				self.transcript.push(Entry::Welcome);
				self.new_session();
			},
			Some(Rewind::At(point))
				if self.can_rewind()
					&& let Some(id) = self.session.id.clone() =>
			{
				self.fork_session(id, Some(&point));
			},
			_ => {
				self.transcript.notice(
					Tone::Info,
					stencil_i18n::tr!("app_rewind.can_t_go_back_here", agent = self.name()),
				);
				return;
			},
		}
		self.draft.composer.set(text, None);
	}
}
