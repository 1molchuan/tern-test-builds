//! Tern's input: keys, handler messages, transcript cards and the dock,
//! and what overlays ask for, including the agent requests' sheets.

use std::time::{Duration, Instant};

use serde_json::Value;
use stencil_acp::{acp, ext::cursor};
use tern_sdk::{Input, Key, wire};

use super::{
	App, INPUT_ID, Ui, params,
	requests::{Pending, Request, Sheet, Shown, Waiting},
	session::place_of,
};
use crate::{
	Exit, ForkAt, ForkRequest,
	composer::KeyResult,
	model::{CardAction, Tone},
	msg::Msg,
	osc,
	overlay::{Effect, Outcome},
	overlays::{
		ask::{self, Ask},
		auth::Method,
		completion,
		link::Link,
		permission::{self, Permission},
		picker,
		plan::PlanSheet,
	},
	paste::PasteStep,
	transcript::now_ms,
	view::{self, dock},
};

/// How long a first Ctrl+C on an empty draft arms the exit.
const EXIT_ARM: Duration = Duration::from_millis(1500);

/// The outcome a plan sheet's answer ([`cursor::PlanOutcome::to_result`],
/// `{outcome: {outcome, reason?}}`) carries, for the plan's card.
pub(super) fn plan_outcome(result: &Value) -> cursor::PlanOutcome {
	let outcome = result.get("outcome");
	match outcome
		.and_then(|o| o.get("outcome"))
		.and_then(Value::as_str)
	{
		Some("accepted") => cursor::PlanOutcome::Accepted,
		Some("rejected") => {
			let reason = outcome
				.and_then(|o| o.get("reason"))
				.and_then(Value::as_str)
				.map(str::to_owned);
			cursor::PlanOutcome::Rejected(reason)
		},
		_ => cursor::PlanOutcome::Cancelled,
	}
}

impl App {
	/// One input from Tern.
	pub(super) fn input(&mut self, ui: &mut Ui, input: Input<Msg>) {
		match input {
			Input::Key(key) => self.key(ui, &key),
			Input::Msg(msg, _) => self.msg(ui, msg),
			Input::Event(event) => self.tern_event(ui, &event),
			Input::Clipboard(bytes) => {
				for step in self.draft.paste.feed(&bytes) {
					match step {
						PasteStep::Write(bytes) => ui.raw(&bytes),
						PasteStep::Image(image) => self.draft.composer.attach(image),
						PasteStep::Text(text) => {
							let at = self.draft.composer.cursor;
							self.draft.composer.splice(at, at, &text);
						},
					}
				}
			},
		}
		// The sessions picker closed with a page still loading.
		if !self.overlays.contains(picker::SESSIONS) {
			self.abandon(|p| matches!(p, Pending::Sessions));
		}
		self.show_waiting();
		self.sync_status(ui);
	}

	/// A key: Ctrl+C, the top overlay, completion, the chat's keys, then
	/// the composer.
	fn key(&mut self, ui: &mut Ui, key: &Key) {
		if key.is("ctrl+c") {
			return self.ctrl_c(ui);
		}
		match self.overlays.key_press(key) {
			Outcome::Taken(Some(effect)) => return self.effect(ui, effect),
			Outcome::Taken(None) => return,
			Outcome::Pass => {},
		}
		if self
			.draft
			.completion
			.key_press(key, &mut self.draft.composer)
		{
			return;
		}
		if key.is("escape") {
			if self.prompts.turn.is_some() {
				self.cancel_turn(ui);
			} else {
				// A slow session open or sign-in the user gave up on.
				self.abandon(|p| {
					matches!(
						p,
						Pending::New | Pending::Load(_) | Pending::Resume(_) | Pending::Authenticate
					)
				});
			}
			return;
		}
		if key.is("shift+tab") {
			return self.cycle_mode();
		}
		if key.is("alt+up") {
			return self.unqueue();
		}
		if key.is("ctrl+d") && self.draft.composer.text.is_empty() {
			self.leave.exit = Some(Exit::Quit(0));
			return;
		}
		if self.draft.composer.key(key) == KeyResult::Submit {
			let text = self.draft.composer.take();
			self.submit(ui, &text);
		}
	}

