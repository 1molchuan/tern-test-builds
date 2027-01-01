//! What the agent sends: `session/update`s, answers, its requests and
//! notifications, and its exit.

use std::time::Instant;

use serde_json::Value;
use stencil_acp::{
	Event, RpcError, acp,
	ext::{self, AuthKind, claude, copilot, cursor, vibe},
};

use super::{
	App, ClaudeCycle, LastRun, Turn, Ui, params,
	requests::{Cancel, Pending, Scope, Sheet, Waiting, withdrawn_error},
};
use crate::{
	agy,
	model::{CardAction, ToolStatus, Try},
	osc,
	overlay::Feed,
	overlays::{
		auth,
		roster::{self, Roster},
	},
	transcript::{self, Cost, End, now_ms},
};

/// The stderr lines an exit card shows.
const STDERR_LINES: usize = 20;

/// Where a `session/update` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
	/// The open (or opening) session's transcript.
	Open,
	/// A subagent's or Codex collab thread's card.
	Thread,
	/// A subagent's card if one claims it, else the session being created.
	Either,
}

/// The owner [`Transcript::subagent`](transcript::Transcript::subagent) takes
/// for a spawn announced on session `envelope`: `None` for the open (or
/// opening) session, or for any session while one is being created, else the
/// subagent session that spawned it.
pub(super) fn owner<'a>(
	envelope: &'a acp::SessionId,
	open: Option<&acp::SessionId>,
	opening: Option<&acp::SessionId>,
) -> Option<&'a str> {
	let root = match (open, opening) {
		(None, None) => true,
		_ => open == Some(envelope) || opening == Some(envelope),
	};
	(!root).then_some(&*envelope.0)
}

/// Whether Qwen's turn event with `params` is about the `open` session: one
/// naming another session (or any while none is open) isn't; one naming
/// none is taken as ours.
pub(super) fn turn_is_ours(params: &Value, open: Option<&acp::SessionId>) -> bool {
	params
		.get("sessionId")
		.and_then(Value::as_str)
		.is_none_or(|id| open.is_some_and(|open| &*open.0 == id))
}

impl App {
	/// Takes the agent's events.
	pub(super) fn poll(&mut self, ui: &mut Ui) {
		let Some(client) = &mut self.agent.client else {
			return;
		};
		let events = client.poll();
		let mut changed = !events.is_empty();
		for event in events {
			self.screen.dirty = true;
			self.event(ui, event);
		}
		if let Some(status) = self.agent.quota.agy.take() {
			self.read_quota(status);
			self.screen.dirty = true;
		}
		if let Some((parent, observer)) = &self.session.observer {
			for update in observer.updates() {
				self.transcript.observe(&parent.0, update, now_ms());
				self.screen.dirty = true;
				changed = true;
			}
		}
		if changed && self.overlays.contains(Roster::KEY) {
			let rows = roster::rows(&self.transcript, &self.launch.cwd);
			self.overlays.feed(Roster::KEY, Feed::Agents(rows));
		}
		if changed {
			self.feed_panels();
		}
		self.refresh_log();
		self.show_waiting();
		self.settle_woken(ui);
		self.sync_status(ui);
		self.sync_title(ui);
		self.sync_rewind(ui);
	}

