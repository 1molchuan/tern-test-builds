//! The requests between the chat and the agent: ours in flight, and the
//! agent's waiting on the user behind their sheets ([`Requests`]).

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;
use stencil_acp::{Client, RpcError, acp, ext::cursor};

use super::{
	errand::What,
	params,
	session::{Effort, Place},
};
use crate::{osc, overlay::Stack, picks::Pick};

/// What an option was before a change the agent has not agreed to yet.
#[derive(Clone, Debug)]
pub(super) struct Was {
	/// The option.
	pub(super) id:     acp::SessionConfigId,
	/// Its value.
	pub(super) value:  acp::SessionConfigOptionValue,
	/// The one asked for, which it shows meanwhile.
	pub(super) asked:  acp::SessionConfigOptionValue,
	/// What the user had chosen in the chat (`Session::chosen`).
	pub(super) chosen: Option<String>,
}

/// What an outstanding request was for.
#[derive(Clone, Debug)]
pub(super) enum Pending {
	/// `initialize`.
	Initialize,
	/// `session/new`, retaining this many transcript entries for a rewind;
	/// with a [`Renewal`] when it stands in for a session the agent can't
	/// reopen.
	New(usize, Option<Renewal>),
	/// `session/load` of this session.
	Load(acp::SessionId),
	/// `session/resume` of this session.
	Resume(acp::SessionId),
	/// `session/fork`.
	Fork,
	/// `session/new` or `session/fork` the user gave up: a session it opens
	/// all the same is closed.
	GivenUp,
	/// `session/list`, to continue the newest session.
	Newest,
	/// `session/list`, for the sessions picker.
	Sessions,
	/// `session/list`, for the title of this session, reopened by id alone.
	Title(acp::SessionId),
	/// `session/prompt`: the turn's own with its text, which a sign-in sends
	/// again when the agent refuses it, or one steered into the turn
	/// (`None`).
	Prompt(Option<String>),
	/// `authenticate`.
	Authenticate,
	/// `session/set_mode` to this mode.
	SetMode(acp::SessionModeId),
	/// `session/set_config_option`; once it is answered, thought level
	/// `effort` (the model switcher's, after its model).
	SetConfig {
		/// The session it is set in: the chat may be in another by the time it
		/// is answered.
		session: acp::SessionId,
		/// The thought level to set next.
		effort:  Option<Effort>,
		/// What the option goes back to when the agent refuses.
		before:  Option<Was>,
		/// The model or thought level the user picked with it, which new
		/// chats start on once the agent agrees.
		picked:  Option<Pick>,
	},
	/// `_session/steering` of the steer out (`Prompts::steering`).
	Steer,
	/// `session/delete` of this session.
	Delete(acp::SessionId),
	/// `session/set_title` of this session.
	Rename {
		/// The session.
		id:    acp::SessionId,
		/// The title asked for.
		title: String,
	},
	/// `session/close` of a replaced session, or `session/delete` of one
	/// left empty.
	Close,
	/// `session/load` of this session, left with nothing sent, to see
	/// whether it holds anything.
	Replay(acp::SessionId),
	/// `session/list`, for whether this left session changed.
	Unchanged(acp::SessionId),
	/// `session/close` of the open session, to stop a turn the agent started
	/// ([`App::halt`](super::App::halt)).
	Halt,
	/// `session/resume` of the open session after [`Pending::Halt`].
	Reattach,
	/// `logout`.
	Logout,
	/// About a subagent's session.
	Child(super::subagents::Ask),
	/// `quota/status`: the account's quota snapshot.
	QuotaStatus,
	/// `_account/read`: Vibe's plan and quota.
	Account,
	/// `session/prompt` with the agent's own command, for a panel.
	Report,
	/// `session/fork` for the side question of this entry.
	Side(u64),
	/// `session/set_config_option` of the side question's copy, for a setting
	/// the chat has otherwise.
	SideSetting(u64),
	/// The side question's copy set to change nothing.
	SideMode(u64),
	/// `session/prompt` with the side question.
	SidePrompt(u64),
	/// `session/delete` of the side question's copy.
	SideDelete(u64),
	/// `session/new`, for the session a question of the chat's own is asked
	/// in ([`super::errand`]).
	ErrandNew(What),
	/// A setting of that session: its model, or a mode that changes nothing.
	ErrandStep {
		/// What the question is about.
		what:   What,
		/// The question is dropped when the agent refuses it.
		needed: bool,
	},
	/// `session/prompt` with the question.
	ErrandPrompt(What),
	/// `session/delete` of the session asked in.
	ErrandDelete(acp::SessionId),
	/// `session/set_title` with the name Tern gave.
	TitleStore,
	/// The legacy `session/set_model` to `model`; once it is answered,
	/// thought level `effort` (the model switcher's).
	SetLegacyModel {
		/// The model.
		model:  String,
		/// The thought level to set next.
		effort: Option<Effort>,
		/// The model again when the user picked it, as in
		/// [`Self::SetConfig`].
		picked: Option<Pick>,
	},
}

