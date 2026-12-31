//! What the sessions list and the model switcher show besides what the agent
//! lists: the user's marks and names on its sessions, those open in Tern's
//! panes, the models used last (Ctrl+P steps through them) and what is known
//! about the models. What takes the daemon, the disk or the network is read
//! on a thread; [`App::drain_lists`] takes what it found.

use std::sync::Arc;

use flume::{Receiver, TryRecvError};
use stencil_acp::{
	acp,
	catalog::Source,
	ext::AuthKind,
	models::{self, Catalog},
};
use stencil_hash::HashMap;
use stencil_thread::{Builder, Qos};

use super::{App, requests::Pending, session::By};
use crate::{
	config::{choices, select_of, toggles},
	overlay::{self, Feed, ModelChoice},
	overlays::picker::{self, Known, Picker, Removal},
	recents::Recents,
	sessions::marks::{Change, Marks},
};

/// Codex, whose `session/delete` archives.
pub(super) const CODEX: &str = "codex";
/// Vibe's `session/set_title`, from before ACP had it.
const VIBE_SET_TITLE: &str = "_session/set_title";

/// What the lists show besides what the agent lists.
pub(super) struct Lists {
	/// The models used last.
	recents:     Recents,
	/// The user's marks on the agent's sessions.
	marks:       Marks,
	/// The public model directory, empty until read.
	catalog:     Arc<Catalog>,
	/// The directory being read; `None` before the first look at the models.
	reading:     Option<Receiver<Catalog>>,
	/// The sessions open in Tern's panes, being asked for.
	open:        Option<Receiver<HashMap<String, bool>>>,
	/// Errors opening Git or a configuration file in the chat's window.
	open_errors: (flume::Sender<String>, Receiver<String>),
}

impl Lists {
	/// The lists of `agent`, whose state is kept under `state_dir`.
	pub(super) fn new(state_dir: &std::path::Path, agent: &str) -> Self {
		Self {
			recents:     Recents::open(state_dir, agent),
			marks:       Marks::new(state_dir, agent),
			catalog:     Arc::default(),
			reading:     None,
			open:        None,
			open_errors: flume::unbounded(),
		}
	}
}

/// Whether `agent`'s account pays by the token, so that the providers' list
/// prices say what a model costs: an API key at Claude Code or Codex, and
/// `OpenCode`, which bills through the user's own providers. A subscription's
/// use isn't priced, a gateway may charge anything, and Vibe, Copilot and
/// Antigravity run on plans.
pub(super) fn billed(agent: &str, account: Option<AuthKind>) -> bool {
	match agent {
		"claude" | CODEX => account == Some(AuthKind::ApiKey),
		"opencode" => true,
		_ => false,
	}
}

impl App {
	/// What is known about the agent's models now.
	fn known_models(&self) -> Known {
		let agent = &self.launch.agent;
		Known {
			agent:   agent.id.clone(),
			catalog: self.lists.catalog.clone(),
			billed:  billed(&agent.id, self.sign_in.account.as_ref().map(|account| account.kind)),
		}
	}

	/// The model switcher over the `category: model` option's values, else
	/// the legacy `models` state's, its slider over the thought level's.
	pub(super) fn open_model(&mut self) {
		let config = &self.transcript.session.config;
		let effort = select_of(config, &acp::SessionConfigOptionCategory::ThoughtLevel)
			.map(|(option, _)| option);
		let picker = match select_of(config, &acp::SessionConfigOptionCategory::Model) {
			Some((option, _)) => match self.session.legacy.as_ref().filter(|_| self.agy()) {
				Some(legacy) => Picker::antigravity_models(option, effort, legacy),
				None => Picker::models(option, effort),
			},
			None => self
				.session
				.legacy
				.as_ref()
				.map(|models| Picker::legacy_models(models, effort)),
		};
		let Some(picker) = picker else {
			self.hint(stencil_i18n::tr!("app_commands.offers_no_model_choice", agent = self.name()));
			return;
		};
		let picker = picker
			.toggled(toggles(config))
			.recent(self.lists.recents.ids())
			.informed(&self.known_models());
		self.overlays.open(picker);
		self.read_catalog();
	}