	/// Ctrl+C: clears the draft, else stops the turn, else arms the exit
	/// (a second press within 1.5 s quits).
	fn ctrl_c(&mut self, ui: &mut Ui) {
		if !self.draft.composer.text.is_empty() {
			self.draft.composer.set("", None);
		} else if self.prompts.turn.is_some() {
			self.cancel_turn(ui);
		} else if self.leave.armed.is_some_and(|at| at.elapsed() < EXIT_ARM) {
			self.leave.exit = Some(Exit::Quit(0));
		} else {
			self.leave.armed = Some(Instant::now());
			self
				.transcript
				.notice(Tone::Info, stencil_i18n::tr!("app_input.press_ctrl_c_again_to_exit").into_owned());
		}
	}

	/// A handler's message.
	fn msg(&mut self, ui: &mut Ui, msg: Msg) {
		match msg {
			Msg::Transcript(view::Action::Toggle { key, collapsed }) => {
				self.transcript.toggle(&key, collapsed);
			},
			Msg::Transcript(view::Action::Copy(index)) => {
				if let Some(text) = self.transcript.user_text(index) {
					let bytes = osc::copy(text);
					ui.raw(&bytes);
				}
			},
			Msg::Transcript(view::Action::Card(action, index)) => self.card(action, index),
			Msg::Dock(action) => self.dock(ui, action),
			Msg::Overlay(key, action) if key == completion::KEY => {
				self
					.draft
					.completion
					.action(&action, &mut self.draft.composer);
			},
			Msg::Overlay(key, action) => {
				if let Some(effect) = self.overlays.action(&key, action) {
					self.effect(ui, effect);
				}
			},
		}
	}

	/// A transcript card's button; `index` is the card's entry.
	fn card(&mut self, action: CardAction, index: usize) {
		match action {
			CardAction::RetryInstall => self.install_or_spawn(),
			CardAction::Passthrough => self.leave.exit = Some(Exit::Passthrough),
			CardAction::Restart if self.agent.client.is_none() => self.restart(),
			CardAction::Restart => {},
			CardAction::SignIn => self.open_auth(),
			CardAction::ForkHere => match self.transcript.fork_point(index) {
				Some(point) => {
					let at = ForkAt {
						message_id:  point.message_id,
						fingerprint: point.fingerprint,
						occurrence:  point.occurrence,
					};
					self.fork(Some(&at));
				},
				None => {
					self
						.transcript
						.notice(Tone::Info, stencil_i18n::tr!("app_input.this_message_can_t_be_forked_from").into_owned());
				},
			},
		}
	}

	/// Splits the pane into a copy of the open session (`/fork`), cut at
	/// `at` when given ('Fork from here').
	pub(super) fn fork(&mut self, at: Option<&ForkAt>) {
		if !self.agent.can_fork() {
			self
				.transcript
				.notice(Tone::Info, stencil_i18n::tr!("app_input.can_t_fork_sessions", agent = self.name()));
			return;
		}
		match (&self.launch.fork, &self.session.id) {
			(Some(fork), Some(session)) => {
				let request = ForkRequest { session: &session.0, add_dirs: &self.launch.add_dirs, at };
				if let Err(err) = fork(&request) {
					self.transcript.notice(Tone::Error, err);
				}
			},
			(Some(_), None) => {
				self.transcript.notice(Tone::Info, stencil_i18n::tr!("app_input.no_session_to_fork_yet").into_owned());
			},
			(None, _) => {
				self
					.transcript
					.notice(Tone::Info, stencil_i18n::tr!("app_input.forking_needs_a_tern_pane").into_owned());
			},
		}
	}

