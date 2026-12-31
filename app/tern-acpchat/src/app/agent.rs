//! The agent's life: installing its adapter, spawning it, `initialize`,
//! sending our requests, restarting it and stopping it when the chat leaves.

use flume::Sender;
use serde::Serialize;
use serde_json::{Value, json};
use stencil_acp::{
	Client, HostTools, ProtocolVersion, acp,
	catalog::{Launch as Via, Source},
	ext::{self, claude},
	install::{self, Installed, Progress},
	launch,
};
use stencil_thread::{Builder, Qos};

use super::{
	Agent, App, CLAUDE, LogView, Ui, params,
	requests::{Pending, Request},
	session::merge_meta,
};
use crate::{
	Exit, Start,
	model::{CardAction, Entry, SetupState, Tone},
	osc,
	overlays::traffic::Traffic,
};

/// The environment variable Claude's adapter reads its thinking budget from.
const MAX_THINKING_TOKENS: &str = "MAX_THINKING_TOKENS";

/// What the install thread reports.
pub(super) enum Installing {
	/// A step or output line.
	Progress(Progress),
	/// It finished.
	Done(Result<Installed, String>),
}

/// The capabilities `initialize` advertises. With `host_tools` Tern serves
/// the agent's file reads and writes and its terminals (streaming their
/// output, `_meta.terminal_output`); without, the agent uses its own tools.
pub(super) fn client_caps(host_tools: bool) -> acp::ClientCapabilities {
	let mut meta = acp::Meta::new();
	if host_tools {
		meta.insert("terminal_output".to_owned(), Value::Bool(true));
	}
	meta.insert("terminal-auth".to_owned(), Value::Bool(true));
	meta.insert(ext::copilot::META.to_owned(), ext::copilot::events());
	meta.insert(ext::opencode::CHILD_UPDATES.to_owned(), Value::Bool(true));
	acp::ClientCapabilities::new()
		.fs(
			acp::FileSystemCapabilities::new()
				.read_text_file(host_tools)
				.write_text_file(host_tools),
		)
		.terminal(host_tools)
		.auth(acp::AuthCapabilities::new().terminal(true))
		.elicitation(
			acp::ElicitationCapabilities::new()
				.form(acp::ElicitationFormCapabilities::new())
				.url(acp::ElicitationUrlCapabilities::new()),
		)
		.session(
			acp::ClientSessionCapabilities::new()
				.config_options(
					acp::SessionConfigOptionsCapabilities::new()
						.boolean(acp::BooleanConfigOptionCapabilities::new()),
				)
				.notices(acp::NoticeCapabilities::new())
				.compaction(acp::CompactionCapabilities::new()),
		)
		.plan(acp::PlanCapabilities::new())
		.subagents(acp::SubagentCapabilities::new())
		.meta(meta)
}

/// Claude's `options.thinking` for an adapter whose `MAX_THINKING_TOKENS` is
/// `max_tokens`: unset, adaptive; `N` > 0, that budget; either way with
/// summarized text, as recent models show none otherwise. `0` (thinking off)
/// sends nothing, keeping the adapter's own choice; so does an unreadable
/// value the adapter ignores.
pub(super) fn thinking(max_tokens: Option<&str>) -> Option<Value> {
	let Some(max) = max_tokens.map(str::trim) else {
		return Some(json!({"type": "adaptive", "display": "summarized"}));
	};
	match max.parse::<u64>() {
		Ok(0) => None,
		Ok(budget) => {
			Some(json!({"type": "enabled", "budgetTokens": budget, "display": "summarized"}))
		},
		Err(_) => Some(json!({"type": "adaptive", "display": "summarized"})),
	}
}

/// Claude's `_meta` for a session request: `claudeCode.options.thinking`, and
/// with `raw` the messages of its own the chat reads
/// ([`claude::raw_messages`]).
pub(super) fn claude_meta(thinking: Option<Value>, raw: bool) -> acp::Meta {
	let mut own = acp::Meta::new();
	if let Some(thinking) = thinking {
		own.insert("options".to_owned(), json!({ "thinking": thinking }));
	}
	if raw {
		own.insert("emitRawSDKMessages".to_owned(), claude::raw_messages());
	}
	let mut meta = acp::Meta::new();
	if !own.is_empty() {
		meta.insert("claudeCode".to_owned(), own.into());
	}
	meta
}

