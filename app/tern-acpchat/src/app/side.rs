//! `/btw`: a side question, asked in a throwaway copy of the session so that
//! neither it nor its answer enters the conversation. The copy runs on what
//! the chat runs on, in a mode that changes nothing. The answer shows as a
//! note where it was asked. That can't show sheets, so what the copy asks the
//! user is declined. The copy is deleted afterwards; an agent that can't
//! delete keeps it, and Tern leaves it out of its session lists.

use std::{
	collections::HashSet,
	fs,
	path::{Path, PathBuf},
};

use serde_json::Value;
use stencil_acp::{RpcError, acp};

use super::{
	App,
	notes::for_the_model,
	params,
	requests::{Pending, Request, Scope, Waiting},
	session::config_pick,
};
use crate::{
	config::{self, select_of},
	model::{Aside, AsideState, Entry, ToolStatus, assistant_only},
	transcript::{Fork, Rewind},
};

/// Modes in which an agent changes nothing.
const READ_ONLY: [&str; 3] = ["plan", "read-only", "ask"];

/// What goes ahead of the question. The model reads it, so it isn't
/// translated.
const PREAMBLE: &str = "Side question, separate from the task above. Answer it briefly from what \
                        you already know in this conversation. Use tools only to read what comes \
                        with it. Do not change anything or continue the task.";

/// What puts `session` in a mode in which the agent changes nothing, where
/// it has one among `modes` or the mode option of `config`: the method and
/// its params.
pub(super) fn read_only(
	session: &acp::SessionId,
	modes: Option<&acp::SessionModeState>,
	config: &[acp::SessionConfigOption],
) -> Option<(&'static str, Value)> {
	let mode = modes.and_then(|modes| {
		let hit = |id: &str| modes.available_modes.iter().find(|m| &*m.id.0 == id);
		READ_ONLY
			.iter()
			.find_map(|id| hit(id))
			.map(|m| m.id.clone())
	});
	if let Some(mode) = mode {
		let request = acp::SetSessionModeRequest::new(session.clone(), mode);
		return Some((acp::AGENT_METHOD_NAMES.session_set_mode, params(&request)));
	}
	let category = acp::SessionConfigOptionCategory::Mode;
	select_of(config, &category)?;
	let (id, value, current) = READ_ONLY
		.iter()
		.find_map(|id| config_pick(config, &category, id))?;
	if current {
		return None;
	}
	let value = acp::SessionConfigOptionValue::value_id(value);
	let request = acp::SetSessionConfigOptionRequest::new(session.clone(), id, value);
	Some((acp::AGENT_METHOD_NAMES.session_set_config_option, params(&request)))
}

/// What `option` stands at, as a copy is to have it: Codex's
/// [`PERSISTENT`](config::PERSISTENT) level would never let it end.
fn setting(option: &acp::SessionConfigOption) -> Option<acp::SessionConfigOptionValue> {
	config::toggles(std::slice::from_ref(option))
		.into_iter()
		.find(|toggle| toggle.kind == config::Kind::Level && toggle.on)
		.map(|toggle| toggle.press)
		.or_else(|| config::value(option))
}

/// The first setting of `ours`, but its mode, that a copy with `theirs` has at
/// another value, other than those `given` to it.
fn unlike(
	ours: &[acp::SessionConfigOption],
	theirs: &[acp::SessionConfigOption],
	given: &[acp::SessionConfigId],
) -> Option<(acp::SessionConfigId, acp::SessionConfigOptionValue)> {
	ours
		.iter()
		.filter(|option| option.category != Some(acp::SessionConfigOptionCategory::Mode))
		.filter(|option| !given.contains(&option.id))
		.find_map(|option| {
			let value = setting(option)?;
			let copy = theirs.iter().find(|copy| copy.id == option.id)?;
			(config::value(copy)? != value).then(|| (option.id.clone(), value))
		})
}

/// A side question out.
struct Run {
	/// Its note's entry id.
	note:   u64,
	/// The copy it is asked in, once made.
	copy:   Option<acp::SessionId>,
	/// The prompt, until it is sent.
	prompt: Vec<acp::ContentBlock>,
	/// The copy's modes.
	modes:  Option<acp::SessionModeState>,
	/// The copy's options, as it last told them.
	config: Vec<acp::SessionConfigOption>,
	/// The settings given to the copy, each once.
	given:  Vec<acp::SessionConfigId>,
}

/// The side questions of a chat.
#[derive(Default)]
pub(super) struct Side {
	/// Those out, until their copies are gone.
	out: Vec<Run>,
}