	/// One event from the agent.
	pub(super) fn event(&mut self, ui: &mut Ui, event: Event) {
		match event {
			Event::Update(note) => {
				self.call_settled(&note);
				if self.side_update(&note)
					|| self.errand_update(&note)
					|| self.read_aside(&note)
					|| self.leaving_update(&note)
					|| self.gave_up(&note.session_id)
				{
					return;
				}
				self.claude_output(ui, &note);
				self.hear(ui, &note);
				let now = now_ms();
				let edit = self.finishing(&note.update);
				let mut blob = |bytes: Vec<u8>, mime: &str| ui.blob(bytes, mime);
				match self.route(&note.session_id) {
					Route::Open => {},
					Route::Thread => {
						// A subagent's or Codex collab agent's thread lands under
						// its card.
						self
							.transcript
							.apply_thread(&note.session_id.0, note.update, now, &mut blob);
						self.follow_edit(edit);
						return;
					},
					Route::Either => {
						if self.transcript.apply_thread(
							&note.session_id.0,
							note.update.clone(),
							now,
							&mut blob,
						) {
							self.follow_edit(edit);
							return;
						}
					},
				}
				let agy_call = if self.agy() {
					match &note.update {
						acp::SessionUpdate::ToolCall(c) => Some(c.tool_call_id.clone()),
						acp::SessionUpdate::ToolCallUpdate(u) => Some(u.tool_call_id.clone()),
						_ => None,
					}
				} else {
					None
				};
				let effect = self.transcript.apply(note.update, now, &mut blob);
				self.follow_edit(edit);
				if effect == transcript::Effect::Config {
					crate::delegate_options::update_config(
						&self.launch.state_dir,
						&self.launch.agent.id,
						&self.transcript.session.config,
					);
					self.keep_choice();
				}
				if matches!(effect, transcript::Effect::Config | transcript::Effect::Mode)
					&& self.session.bypass
					&& self.planning()
					&& !self.setting_mode()
				{
					self.session.bypass = false;
				}
				if effect == transcript::Effect::Commands {
					self.draft.completion.commands_changed();
				}
				if let Some(id) = agy_call
					&& let Some(call) = self.transcript.agy_launch(&id.0)
				{
					self.observe_launch(&note.session_id, call, now);
				}
				if effect == transcript::Effect::Title {
					self.transcript.name_from_prompt();
					// A load's replay titles the session being opened.
					if self.session.id.as_ref() == Some(&note.session_id)
						&& let Some(title) = self.transcript.session.title.clone()
					{
						self.index_session(Some(&title));
					}
				}
			},
			Event::PlanFile { session_id, plan } => {
				// As with the other plans, a subagent's isn't shown.
				if !matches!(self.route(&session_id), Route::Thread) {
					self.transcript.plan_file(plan, now_ms());
				}
			},
			Event::Answer { id, result } => {
				if let Some(request) = self.requests.answered(id) {
					self.answer(ui, request, result);
				}
			},
			Event::Permission { id, request } => {
				if let Some(option) = self.approves(&request)
					&& let Some(client) = &self.agent.client
				{
					let outcome = acp::RequestPermissionOutcome::Selected(
						acp::SelectedPermissionOutcome::new(option),
					);
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
					return;
				}
				let child = ext::opencode::child_of(request.tool_call.meta.as_ref())
					.unwrap_or(&*request.session_id.0);
				self.transcript.asks(child);
				self.agent_asks(Waiting::Permission(id, Box::new(request)));
			},
			Event::Elicitation { id, request } => match request.mode {
				acp::ElicitationMode::Form(form) => {
					if let acp::ElicitationScope::Session(scope) = &form.scope {
						self.transcript.asks(&scope.session_id.0);
					}
					self.agent_asks(Waiting::Ask(id, request.message, Box::new(form)));
				},
				acp::ElicitationMode::Url(url) => {
					self.agent_asks(Waiting::Link(id, request.message, Box::new(url)));
				},
				_ => {
					if let Some(client) = &self.agent.client {
						client.respond(
							id,
							Err(RpcError {
								code:    RpcError::INVALID_PARAMS,
								message: stencil_i18n::tr!(
									"app_events.tern_doesn_t_know_this_elicitation_mode"
								)
								.into_owned(),
								data:    None,
							}),
						);
					}
				},
			},
			Event::ElicitationComplete { elicitation_id } => {
				self.elicitation_complete(&elicitation_id);
			},
			Event::CancelRequest { id } => self.withdrawn(&id),
			Event::Request { id, method, params } => self.agent_request(ui, id, &method, &params),
			Event::Notification { method, params } => self.agent_notification(ui, &method, &params),
			Event::AuthStatus(status) => {
				let signed_in = status.kind != AuthKind::None;
				let old = self.sign_in.account.replace(status);
				if old.is_some() && old != self.sign_in.account {
					// Also withdraws what a sign-in just asked for, so ask again.
					self.drop_quota();
					if signed_in && self.session.id.is_some() {
						self.refresh_quota();
					}
				}
			},
			Event::QuotaStatus(status) => {
				if self.agent.quota.supported {
					self.read_quota(status);
				}
			},
			// Those of a question asked aside belong to no card here.
			Event::Subagent { session_id, .. } if self.is_side(&session_id) => {},
			Event::Subagent { session_id, update } => {
				let owner = owner(&session_id, self.session.id.as_ref(), self.session.opening.as_ref());
				self.transcript.subagent(owner, update, now_ms());
			},
			Event::Cursor { session_id, cursor } => {
				// The one on screen: a session being opened replays there.
				let shown = self.session.opening.as_ref().or(self.session.id.as_ref());
				if shown == Some(&session_id) {
					self.transcript.cursor(cursor);
				}
			},
			Event::Terminal { id } => self.transcript.terminal_changed(&id),
			Event::Closed { status, stderr } => self.closed(ui, status, &stderr),
		}
	}