impl Agent {
	/// The agent's capabilities, once initialized.
	pub(super) fn caps(&self) -> Option<&acp::AgentCapabilities> {
		self.init.as_ref().map(|i| &i.agent_capabilities)
	}

	/// Whether the agent can list sessions.
	pub(super) fn can_list(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.list.is_some())
	}

	/// Whether the agent can fork sessions.
	pub(super) fn can_fork(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.fork.is_some())
	}

	/// Whether the agent can delete sessions.
	pub(super) fn can_delete(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.delete.is_some())
	}

	/// Whether the agent can close sessions.
	pub(super) fn can_close(&self) -> bool {
		self
			.caps()
			.is_some_and(|c| c.session_capabilities.close.is_some())
	}

	/// Whether the agent can sign out.
	pub(super) fn can_logout(&self) -> bool {
		self.caps().is_some_and(|c| c.auth.logout.is_some())
	}

	/// Whether Tern keeps its own index of the agent's sessions: it can load
	/// them but not list them.
	pub(super) fn indexes(&self) -> bool {
		self.caps().is_some_and(|c| c.load_session) && !self.can_list()
	}

	/// The agent's `MAX_THINKING_TOKENS`: its launch's own, else the pane's.
	pub(super) fn max_thinking_tokens(&self) -> Option<String> {
		self
			.spec
			.as_ref()
			.and_then(|s| s.env.iter().find(|(k, _)| k == MAX_THINKING_TOKENS))
			.map(|(_, v)| v.clone())
			.or_else(|| std::env::var(MAX_THINKING_TOKENS).ok())
	}

	/// `goose configure`, with the Goose binary the chat runs when it is one.
	pub(super) fn goose_configure(&self) -> Vec<String> {
		let program = self
			.spec
			.as_ref()
			.map(|s| &s.program)
			.filter(|p| p.file_stem().is_some_and(|s| s == "goose"))
			.map_or_else(|| "goose".to_owned(), |p| p.display().to_string());
		vec![program, "configure".to_owned()]
	}
}

impl App {
	/// Turns paste reports on, draws the welcome card, then installs or
	/// spawns the agent.
	pub(super) fn begin(&mut self, ui: &mut Ui) {
		let on = self.draft.paste.start();
		ui.raw(&on);
		self.take_draft(ui);
		self.show_carried();
		self.render(ui);
		self.install_or_spawn();
	}

	/// The version an adapter install targets, for agents Tern installs.
	fn install_target(&self) -> Option<String> {
		match &self.launch.agent.launch {
			Via::Npm { version, .. } => Some(version.clone()),
			_ => None,
		}
	}

	/// Installs the adapter on a thread when it's missing or outdated, else
	/// spawns the agent.
	pub(super) fn install_or_spawn(&mut self) {
		self.agent.failure = None;
		let agent = &self.launch.agent;
		let Some(target) = self.install_target() else {
			return self.spawn();
		};
		let have = install::installed(&agent.id, &self.launch.dirs).map(|i| i.version);
		if have.as_deref() == Some(target.as_str()) {
			return self.spawn();
		}
		let (tx, rx) = flume::unbounded();
		let (agent, dirs, path, wake) =
			(agent.clone(), self.launch.dirs.clone(), self.launch.path.clone(), self.wake());
		let spawned = Builder::new("acp-install", Qos::User).spawn(move || {
			let send = |tx: &Sender<Installing>, msg: Installing| {
				let _ = tx.send(msg);
				wake.wake();
			};
			let result =
				install::ensure(&agent, &dirs, &path, &mut |p| send(&tx, Installing::Progress(p)))
					.map_err(|err| err.to_string());
			send(&tx, Installing::Done(result));
		});
		if let Err(err) = spawned {
			self.cannot_start(
				stencil_i18n::tr!("app_agent.couldn_t_set_up", agent = self.name()),
				None,
				err.to_string(),
				vec![CardAction::RetryInstall],
			);
			return;
		}
		self.agent.install = Some(rx);
		self.agent.setup = Some(self.transcript.push(Entry::Setup {
			name:   self.name().to_owned(),
			step:   stencil_i18n::tr!("app_agent.preparing").into_owned(),
			output: Vec::new(),
			state:  SetupState::Running,
		}));
	}