	/// Reads the model directory, once per chat.
	fn read_catalog(&mut self) {
		if self.lists.reading.is_some() {
			return;
		}
		let (tx, rx) = flume::unbounded();
		let wake = self.wake();
		let dirs = self.launch.dirs.clone();
		let user_agent = format!("Tern/{}", self.launch.tern_version);
		let spawned = Builder::new("acp-models", Qos::Utility).spawn(move || {
			models::read(&dirs, &user_agent, |catalog| {
				let _ = tx.send(catalog);
				wake.wake();
			});
		});
		match spawned {
			Ok(_) => self.lists.reading = Some(rx),
			Err(error) => tracing::warn!(%error, "cannot read the model directory"),
		}
	}

	/// The sessions picker, listing the chat's folder first.
	pub(super) fn open_sessions(&mut self, picker: Picker) {
		let picker = picker
			.scoped(overlay::Scope::Here, &self.launch.cwd)
			.marked(self.lists.marks.read());
		let picker = self.removable(picker);
		self.overlays.open(picker);
		self.session.scope = overlay::Scope::Here;
		self.fetch_sessions(None);
		self.find_open_sessions();
	}

	/// `picker` with what the agent's delete does, when it has one.
	fn removable(&self, picker: Picker) -> Picker {
		if !self.agent.can_delete() {
			return picker;
		}
		let agent = &self.launch.agent;
		if agent.id == CODEX && agent.source == Source::BuiltIn {
			let note = stencil_i18n::tr!("app_session.codex_unarchive_brings_it_back");
			return picker.removable(Removal::Archive, note);
		}
		let note = if agent.id == super::CLAUDE {
			stencil_i18n::tr!("app_session.this_deletes_its_transcript")
		} else {
			std::borrow::Cow::Borrowed("")
		};
		picker.removable(Removal::Delete, note)
	}

	/// Asks which of the agent's sessions are open in Tern's panes.
	fn find_open_sessions(&mut self) {
		let Some(find) = self.launch.open_sessions.clone() else {
			return;
		};
		let (tx, rx) = flume::bounded(1);
		let (wake, agent) = (self.wake(), self.launch.agent.id.clone());
		let spawned = Builder::new("acp-open", Qos::User).spawn(move || {
			let mut open = HashMap::default();
			for session in find().unwrap_or_default() {
				if session.agent == agent {
					*open.entry(session.session).or_default() |= session.working;
				}
			}
			let _ = tx.send(open);
			wake.wake();
		});
		match spawned {
			Ok(_) => self.lists.open = Some(rx),
			Err(error) => tracing::warn!(%error, "cannot ask for the open sessions"),
		}
	}

	/// Ask the window to open a path without blocking the chat on its answer.
	pub(super) fn open_path(
		&mut self,
		open: crate::PathHook,
		path: std::path::PathBuf,
		error_key: &'static str,
	) {
		let tx = self.lists.open_errors.0.clone();
		let wake = self.wake();
		let spawned = Builder::new("acp-open", Qos::User).spawn(move || {
			if let Err(why) = open(&path) {
				let _ = tx.send(stencil_i18n::tr!(error_key, error = why));
				wake.wake();
			}
		});
		if let Err(error) = spawned {
			self.hint(stencil_i18n::tr!(error_key, error = error.to_string()));
		}
	}

	/// Takes what the threads read, for the list that shows it.
	pub(super) fn drain_lists(&mut self) {
		let newest = |rx: &Receiver<Catalog>| rx.try_iter().last();
		if let Some(catalog) = self.lists.reading.as_ref().and_then(newest) {
			self.lists.catalog = Arc::new(catalog);
			let known = self.known_models();
			self.overlays.feed(picker::MODELS, Feed::Models(known));
			self.screen.dirty = true;
		}
		match self.lists.open.as_ref().map(Receiver::try_recv) {
			Some(Ok(open)) => {
				self.lists.open = None;
				self.overlays.feed(picker::SESSIONS, Feed::Open(open));
				self.screen.dirty = true;
			},
			Some(Err(TryRecvError::Disconnected)) => self.lists.open = None,
			Some(Err(TryRecvError::Empty)) | None => {},
		}
		while let Ok(error) = self.lists.open_errors.1.try_recv() {
			self.hint(error);
		}
	}

