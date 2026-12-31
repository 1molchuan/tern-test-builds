//! The agent's answers to our requests, its refusals, and withdrawing
//! requests the user gave up on.

use serde_json::Value;
use stencil_acp::{
	ProtocolVersion, RpcError, acp,
	catalog::Source,
	ext::{self, AuthKind, SteerOutcome, legacy},
};

use super::{
	App, COPILOT, Ui, compacts,
	requests::{Cancel, Pending, Request, Was, withdrawn_error},
	rewind::Origin,
	session::is_child,
	sign_in::{AuthNeed, auth_need, merge_methods},
};
use crate::{
	model::{CardAction, Tone},
	osc,
	overlay::Feed,
	overlays::{auth, picker},
	sessions::{Index, marks::Change},
	transcript::End,
	view::dock::{Delivery, Queued, reset_time},
};

/// The name `agentInfo` gives a custom agent configured without one (empty,
/// or just its id): its title, else its name.
pub(super) fn advertised_name(
	agent: &stencil_acp::catalog::Agent,
	info: &acp::Implementation,
) -> Option<String> {
	let unnamed =
		agent.source == Source::Custom && (agent.name.trim().is_empty() || agent.name == agent.id);
	if !unnamed {
		return None;
	}
	info
		.title
		.as_deref()
		.filter(|t| !t.trim().is_empty())
		.or_else(|| Some(info.name.as_str()).filter(|n| !n.trim().is_empty()))
		.map(str::to_owned)
}