impl Pending {
	/// Whether its answer may open a session: the chat is on its way again.
	pub(super) const fn opens(&self) -> bool {
		matches!(
			self,
			Self::Initialize
				| Self::New(..)
				| Self::Load(_)
				| Self::Resume(_)
				| Self::Fork
				| Self::Newest
		)
	}

	/// Whether it is for a question asked aside, the user's or one of the
	/// chat's own.
	pub(super) const fn aside(&self) -> bool {
		matches!(
			self,
			Self::Side(_)
				| Self::SideSetting(_)
				| Self::SideMode(_)
				| Self::SidePrompt(_)
				| Self::ErrandNew(_)
				| Self::ErrandStep { .. }
				| Self::ErrandPrompt(_)
		)
	}
}

/// A new session standing in for one the agent can't reopen.
#[derive(Clone, Debug)]
pub(super) struct Renewal {
	/// Where the chat moves once it opens.
	pub(super) place: Place,
	/// The folder the old session belongs to, when the agent reopens it only
	/// there; `None` when the agent can't reopen sessions at all.
	pub(super) home:  Option<String>,
}

/// An outstanding request, kept whole so a sign-in can send it again.
#[derive(Clone, Debug)]
pub(super) struct Request {
	/// What it is for.
	pub(super) what:   Pending,
	/// The method.
	pub(super) method: &'static str,
	/// Its params.
	pub(super) params: Value,
}

/// A request from the agent waiting for its sheet.
pub(super) enum Waiting {
	/// `session/request_permission`.
	Permission(Value, Box<acp::RequestPermissionRequest>),
	/// Form-mode `elicitation/create`.
	Ask(Value, String, Box<acp::ElicitationFormMode>),
	/// URL-mode `elicitation/create`.
	Link(Value, String, Box<acp::ElicitationUrlMode>),
	/// Cursor's `cursor/ask_question`.
	CursorAsk(Value, Box<cursor::AskQuestion>),
	/// Cursor's `cursor/create_plan`.
	CursorPlan(Value, Box<cursor::CreatePlan>),
}

impl Waiting {
	/// The JSON-RPC id it answers.
	pub(super) const fn id(&self) -> &Value {
		match self {
			Self::Permission(id, _)
			| Self::Ask(id, ..)
			| Self::Link(id, ..)
			| Self::CursorAsk(id, _)
			| Self::CursorPlan(id, _) => id,
		}
	}

	/// What ends it before the user answers.
	pub(super) fn scope(&self) -> Scope {
		match self {
			Self::Permission(_, request) => Scope::Call {
				session: request.session_id.clone(),
				call:    request.tool_call.tool_call_id.clone(),
			},
			Self::CursorAsk(..) | Self::CursorPlan(..) => Scope::Turn,
			Self::Ask(_, _, form) => Scope::of(&form.scope),
			Self::Link(_, _, url) => Scope::of(&url.scope),
		}
	}

	/// The sheet it opens.
	pub(super) fn sheet(&self) -> Sheet {
		match self {
			Self::Permission(..) => Sheet::Permission,
			Self::Ask(..) => Sheet::Ask,
			Self::Link(_, _, url) => {
				Sheet::Link { elicitation: url.elicitation_id.0.to_string(), answered: false }
			},
			Self::CursorAsk(..) => Sheet::CursorAsk,
			Self::CursorPlan(_, plan) => Sheet::Plan { tool_call: plan.tool_call_id.clone() },
		}
	}
}

/// What an agent request belongs to: cancelling that answers it and closes
/// its sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Scope {
	/// Whatever turn runs: one of Cursor's blocking asks (they may come from a
	/// subagent's session).
	Turn,
	/// A permission's tool call, which may be of a subagent's session, and
	/// whatever turn runs.
	Call {
		/// The session the call belongs to.
		session: acp::SessionId,
		/// The call.
		call:    acp::ToolCallId,
	},
	/// An elicitation scoped to this session (or one of its tool calls).
	Session(String),
	/// An elicitation scoped to our request with this id.
	Request(u64),
	/// Nothing Tern can cancel.
	Unscoped,
}