	/// Changes the user's mark on session `id` and shows it.
	pub(super) fn mark_session(&mut self, id: &acp::SessionId, change: Change) {
		let feed = match self.lists.marks.change(&id.0, change) {
			Ok(marks) => Feed::Marks(marks),
			Err(err) => Feed::Refused(err.to_string()),
		};
		self.overlays.feed(picker::SESSIONS, feed);
	}

	/// The method that names a session at the agent: the standard one, or
	/// Vibe's from before ACP had it; `None` when the agent keeps no names.
	pub(super) fn title_method(&self) -> Option<&'static str> {
		let standard = self
			.agent
			.caps()
			.is_some_and(|caps| caps.session_capabilities.title.is_some());
		let agent = &self.launch.agent;
		let vibe = agent.id == "vibe" && agent.source == Source::BuiltIn;
		if standard {
			Some(acp::AGENT_METHOD_NAMES.session_set_title)
		} else {
			vibe.then_some(VIBE_SET_TITLE)
		}
	}

	/// The user names session `id` `title`: at the agent when it can, else
	/// in Tern's list, where an empty name gives the agent's own back. Tern
	/// gives a session so named no other name.
	pub(super) fn rename_session(&mut self, id: acp::SessionId, title: String) {
		let open = self.session.id.as_ref() == Some(&id);
		if open && !title.is_empty() {
			self.transcript.session.title = Some(title.clone());
			self.index_session(Some(&title));
		}
		let Some(method) = self.title_method() else {
			let name = (!title.is_empty()).then_some(title);
			return self.mark_session(&id, Change::Name(name));
		};
		if title.is_empty() {
			return;
		}
		self.mark_session(&id, Change::Chosen(true));
		let request = acp::SetSessionTitleRequest::new(id.clone(), title.clone());
		self.request(method, &request, Pending::Rename { id, title });
	}

	/// Whether the user named session `id` themselves.
	pub(super) fn named_by_user(&self, id: &acp::SessionId) -> bool {
		let marks = self.lists.marks.read();
		marks.get(&*id.0).is_some_and(|mark| mark.chosen)
	}

	/// The name session `id` got in Tern, where the agent keeps none.
	pub(super) fn name_here(&self, id: &acp::SessionId) -> Option<String> {
		let mut marks = self.lists.marks.read();
		marks.remove(&*id.0).and_then(|mark| mark.name)
	}

	/// Changes session `id`'s mark where no list shows it.
	pub(super) fn mark_quietly(&self, id: &acp::SessionId, change: Change) {
		if let Err(err) = self.lists.marks.change(&id.0, change) {
			tracing::warn!(%err, "saving a session's mark failed");
		}
	}

	/// The model directory as far as it is read, read from here on when
	/// nothing asked for it before.
	pub(super) fn catalog(&mut self) -> Arc<Catalog> {
		self.read_catalog();
		self.drain_lists();
		self.lists.catalog.clone()
	}

	/// The active model's id and whether the agent offers `id`.
	pub(super) fn models(&self) -> Option<(&str, Vec<&str>)> {
		let config = &self.transcript.session.config;
		if let Some((_, select)) = select_of(config, &acp::SessionConfigOptionCategory::Model) {
			let offered = choices(select).into_iter().map(|o| &*o.value.0).collect();
			return Some((&*select.current_value.0, offered));
		}
		let legacy = self.session.legacy.as_ref()?;
		let offered = legacy.available.iter().map(|m| m.id.as_str()).collect();
		Some((&legacy.current, offered))
	}

	/// A prompt goes to the agent: its model is the one used last.
	pub(super) fn model_used(&mut self) {
		if let Some((current, _)) = self.models() {
			let current = current.to_owned();
			self.lists.recents.used(&current);
		}
	}

	/// Ctrl+P: the next of the models used last.
	pub(super) fn next_model(&mut self) {
		let next = self.models().and_then(|(current, offered)| {
			let next = self
				.lists
				.recents
				.next(current, |id| offered.contains(&id))?;
			Some(next.to_owned())
		});
		let Some(next) = next else {
			self.hint(stencil_i18n::tr!("app_input.no_other_recent_model"));
			return;
		};
		let option =
			select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Model)
				.map(|(option, _)| option.id.clone());
		let model = match option {
			Some(option) => ModelChoice::Config(option, acp::SessionConfigValueId::new(next.as_str())),
			None => ModelChoice::Legacy(next),
		};
		self.switch_model(model, None, By::User);
	}
}