	/// The option that allows `request` once when it is a non-plan, non-side
	/// tool permission request.
	pub(super) fn allow_once(
		&self,
		request: &acp::RequestPermissionRequest,
	) -> Option<acp::PermissionOptionId> {
		// A question asked aside may not act.
		if self.is_side(&request.session_id) {
			return None;
		}
		let call = &request.tool_call;
		let kind = call.fields.kind.or_else(|| {
			let known = self.transcript.tool(&call.tool_call_id.0)?;
			Some(known.kind)
		});
		if kind == Some(acp::ToolKind::SwitchMode) {
			return None;
		}
		request
			.options
			.iter()
			.find(|option| option.kind == acp::PermissionOptionKind::AllowOnce)
			.map(|option| option.option_id.clone())
	}

	/// The option that allows `request` once, when the chat answers permission
	/// requests itself ([`App::auto_approve`]) and this is no plan to approve.
	pub(super) fn approves(
		&self,
		request: &acp::RequestPermissionRequest,
	) -> Option<acp::PermissionOptionId> {
		self
			.auto_approve()
			.then(|| self.allow_once(request))
			.flatten()
	}

	/// Where updates for `session` go: the open session's and the one being
	/// opened onto the screen; while a new or forked session awaits its
	/// answer, unknown ids may be it; everything else is a subagent's or a
	/// collab agent's thread.
	fn route(&self, session: &acp::SessionId) -> Route {
		if self.session.id.as_ref() == Some(session) || self.session.opening.as_ref() == Some(session)
		{
			return Route::Open;
		}
		if self.session.opening.is_some() || self.gave_up(session) {
			return Route::Thread;
		}
		let creating = self.session.id.is_none()
			|| self
				.requests
				.in_flight(|p| matches!(p, Pending::New(..) | Pending::Fork));
		if creating {
			Route::Either
		} else {
			Route::Thread
		}
	}

	/// `elicitation/complete`: the URL flow `elicitation` finished. Its sheet
	/// closes (or its request leaves the queue), accepted first when the user
	/// hadn't answered.
	fn elicitation_complete(&mut self, elicitation: &str) {
		let blocked = self.requests.blocker().is_some();
		let accept = || {
			params(&acp::CreateElicitationResponse::new(acp::ElicitationAction::Accept(
				acp::ElicitationAcceptAction::new(),
			)))
		};
		let client = self.agent.client.as_ref();
		self
			.requests
			.complete_link(&mut self.overlays, elicitation, |id| {
				if let Some(client) = client {
					client.respond(id.clone(), Ok(accept()));
				}
			});
		if blocked && self.requests.blocker().is_none() {
			self.transcript.unblocked(now_ms());
		}
	}

	/// `$/cancel_request`: the agent withdrew request `id`; its sheet closes
	/// (or it leaves the queue) and it is answered `-32800`, unless the user
	/// already answered it (a URL sheet past Continue).
	fn withdrawn(&mut self, id: &Value) {
		self.end_requests(
			|request, _| request == id,
			|sheet| sheet.owed().then(|| Err(withdrawn_error())),
		);
	}