impl App {
	/// An answer to one of our requests.
	pub(super) fn answer(&mut self, ui: &mut Ui, request: Request, result: Result<Value, RpcError>) {
		let result = match result {
			Ok(value) => value,
			Err(err) => return self.refused(ui, request, err),
		};
		// Gemini, Qwen and Antigravity answer with the legacy `models` state.
		if matches!(
			request.what,
			Pending::New(..) | Pending::Load(_) | Pending::Resume(_) | Pending::Fork
		) && let Some(models) = legacy::Models::from_response(&result)
		{
			self.session.legacy = Some(models);
		}
		match request.what {
			Pending::QuotaStatus => {
				if let Some(status) = ext::QuotaStatus::parse(&result) {
					self.read_quota(status);
				} else {
					tracing::debug!(%result, "dropped a quota/status answer without pools");
				}
			},
			Pending::Initialize => match serde_json::from_value::<acp::InitializeResponse>(result) {
				Ok(init) if init.protocol_version != ProtocolVersion::V1 => {
					self.cannot_start(
						stencil_i18n::tr!(
							"app_answers.protocol_version",
							agent = self.name(),
							version = init.protocol_version.as_u16()
						),
						None,
						String::new(),
						Vec::new(),
					);
					// The schema says to disconnect from an agent of another
					// version.
					self.stop_agent();
				},
				Ok(init) => {
					if let Some(info) = &init.agent_info {
						self.agent.version.clone_from(&info.version);
						if let Some(name) = advertised_name(&self.launch.agent, info) {
							self.launch.agent.name = name;
						}
					}
					self.sign_in.methods = Vec::new();
					merge_methods(&mut self.sign_in.methods, init.auth_methods.clone());
					self.sign_in.auth = auth::entries(&self.sign_in.methods, self.agent.spec.as_ref());
					if let Some(models) = legacy::Models::from_init_meta(init.meta.as_ref()) {
						self.session.legacy = Some(models);
					}
					self.agent.images = ext::ImageLimits::from_init(&init);
					self.transcript.session.adds_up =
						self.launch.agent.id == COPILOT && self.launch.agent.source == Source::BuiltIn;
					if self.launch.agent.source == Source::BuiltIn {
						self.transcript.session.compacts =
							compacts::of(&self.launch.agent.id, &self.launch.cwd);
					}
					self.agent.quota.supported = init.agent_capabilities.quota.is_some();
					self.agent.init = Some(init);
					if self.agent.indexes() {
						if self.session.index.is_none() {
							self.session.index =
								Some(Index::open(&self.launch.state_dir, &self.launch.agent.id));
						}
					} else {
						self.session.index = None;
					}
					self.check_news();
					self.check_update();
					self.open_start();
				},
				Err(err) => self.malformed("initialize", &err),
			},
			Pending::New(keep, renewal) => {
				match serde_json::from_value::<acp::NewSessionResponse>(result) {
					Ok(r) => {
						if self.session.id.is_some() {
							// Only replace the old conversation once the agent accepts
							// the switch. A rejected /new leaves it usable.
							// A cancelled turn's answer may arrive after session/new.
							// It cannot end a turn in the replacement session.
							self.forget(|p| matches!(p, Pending::Prompt(_) | Pending::Steer));
							if self.prompts.turn.take().is_some() {
								ui.raw(osc::IDLE);
							}
							self.prompts.steering = None;
							// The dropped turn's refused steer asks nothing of the new
							// session.
							self.sign_in.owed = false;
							self.sign_in.offer = None;
							self.news.forget();
							self.set_shell_aside();
							match self.session.origin.take() {
								Some(Origin::Rewound(rewinding)) => self.rewound_afresh(*rewinding),
								_ => self.transcript.start_session(keep),
							}
						}
						let cwd = self.launch.cwd.clone();
						self.session.leaving.created(&r.session_id, cwd);
						if let Some(place) = renewal {
							self.renewed(&r.session_id, place);
						}
						let agent = &self.launch.agent;
						let default = if agent.id == "agy"
							&& agent.source == Source::BuiltIn
							&& (self.session.started || self.launch.model.is_none())
						{
							std::env::home_dir()
								.filter(|home| home.is_absolute())
								.and_then(|home| crate::agy::default_model(&home))
						} else {
							None
						};
						self.adopt(ui, r.session_id, r.modes, r.config_options, default.as_deref());
						// The turn a sign-in waited for went with the old session.
						if self.prompts.turn.is_none() && std::mem::take(&mut self.sign_in.restart) {
							self.restart_agent();
						}
					},
					Err(err) => {
						self.session.doomed = None;
						self.malformed("session/new", &err);
					},
				}
			},
			Pending::Load(id) => match serde_json::from_value::<acp::LoadSessionResponse>(result) {
				Ok(r) => self.adopt(ui, id, r.modes, r.config_options, None),
				Err(err) => self.reopen_failed(ui, &id, |app| app.malformed(request.method, &err)),
			},
			Pending::Resume(id) => {
				match serde_json::from_value::<acp::ResumeSessionResponse>(result) {
					Ok(r) => {
						if !self.is_same(&id) {
							self.transcript.forget_rewind_context();
						}
						self.transcript.notice(
							Tone::Info,
							stencil_i18n::tr!(
								"app_answers.resumed_without_showing_earlier_messages",
								agent = self.name()
							),
						);
						self.adopt(ui, id, r.modes, r.config_options, None);
					},
					Err(err) => self.reopen_failed(ui, &id, |app| app.malformed(request.method, &err)),
				}
			},
			Pending::Fork => match serde_json::from_value::<acp::ForkSessionResponse>(result) {
				Ok(r) => {
					let source = request.params.get("sessionId").and_then(Value::as_str);
					if let Some(source) = source
						&& let Err(err) = self.session.ledger.copy(source, &r.session_id.0)
					{
						tracing::warn!(%err, "copying the turns' times, usage and model failed");
					}
					if self.agent.caps().is_some_and(|c| c.load_session) {
						let origin = self.session.origin.take();
						self.reopen(r.session_id);
						self.session.origin = origin;
					} else {
						self.transcript.forget_rewind_context();
						self.adopt(ui, r.session_id, r.modes, r.config_options, None);
					}
				},
				Err(err) => self.malformed("session/fork", &err),
			},
			Pending::Newest => match serde_json::from_value::<acp::ListSessionsResponse>(result) {
				Ok(r) => {
					let children_only = !r.sessions.is_empty();
					let left = self.left();
					let newest = r
						.sessions
						.into_iter()
						.filter(|session| !is_child(session) && !left.contains(&*session.session_id.0))
						.max_by(|a, b| a.updated_at.cmp(&b.updated_at));
					match (newest, r.next_cursor) {
						(Some(newest), _) => self.reopen(newest.session_id),
						(None, Some(next)) if children_only => self.list(Some(next), Pending::Newest),
						(None, _) => self.new_session(),
					}
				},
				Err(err) => {
					self.malformed("session/list", &err);
					self.new_session();
				},
			},
			Pending::Sessions => match serde_json::from_value::<acp::ListSessionsResponse>(result) {
				Ok(mut r) => {
					let left = self.left();
					r.sessions.retain(|s| !left.contains(&*s.session_id.0));
					if request.params.get("cursor").is_none_or(Value::is_null) {
						self.list_awaited(&mut r.sessions);
					}
					self
						.overlays
						.feed(picker::SESSIONS, Feed::Sessions { list: r.sessions, next: r.next_cursor });
				},
				Err(err) => self
					.overlays
					.feed(picker::SESSIONS, Feed::Failed(err.to_string())),
			},
			Pending::Title(id) => {
				let listed = serde_json::from_value::<acp::ListSessionsResponse>(result)
					.inspect_err(|err| tracing::warn!(%err, "malformed session/list answer"))
					.ok()
					.and_then(|r| r.sessions.into_iter().find(|s| s.session_id == id))
					.and_then(|session| session.title)
					.filter(|title| !title.trim().is_empty());
				if listed.is_some() && self.session.id.as_ref() == Some(&id) {
					self.transcript.session.title = listed;
				}
			},
			// An agent steered with another prompt answers the one before it
			// `end_turn` at once: the turn ends with the last answer.
			Pending::Prompt(_) if self.prompting() => {},
			Pending::Prompt(_) => {
				self.end_turn(ui, End::Response(result));
			},
			Pending::Authenticate => {
				self.overlays.close(auth::KEY);
				self.signed_in(ui);
			},
			Pending::SetMode(mode) => {
				self.option_set();
				if let Some(modes) = &mut self.session.modes {
					modes.current_mode_id = mode;
				}
				self.drain_queue(ui);
			},
			Pending::SetConfig { .. } if self.set_aside(&request.params) => self.option_set(),
			// A prompt held for the model goes once its thinking level, sent
			// now, is answered too.
			Pending::SetConfig { effort, .. } => {
				self.option_set();
				if let Ok(r) = serde_json::from_value::<acp::SetSessionConfigOptionResponse>(result) {
					self.transcript.session.config = r.config_options;
					crate::delegate_options::update_config(
						&self.launch.state_dir,
						&self.launch.agent.id,
						&self.transcript.session.config,
					);
				}
				if let Some(effort) = effort {
					self.apply_effort(&effort.0);
				}
				self.pay_options();
				self.keep_choice();
				self.drain_queue(ui);
			},
			Pending::Steer => self.steered(ui, SteerOutcome::parse(&result)),
			Pending::Delete(id) => {
				if let Err(err) = self.session.ledger.remove(&id.0) {
					tracing::warn!(%err, "removing a session's turn records failed");
				}
				if let Some(index) = &mut self.session.index
					&& let Err(err) = index.remove(&id.0)
				{
					tracing::warn!(%err, "saving the session index failed");
				}
				crate::carry::forget(&self.launch.state_dir, &self.launch.agent.id, &id.0);
				self.mark_session(&id, Change::Forget);
				self.overlays.feed(picker::SESSIONS, Feed::Deleted(id));
			},
			Pending::Rename { id, title } => {
				// The title the agent stored; Vibe answers without one.
				let title = result
					.get("title")
					.and_then(Value::as_str)
					.map_or(title, str::to_owned);
				self
					.overlays
					.feed(picker::SESSIONS, Feed::Renamed { id, title });
			},
			Pending::Close => {},
			Pending::GivenUp => {
				if let Some(id) = result.get("sessionId").and_then(Value::as_str) {
					let id = acp::SessionId::new(id);
					self.send_close(&id);
					self.session.given_up.insert(id);
				}
			},
			Pending::Replay(id) => self.replayed(id),
			Pending::Unchanged(id) => self.relisted(&id, result),
			Pending::Account => self.read_account(&result),
			Pending::Report => {
				self.report_read(true);
				self.drain_queue(ui);
			},
			Pending::Side(note) => match serde_json::from_value::<acp::ForkSessionResponse>(result) {
				Ok(opened) => self.side_opened(note, opened),
				Err(err) => self.side_settled(
					note,
					Err(RpcError {
						code:    RpcError::INTERNAL,
						message: err.to_string(),
						data:    None,
					}),
				),
			},
			Pending::SideMode(note) => self.side_ask(note),
			Pending::SidePrompt(note) => self.side_settled(note, Ok(result)),
			Pending::SideDelete(note) => self.side_deleted(note, true),
			Pending::ErrandNew(what) => self.errand_opened(what, result),
			Pending::ErrandStep { what, .. } => self.errand_step(what),
			Pending::ErrandPrompt(what) => self.errand_answered(ui, what),
			Pending::ErrandDelete(session) => self.forget_left(&session),
			Pending::TitleStore => {},
			// Closing stopped what ran; the session itself stays open here.
			Pending::Halt => self.reattach(),
			Pending::Reattach => {
				if !self.set_aside(&request.params)
					&& let Ok(r) = serde_json::from_value::<acp::ResumeSessionResponse>(result)
					&& let Some(config) = r.config_options
				{
					self.transcript.session.config = config;
				}
				self.drain_queue(ui);
			},
			Pending::Child(ask) => self.child_answered(ask, result),
			Pending::Logout => {
				// Not every agent reports the change (`_auth/status_update`).
				self.drop_quota();
				self.sign_in.account.take_if(|a| a.kind != AuthKind::None);
				self.transcript.notice(
					Tone::Success,
					stencil_i18n::tr!("app_answers.signed_out_of", agent = self.name()),
				);
			},
			Pending::SetLegacyModel { model, effort } => {
				if let Some(models) = &mut self.session.legacy {
					models.current = model;
				}
				if let Some(effort) = effort {
					self.apply_effort(&effort.0);
				}
				self.pay_options();
				self.keep_choice();
				self.drain_queue(ui);
			},
		}
	}