	/// Folds the install thread's reports in.
	pub(super) fn drain_install(&mut self) {
		let Some(rx) = &self.agent.install else {
			return;
		};
		let reports: Vec<Installing> = rx.try_iter().collect();
		for report in reports {
			self.screen.dirty = true;
			let setup = self.agent.setup;
			match report {
				Installing::Progress(progress) => {
					if let Some(i) = setup {
						self.transcript.update(i, |e| {
							if let Entry::Setup { step, output, .. } = e {
								match progress {
									Progress::Step(s) => *step = s,
									Progress::Output(line) => output.push(line),
								}
							}
						});
					}
				},
				Installing::Done(result) => {
					self.agent.install = None;
					let ok = result.is_ok();
					if let Some(i) = setup {
						self.transcript.update(i, |e| {
							if let Entry::Setup { state, step, .. } = e {
								*state = if ok {
									SetupState::Done
								} else {
									SetupState::Failed
								};
								if ok {
									*step = stencil_i18n::tr!("app_agent.ready").into_owned();
								}
							}
						});
					}
					match result {
						Ok(_) => self.spawn(),
						Err(err)
							if install::installed(&self.launch.agent.id, &self.launch.dirs).is_some() =>
						{
							self.transcript.notice(
								Tone::Warning,
								stencil_i18n::tr!(
									"app_agent.couldn_t_update_s_adapter",
									agent = self.name(),
									error = err.as_str()
								),
							);
							self.spawn();
						},
						Err(err) => {
							let mut actions = vec![CardAction::RetryInstall];
							if self.launch.agent.source == Source::BuiltIn {
								actions.push(CardAction::Passthrough);
							}
							self.cannot_start(
								stencil_i18n::tr!("app_agent.couldn_t_set_up", agent = self.name()),
								None,
								err,
								actions,
							);
						},
					}
					return;
				},
			}
		}
	}

	/// Shows what keeps the chat from taking prompts, and says so to Tern
	/// ([`Agent::failure`]) until the user tries again.
	pub(super) fn cannot_start(
		&mut self,
		title: String,
		code: Option<String>,
		message: String,
		actions: Vec<CardAction>,
	) {
		let head = code
			.as_ref()
			.map_or_else(|| title.clone(), |code| format!("{title} ({code})"));
		let failure = [head.as_str(), message.trim()]
			.into_iter()
			.filter(|part| !part.is_empty())
			.collect::<Vec<_>>()
			.join("\n");
		self.agent.failure = Some(failure);
		self.transcript.error(title, code, message, actions);
		self.screen.dirty = true;
	}

	/// Spawns the agent and sends `initialize`.
	fn spawn(&mut self) {
		self.agent.failure = None;
		let agent = &self.launch.agent;
		let mut spec = match launch::spec(agent, &self.launch.dirs, &self.launch.path) {
			Ok(spec) => spec,
			Err(err) => return self.failed_to_start(err.to_string()),
		};
		spec.args.extend_from_slice(&self.launch.forward.args);
		spec.env.extend_from_slice(&self.launch.forward.env);
		// Its shells read the secrets the chat is given by name.
		let secrets = self.secrets.env();
		spec.env.extend_from_slice(&secrets);
		let cwd = self.launch.cwd.clone();
		let mut client = match Client::spawn(spec.command(&cwd), cwd, self.wake()) {
			Ok(client) => client,
			Err(err) => return self.failed_to_start(err.to_string()),
		};
		self.sign_in.methods = Vec::new();
		self.sign_in.auth = Vec::new();
		if !self.launch.host_tools {
			client.set_host_tools(HostTools::Refused);
		}
		// So do the shells of the commands Tern runs for it.
		client.set_terminal_env(secrets);
		// An open log viewer goes on with the new run's traffic.
		self.agent.log_view = self
			.overlays
			.contains(Traffic::KEY)
			.then(|| LogView { after: 0, _watch: client.watch_traffic() });
		self.agent.last_run = None;
		self.agent.quota = super::Quota::default();
		self.agent.client = Some(client);
		self.agent.spec = Some(spec);
		let mut request = params(
			&acp::InitializeRequest::new(ProtocolVersion::V1)
				.client_capabilities(client_caps(self.launch.host_tools))
				.client_info(
					acp::Implementation::new("tern", self.launch.tern_version.clone())
						.title("Tern".to_owned()),
				),
		);
		// Asks for `cursor_update`s ([`ext::Cursor`]). The schema crate has no
		// field for it yet.
		request["clientCapabilities"]["session"]["cursors"] = json!({});
		self.send(Request {
			what:   Pending::Initialize,
			method: acp::AGENT_METHOD_NAMES.initialize,
			params: request,
		});
	}

