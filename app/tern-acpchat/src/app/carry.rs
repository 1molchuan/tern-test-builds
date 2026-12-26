//! Handing the conversation over to a chat on another machine, and going on
//! with one that came from there ([`crate::carry`]).

use std::path::Path;

use stencil_acp::acp::{self, SessionConfigOptionCategory as Category};

use super::{App, requests::Pending};
use crate::{
	Start,
	carry::{Carried, Waiting},
	config::select_of,
	model::Tone,
};

impl App {
	/// Shows the conversation that came here for a new session, before the
	/// agent even starts: it is there when the agent isn't installed or
	/// signed in.
	pub(super) fn show_carried(&mut self) {
		if self.launch.start == Start::New {
			self.recall_carried(0);
		}
	}

	/// Appends what was said from message `from` on as context for the next
	/// prompt, and says so.
	fn recall_carried(&mut self, from: usize) {
		let Some(waiting) = &self.carried else {
			return;
		};
		let said = waiting.carried.said.get(from..).unwrap_or_default();
		if said.is_empty() {
			return;
		}
		self.transcript.recall(said);
		self
			.transcript
			.notice(Tone::Info, stencil_i18n::tr!("app_carry.came_as_text", agent = self.name()));
	}

	/// What waits for session `id`, if anything.
	pub(super) fn waiting_for(&self, id: &acp::SessionId) -> Option<Waiting> {
		Waiting::of(&self.launch.state_dir, &self.launch.agent.id, &id.0)
	}

	/// Session `id` opened; `moved`: in place of another one that was open.
	/// The session gets what it doesn't hold of the conversation that came
	/// here, or that waits for it.
	pub(super) fn adopt_carried(&mut self, id: &acp::SessionId, moved: bool) {
		let untold = self.session.untold.take();
		if moved {
			// It keeps waiting for the session the chat left.
			self.carried = None;
		}
		if self.carried.is_none() {
			self.carried = untold.or_else(|| self.waiting_for(id));
		}
		let Some(waiting) = &mut self.carried else {
			return;
		};
		let carried = &waiting.carried;
		let from = if carried.session.as_deref() == Some(&*id.0) {
			carried.known
		} else {
			0
		};
		if from >= carried.said.len() {
			return self
				.carried
				.take()
				.into_iter()
				.for_each(|waiting| waiting.done());
		}
		let moving = self.session.moving.as_ref();
		let cwd = moving
			.filter(|(session, _)| session == id)
			.map_or(&self.launch.cwd, |(_, place)| &place.cwd);
		waiting.wait_for(&self.launch.state_dir, &id.0, from, cwd);
		if !self.transcript.awaits_context() {
			self.recall_carried(from);
		}
	}

	/// A turn ended: once the agent answered with the context, nothing waits
	/// any more.
	pub(super) fn settle_carried(&mut self) {
		if !self.transcript.awaits_context()
			&& let Some(waiting) = self.carried.take()
		{
			waiting.done();
		}
	}

	/// Tern asks for the conversation in `file`. It asks again until the file
	/// is there: a chat still opening its session doesn't know it yet.
	pub(super) fn hand_over(&self, file: &Path) {
		let starting = self.agent.install.is_some()
			|| self.opening_session()
			|| self
				.requests
				.in_flight(|p| matches!(p, Pending::Initialize | Pending::Newest));
		if starting || !file.is_absolute() || file.exists() {
			return;
		}
		if let Err(err) = self.conversation().write(file) {
			tracing::warn!(%err, file = %file.display(), "cannot hand the conversation over");
		}
	}

	/// The conversation as it stands, with what the chat runs on.
	fn conversation(&self) -> Carried {
		let mut said = self.transcript.said();
		// The session it belongs to never opened here.
		if said.is_empty()
			&& let Some(waiting) = &self.carried
		{
			said.clone_from(&waiting.carried.said);
		}
		let session = &self.transcript.session;
		let current = |category: Category| {
			let (_, select) = select_of(&session.config, &category)?;
			Some(select.current_value.0.to_string())
		};
		Carried {
			agent: self.launch.agent.id.clone(),
			session: match (&self.session.id, &self.launch.start) {
				(Some(id), _) => Some(id.0.to_string()),
				(None, Start::Resume(id)) => Some(id.clone()),
				(None, _) => None,
			},
			cwd: None,
			model: current(Category::Model)
				.or_else(|| self.session.legacy.as_ref().map(|m| m.current.clone()))
				.or_else(|| self.launch.model.clone()),
			effort: current(Category::ThoughtLevel).or_else(|| self.launch.effort.clone()),
			mode: session
				.mode
				.clone()
				.or_else(|| current(Category::Mode))
				.or_else(|| self.launch.mode.clone()),
			said,
			known: 0,
		}
	}
}