	/// A dock node's action.
	fn dock(&mut self, ui: &mut Ui, action: dock::Action) {
		match action {
			dock::Action::Edit(edit) => self.draft.composer.edit(&edit),
			dock::Action::Undo => self.draft.composer.undo(),
			dock::Action::Send(text) => {
				if text == self.draft.composer.text {
					self.draft.composer.take();
				}
				self.submit(ui, &text);
			},
			dock::Action::Submit => {
				let text = self.draft.composer.take();
				self.submit(ui, &text);
			},
			dock::Action::Stop => self.cancel_turn(ui),
			dock::Action::Model => self.open_model(),
			dock::Action::Effort => self.cycle_effort(),
			dock::Action::Mode => self.open_mode(),
			dock::Action::Unqueue => self.unqueue(),
			dock::Action::Detach(i) => self.draft.composer.detach(i),
			dock::Action::Agents => self.open_roster(),
		}
	}

	/// A Tern event no handler took.
	fn tern_event(&self, ui: &mut Ui, event: &wire::Event) {
		// A click in the composer asks for the keys back from an overlay.
		if let wire::Event::Focus(focus) = event
			&& focus.id == INPUT_ID
			&& !self.overlays.modal()
		{
			ui.focus = Some(INPUT_ID.to_owned());
			if let Err(err) = ui.tern.focus(ui.sf, Some(INPUT_ID)) {
				tracing::warn!(%err, "focusing the composer failed");
			}
		}
	}

