//! `/btw`: a side question, asked in a throwaway copy of the session so that
//! neither it nor its answer enters the conversation. The answer shows as a
//! note where it was asked. The copy is deleted afterwards; an agent that
//! can't delete keeps it, and Tern leaves it out of its session lists.

use std::{
	collections::HashSet,
	fs,
	path::{Path, PathBuf},
};

use serde_json::Value;
use stencil_acp::{RpcError, acp};

use super::{
	App, params,
	requests::{Pending, Request},
	session::config_pick,
};
use crate::{
	config::select_of,
	model::{Aside, AsideState, Entry},
	transcript::Rewind,
};

/// Modes in which an agent changes nothing.
const READ_ONLY: [&str; 3] = ["plan", "read-only", "ask"];

/// What goes ahead of the question. The model reads it, so it isn't
/// translated.
const PREAMBLE: &str = "Side question, separate from the task above. Answer it briefly from what \
                        you already know in this conversation. Do not use tools, change anything \
                        or continue the task.\n\n";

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

/// The side questions of a chat.
#[derive(Default)]
pub(super) struct Side {
	/// The copy each note is asked in, by the note's entry id.
	open: Vec<(u64, acp::SessionId)>,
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
	/// Asks `question` beside the conversation.
	pub(super) fn ask_aside(&mut self, question: &str) {
		let refuse = |app: &mut Self, text: String| {
			app.hint(text);
		};
		if question.is_empty() {
			return refuse(self, stencil_i18n::tr!("app_side.usage").into_owned());
		}
		if !self.agent.can_fork() {
			let text = stencil_i18n::tr!("app_side.cannot", agent = self.name());
			return refuse(self, text);
		}
		let Some(session) = self.session.id.clone().filter(|_| !self.opening_session()) else {
			return refuse(self, stencil_i18n::tr!("app_input.no_session_to_fork_yet").into_owned());
		};
		// The copy ends with the last finished turn: a running one has no end
		// to cut at, and an agent that can't cut would copy half of it.
		let last = self
			.transcript
			.items()
			.iter()
			.rposition(|item| matches!(&item.entry, Entry::Turn(turn) if turn.took.is_some()));
		// After a rewind the agent hasn't been told the conversation yet.
		let Some(last) = last.filter(|_| !self.transcript.awaits_context()) else {
			return refuse(self, stencil_i18n::tr!("app_side.after_the_first_answer").into_owned());
		};
		let cut = if self.prompts.turn.is_some() {
			let Rewind::At(cut) = self.transcript.rewind_point(last + 1, self.cuts()) else {
				let text = stencil_i18n::tr!("app_side.after_the_turn", agent = self.name());
				return refuse(self, text);
			};
			Some(cut)
		} else {
			None
		};
		let index = self
			.transcript
			.push(Entry::Aside(Aside::new(question.to_owned())));
		let note = self.transcript.items()[index].id;
		self.copy_session(session, cut.as_ref(), Pending::Side(note));
	}

	/// The copy for note `note` opened: it is put in a mode that changes
	/// nothing where the agent has one, then asked.
	pub(super) fn side_opened(&mut self, note: u64, opened: acp::ForkSessionResponse) {
		let session = opened.session_id;
		self.keep_out(&session);
		self.side.open.push((note, session.clone()));
		// Stopped while the copy was being made.
		if self
			.transcript
			.aside(note)
			.is_none_or(|a| a.state != AsideState::Asking)
		{
			return self.side_over(note);
		}
		let config = opened.config_options.unwrap_or_default();
		match read_only(&session, opened.modes.as_ref(), &config) {
			Some((method, params)) => {
				self.send(Request { what: Pending::SideMode(note), method, params });
			},
			None => self.side_ask(note),
		}
	}

	/// Sends the question to its copy.
	pub(super) fn side_ask(&mut self, note: u64) {
		let Some(session) = self.side_session(note) else {
			return;
		};
		let Some(aside) = self
			.transcript
			.aside(note)
			.filter(|a| a.state == AsideState::Asking)
		else {
			return self.side_over(note);
		};
		let text = acp::ContentBlock::from(format!("{PREAMBLE}{}", aside.question));
		let request = acp::PromptRequest::new(session, vec![text]);
		self.request(acp::AGENT_METHOD_NAMES.session_prompt, &request, Pending::SidePrompt(note));
	}