impl Scope {
	/// An elicitation's `scope`.
	pub(super) fn of(scope: &acp::ElicitationScope) -> Self {
		match scope {
			acp::ElicitationScope::Session(s) => Self::Session(s.session_id.0.to_string()),
			acp::ElicitationScope::Request(r) if let acp::RequestId::Number(n) = &r.request_id => {
				u64::try_from(*n).map_or(Self::Unscoped, Self::Request)
			},
			_ => Self::Unscoped,
		}
	}

	/// Whether cancelling `cancel` ends it.
	pub(super) fn ends(&self, cancel: &Cancel<'_>) -> bool {
		match self {
			Self::Turn | Self::Call { .. } => cancel.session.is_some(),
			Self::Session(s) => cancel.session == Some(s.as_str()),
			Self::Request(id) => cancel.requests.contains(id),
			Self::Unscoped => false,
		}
	}
}

/// What the user cancelled: a session's turn (Esc) and our requests
/// withdrawn with it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cancel<'a> {
	/// The session whose turn stops.
	pub(super) session:  Option<&'a str>,
	/// Our requests withdrawn (`$/cancel_request`) or stopped.
	pub(super) requests: &'a [u64],
}

/// The kind of sheet answering an agent request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Sheet {
	/// The permission sheet.
	Permission,
	/// The form question sheet.
	Ask,
	/// The URL sheet for `elicitation`.
	Link {
		/// Its `elicitationId`.
		elicitation: String,
		/// The user pressed Continue: the sheet waits for the browser.
		answered:    bool,
	},
	/// Cursor's question sheet.
	CursorAsk,
	/// Cursor's plan sheet for this tool call.
	Plan {
		/// The plan's `toolCallId`.
		tool_call: String,
	},
}

impl Sheet {
	/// Whether its request still waits for an answer: all but a URL sheet
	/// already answered with Continue do.
	pub(super) const fn owed(&self) -> bool {
		!matches!(self, Self::Link { answered: true, .. })
	}

	/// The answer its request gets when the user's turn (or the request it
	/// belongs to) is cancelled; `None` when it was already answered.
	pub(super) fn cancelled(&self) -> Option<Value> {
		if !self.owed() {
			return None;
		}
		Some(match self {
			Self::Permission => {
				params(&acp::RequestPermissionResponse::new(acp::RequestPermissionOutcome::Cancelled))
			},
			Self::Ask | Self::Link { .. } => {
				params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Cancel))
			},
			Self::CursorAsk => cursor::AskOutcome::Cancelled.to_result(),
			Self::Plan { .. } => cursor::PlanOutcome::Cancelled.to_result(),
		})
	}
}

/// The error a request the agent withdrew (`$/cancel_request`) is answered
/// with.
pub(super) fn withdrawn_error() -> RpcError {
	RpcError {
		code:    RpcError::REQUEST_CANCELLED,
		message: stencil_i18n::tr!("app_requests.request_cancelled").into_owned(),
		data:    None,
	}
}

/// An agent request whose sheet is open.
pub(super) struct Shown {
	/// The JSON-RPC id it answers.
	pub(super) id:         Value,
	/// The sheet's overlay key.
	pub(super) key:        String,
	/// Which sheet.
	pub(super) sheet:      Sheet,
	/// What ends it before the user answers.
	pub(super) scope:      Scope,
	/// What the program status says the turn waits on, and its message.
	pub(super) blocker:    (osc::Kind, String),
	/// The one-time allow option when this is a non-plan, non-side tool
	/// permission sheet, so switching into Bypass approves it at once.
	pub(super) auto_allow: Option<acp::PermissionOptionId>,
}

impl Shown {
	/// Whether it holds back the next request's sheet: all but a URL sheet
	/// already waiting for the browser do.
	const fn blocks(&self) -> bool {
		self.sheet.owed()
	}
}

/// Every request between the chat and the agent still open: ours in flight
/// (and those we withdrew), and the agent's waiting for or showing their
/// sheets. Issuing, answering, withdrawing and clearing go through here so
/// each keeps the four in step.
#[derive(Default)]
pub(super) struct Requests {
	/// Our requests in flight, by id.
	pending:   HashMap<u64, Request>,
	/// Our requests in flight we withdrew (`$/cancel_request`).
	abandoned: HashSet<u64>,
	/// Agent requests waiting for their sheet.
	waiting:   VecDeque<Waiting>,
	/// The agent requests whose sheets are open.
	shown:     Vec<Shown>,
}