	/// What an overlay asked for.
	fn effect(&mut self, ui: &mut Ui, effect: Effect) {
		match effect {
			Effect::Permission { id, outcome } => {
				self.requests.close_sheet(&id);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&acp::RequestPermissionResponse::new(outcome))));
				}
			},
			Effect::Elicitation { id, response } => {
				// A URL sheet's Continue keeps it open, waiting for the browser.
				let accepted = matches!(response.action, acp::ElicitationAction::Accept(_));
				self.requests.elicited(&id, accepted);
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(params(&response)));
				}
			},
			Effect::DeleteSession(id) => {
				let request = acp::DeleteSessionRequest::new(id.clone());
				self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, Pending::Delete(id));
			},
			Effect::Logout => {
				self.request(
					acp::AGENT_METHOD_NAMES.logout,
					&acp::LogoutRequest::new(),
					Pending::Logout,
				);
			},
			Effect::Reveal(id) => self.reveal(ui, &id),
			Effect::Authenticate(Method::Agent(id)) => {
				self.request(
					acp::AGENT_METHOD_NAMES.authenticate,
					&acp::AuthenticateRequest::new(id),
					Pending::Authenticate,
				);
			},
			Effect::Authenticate(Method::ApiKey { id, prompt, key }) => {
				// The key goes on the wire only; nothing keeps or logs it.
				let body = prompt.params(&id, &key);
				if let Some(client) = &self.agent.client {
					let request = Request {
						what:   Pending::Authenticate,
						method: acp::AGENT_METHOD_NAMES.authenticate,
						params: Value::Null,
					};
					self.requests.issue_secret(client, request, &body);
				}
			},
			Effect::Authenticate(method) => self.sign_in.login = Some(method),
			Effect::NotSignedIn => {
				self.abandon(|p| matches!(p, Pending::Authenticate));
				self.sign_in.signed_out = true;
				if let Some(text) = self.sign_in.resend.take()
					&& self.draft.composer.text.is_empty()
				{
					self.draft.composer.set(text, None);
				}
				self.transcript.error(
					stencil_i18n::tr!("app_input.not_signed_in").into_owned(),
					None,
					stencil_i18n::tr!("app_input.needs_you_to_sign_in_before_it_can_answer", agent = self.name()),
					vec![CardAction::SignIn],
				);
			},
			Effect::SetConfig { id, value } => self.set_config(id, value),
			Effect::SetMode(mode) => self.set_mode(mode),
			Effect::Load { id, cwd, add_dirs } => {
				if self.prompts.turn.is_some() {
					self
						.transcript
						.notice(Tone::Warning, stencil_i18n::tr!("app_input.stop_the_turn_esc_before_opening_another_session").into_owned());
				} else {
					let place =
						place_of(&self.launch.cwd, &self.launch.add_dirs, cwd.as_deref(), &add_dirs);
					self.reopen_in(id, place);
				}
			},
			Effect::MoreSessions(cursor) => {
				self.fetch_sessions((!cursor.is_empty()).then_some(cursor));
			},
			Effect::SessionScope(scope) => self.rescope(scope),
			Effect::StopSubagent(id) => {
				if let Some(client) = &self.agent.client {
					client.notify(
						acp::AGENT_METHOD_NAMES.session_cancel,
						&acp::CancelNotification::new(acp::SessionId::new(id)),
					);
				}
			},
			Effect::ExportLog => self.export_log(),
			Effect::Copy(text) => {
				ui.raw(&osc::copy(&text));
				self.transcript.notice(Tone::Success, stencil_i18n::tr!("app_input.copied").into_owned());
			},
			Effect::NewSession => self.new_session(),
			Effect::Switch(target) => self.leave.exit = Some(Exit::Switch(target)),
			Effect::Open(overlay) => self.overlays.open(overlay),
			Effect::Respond { id, result } => {
				if let Some(Sheet::Plan { tool_call }) = self.requests.take_sheet(&id) {
					self
						.transcript
						.cursor_plan_outcome(&tool_call, &plan_outcome(&result), now_ms());
				}
				if let Some(client) = &self.agent.client {
					client.respond(id, Ok(result));
				}
			},
			Effect::SetLegacyModel(model) => self.set_legacy_model(model),
		}
	}

	/// Opens the next agent request's sheet when none shows.
	pub(super) fn show_waiting(&mut self) {
		let Some(next) = self.requests.next_waiting(&self.overlays) else {
			return;
		};
		self.screen.dirty = true;
		self.draft.completion.dismiss();
		let (sheet, scope) = (next.sheet(), next.scope());
		let question = |msg: String| (osc::Kind::Question, msg);
		let (id, key, blocker) = match next {
			Waiting::Permission(id, request) => {
				let known = self
					.transcript
					.tool_title(&request.tool_call.tool_call_id.0)
					.map(str::to_owned);
				let title = known
					.clone()
					.or_else(|| request.tool_call.fields.title.clone())
					.unwrap_or_else(|| stencil_i18n::tr!("app_input.permission").into_owned());
				let sheet = Permission::new(id.clone(), *request, known.as_deref());
				self.overlays.open(sheet);
				(id, permission::KEY.to_owned(), (osc::Kind::Permission, title))
			},
			Waiting::Ask(id, message, form) => {
				let blocker = question(message.clone());
				self.overlays.open(Ask::new(id.clone(), message, &form));
				(id, ask::KEY.to_owned(), blocker)
			},
			Waiting::Link(id, message, url) => {
				let key = Link::key_for(&url.elicitation_id.0);
				let blocker = question(message.clone());
				let sheet = Link::new(self.name(), id.clone(), message, *url);
				self.overlays.open(sheet);
				(id, key, blocker)
			},
			Waiting::CursorAsk(id, asked) => {
				let msg = asked
					.title
					.clone()
					.or_else(|| asked.questions.first().map(|q| q.prompt.clone()))
					.unwrap_or_else(|| stencil_i18n::tr!("app_input.question").into_owned());
				self.overlays.open(Ask::cursor(id.clone(), *asked));
				(id, ask::KEY.to_owned(), question(msg))
			},
			Waiting::CursorPlan(id, plan) => {
				let msg = plan.name.clone().unwrap_or_else(|| stencil_i18n::tr!("app_input.plan").into_owned());
				let sheet = PlanSheet::new(self.name(), id.clone(), *plan);
				self.overlays.open(sheet);
				(id, PlanSheet::KEY.to_owned(), question(msg))
			},
		};
		self.requests.show(Shown { id, key, sheet, scope, blocker });
	}
}