	/// A tool call that settled no longer takes the approval it asked for:
	/// Antigravity gives up on a subagent's after a minute, without
	/// withdrawing the request. Its sheet closes (or it leaves the queue),
	/// answered cancelled.
	fn call_settled(&mut self, note: &acp::SessionNotification) {
		let (id, status) = match &note.update {
			acp::SessionUpdate::ToolCall(c) => (&c.tool_call_id, Some(c.status)),
			acp::SessionUpdate::ToolCallUpdate(u) => (&u.tool_call_id, u.fields.status),
			_ => return,
		};
		if status.is_some_and(|s| ToolStatus::from_acp(s).settled()) {
			self.end_requests(
				|_, scope| {
					matches!(scope, Scope::Call { session, call }
						if *session == note.session_id && call == id)
				},
				|sheet| sheet.cancelled().map(Ok),
			);
		}
	}

	/// The user cancelled `cancel`: the agent requests it scopes close and
	/// are answered `cancel` (cancelled for permissions and Cursor's asks).
	pub(super) fn cancel_scoped(&mut self, cancel: &Cancel<'_>) {
		self.end_requests(|_, scope| scope.ends(cancel), |sheet| sheet.cancelled().map(Ok));
	}

	/// Closes the sheets (and drops the queued agent requests) `ends`
	/// picks, answering each with `answer` unless it gives `None`; a plan
	/// ended this way shows cancelled.
	fn end_requests(
		&mut self,
		ends: impl Fn(&Value, &Scope) -> bool,
		answer: impl Fn(&Sheet) -> Option<Result<Value, RpcError>>,
	) {
		let blocked = self.requests.blocker().is_some();
		self.transcript.answered();
		let now = now_ms();
		let client = self.agent.client.as_ref();
		let transcript = &mut self.transcript;
		let end = |id: &Value, sheet: &Sheet| {
			if let Sheet::Plan { tool_call } = sheet {
				transcript.cursor_plan_outcome(tool_call, &cursor::PlanOutcome::Cancelled, now);
			}
			if let (Some(client), Some(result)) = (client, answer(sheet)) {
				client.respond(id.clone(), result);
			}
		};
		self.requests.end(&mut self.overlays, ends, end);
		if blocked && self.requests.blocker().is_none() {
			self.transcript.unblocked(now);
		}
	}

	/// An agent request the host doesn't serve: Cursor's blocking asks wait
	/// for their sheets (a plan shows its card at once); Qwen's
	/// `_qwencode/start_turn` asking to run a background turn of the open
	/// session is admitted unless a turn runs (one of another session never
	/// is); anything else is answered `METHOD_NOT_FOUND`.
	fn agent_request(&mut self, ui: &mut Ui, id: Value, method: &str, params: &Value) {
		if let Some(turn) = ext::AgentTurn::parse(method, params) {
			let ours = turn_is_ours(params, self.session.id.as_ref());
			if !ours {
				tracing::debug!(method, "a turn event of another session; refused");
			}
			let accepted = ours && (!turn.start || self.prompts.turn.is_none());
			if let Some(client) = &self.agent.client {
				client.respond(id, Ok(serde_json::json!({ "accepted": accepted })));
			}
			if accepted {
				self.agent_turn(ui, &turn);
			}
			return;
		}
		let waiting = match method {
			cursor::ASK_QUESTION => cursor::AskQuestion::parse(params)
				.map(|question| Waiting::CursorAsk(id.clone(), Box::new(question))),
			cursor::CREATE_PLAN => cursor::CreatePlan::parse(params).map(|plan| {
				self.transcript.cursor_plan(&plan, now_ms());
				Waiting::CursorPlan(id.clone(), Box::new(plan))
			}),
			_ => {
				tracing::debug!(method, "the agent asked for a method Tern doesn't serve");
				if let Some(client) = &self.agent.client {
					client.respond(
						id,
						Err(RpcError {
							code:    RpcError::METHOD_NOT_FOUND,
							message: stencil_i18n::tr!("app_events.method_unsupported", method = method),
							data:    None,
						}),
					);
				}
				return;
			},
		};
		if let Some(waiting) = waiting {
			self.requests.wait(waiting);
		} else {
			tracing::warn!(method, "the agent sent a request Tern couldn't read");
			if let Some(client) = &self.agent.client {
				client.respond(
					id,
					Err(RpcError {
						code:    RpcError::INVALID_PARAMS,
						message: stencil_i18n::tr!("app_events.invalid_method", method = method),
						data:    None,
					}),
				);
			}
		}
	}