impl Requests {
	/// Sends `request` over `client` and keeps it until it is answered.
	pub(super) fn issue(&mut self, client: &Client, request: Request) {
		let id = client.request(request.method, &request.params);
		self.pending.insert(id, request);
	}

	/// Sends `request` with `params` on the wire in place of its own: a
	/// secret goes to the agent but is never kept.
	pub(super) fn issue_secret(&mut self, client: &Client, request: Request, params: &Value) {
		let id = client.request(request.method, params);
		self.pending.insert(id, request);
	}

	/// Our request `id` was answered: what it was, unless it was forgotten.
	pub(super) fn answered(&mut self, id: u64) -> Option<Request> {
		self.abandoned.remove(&id);
		self.pending.remove(&id)
	}

	/// Whether one of our requests in flight is one `picks` chooses.
	pub(super) fn in_flight(&self, picks: impl Fn(&Pending) -> bool) -> bool {
		self.pending.values().any(|r| picks(&r.what))
	}

	/// The ids of our requests in flight `picks` chooses.
	pub(super) fn ids(&self, picks: impl Fn(&Pending) -> bool) -> Vec<u64> {
		self
			.pending
			.iter()
			.filter(|(_, r)| picks(&r.what))
			.map(|(id, _)| *id)
			.collect()
	}

	/// The agent refused a change of `was`'s option in `session`: the next one
	/// that is still out goes back there too, should it fail. `was` again when
	/// none is.
	pub(super) fn hand_back(&mut self, session: &acp::SessionId, was: Was) -> Option<Was> {
		let changes = self.pending.iter_mut();
		let later = changes.filter_map(|(id, request)| match &mut request.what {
			Pending::SetConfig { session: of, before: Some(before), .. }
				if of == session && before.id == was.id =>
			{
				Some((*id, before))
			},
			_ => None,
		});
		match later.min_by_key(|(id, _)| *id) {
			Some((_, before)) => {
				before.value = was.value;
				before.chosen = was.chosen;
				None
			},
			None => Some(was),
		}
	}

	/// Withdraws our requests in flight `picks` chooses that weren't already
	/// (`$/cancel_request`); their ids. Their answers still come, and end
	/// them.
	pub(super) fn withdraw(
		&mut self,
		client: &Client,
		picks: impl Fn(&Pending) -> bool,
	) -> Vec<u64> {
		let ids: Vec<u64> = self
			.pending
			.iter()
			.filter(|(id, r)| picks(&r.what) && !self.abandoned.contains(*id))
			.map(|(id, _)| *id)
			.collect();
		for id in &ids {
			tracing::debug!(id, "withdrawing a request");
			client.cancel_request(*id);
		}
		self.abandoned.extend(ids.iter().copied());
		ids
	}

	/// Withdraws our requests in flight `picks` chooses as [given
	/// up](Pending::GivenUp); their ids.
	pub(super) fn give_up(
		&mut self,
		client: Option<&Client>,
		picks: impl Fn(&Pending) -> bool,
	) -> Vec<u64> {
		let mut ids = Vec::new();
		for (id, request) in self.pending.iter_mut().filter(|(_, r)| picks(&r.what)) {
			request.what = Pending::GivenUp;
			if self.abandoned.insert(*id)
				&& let Some(client) = client
			{
				client.cancel_request(*id);
			}
			ids.push(*id);
		}
		ids
	}

	/// What the request opening a session is for.
	pub(super) fn opening(&self) -> Option<Pending> {
		let mut pending = self.pending.values().map(|r| &r.what);
		pending
			.find(|what| what.opens() && !matches!(what, Pending::Initialize))
			.cloned()
	}

	/// Forgets our requests in flight `picks` chooses, withdrawing each from
	/// `client` when it runs. Their answers are ignored; the caller closes
	/// agent requests scoped to the returned ids.
	pub(super) fn forget(
		&mut self,
		client: Option<&Client>,
		picks: impl Fn(&Pending) -> bool,
	) -> Vec<u64> {
		let mut ids = Vec::new();
		for (id, _) in self.pending.extract_if(|_, r| picks(&r.what)) {
			if !self.abandoned.remove(&id)
				&& let Some(client) = client
			{
				client.cancel_request(id);
			}
			ids.push(id);
		}
		ids
	}

	/// Queues agent request `waiting` for its sheet.
	pub(super) fn wait(&mut self, waiting: Waiting) {
		self.waiting.push_back(waiting);
	}