	/// The agent did not take the change of an option, shown since it was asked
	/// for with `params`: it stands where it was `before`, unless a later change
	/// of it is still out.
	fn unset(&mut self, before: Option<Was>, params: &Value) {
		if let Some(was) = before.filter(|_| !self.set_aside(params))
			&& let Some(Was { id, value, chosen }) = self.requests.hand_back(was)
		{
			crate::config::show(&mut self.transcript.session.config, &id, &value);
			match chosen {
				Some(chosen) => self.session.chosen.insert(id.to_string(), chosen),
				None => self.session.chosen.remove(&*id.0),
			};
		}
		self.pay_options();
	}

	/// Whether `params` are of a session whose conversation is set aside while
	/// another one loads.
	fn set_aside(&self, params: &Value) -> bool {
		self.session.kept.is_some()
			&& params.get("sessionId").and_then(Value::as_str)
				!= self.session.opening.as_ref().map(|id| &*id.0)
	}

	/// An answer that didn't parse.
	fn malformed(&mut self, method: &str, err: &serde_json::Error) {
		self.unopened(
			stencil_i18n::tr!(
				"app_answers.answered_in_a_way_tern_doesn_t_understand",
				agent = self.name(),
				method = method
			),
			None,
			err.to_string(),
			Vec::new(),
		);
	}