/// Where the copies an agent keeps are recorded: a file each, holding the
/// session's id, so that chats in other panes never undo each other's.
fn left_dir(app: &App) -> PathBuf {
	app.launch
		.state_dir
		.join("side-sessions")
		.join(&app.launch.agent.id)
}

/// The record of `session` in `dir`.
fn left_file(dir: &Path, session: &acp::SessionId) -> PathBuf {
	let name: String = session
		.0
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || c == '-' {
				c
			} else {
				'_'
			}
		})
		.collect();
	dir.join(name)
}

impl App {
	/// Asks `question` beside the conversation, with the draft's attachments.
	pub(super) fn ask_aside(&mut self, question: &str) {
		if question.is_empty() {
			return self.hint(stencil_i18n::tr!("app_side.usage"));
		}
		if !self.agent.can_fork() {
			let text = stencil_i18n::tr!("app_side.cannot", agent = self.name());
			return self.hint(text);
		}
		let open = self
			.session
			.id
			.clone()
			.filter(|_| self.agent.client.is_some() && !self.opening_session());
		let Some(session) = open else {
			return self.hint(stencil_i18n::tr!("app_input.no_session_to_fork_yet"));
		};
		let cut = match self.side_cut() {
			Ok(cut) => cut,
			Err(why) => return self.hint(why),
		};
		let attachments = self.draft.composer.take_attachments();
		let mut built = self.attach(question, &attachments);
		built.blocks.insert(0, for_the_model(PREAMBLE.to_owned()));
		let earlier = self.earlier_messages(&built);
		built.blocks.splice(0..0, earlier);
		let index = self
			.transcript
			.push(Entry::Aside(Aside::new(question.to_owned())));
		let note = self.transcript.items()[index].id;
		self.side.out.push(Run {
			note,
			copy: None,
			prompt: built.blocks,
			modes: None,
			config: Vec::new(),
			given: Vec::new(),
		});
		self.copy_session(session, cut.as_ref(), Pending::Side(note));
	}

	/// Where the copy a side question is asked in ends (`None`: with the
	/// session), or why there can be none now.
	fn side_cut(&self) -> Result<Option<Fork>, String> {
		// It copies a session as it stands, amid a turn or with nothing said
		// yet, as its own `/btw` does.
		if self.antigravity() {
			return Ok(None);
		}
		// The copy ends with the last finished turn: a running one has no end
		// to cut at, and an agent that can't cut would copy half of it.
		let last = self
			.transcript
			.items()
			.iter()
			.rposition(|item| matches!(&item.entry, Entry::Turn(turn) if turn.took.is_some()));
		// After a rewind the agent hasn't been told the conversation yet.
		let Some(last) = last.filter(|_| !self.transcript.awaits_context()) else {
			return Err(stencil_i18n::tr!("app_side.after_the_first_answer").into_owned());
		};
		if self.prompts.turn.is_none() {
			return Ok(None);
		}
		match self.rewind_to(last + 1) {
			Rewind::At(fork) => Ok(Some(fork)),
			_ => Err(stencil_i18n::tr!("app_side.after_the_turn", agent = self.name())),
		}
	}

	/// The question of note `note`, until its copy is gone.
	fn side_run(&mut self, note: u64) -> Option<&mut Run> {
		self.side.out.iter_mut().find(|run| run.note == note)
	}

	/// Whether note `note` still waits for its answer.
	fn side_asking(&self, note: u64) -> bool {
		let aside = self.transcript.aside(note);
		aside.is_some_and(|aside| aside.state == AsideState::Asking)
	}

	/// The copy for note `note` opened: it is given what it needs, then asked.
	pub(super) fn side_opened(&mut self, note: u64, opened: acp::ForkSessionResponse) {
		self.keep_out(&opened.session_id);
		if let Some(run) = self.side_run(note) {
			run.copy = Some(opened.session_id);
			run.modes = opened.modes;
			self.side_set(note, opened.config_options);
		}
	}

