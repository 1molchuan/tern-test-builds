//! What the user does with a subagent from the tray, its card or its
//! conversation: look, stop, write to it, pick its model, put it away; and
//! what Tern is told of the subagents and background commands.
//!
//! Only `OpenCode` takes a message for a subagent itself: its session is an
//! ordinary one, joined with `session/resume` and written to as the main one
//! is. Claude, Codex and Antigravity let only the main agent speak to its
//! subagents. Asked to pass a message on, Claude's did what it said itself
//! instead, so none of them offers it.

use serde_json::Value;
use stencil_acp::{
	RpcError, acp,
	catalog::Source,
	ext::{self, SteerOutcome},
};
use stencil_hash::HashMap;

use super::{App, Ui, requests::Pending};
use crate::{
	agy,
	composer::Composer,
	config::select_of,
	history::History,
	model::ToolStatus,
	osc,
	overlay::ModelChoice,
	overlays::picker::Picker,
	view::{
		TerminalLookup, dock,
		tray::{self, Act, Doing, Job, Reach},
	},
};

/// A request about a subagent's session (`OpenCode`).
#[derive(Clone, Debug)]
pub(super) enum Ask {
	/// `session/resume`, which joins the subagent's session, then what was to
	/// be done with it.
	Join { child: String, then: Then },
	/// `_session/steering` with this text.
	Steer { child: String, text: String },
	/// `session/prompt` with this text, to one at rest.
	Prompt { child: String, text: String },
	/// `session/set_config_option`.
	Model { child: String },
	/// `session/close`, which ends its work.
	Stop,
}

/// What a subagent's session was joined for.
#[derive(Clone, Debug)]
pub(super) enum Then {
	/// To send this message.
	Tell(String),
	/// To pick its model.
	Model,
}

/// How many lines of a command's output the closer look at it shows.
const JOB_LINES: usize = 8;

/// The subagents' part of [`super::Screen`].
#[derive(Default)]
pub(super) struct Subagents {
	/// The tray card looked closer at, by its `ref`.
	pub(super) peek:   Option<String>,
	/// The message being written, and the call of the subagent it is for.
	pub(super) aside:  Option<(String, Composer)>,
	/// The session whose model the open model switcher picks.
	pub(super) tuning: Option<String>,
	/// The sessions joined.
	joined:            Vec<String>,
}

impl App {
	/// Whether the agent is the built-in `id`.
	fn runs(&self, id: &str) -> bool {
		let agent = &self.launch.agent;
		agent.source == Source::BuiltIn && agent.id == id
	}

	/// How a message from the user reaches this agent's subagents.
	pub(super) fn reach(&self) -> Reach {
		if self.runs("opencode") {
			Reach::Direct
		} else {
			Reach::None
		}
	}

	/// The call of the subagent called `name`.
	fn named(&self, name: &str) -> Option<String> {
		self
			.transcript
			.observed()
			.find(|agent| agent.name == name)
			.map(|agent| agent.tool.id.clone())
	}