	/// What went wrong opening a session: the chat can take no prompt then,
	/// unless it has one open already.
	fn unopened(
		&mut self,
		title: String,
		code: Option<String>,
		message: String,
		actions: Vec<CardAction>,
	) {
		if self.session.id.is_some() {
			self.transcript.error(title, code, message, actions);
		} else {
			self.cannot_start(title, code, message, actions);
		}
	}

	/// The agent refused to open a session.
	fn session_error(&mut self, err: RpcError) {
		self.unopened(
			stencil_i18n::tr!("app_answers.couldn_t_open_a_session", agent = self.name()),
			Some(err.code.to_string()),
			err.message,
			Vec::new(),
		);
	}

	/// A request failed: `-32000` (and Goose's missing provider) opens the
	/// sign-in sheet; `-32800` means it was cancelled.
	fn refused(&mut self, ui: &mut Ui, request: Request, err: RpcError) {
		if err.code == RpcError::REQUEST_CANCELLED {
			return self.request_cancelled(ui, request);
		}
		// `/delete` needs the new session: without one it is off.
		if matches!(request.what, Pending::New(..)) {
			self.session.doomed = None;
		}
		let need = auth_need(&err);
		let auth = need != AuthNeed::None;
		match request.what {
			// Another prompt carries the turn on: a steer that failed (or the
			// prompt it was steered into) leaves it running. Refused for want
			// of a sign-in, it asks for one once the turn settles.
			Pending::Prompt(_) if self.prompting() => {
				if auth {
					self.owe_sign_in(err.clone());
				}
				self.transcript.notice(Tone::Error, err.message);
			},
			// The turn's own prompt, refused before the agent answered: taken
			// back, to go again once signed in.
			Pending::Prompt(Some(text)) if auth => {
				let attachments = self.transcript.retract();
				self.keep_shell();
				self.prompts.turn = None;
				self.status.settled = Some((osc::State::Idle, None));
				ui.raw(osc::IDLE);
				self.sign_in.resend = Some(Queued {
					text,
					attachments,
					delivery: Delivery::Interrupt,
					held: false,
					own: None,
				});
				// Signed in meanwhile, which only a restarted agent knows.
				if std::mem::take(&mut self.sign_in.restart) {
					return self.restart_agent();
				}
				self.open_auth_for(&err, need);
			},
			// The last prompt out failed: the turn ends. A steer refused for
			// want of a sign-in keeps what the turn's own prompt did, and asks
			// for one.
			Pending::Prompt(_) => {
				if auth {
					self.owe_sign_in(err.clone());
				}
				let reset = ext::QuotaExceeded::from_error(&err)
					.and_then(|quota| quota.resets_at)
					.and_then(reset_time);
				let mut message = err.message;
				if let Some(time) = reset {
					message.push('\n');
					message.push_str(&stencil_i18n::tr!("view_dock.resets_at", time = time));
				}
				self.end_turn(ui, End::Failed { code: err.code, message });
			},
			Pending::New(..) | Pending::Load(_) | Pending::Resume(_) | Pending::Fork if auth => {
				self.sign_in.retry = Some(request);
				self.open_auth_for(&err, need);
			},
			Pending::Load(id) | Pending::Resume(id) => {
				if self.retry_reopen_in_session_folder(&id, &err) {
					return;
				}
				if self.session_is_gone(&id, &err) {
					// The chat goes on as it was when it had said nothing there.
					let empty = self.session.leaving.lost(&id.0);
					self.reopen_failed(ui, &id, |app| {
						if !empty {
							app.transcript.notice(
								Tone::Info,
								stencil_i18n::tr!("app_session.session_gone_this_is_a_new_one"),
							);
						}
					});
				} else {
					self.reopen_failed(ui, &id, |app| app.session_error(err));
				}
			},
			Pending::Fork if self.rewind_without_a_cut() => {
				tracing::warn!(code = err.code, message = %err.message, "the agent cut no copy to rewind to");
			},
			Pending::New(..) | Pending::Fork => {
				self.session.origin = None;
				self.session_error(err);
				if self.session.id.is_none() && matches!(request.what, Pending::Fork) {
					self.new_session();
				}
			},
			Pending::Authenticate => self.overlays.feed(auth::KEY, Feed::Failed(err.message)),
			Pending::Sessions => self
				.overlays
				.feed(picker::SESSIONS, Feed::Failed(err.message)),
			Pending::Newest => self.new_session(),
			Pending::Initialize => {
				self.cannot_start(
					stencil_i18n::tr!("app_answers.didn_t_initialize", agent = self.name()),
					Some(err.code.to_string()),
					err.message,
					vec![CardAction::Restart],
				);
			},
			Pending::SetConfig { before, .. } => {
				self.transcript.notice(Tone::Error, err.message);
				self.unset(before, &request.params);
				self.drain_queue(ui);
			},
			Pending::SetMode(_) | Pending::SetLegacyModel { .. } => {
				self.transcript.notice(Tone::Error, err.message);
				self.pay_options();
				self.drain_queue(ui);
			},
			Pending::Steer => {
				tracing::debug!(code = err.code, message = %err.message, "a steer was refused");
				if auth {
					self.owe_sign_in(err);
				}
				self.steered(ui, Some(SteerOutcome::Failed));
			},
			Pending::Rename { .. } => self
				.overlays
				.feed(picker::SESSIONS, Feed::Refused(err.message)),
			Pending::Delete(_) => self
				.overlays
				.feed(picker::SESSIONS, Feed::Failed(err.message)),
			Pending::Close | Pending::GivenUp => {
				let method = request.method;
				tracing::debug!(method, code = err.code, message = %err.message, "refused, unmissed");
			},
			Pending::Replay(id) | Pending::Unchanged(id) => self.end_check(&id, false),
			Pending::Title(_) => {
				tracing::debug!(code = err.code, message = %err.message, "session/list failed");
			},
			Pending::Halt => {
				tracing::debug!(code = err.code, message = %err.message, "session/close failed");
				self.drain_queue(ui);
			},
			Pending::Reattach => self.session_error(err),
			Pending::Child(ask) => self.child_refused(ask, err),
			Pending::QuotaStatus | Pending::Account => {
				tracing::debug!(code = err.code, message = %err.message, "reading the quota failed");
				self.agent.quota.error = Some(err.message);
				self.feed_panels();
			},
			Pending::Report => {
				self.transcript.notice(Tone::Error, err.message);
				self.report_read(false);
				self.drain_queue(ui);
			},
			// Without that mode the question still says to change nothing, and
			// what needs leave is refused.
			Pending::SideMode(note) => self.side_ask(note),
			Pending::Side(note) | Pending::SidePrompt(note) => self.side_settled(note, Err(err)),
			Pending::ErrandNew(what) | Pending::ErrandPrompt(what) => {
				self.errand_failed(what, &err.message);
			},
			Pending::ErrandStep { what, needed } => self.errand_refused(what, needed, &err),
			Pending::ErrandDelete(_) | Pending::TitleStore => {
				let method = request.method;
				tracing::debug!(method, code = err.code, message = %err.message, "refused, unmissed");
			},
			Pending::SideDelete(note) => {
				tracing::debug!(code = err.code, message = %err.message, "a side question's copy stays");
				self.side_deleted(note, false);
			},
			Pending::Logout => {
				self.transcript.notice(
					Tone::Error,
					stencil_i18n::tr!(
						"app_answers.couldn_t_sign_out_of",
						agent = self.name(),
						error = err.message.as_str()
					),
				);
			},
		}
	}

