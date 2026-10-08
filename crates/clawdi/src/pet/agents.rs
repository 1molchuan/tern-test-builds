//! Agent sessions in the pet: the news Tern sends ([`Pet::feed`]) and the
//! pet's response to each (port of `ClawdiController.handleAgentOutput`):
//! the thinking dots and provider badges, edit pops, and the completion and
//! waiting reactions.

use crossbeam_channel::{Receiver, Sender};

use crate::{
	agents::{AgentNews, AgentProviderCounts, reaction::AgentReaction},
	pet::Pet,
};

/// The pet's end of the news channel.
pub struct Agents {
	/// Where Tern (and world commands) send news.
	feed:    Sender<AgentNews>,
	/// News awaiting the next frame.
	news:    Receiver<AgentNews>,
	/// The models of the sessions working now.
	working: Vec<String>,
}

impl Default for Agents {
	fn default() -> Self {
		let (feed, news) = crossbeam_channel::unbounded();
		Self { feed, news, working: Vec::new() }
	}
}

impl Pet {
	/// Where Tern sends news of the agents in its panes; the pet reads it
	/// each frame, so the sender wakes the pet's window after sending
	/// ([`stencil_platform::Window::request_frame`]).
	pub fn feed(&self) -> Sender<AgentNews> {
		self.agents.feed.clone()
	}

	/// The number of sessions working now.
	pub const fn working_sessions(&self) -> usize {
		self.agents.working.len()
	}

	/// Applies the news that arrived since the last frame.
	pub(super) fn poll_agents(&mut self) {
		while let Ok(news) = self.agents.news.try_recv() {
			self.hear(news);
		}
	}

	/// The pet's response to one piece of news (world commands deliver it
	/// directly).
	pub(super) fn hear(&mut self, news: AgentNews) {
		match news {
			AgentNews::Working(models) => {
				let counts = AgentProviderCounts::of(&models);
				self.state.thinking = !models.is_empty();
				self.state.openai_count = u32::try_from(counts.openai).unwrap_or(u32::MAX);
				self.state.anthropic_count = u32::try_from(counts.anthropic).unwrap_or(u32::MAX);
				self.agents.working = models;
			},
			AgentNews::Finished { agent, title } => {
				self.apply_reaction(AgentReaction::finished(&agent, title.as_deref()));
			},
			AgentNews::Waiting { agent, ask, title } => {
				self.apply_reaction(AgentReaction::waiting(&agent, ask, title.as_deref()));
			},
			AgentNews::Edited { cwd, edits } => {
				self
					.motion
					.pops
					.spawn(&mut self.state.edit_pops, self.now, &edits, cwd.as_deref());
			},
		}
	}
}