	/// The `_meta` every session request carries: for Claude
	/// [`claude_meta`], with its thinking shown (summarized) unless turned off
	/// in Settings, the messages around its turns, and what the launch
	/// forwards ([`crate::Forward::meta`]), which wins.
	pub(super) fn session_meta(&self) -> Option<acp::Meta> {
		let forward = &self.launch.forward.meta;
		let agent = &self.launch.agent;
		let own = (agent.id == CLAUDE).then(|| {
			let thinking = self
				.launch
				.show_thinking
				.then(|| thinking(self.agent.max_thinking_tokens().as_deref()))
				.flatten();
			claude_meta(thinking, agent.source == Source::BuiltIn)
		});
		let meta = merge_meta(own, forward.clone());
		(!meta.is_empty()).then_some(meta)
	}

	/// The agent couldn't start: an exit card with Restart.
	fn failed_to_start(&mut self, err: String) {
		self.cannot_start(
			stencil_i18n::tr!("app_agent.couldn_t_start", agent = self.name()),
			None,
			err,
			vec![CardAction::Restart],
		);
	}

	/// Sends a request and remembers what it was for.
	pub(super) fn request(&mut self, method: &'static str, value: &impl Serialize, what: Pending) {
		self.send(Request { what, method, params: params(value) });
	}

	/// Sends `request` (again).
	pub(super) fn send(&mut self, request: Request) {
		let Some(client) = &self.agent.client else {
			return;
		};
		if request.what.opens() {
			self.agent.failure = None;
		}
		if let Some(session) = request.params.get("sessionId").and_then(Value::as_str) {
			let methods = acp::AGENT_METHOD_NAMES;
			if [methods.session_prompt, ext::STEERING].contains(&request.method) {
				self.session.leaving.wrote(session);
			} else if [methods.session_set_config_option, methods.session_set_mode]
				.contains(&request.method)
			{
				self.session.leaving.touched(session);
			}
		}
		self.requests.issue(client, request);
	}

	/// Respawns the agent, installing its adapter again when that is gone, and
	/// reopens the session it had, or the one it was still to open.
	pub(super) fn restart(&mut self) {
		if let Some(id) = self.session.id.take() {
			self.launch.start = Start::Resume(id.0.to_string());
		}
		self.agent.init = None;
		self.session.given_up.clear();
		// The new process has the session a rewind left closed.
		self.session.origin = None;
		if self.session.undo.take().is_some() {
			self.transcript.forget_undo();
		}
		// An installed adapter of another version still restarts: another chat
		// may have updated it since this one started.
		if self.install_target().is_some()
			&& install::installed(&self.launch.agent.id, &self.launch.dirs).is_none()
		{
			return self.install_or_spawn();
		}
		self.spawn();
	}

	/// Leaves: the progress ring, the program status and paste reports off,
	/// TSP closed, then the agent stopped.
	pub(super) fn quit(mut self, mut ui: Ui, exit: Exit) -> Exit {
		ui.raw(osc::IDLE);
		self.status.clear(&mut ui);
		// What the daemon reopens the chat by goes only on user-initiated
		// exit, never on SIGHUP/SIGTERM/terminal loss: it must not reopen this
		// chat in place of what the pane runs next.
		if !self.leave.hung_up {
			ui.raw(&osc::session_clear());
			if let Some(clear) = self.resume_token.as_deref().and_then(osc::resume_clear) {
				ui.raw(&clear);
			}
		}
		let off = self.draft.paste.stop();
		ui.raw(&off);
		if let Err(err) = ui.tern.close() {
			tracing::warn!(%err, "closing TSP failed");
		}
		self.stop_agent();
		exit
	}

	/// Stops the agent: the open session is left ([`Self::leave_open`]), then
	/// its stdin closes and it is reaped (killed if it lingers), so it never
	/// outlives the chat.
	pub(super) fn stop_agent(&mut self) {
		self.agent.quota = super::Quota::default();
		self.delete_sides();
		self.delete_errand_sessions();
		let Some(mut client) = self.agent.client.take() else {
			return;
		};
		self.leave_open(&mut client);
		client.shutdown();
	}
}