	/// An agent notification other than `session/update`: Cursor's todos,
	/// tasks and images and Claude's own messages land in the transcript; Qwen's
	/// `_qwencode/start_turn`/`end_turn` bracket a turn the agent started.
	fn agent_notification(&mut self, ui: &mut Ui, method: &str, params: &Value) {
		let now = now_ms();
		match method {
			cursor::UPDATE_TODOS => {
				if let Some(update) = cursor::UpdateTodos::parse(params) {
					self.transcript.todos(update, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::TASK => {
				if let Some(task) = cursor::Task::parse(params) {
					self.transcript.cursor_task(task, now);
				} else {
					tracing::debug!(method, "an agent notification didn't parse");
				}
			},
			cursor::GENERATE_IMAGE => {
				let Some(image) = cursor::GenerateImage::parse(params) else {
					tracing::debug!(method, "an agent notification didn't parse");
					return;
				};
				self
					.transcript
					.generated_image(image, now, &mut |bytes, mime| ui.blob(bytes, mime));
			},
			claude::SDK_MESSAGE => {
				if let Some(message) = ext::ClaudeMessage::parse(method, params) {
					if turn_is_ours(params, self.session.id.as_ref()) {
						self.claude_message(ui, &message);
					}
				}
				if let Some((session, message)) = claude::SdkMessage::parse(params) {
					if self.session.id.as_ref().is_some_and(|id| &*id.0 == session) {
						if matches!(message, claude::SdkMessage::Compacted { .. }) {
							self.prompts.claude.compacted = true;
						}
						self.transcript.claude(message, now);
					} else {
						tracing::debug!(session, "a Claude message of another session; dropped");
					}
				}
			},
			_ if let Some(retry) = vibe::Retrying::parse(method, params) => {
				let cause = match retry.cause {
					vibe::RetryCause::RateLimited => stencil_i18n::tr!("app_events.rate_limited"),
					vibe::RetryCause::ServerError => stencil_i18n::tr!("app_events.server_error"),
					vibe::RetryCause::TimedOut => stencil_i18n::tr!("app_events.timed_out"),
					vibe::RetryCause::Connection => stencil_i18n::tr!("app_events.no_connection"),
					vibe::RetryCause::Unknown => stencil_i18n::tr!("app_events.request_failed"),
				};
				let reason = match retry.detail {
					Some(detail) => format!("{cause} ({detail})"),
					None => cause.into_owned(),
				};
				self.retried_in(&retry.session, reason);
			},
			_ if let Some(event) = copilot::SessionEvent::parse(method, params) => match event.kind {
				copilot::SessionEventKind::Subagent {
					call,
					model,
					tools,
					tokens,
					duration_ms: took,
					error,
				} => {
					let spent = transcript::Spent { tokens, tools, took, context: None };
					self.transcript.subagent_spent(&call, spent);
					self
						.transcript
						.subagent_told(&call, model.as_deref(), error);
				},
				copilot::SessionEventKind::Retry { reason, .. } => {
					let reason = match reason.as_deref() {
						Some("rate_limit") => stencil_i18n::tr!("app_events.rate_limited").into_owned(),
						Some("api_error") | None => {
							stencil_i18n::tr!("app_events.server_error").into_owned()
						},
						Some(other) => other.replace('_', " "),
					};
					self.retried_in(&event.session, reason);
				},
			},
			_ => {
				if let Some(turn) = ext::AgentTurn::parse(method, params) {
					if turn_is_ours(params, self.session.id.as_ref()) {
						self.agent_turn(ui, &turn);
					} else {
						tracing::debug!(method, "a turn event of another session; ignored");
					}
				} else if let Some(message) = ext::ClaudeMessage::parse(method, params) {
					if turn_is_ours(params, self.session.id.as_ref()) {
						self.claude_message(ui, &message);
					}
				} else {
					tracing::debug!(method, "an agent notification Tern doesn't handle");
				}
			},
		}
	}

	/// The model call of `session` failed for `reason` and goes again; its
	/// agent numbers no tries, so they are counted.
	fn retried_in(&mut self, session: &acp::SessionId, reason: String) {
		if self.session.id.as_ref() != Some(session) {
			return;
		}
		let now = now_ms();
		let attempt = self
			.transcript
			.retrying()
			.map_or(1, |last| last.attempt.unwrap_or(0) + 1);
		let failure = Try { attempt: Some(attempt), of: None, reason, at: now, until: None };
		self.transcript.retry(failure, now);
	}

	/// Qwen's `_qwencode/start_turn` opens a live turn without a user card
	/// (only when no turn runs); `_qwencode/end_turn` closes it.
	fn agent_turn(&mut self, ui: &mut Ui, turn: &ext::AgentTurn) {
		if turn.start {
			if self.prompts.turn.is_some() {
				tracing::debug!(source = %turn.source, "the agent started a turn while one runs");
				return;
			}
			self.start_agent_turn(ui, &turn.source);
		} else if self.prompts.turn.as_ref().is_some_and(|t| t.agent) {
			let settled = match turn.reason.as_deref() {
				Some("cancelled") => (osc::State::Idle, None),
				_ => (osc::State::Done, None),
			};
			self.end_agent_turn(ui, settled);
		}
	}

	/// The agent works without a prompt, for `source`.
	fn start_agent_turn(&mut self, ui: &mut Ui, source: &str) {
		self.transcript.agent_turn(source, now_ms());
		self.prompts.turn = Some(Turn {
			started:   Instant::now(),
			stopping:  false,
			preempted: false,
			agent:     true,
			woken:     None,
		});
		ui.raw(osc::BUSY);
	}

	/// Follows Claude Code's cycles. One that no prompt started is a turn from
	/// its first output ([`App::claude_output`]) to its result, or to an idle
	/// that no result but its own placeholders explains when the result never
	/// comes. Prompts' turns end with their answers instead.
	fn claude_message(&mut self, ui: &mut Ui, message: &ext::ClaudeMessage) {
		let own = self.prompts.turn.as_ref().is_some_and(|t| t.agent);
		let cycle = &mut self.prompts.claude;
		match *message {
			ext::ClaudeMessage::Init => {
				// It answers what ended before it.
				self.follow_left();
				let rests = self.prompts.turn.is_none();
				let cycle = &mut self.prompts.claude;
				cycle.begun = rests.then(Instant::now);
				cycle.background = own;
				cycle.compacted = false;
			},
			ext::ClaudeMessage::Running => cycle.owed_idles = 0,
			ext::ClaudeMessage::Idle => {
				let stand_ins = if own { cycle.stand_ins } else { 0 };
				if cycle.owed_idles > stand_ins {
					cycle.owed_idles -= 1;
				} else {
					// Several placeholders can share one idle.
					cycle.owed_idles = 0;
					cycle.begun = None;
					cycle.background = false;
					if own {
						self.end_agent_turn(ui, (osc::State::Done, None));
					}
				}
			},
			ext::ClaudeMessage::Placeholder => {
				cycle.begun = None;
				cycle.owed_idles += 1;
				if own {
					cycle.stand_ins += 1;
				}
			},
			ext::ClaudeMessage::Result { reason, cost } => {
				cycle.begun = None;
				cycle.owed_idles += 1;
				if std::mem::take(&mut cycle.background)
					&& let Some(amount) = cost
				{
					self
						.transcript
						.agent_turn_cost(Cost { amount, currency: "USD".to_owned() });
				}
				if !own {
					return;
				}
				let state = match reason {
					"cancelled" => osc::State::Idle,
					"error" => osc::State::Error,
					_ => osc::State::Done,
				};
				self.end_agent_turn(ui, (state, None));
			},
		}
	}

	/// Opens a turn at the first output of a cycle Claude Code started itself,
	/// before `note` lands in it.
	fn claude_output(&mut self, ui: &mut Ui, note: &acp::SessionNotification) {
		if self.session.id.as_ref() == Some(&note.session_id)
			&& matches!(note.update, acp::SessionUpdate::UsageUpdate(_))
			&& std::mem::take(&mut self.prompts.claude.compacted)
		{
			return;
		}
		if let Some(begun) = self.prompts.claude.begun
			&& self.prompts.turn.is_none()
			&& !self.opening_session()
			&& self.session.id.as_ref() == Some(&note.session_id)
			&& matches!(
				note.update,
				acp::SessionUpdate::AgentMessageChunk(_)
					| acp::SessionUpdate::AgentThoughtChunk(_)
					| acp::SessionUpdate::ToolCall(_)
					| acp::SessionUpdate::UsageUpdate(_)
			) {
			self.prompts.claude.begun = None;
			self.prompts.claude.background = true;
			self.prompts.claude.stand_ins = 0;
			self.went_on(begun);
			self.start_agent_turn(ui, "background_notification");
		}
	}

	/// The agent's own turn ended, settling the program status as
	/// `settled`: the transcript closes it, then the queue drains.
	pub(super) fn end_agent_turn(&mut self, ui: &mut Ui, settled: (osc::State, Option<String>)) {
		self.transcript.end_agent_turn(now_ms());
		self.record_turn();
		self.prompts.turn = None;
		self.settle_status(settled);
		ui.raw(osc::IDLE);
		self.refresh_agy(false);
		if std::mem::take(&mut self.sign_in.restart) {
			return self.restart_agent();
		}
		self.drain_queue(ui);
	}

	/// A completed launcher is not a completed task. Follow its own records,
	/// without loading or sending a prompt to the child's ACP session.
	fn observe_launch(&mut self, parent: &acp::SessionId, call: String, now: u64) {
		if self
			.session
			.observer
			.as_ref()
			.is_none_or(|(id, _)| id != parent)
		{
			self.session.observer =
				agy::Observer::start(&parent.0, self.wake()).map(|observer| (parent.clone(), observer));
		}
		if let Some((_, observer)) = &self.session.observer {
			observer.track(call);
		} else {
			self.transcript.observe(
				&parent.0,
				agy::Update {
					call,
					session: String::new(),
					status: ToolStatus::Pending,
					steps: Vec::new(),
				},
				now,
			);
		}
	}

	/// The agent exited: an exit card with its stderr tail and Restart.
	fn closed(&mut self, ui: &mut Ui, status: Option<std::process::ExitStatus>, stderr: &[String]) {
		if let Some(client) = self.agent.client.take() {
			let (traffic, _) = client.traffic_since(0);
			self.agent.last_run = Some(LastRun { traffic, stderr: stderr.to_vec() });
		}
		self.agent.log_view = None;
		self.agent.quota = super::Quota::default();
		self.drop_reading();
		self.sides_gone();
		self.errands_gone();
		self.session.doomed = None;
		self.session.leaving.restarted();
		self.requests.clear(&mut self.overlays);
		self.overlays.close(auth::KEY);
		// A restarted agent is asked again; nothing waits on this one.
		self.sign_in.owed = false;
		self.sign_in.offer = None;
		self.recover();
		// The session a rewind left went with the agent.
		self.session.undo = None;
		self.transcript.forget_undo();
		self.prompts.claude = ClaudeCycle::default();
		let ran = self.prompts.turn.take().is_some();
		if ran {
			self.transcript.end_turn(End::Interrupted, now_ms());
			self.record_turn();
			ui.raw(osc::IDLE);
		}
		self.session.observer = None;
		self.screen.child = None;
		self.transcript.agent_gone(now_ms());
		if !ran && self.status.held.is_some() {
			// Nothing goes on with its last turn any more.
			self.status.let_go();
			self.sync_status(ui);
		}
		self.status.clear(ui);
		let status = status.map_or_else(|| "killed".to_owned(), |s| s.to_string());
		let tail = stderr[stderr.len().saturating_sub(STDERR_LINES)..].join("\n");
		self.cannot_start(
			stencil_i18n::tr!("app_events.agent_exited", agent = self.name(), status = status),
			None,
			tail,
			vec![CardAction::Restart],
		);
	}
}
