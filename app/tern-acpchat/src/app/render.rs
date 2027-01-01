//! Rendering the whole view: the transcript, the dock and the overlays.

use stencil_acp::{acp, ext::legacy};
use tern_sdk::{Node, View, ui};

use super::{App, DIALOG_ID, INPUT_ID, Screen, Ui};
use crate::{
	activity::Doing,
	config::{choices, current, current_name, select_of},
	msg::Msg,
	osc,
	overlay::Feed,
	overlays::{picker, settings},
	transcript::now_ms,
	view::{self, Context, dock},
};

/// The legacy state's current model, by name when listed.
pub(super) fn legacy_current(models: &legacy::Models) -> &str {
	models
		.available
		.iter()
		.find(|m| m.id == models.current)
		.map_or(models.current.as_str(), |m| m.name.as_str())
}

/// The composer's placeholder: the session's title (italic in smart quotes, as
/// omp draws it) once named, else the agent's ask hint.
pub(super) fn placeholder(title: Option<&str>, agent: &str) -> ui::Text {
	match title.map(str::trim).filter(|t| !t.is_empty()) {
		Some(title) => ui::span(format!("“{title}”")).style("em").into(),
		None => stencil_i18n::tr!("app_render.ask_commands_files", agent = agent).into(),
	}
}

impl Screen {
	/// `main` with the hint after it while it is up (where omp has its own).
	pub(super) fn with_hint(&mut self, main: Node<Msg>) -> Node<Msg> {
		self.hint.take_if(|hint| hint.since.elapsed() >= hint.stay);
		let Some(hint) = &self.hint else {
			return main;
		};
		let toast = ui::toast(hint.text.as_str())
			.key(format!("hint{}", self.hints))
			.role("omp.toast.status")
			.tone("info")
			.ttl(u64::try_from(hint.stay.as_millis()).unwrap_or(u64::MAX));
		let mut nodes = main.child_nodes().to_vec();
		nodes.push(toast.into());
		nodes.into()
	}
}