	/// The next agent request to show, once no open sheet holds it back;
	/// sheets whose overlay closed are let go first.
	pub(super) fn next_waiting(&mut self, overlays: &Stack) -> Option<Waiting> {
		self.shown.retain(|s| overlays.contains(&s.key));
		if self.shown.iter().any(Shown::blocks) {
			return None;
		}
		self.waiting.pop_front()
	}

	/// The sheet `shown` opened.
	pub(super) fn show(&mut self, shown: Shown) {
		self.shown.push(shown);
	}

	/// What the first sheet holding back the turn waits on, and its message.
	pub(super) fn blocker(&self) -> Option<(osc::Kind, &str)> {
		self
			.shown
			.iter()
			.find(|s| s.blocks())
			.map(|s| (s.blocker.0, s.blocker.1.as_str()))
	}

	/// The user answered agent request `id`'s sheet, which closed.
	pub(super) fn close_sheet(&mut self, id: &Value) {
		self.shown.retain(|s| s.id != *id);
	}

	/// The user answered elicitation `id`'s sheet: it closes, but a URL
	/// sheet's Continue (`accepted`) keeps it open, waiting for the browser.
	pub(super) fn elicited(&mut self, id: &Value, accepted: bool) {
		self.shown.retain_mut(|s| {
			if s.id != *id {
				return true;
			}
			match &mut s.sheet {
				Sheet::Link { answered, .. } if accepted => {
					*answered = true;
					true
				},
				_ => false,
			}
		});
	}

	/// The user answered agent request `id` through its sheet's own
	/// response: the sheet it had.
	pub(super) fn take_sheet(&mut self, id: &Value) -> Option<Sheet> {
		let at = self.shown.iter().position(|s| s.id == *id)?;
		Some(self.shown.remove(at).sheet)
	}

	/// `elicitation/complete` for URL flow `elicitation`: its request leaves
	/// the queue or its sheet closes; `owed` gets each id still waiting for
	/// an answer (all but a sheet already past Continue).
	pub(super) fn complete_link(
		&mut self,
		overlays: &mut Stack,
		elicitation: &str,
		mut owed: impl FnMut(&Value),
	) {
		self.waiting.retain(|w| match w {
			Waiting::Link(id, _, url) if &*url.elicitation_id.0 == elicitation => {
				owed(id);
				false
			},
			_ => true,
		});
		self.shown.retain(|s| match &s.sheet {
			Sheet::Link { elicitation: e, answered } if e == elicitation => {
				if !answered {
					owed(&s.id);
				}
				overlays.close(&s.key);
				false
			},
			_ => true,
		});
	}

	/// Drops the queued agent requests and closes the sheets `ends` picks,
	/// handing each to `end`.
	pub(super) fn end(
		&mut self,
		overlays: &mut Stack,
		ends: impl Fn(&Value, &Scope) -> bool,
		mut end: impl FnMut(&Value, &Sheet),
	) {
		self.waiting.retain(|w| {
			if !ends(w.id(), &w.scope()) {
				return true;
			}
			end(w.id(), &w.sheet());
			false
		});
		self.shown.retain(|s| {
			if !ends(&s.id, &s.scope) {
				return true;
			}
			overlays.close(&s.key);
			end(&s.id, &s.sheet);
			false
		});
	}

	/// Closes and returns every open tool permission sheet that carries an
	/// `auto_allow` option.
	pub(super) fn approve_shown(
		&mut self,
		overlays: &mut Stack,
	) -> Vec<(Value, acp::PermissionOptionId)> {
		let mut approved = Vec::new();
		self.shown.retain_mut(|shown| {
			let Some(option) = shown.auto_allow.take() else {
				return true;
			};
			overlays.close(&shown.key);
			approved.push((shown.id.clone(), option));
			false
		});
		approved
	}

	/// Takes the queue of waiting agent requests so the caller can filter it.
	pub(super) fn take_waiting(&mut self) -> VecDeque<Waiting> {
		std::mem::take(&mut self.waiting)
	}

	/// Restores the remaining waiting agent requests after filtering.
	pub(super) fn restore_waiting(&mut self, waiting: VecDeque<Waiting>) {
		self.waiting = waiting;
	}

	/// The agent exited: nothing it asked or was asked is open any more, and
	/// every sheet closes.
	pub(super) fn clear(&mut self, overlays: &mut Stack) {
		self.pending.clear();
		self.abandoned.clear();
		self.waiting.clear();
		for shown in self.shown.drain(..) {
			overlays.close(&shown.key);
		}
	}
}