	/// The copy of note `note` has the options `config` now, where it told: it
	/// is given the next setting the chat has otherwise, each once, then a mode
	/// that changes nothing where it has one, then the question.
	pub(super) fn side_set(&mut self, note: u64, config: Option<Vec<acp::SessionConfigOption>>) {
		// Stopped meanwhile.
		if !self.side_asking(note) {
			return self.side_over(note);
		}
		let ours = self.told_of().config.clone();
		let Some(run) = self.side_run(note) else {
			return;
		};
		let Some(copy) = run.copy.clone() else {
			return;
		};
		if let Some(config) = config {
			run.config = config;
		}
		if let Some((id, value)) = unlike(&ours, &run.config, &run.given) {
			run.given.push(id.clone());
			let request = acp::SetSessionConfigOptionRequest::new(copy, id, value);
			let method = acp::AGENT_METHOD_NAMES.session_set_config_option;
			return self.request(method, &request, Pending::SideSetting(note));
		}
		match read_only(&copy, run.modes.as_ref(), &run.config) {
			Some((method, params)) => {
				self.send(Request { what: Pending::SideMode(note), method, params });
			},
			None => self.side_ask(note),
		}
	}

	/// Sends the question to its copy.
	pub(super) fn side_ask(&mut self, note: u64) {
		if !self.side_asking(note) {
			return self.side_over(note);
		}
		let Some(run) = self.side_run(note) else {
			return;
		};
		let Some(copy) = run.copy.clone() else {
			return;
		};
		let request = acp::PromptRequest::new(copy, std::mem::take(&mut run.prompt));
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::SidePrompt(note));
	}

	/// Whether `session` is a side question's copy, or one a question of the
	/// chat's own is asked in: neither may act.
	pub(super) fn is_side(&self, session: &acp::SessionId) -> bool {
		let copy = |run: &Run| run.copy.as_ref() == Some(session);
		self.side.out.iter().any(copy) || self.errands.asked_in(session)
	}

	/// Takes the updates of a side question's copy: what it says and the call
	/// it runs show in the note, the rest nowhere.
	pub(super) fn side_update(&mut self, note: &acp::SessionNotification) -> bool {
		let of = |run: &&Run| run.copy.as_ref() == Some(&note.session_id);
		let Some(id) = self.side.out.iter().find(of).map(|run| run.note) else {
			return false;
		};
		if !self.side_asking(id) {
			return true;
		}
		match &note.update {
			acp::SessionUpdate::AgentMessageChunk(chunk) if !assistant_only(&chunk.content) => {
				if let acp::ContentBlock::Text(text) = &chunk.content {
					let message = chunk.message_id.as_ref().map(|m| m.0.to_string());
					self
						.transcript
						.update_aside(id, |aside| aside.say(&text.text, message));
				}
			},
			acp::SessionUpdate::ToolCall(call) => {
				let settled = ToolStatus::from_acp(call.status).settled();
				self.transcript.update_aside(id, |aside| {
					aside.split = true;
					aside.call =
						(!settled).then(|| (call.tool_call_id.0.to_string(), call.title.clone()));
				});
			},
			acp::SessionUpdate::ToolCallUpdate(update) => {
				let status = update.fields.status.map(ToolStatus::from_acp);
				self.transcript.update_aside(id, |aside| {
					let runs = |(id, _): &&mut (String, String)| **id == *update.tool_call_id.0;
					let Some((_, title)) = aside.call.as_mut().filter(runs) else {
						return;
					};
					if status.is_some_and(ToolStatus::settled) {
						aside.call = None;
					} else if let Some(new) = &update.fields.title {
						title.clone_from(new);
					}
				});
			},
			_ => {},
		}
		true
	}

	/// Agent request `waiting` waits for its sheet, unless a question asked
	/// aside brings it up: that may not act, so whatever it asks leave for or
	/// wants to know is declined.
	pub(super) fn agent_asks(&mut self, waiting: Waiting) {
		let aside = match waiting.scope() {
			Scope::Call { session, .. } => self.is_side(&session),
			Scope::Session(session) => self.is_side(&acp::SessionId::new(session)),
			Scope::Request(id) => self.requests.ids(Pending::aside).contains(&id),
			Scope::Turn | Scope::Unscoped => false,
		};
		if !aside {
			return self.requests.wait(waiting);
		}
		let answer = if let Waiting::Permission(_, request) = &waiting {
			let reject = request
				.options
				.iter()
				.find(|o| o.kind == acp::PermissionOptionKind::RejectOnce)
				.map_or(acp::RequestPermissionOutcome::Cancelled, |o| {
					acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
						o.option_id.clone(),
					))
				});
			params(&acp::RequestPermissionResponse::new(reject))
		} else {
			params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Decline))
		};
		if let Some(client) = &self.agent.client {
			client.respond(waiting.id().clone(), Ok(answer));
		}
	}

	/// The question was answered, or failed: the note says so and its copy
	/// goes.
	pub(super) fn side_settled(&mut self, note: u64, result: Result<Value, RpcError>) {
		self.transcript.update_aside(note, |aside| {
			let state = match result {
				Err(err) if err.code == RpcError::REQUEST_CANCELLED => AsideState::Stopped,
				Err(err) => AsideState::Failed(err.message),
				Ok(result) if result.get("stopReason").and_then(Value::as_str) == Some("cancelled") => {
					AsideState::Stopped
				},
				Ok(_) if aside.answer.trim().is_empty() => {
					AsideState::Failed(stencil_i18n::tr!("app_side.no_answer").into_owned())
				},
				Ok(_) => AsideState::Done,
			};
			aside.end(state);
		});
		self.side_over(note);
	}

	/// Stops note `note`'s answer.
	pub(super) fn stop_aside(&mut self, note: u64) {
		self.transcript.update_aside(note, |aside| {
			aside.end(AsideState::Stopped);
		});
		let copy = self.side_run(note).and_then(|run| run.copy.clone());
		if let (Some(copy), Some(client)) = (copy, &self.agent.client) {
			client.notify(acp::AGENT_METHOD_NAMES.session_cancel, &acp::CancelNotification::new(copy));
		}
	}

	/// Stops the side questions being answered (Esc with no turn, the chat
	/// moving to another session); whether any was.
	pub(super) fn stop_asides(&mut self) -> bool {
		let asking = self.transcript.asking();
		for &note in &asking {
			self.stop_aside(note);
		}
		!asking.is_empty()
	}

	/// Note `note` needs its copy no more: it is deleted, or kept out of the
	/// lists when the agent can't.
	fn side_over(&mut self, note: u64) {
		let Some(run) = self.side_run(note) else {
			return;
		};
		let copy = run.copy.clone();
		let deletes = self.agent.can_delete();
		match copy {
			Some(copy) if deletes => {
				let request = acp::DeleteSessionRequest::new(copy);
				let what = Pending::SideDelete(note);
				self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, what);
			},
			Some(copy) => {
				self.side_gone(note);
				self.close_session(copy);
				self.side_left(note);
			},
			// The agent made none.
			None => self.side.out.retain(|run| run.note != note),
		}
	}

	/// Note `note` is done with its copy, which it had. What that still sends
	/// is nobody's.
	fn side_gone(&mut self, note: u64) -> Option<acp::SessionId> {
		let at = self.side.out.iter().position(|run| run.note == note)?;
		let copy = self.side.out.remove(at).copy?;
		self.errands.spend(copy.clone());
		Some(copy)
	}

	/// The agent deleted note `note`'s copy, or (`false`) wouldn't.
	pub(super) fn side_deleted(&mut self, note: u64, deleted: bool) {
		let Some(copy) = self.side_gone(note) else {
			return;
		};
		if deleted {
			self.forget_left(&copy);
		} else {
			self.side_left(note);
		}
	}

	/// Says on note `note` that its copy stays with the agent.
	fn side_left(&mut self, note: u64) {
		let left = stencil_i18n::tr!("app_side.left", agent = self.name());
		self
			.transcript
			.update_aside(note, |aside| aside.left = Some(left));
	}

	/// The agent exited: its side questions end, their copies recorded.
	pub(super) fn sides_gone(&mut self) {
		self.side.out.clear();
		self.stop_asides();
	}

	/// Leaving: the copies still open are deleted with the agent's last
	/// requests.
	pub(super) fn delete_sides(&mut self) {
		let notes: Vec<u64> = self.side.out.iter().map(|run| run.note).collect();
		if self.agent.can_delete() {
			for note in notes {
				self.side_over(note);
			}
		}
	}

	/// The copies the agent still keeps.
	pub(super) fn left(&self) -> HashSet<String> {
		fs::read_dir(left_dir(self))
			.into_iter()
			.flatten()
			.filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
			.collect()
	}

	/// Records `session` before it is asked anything, so it stays out of the
	/// lists even when the chat ends before it is deleted.
	pub(super) fn keep_out(&self, session: &acp::SessionId) {
		let dir = left_dir(self);
		let written = fs::create_dir_all(&dir)
			.and_then(|()| fs::write(left_file(&dir, session), session.0.as_bytes()));
		if let Err(err) = written {
			tracing::warn!(%err, "recording a side question's session failed");
		}
	}

	/// `session` is gone: nothing to keep out any more.
	pub(super) fn forget_left(&self, session: &acp::SessionId) {
		if let Err(err) = fs::remove_file(left_file(&left_dir(self), session)) {
			tracing::warn!(%err, "forgetting a side question's session failed");
		}
	}
}