impl App {
	/// The active model's name, when the session reports one.
	pub(super) fn active_model(&self) -> Option<&str> {
		match select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Model) {
			Some((_, s)) => current_name(s),
			None => self.session.legacy.as_ref().map(legacy_current),
		}
	}

	/// The mode's name, when there are two or more to choose from.
	pub(super) fn active_mode(&self) -> Option<&str> {
		if self.session.bypass {
			return Some(super::BYPASS_LABEL);
		}
		let config = &self.transcript.session.config;
		match self
			.session
			.modes
			.as_ref()
			.filter(|m| m.available_modes.len() > 1 || self.has_synthetic_bypass())
		{
			Some(modes) => {
				let current = self.transcript.session.mode.as_deref();
				modes
					.available_modes
					.iter()
					.find(|m| Some(&*m.id.0) == current)
					.map(|m| m.name.as_str())
			},
			None => select_of(config, &acp::SessionConfigOptionCategory::Mode)
				.filter(|(_, s)| choices(s).len() > 1 || self.has_synthetic_bypass())
				.and_then(|(_, s)| current_name(s)),
		}
	}

	/// The session's thought level, when the agent has one.
	pub(super) fn active_effort(&self) -> Option<&acp::SessionConfigSelectOption> {
		select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::ThoughtLevel)
			.and_then(|(_, s)| current(s))
	}

	/// Uploads what the open subagent looked at. The loop comes back for the
	/// rest, taking keys and the agent's events in between.
	fn show_pictures(&mut self, ui: &mut Ui) {
		if let Some((call, _)) = &self.screen.child
			&& self
				.transcript
				.show_pictures(call, &mut |bytes, mime| ui.blob(bytes, mime))
		{
			self.screen.dirty = true;
		}
	}

	/// Renders the whole view (only while the surface is open) and moves
	/// the caret to the field that should hold it.
	pub(super) fn render(&mut self, ui: &mut Ui) {
		self.screen.dirty = false;
		if !ui.tern.is_open(ui.sf) {
			return;
		}
		self.look_at_draft(ui);
		// A result that comes in on screen is no news.
		if let Some((call, _)) = &self.screen.child {
			self.transcript.saw_subagent(call);
		}
		self.show_pictures(ui);
		if self.overlays.contains(settings::KEY) {
			let rows = self.setting_rows();
			let models = settings::models(
				&self.launch.agent.id,
				&self.transcript.session.config,
				self.session.legacy.as_ref(),
			);
			let snapshot = self.settings_snapshot();
			self
				.overlays
				.feed(settings::KEY, Feed::Settings { rows, models });
			self
				.overlays
				.feed(settings::KEY, Feed::Update(self.updates.state.clone()));
			self
				.overlays
				.feed(settings::KEY, Feed::Snapshot(Box::new(snapshot)));
		}
		for sheet in [picker::MODELS, picker::CONFIG] {
			if self.overlays.contains(sheet) {
				let config = self.transcript.session.config.clone();
				self
					.overlays
					.feed(sheet, Feed::Config(config, self.session.bypass));
			}
		}
		let child = self
			.screen
			.child
			.as_ref()
			.and_then(|(id, _)| self.transcript.observed().find(|a| a.tool.id == *id));
		if child.is_none() {
			self.screen.child = None;
		}
		let modal = self.overlays.modal() || child.is_some();
		if modal {
			self.draft.completion.dismiss();
		} else if self.draft.completion.stale(&self.draft.composer) {
			let commands = self.completions();
			self.draft.completion.update(
				&self.draft.composer,
				&commands,
				&mut self.draft.files,
				&self.launch.cwd,
			);
		}
		let shell = self.shell_draft();
		let now = now_ms();
		let client = self.agent.client.as_ref();
		let terminal = |id: &str| {
			client
				.and_then(|c| c.terminal(id))
				.map(|t| (t.output.to_owned(), t.exit, t.running))
		};
		let version = if self.agent.version.is_empty() {
			self.launch.agent.version.clone().unwrap_or_default()
		} else {
			self.agent.version.clone()
		};
		let cx = Context {
			cwd: &self.launch.cwd,
			now,
			terminal: &terminal,
			name: &self.launch.agent.name,
			version: &version,
			logo: self.screen.logo.as_ref().map(|(_, id)| id.as_str()),
			tip: &self.screen.tip,
			media: ui.tern.caps().has_kind("media"),
			hidden: self.screen.hidden,
		};
		if let Some(walk) = &mut self.screen.walk {
			if walk.draw(ui, &self.transcript, &cx) {
				return;
			}
			self.screen.walk = None;
			ui.focus = None;
		}
		let main = match (child, &mut self.screen.child) {
			(Some(child), Some((_, cache))) => cache.child_nodes(child, &cx),
			_ => self.screen.main.nodes(&self.transcript, &cx),
		};
		let turn = self.prompts.turn.as_ref();
		let since = turn.map(|turn| turn.started).or_else(|| self.shell_since());
		let model = self.active_model().unwrap_or(&self.launch.agent.name);
		let effort = self.active_effort();
		let mode = self.active_mode();
		let stopping = turn.is_some_and(|turn| turn.stopping);
		let blocker = self.requests.blocker();
		let retry = self
			.transcript
			.retrying()
			.filter(|_| !stopping && blocker.is_none());
		let mut wait = None;
		let label = if turn.is_none() && since.is_some() {
			stencil_i18n::tr!("app_render.running_your_command").into_owned()
		} else if stopping {
			stencil_i18n::tr!("app_render.stopping").into_owned()
		} else if let Some((kind, _)) = blocker {
			match kind {
				osc::Kind::Permission => stencil_i18n::tr!("activity.approval"),
				osc::Kind::Question => stencil_i18n::tr!("activity.answer"),
				osc::Kind::Auth => stencil_i18n::tr!("activity.sign_in"),
			}
			.into_owned()
		} else if let Some(retry) = retry {
			view::transcript::retry_label(retry)
		} else if let Some(doing) = Doing::of(&self.transcript) {
			// Only the model label gets a wait time. The turn clock already
			// covers the first wait, before the agent has answered at all.
			if let Doing::Model(asked) = doing
				&& self.transcript.heard()
			{
				wait = Some(stencil_time::elapsed_millis(now, asked));
			}
			doing.label(model)
		} else {
			stencil_i18n::tr!("app_render.working").into_owned()
		};
		let usage = self.transcript.session.usage.as_ref();
		// Whatever is written before a session opens waits in the queue, so the
		// composer takes edits all along: Tern reads and changes the draft of
		// one that does, and must before it is sent.
		let sendable = self.session.id.is_some()
			&& self.agent.client.is_some()
			&& !self.sign_in.signed_out
			&& self.agent.install.is_none();
		let placeholder = if self.overlays.skips() {
			stencil_i18n::tr!("app_render.answer_above_or_skip")
				.into_owned()
				.into()
		} else {
			placeholder(self.transcript.session.title.as_deref(), self.launch.agent.name.as_str())
		};
		let ghost = if modal {
			""
		} else {
			self.draft.completion.ghost(&self.draft.composer)
		};
		let dock = dock::nodes(
			&dock::Dock {
				composer: &self.draft.composer,
				placeholder,
				sendable,
				failure: self.agent.failure.as_deref(),
				busy: since.map(|since| dock::Busy { label: &label, since, wait, retry }),
				queued: &self.prompts.queue,
				steering: self
					.prompts
					.steering
					.as_ref()
					.map(|s| s.prompt.text.as_str()),
				account: self.sign_in.account.as_ref(),
				transcript: &self.transcript,
				limits: self.limits(),
				tray: ui.tern.caps().has_feature("tray"),
				terminal: &terminal,
				child,
				aside: self
					.screen
					.subagents
					.aside
					.as_ref()
					.filter(|(call, _)| child.is_some_and(|child| child.tool.id == *call))
					.map(|(_, draft)| draft),
				reach: self.reach(),
				peek: self.screen.subagents.peek.as_deref(),
				jobs: &self.tray_jobs(&terminal),
				cwd: &self.launch.cwd,
				now,
				model,
				effort,
				mode,
				context: usage
					.filter(|_| !self.transcript.session.outdated)
					.map(|u| (u.used, u.size)),
				cost: self.transcript.session.cost.as_ref(),
				ghost,
				folded: child.is_none() && self.overlays.folded(),
				shell,
				facts: &self.launch.prefs.bar,
				mentions: &self.draft.named.mentions,
				typed: &self.draft.typed,
			},
			self.overlays.dialog(DIALOG_ID),
		);
		let mut layer = self.overlays.nodes();
		if !modal && let Some(node) = self.draft.completion.node(INPUT_ID) {
			layer.push(node);
		}
		// A tray of delegated chats alone has no program tray node.
		let mut dock = tern_sdk::ui::Node::from(dock)
			.prop("tape", true)
			.on_action("fleet.tape", Msg::Dock(dock::Action::Tape));
		let session = |id: &acp::SessionId| format!("{}:{}", self.launch.agent.id, id.0);
		let was: Vec<String> = self.session.was.0.iter().map(session).collect();
		let own = child.is_none() && self.session.opening.is_none();
		let open = self.session.id.as_ref().map(session);
		let standing = serde_json::json!({ "own": own, "was": was, "session": open });
		dock = dock.prop(tern_mentions::STANDING, standing);
		if let Some(snapshot) = &self.agent.quota.snapshot {
			dock = dock.prop(crate::quota::PROP, snapshot);
		}
		let main = self.screen.with_hint(main);
		let view = View::new().main(main).dock(dock).layer(layer);
		if let Err(err) = ui.tern.render(ui.sf, view) {
			tracing::warn!(%err, "rendering the chat failed");
			return;
		}
		// Under a page over the chat, nobody sees what the agent raised.
		if self.screen.git.is_none() && self.screen.walk.is_none() {
			self.overlays.drawn();
		}
		let focus = self
			.overlays
			.focus(INPUT_ID, DIALOG_ID)
			.filter(|id| child.is_none_or(|child| self.reach().reaches(child)) || id != INPUT_ID);
		// The page over the chat has the caret.
		if self.screen.git.is_none() && focus != ui.focus {
			if let Err(err) = ui.tern.focus(ui.sf, focus.as_deref()) {
				tracing::warn!(%err, "moving the caret failed");
			}
			ui.focus = focus;
		}
	}
}