	/// The copy note `note` is asked in.
	fn side_session(&self, note: u64) -> Option<acp::SessionId> {
		let (_, session) = self.side.open.iter().find(|(id, _)| *id == note)?;
		Some(session.clone())
	}

	/// Whether `session` is a side question's copy, or one a question of the
	/// chat's own is asked in: neither may act.
	pub(super) fn is_side(&self, session: &acp::SessionId) -> bool {
		self.side.open.iter().any(|(_, s)| s == session) || self.errands.asked_in(session)
	}

	/// Takes the updates of a side question's copy: what it says goes to the
	/// note, the rest nowhere.
	pub(super) fn side_update(&mut self, note: &acp::SessionNotification) -> bool {
		let Some(&(id, _)) = self
			.side
			.open
			.iter()
			.find(|(_, session)| *session == note.session_id)
		else {
			return false;
		};
		if let acp::SessionUpdate::AgentMessageChunk(chunk) = &note.update
			&& let acp::ContentBlock::Text(text) = &chunk.content
		{
			let message = chunk.message_id.as_ref().map(|m| m.0.to_string());
			self.transcript.update_aside(id, |aside| {
				if aside.message != message && !aside.answer.is_empty() {
					aside.answer.push_str("\n\n");
				}
				aside.message = message;
				aside.answer.push_str(&text.text);
			});
		}
		true
	}

	/// A side question may not act: whatever it asks leave for is refused.
	pub(super) fn side_refuse(&self, id: Value, request: &acp::RequestPermissionRequest) {
		let reject = request
			.options
			.iter()
			.find(|o| o.kind == acp::PermissionOptionKind::RejectOnce)
			.map_or(acp::RequestPermissionOutcome::Cancelled, |o| {
				acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(
					o.option_id.clone(),
				))
			});
		if let Some(client) = &self.agent.client {
			client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(reject))));
		}
	}

	/// The question was answered, or failed: the note says so and its copy
	/// goes.
	pub(super) fn side_settled(&mut self, note: u64, result: Result<Value, RpcError>) {
		self.transcript.update_aside(note, |aside| {
			if aside.state != AsideState::Asking {
				return;
			}
			aside.state = match result {
				Err(err) if err.code == RpcError::REQUEST_CANCELLED => AsideState::Stopped,
				Err(err) => AsideState::Failed(err.message),
				Ok(_) if aside.answer.trim().is_empty() => {
					AsideState::Failed(stencil_i18n::tr!("app_side.no_answer").into_owned())
				},
				Ok(_) => AsideState::Done,
			};
		});
		self.side_over(note);
	}

	/// Stops note `note`'s answer.
	pub(super) fn stop_aside(&mut self, note: u64) {
		self.transcript.update_aside(note, |aside| {
			if aside.state == AsideState::Asking {
				aside.state = AsideState::Stopped;
			}
		});
		if let (Some(session), Some(client)) = (self.side_session(note), &self.agent.client) {
			client
				.notify(acp::AGENT_METHOD_NAMES.session_cancel, &acp::CancelNotification::new(session));
		}
	}

	/// Note `note` needs its copy no more: it is deleted, or kept out of the
	/// lists when the agent can't.
	fn side_over(&mut self, note: u64) {
		let Some(at) = self.side.open.iter().position(|(id, _)| *id == note) else {
			return;
		};
		if self.agent.can_delete() {
			let session = self.side.open[at].1.clone();
			let request = acp::DeleteSessionRequest::new(session);
			let what = Pending::SideDelete(note);
			self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, what);
		} else {
			let (_, session) = self.side.open.remove(at);
			self.close_session(session);
			self.side_left(note);
		}
	}

	/// The agent deleted note `note`'s copy, or (`false`) wouldn't.
	pub(super) fn side_deleted(&mut self, note: u64, deleted: bool) {
		let Some(at) = self.side.open.iter().position(|(id, _)| *id == note) else {
			return;
		};
		let (_, session) = self.side.open.remove(at);
		if deleted {
			self.forget_left(&session);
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
		self.side.open.clear();
		let asking: Vec<u64> = self.transcript.asking();
		for note in asking {
			self
				.transcript
				.update_aside(note, |aside| aside.state = AsideState::Stopped);
		}
	}

	/// Leaving: the copies still open are deleted with the agent's last
	/// requests.
	pub(super) fn delete_sides(&mut self) {
		let notes: Vec<u64> = self.side.open.iter().map(|(note, _)| *note).collect();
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