	/// Our request was answered `-32800` (usually because we withdrew it):
	/// it ends quietly, and what waited on it moves on.
	fn request_cancelled(&mut self, ui: &mut Ui, request: Request) {
		tracing::debug!(method = request.method, "a request was cancelled");
		if matches!(request.what, Pending::New(..)) {
			self.session.doomed = None;
		}
		match request.what {
			Pending::Prompt(_) if !self.prompting() => self.end_turn(ui, End::Interrupted),
			Pending::Load(id) | Pending::Resume(id) => self.reopen_failed(ui, &id, |_| {}),
			Pending::New(..) | Pending::Fork if self.session.id.is_none() => {
				let why = stencil_i18n::tr!("app_answers.stopped_opening_the_session_new_starts_one")
					.into_owned();
				self.agent.failure = Some(why.clone());
				self.transcript.notice(Tone::Info, why);
			},
			Pending::New(..) | Pending::Fork => self.session.origin = None,
			Pending::Newest => self.new_session(),
			Pending::Sessions => self.overlays.feed(
				picker::SESSIONS,
				Feed::Failed(stencil_i18n::tr!("app_answers.cancelled").into_owned()),
			),
			Pending::Steer => self.steered(ui, None),
			Pending::Report => {
				self.report_read(false);
				self.drain_queue(ui);
			},
			Pending::Side(note) | Pending::SideMode(note) | Pending::SidePrompt(note) => {
				self.stop_aside(note);
				self.side_settled(note, Err(withdrawn_error()));
			},
			Pending::SideDelete(note) => self.side_deleted(note, false),
			Pending::ErrandNew(what)
			| Pending::ErrandStep { what, .. }
			| Pending::ErrandPrompt(what) => {
				self.errand_failed(what, &withdrawn_error().message);
			},
			Pending::SetConfig { before, .. } => {
				self.unset(before, &request.params);
				self.drain_queue(ui);
			},
			Pending::SetMode(_) | Pending::SetLegacyModel { .. } => self.drain_queue(ui),
			// The sign-in sheet's spinner stops; it stays for another try.
			Pending::Authenticate => self.overlays.feed(
				auth::KEY,
				Feed::Failed(stencil_i18n::tr!("app_answers.the_sign_in_was_cancelled").into_owned()),
			),
			_ => {},
		}
	}

	/// Withdraw superseded requests and their sheets, ignoring late replies.
	pub(super) fn forget(&mut self, picks: impl Fn(&Pending) -> bool) {
		let ids = self.requests.forget(self.agent.client.as_ref(), picks);
		if !ids.is_empty() {
			self.cancel_scoped(&Cancel { session: None, requests: &ids });
		}
	}

	/// Withdraws our requests in flight that `abandoned` picks
	/// (`$/cancel_request`), closing the agent requests scoped to them.
	pub(super) fn abandon(&mut self, abandoned: impl Fn(&Pending) -> bool) {
		let Some(client) = &self.agent.client else {
			return;
		};
		let ids = self.requests.withdraw(client, abandoned);
		if ids.is_empty() {
			return;
		}
		self.cancel_scoped(&Cancel { session: None, requests: &ids });
	}
}