	/// The background commands, as the tray shows them: those running, and
	/// those that failed until they are put away.
	pub(super) fn tray_jobs(&self, terminal: TerminalLookup<'_>) -> Vec<Job<'_>> {
		self
			.transcript
			.jobs()
			.filter(|job| job.backgrounded() || job.detached())
			.map(|job| (job, None))
			.chain(
				self
					.transcript
					.failed_jobs()
					.map(|(job, took)| (job, Some(took))),
			)
			.map(|(job, took)| Job {
				call: &job.id,
				name: job.command_name().into(),
				command: job
					.command()
					.filter(|command| *command != job.command_name())
					.unwrap_or_default(),
				output: dock::last_lines(job, terminal, JOB_LINES).into(),
				started: job.started,
				took,
				status: if took.is_some() {
					ToolStatus::Error
				} else {
					ToolStatus::Running
				},
				stoppable: took.is_none() && self.stops_job(&job.id),
			})
			.collect()
	}

	/// The user did `act` with the subagent `name`, or with the background
	/// command of that call.
	pub(super) fn tray_act(&mut self, ui: &mut Ui, act: Act, name: &str) {
		match act {
			Act::DismissAll => {
				self.transcript.dismiss_finished();
				self.transcript.dismiss_jobs(None);
				self.screen.subagents.peek = None;
				return;
			},
			Act::Peek => {
				if name == tray::DONE {
					self.transcript.saw_finished();
				} else if let Some(call) = self.named(name) {
					self.transcript.saw_subagent(&call);
				}
				self.screen.subagents.peek = (!name.is_empty()).then(|| name.to_owned());
				return;
			},
			_ => {},
		}
		let Some(call) = self.named(name) else {
			if self.transcript.tool(name).is_none() {
				return;
			}
			match act {
				Act::Open => {
					self.screen.subagents.peek = None;
					self.reveal(ui, name);
				},
				Act::Stop => self.stop_job(name),
				Act::Dismiss => {
					self.transcript.dismiss_jobs(Some(name));
					self.screen.subagents.peek = None;
				},
				_ => {},
			}
			return;
		};
		let session = || {
			let agent = self.transcript.observed().find(|a| a.tool.id == call)?;
			Some(agent.session()?.to_owned())
		};
		match act {
			Act::Open | Act::Message => {
				self.screen.subagents.peek = None;
				self.view_child(&call);
			},
			Act::Stop => {
				if let Some(session) = session() {
					self.stop_subagent(session);
				}
			},
			Act::Model => {
				if let Some(child) = session() {
					self.join(child, Then::Model);
				}
			},
			Act::Dismiss => self.transcript.dismiss_subagent(&call),
			Act::Peek | Act::DismissAll => {},
		}
	}

	/// Stops what the subagent of `session` does: `session/cancel`, which
	/// `OpenCode` hears only as `session/close`.
	pub(super) fn stop_subagent(&mut self, session: String) {
		self.screen.subagents.joined.retain(|id| *id != session);
		let session = acp::SessionId::new(session);
		if self.runs("opencode") {
			self.request(
				acp::AGENT_METHOD_NAMES.session_close,
				&acp::CloseSessionRequest::new(session),
				Pending::Child(Ask::Stop),
			);
		} else if let Some(client) = &self.agent.client {
			client
				.notify(acp::AGENT_METHOD_NAMES.session_cancel, &acp::CancelNotification::new(session));
		}
	}

	/// The composer of the message to the subagent on screen; `None` where
	/// it takes none.
	pub(super) fn aside(&mut self) -> Option<&mut Composer> {
		let (call, _) = self.screen.child.as_ref()?;
		let agent = self
			.transcript
			.observed()
			.find(|agent| agent.tool.id == *call)?;
		if !self.reach().reaches(agent) {
			return None;
		}
		let aside = &mut self.screen.subagents.aside;
		if aside.as_ref().is_none_or(|(of, _)| of != call) {
			*aside = Some((call.clone(), Composer::new(History::default())));
		}
		aside.as_mut().map(|(_, composer)| composer)
	}

	/// Sends what the user wrote to the subagent on screen.
	pub(super) fn send_aside(&mut self) {
		let Some(text) = self.aside().map(Composer::take) else {
			return;
		};
		let text = text.trim();
		let child = self.screen.child.as_ref().and_then(|(call, _)| {
			let agent = self
				.transcript
				.observed()
				.find(|agent| agent.tool.id == *call)?;
			Some(agent.session()?.to_owned())
		});
		if let Some(session) = child.filter(|_| !text.is_empty()) {
			self.join(session, Then::Tell(text.to_owned()));
		}
	}

	/// Joins the subagent's session `child`, once, then goes on with `then`.
	fn join(&mut self, child: String, then: Then) {
		if self.screen.subagents.joined.contains(&child)
			&& let Then::Tell(text) = then
		{
			return self.tell(child, text);
		}
		let request =
			acp::ResumeSessionRequest::new(acp::SessionId::new(child.as_str()), &*self.launch.cwd);
		self.request(
			acp::AGENT_METHOD_NAMES.session_resume,
			&request,
			Pending::Child(Ask::Join { child, then }),
		);
	}

	/// Steers the subagent's session `child` with `text`.
	fn tell(&mut self, child: String, text: String) {
		let blocks = vec![acp::ContentBlock::from(text.as_str())];
		let request = ext::SteerRequest::new(acp::SessionId::new(child.as_str()), blocks);
		self.request(ext::STEERING, &request, Pending::Child(Ask::Steer { child, text }));
	}

	/// The agent answered a request about a subagent's session.
	pub(super) fn child_answered(&mut self, ask: Ask, result: Value) {
		match ask {
			Ask::Join { child, then } => {
				if !self.screen.subagents.joined.contains(&child) {
					self.screen.subagents.joined.push(child.clone());
				}
				match then {
					Then::Tell(text) => self.tell(child, text),
					Then::Model => {
						let options = serde_json::from_value::<acp::ResumeSessionResponse>(result)
							.ok()
							.and_then(|r| r.config_options)
							.unwrap_or_default();
						let model = select_of(&options, &acp::SessionConfigOptionCategory::Model);
						if let Some(picker) = model.and_then(|(option, _)| Picker::models(option, None)) {
							self.screen.subagents.tuning = Some(child);
							self.overlays.open(picker);
						}
					},
				}
			},
			Ask::Steer { child, text } => match SteerOutcome::parse(&result) {
				Some(SteerOutcome::Injected | SteerOutcome::StartedNewTurn) => {
					self.transcript.told_subagent(&child, text);
				},
				Some(SteerOutcome::PromptRequired) => {
					let blocks = vec![acp::ContentBlock::from(text.as_str())];
					let request = acp::PromptRequest::new(acp::SessionId::new(child.as_str()), blocks);
					self.transcript.told_subagent(&child, text.clone());
					self.request(
						acp::AGENT_METHOD_NAMES.session_prompt,
						&request,
						Pending::Child(Ask::Prompt { child, text }),
					);
				},
				_ => self.not_told(&child, text),
			},
			Ask::Model { child } => {
				if let Ok(r) = serde_json::from_value::<acp::SetSessionConfigOptionResponse>(result)
					&& let Some((_, option)) =
						select_of(&r.config_options, &acp::SessionConfigOptionCategory::Model)
					&& let Some(model) = crate::config::current_name(option)
				{
					self.transcript.subagent_told(&child, Some(model), None);
				}
			},
			Ask::Prompt { .. } | Ask::Stop => {},
		}
	}

	/// The agent refused a request about a subagent's session.
	pub(super) fn child_refused(&mut self, ask: Ask, err: RpcError) {
		match ask {
			Ask::Join { child, then: Then::Tell(text) }
			| Ask::Steer { child, text }
			| Ask::Prompt { child, text } => {
				tracing::warn!(code = err.code, message = %err.message, "a message to a subagent was refused");
				self.not_told(&child, text);
			},
			Ask::Join { .. } | Ask::Model { .. } | Ask::Stop => self.hint(err.message),
		}
	}

	/// A message didn't reach the subagent of session `child`: it is back
	/// where it was written, unless another is by now.
	fn not_told(&mut self, child: &str, text: String) {
		let found = self
			.transcript
			.observed()
			.find(|agent| agent.session() == Some(child))
			.map(|agent| (agent.tool.id.clone(), agent.name.to_owned()));
		let Some((call, name)) = found else {
			return;
		};
		self.hint(stencil_i18n::tr!("subagents.not_reached", name = name));
		if let Some((of, draft)) = &mut self.screen.subagents.aside
			&& *of == call
			&& draft.text.is_empty()
		{
			draft.set(text, None);
		}
	}

	/// The model switcher picked `model`: whether it was for a subagent.
	pub(super) fn tune_subagent(&mut self, model: &ModelChoice) -> bool {
		let Some(child) = self.screen.subagents.tuning.take() else {
			return false;
		};
		if let ModelChoice::Config(id, value) = model {
			let request = acp::SetSessionConfigOptionRequest::new(
				acp::SessionId::new(child.as_str()),
				id.clone(),
				acp::SessionConfigOptionValue::value_id(value.clone()),
			);
			self.request(
				acp::AGENT_METHOD_NAMES.session_set_config_option,
				&request,
				Pending::Child(Ask::Model { child }),
			);
		}
		true
	}

	/// The subagent a request on `session` comes from, as the tray names it:
	/// its session, the one `OpenCode` names in the call's `meta` or, with
	/// Antigravity, the one whose conversation made call `call`. The tray
	/// doesn't know every conversation of Antigravity's: such a one goes by
	/// its first 8 characters, as in Antigravity's messages.
	pub(super) fn asker(
		&self,
		session: &str,
		call: Option<&str>,
		meta: Option<&acp::Meta>,
	) -> Option<String> {
		let label = |id: &str| self.transcript.agent_label(id);
		let name = match call.and_then(agy::caller).filter(|_| self.agy()) {
			Some(child) => label(child).or_else(|| child.get(..8)),
			None => label(ext::opencode::child_of(meta).unwrap_or(session)),
		}?;
		Some(stencil_i18n::tr!("subagents.asks", name = name))
	}

	/// Tells Tern of each subagent and background command at work, as child
	/// records of the program status (OSC 7501): its name, what it does, and
	/// under which one it runs. A record goes as its work ends, and all do
	/// with the turn: how that ended is then what the chat says.
	pub(super) fn report_children(&mut self, ui: &mut Ui, blocker: Option<osc::Kind>) {
		let mut now = HashMap::default();
		if self.prompts.turn.is_some() {
			for agent in self.transcript.observed() {
				if agent.tool.status.settled() {
					continue;
				}
				let mut id = String::from("agents");
				for call in agent.path() {
					osc::push_segment(&mut id, call);
				}
				let state = if agent.waits() {
					osc::State::Blocked
				} else {
					osc::State::Working
				};
				let msg = match tray::doing(agent, &self.launch.cwd) {
					Doing::Text(text) => text.into_owned(),
					call @ Doing::Call(..) => call.text(),
				};
				let model = tray::model(agent.tool);
				let kind = blocker.filter(|_| agent.waits());
				let report = osc::child(&id, state, kind, agent.name, &msg, model.as_deref());
				now.insert(id, report);
			}
			for job in self.transcript.jobs() {
				let mut id = String::from("jobs");
				osc::push_segment(&mut id, &job.id);
				let title = job.command_name();
				let report = osc::child(&id, osc::State::Working, None, title, "", None);
				now.insert(id, report);
			}
		}
		let told = &mut self.status.children;
		told.retain(|id, _| {
			let stays = now.contains_key(id);
			if !stays {
				ui.raw(&osc::child_clear(id));
			}
			stays
		});
		for (id, report) in now {
			if told.get(&id) != Some(&report) {
				ui.raw(&report);
				told.insert(id, report);
			}
		}
	}
}
