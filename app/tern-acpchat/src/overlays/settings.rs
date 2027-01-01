//! `/settings`: the open session's options, the agent's own configuration as
//! pages of controls, its version, and the files behind them, on the same
//! prefs page as omp uses.
//!
//! What is on the pages is the agent's: each has a table of its own
//! ([`schema`]), and the pages the others have too, its MCP servers
//! ([`servers`]), its version and its files, follow. The controls write the
//! agent's files ([`stencil_acp::config`]), one setting at a time, in the scope
//! the user picked ([`rows`]); an agent reads them as it starts, so a change
//! waits for the next chat or a restart, which the page offers.

use std::path::{Path, PathBuf};

use serde_json::Value;
use stencil_acp::{
	acp,
	catalog::Source,
	config::{self, File, Scope},
	ext::legacy,
	mcp, update,
};
use stencil_i18n::tr;
use stencil_os::user::Env;
use tern_sdk::{
	Key, Node,
	ui::{self, Control, Editing, PrefsPage, PrefsRow, PrefsSection},
};

pub use self::overview::Snapshot;
use self::{
	rows::{Group, REMOVE, SET},
	schema::{Page, Table, Words},
	servers::{ADD, BROKEN, SERVER, SERVERS},
};
use super::panel::short;
use crate::{
	Launch,
	composer::Composer,
	config::{choices, current_name, select_of},
	history::History,
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step, msg},
	search,
};

mod agy;
mod claude;
mod codex;
mod copilot;
mod opencode;
mod overview;
mod pi;
mod rows;
mod schema;
mod servers;
mod vibe;

pub const KEY: &str = "settings";
/// The row that picks the file the controls write.
const SCOPE: &str = "scope";
/// The row that updates the agent.
const UPDATE: &str = "update";
/// The row that restarts the agent for what was changed.
const RESTART: &str = "restart";
/// What the row of an instructions file is called before its scope.
const INSTRUCTIONS: &str = "instructions:";

/// A page of the navigation.
#[derive(Clone, Copy, Debug)]
enum Tab {
	/// Agent Overview dashboard (live account/quota, session options, jump
	/// tiles).
	Overview,
	/// The open session's options alone (for custom agents without files).
	Session,
	/// One of the agent's own.
	Own(&'static Page),
	/// Its MCP servers.
	Mcp,
	/// Its version, and how it updates.
	Updates,
	/// The files behind the pages.
	Files,
}

impl Tab {
	/// Its id.
	const fn id(self) -> &'static str {
		match self {
			Self::Overview => "overview",
			Self::Session => "session",
			Self::Own(page) => page.id,
			Self::Mcp => "mcp",
			Self::Updates => "updates",
			Self::Files => "files",
		}
	}

	/// Its name, in `words`.
	fn label(self, words: Words) -> String {
		words.name("page", self.id())
	}

	/// Its navigation group key, if any.
	fn group(self, table: Option<&Table>) -> Option<&'static str> {
		match self {
			Self::Overview | Self::Session => None,
			Self::Own(page) => (!page.group.is_empty()).then_some(page.group),
			Self::Mcp => table.map(|t| t.mcp_group).filter(|g| !g.is_empty()),
			Self::Updates | Self::Files => Some("system"),
		}
	}

	/// Its icon in the navigation.
	const fn icon(self) -> &'static str {
		match self {
			Self::Overview => "home",
			Self::Session => "message",
			Self::Own(page) => page.icon,
			Self::Mcp => "plug",
			Self::Updates => "download",
			Self::Files => "file",
		}
	}
}

/// Whether the agent's files are known. A custom command can reuse a
/// built-in id without sharing its files.
pub fn configures(launch: &Launch) -> bool {
	launch.agent.source == Source::BuiltIn
}

/// What is known of the agent's own version, and of an update.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Update {
	/// The version installed.
	pub version: Option<String>,
	/// Who can update it; `None` when nobody can.
	pub by:      Option<Updater>,
	/// It is being updated.
	pub running: bool,
	/// How the last update the user asked for went: the new version, if there
	/// was one, or what failed.
	pub ended:   Option<Result<Option<String>, String>>,
}

/// Who updates an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Updater {
	/// Its own updater.
	Own,
	/// The package manager of this name.
	Packages(&'static str),
}

/// Let prefs draw short lists as segments. The menu button for longer
/// lists opens the existing picker, including groups and the model slider.
fn choice(value: &str, options: Vec<ui::ChoiceOption>) -> Control {
	Control::Choice { value: value.to_owned(), options, style: None, mono: None }
}

fn option(value: &str, label: impl Into<String>) -> ui::ChoiceOption {
	ui::ChoiceOption {
		value:  value.to_owned(),
		label:  Some(label.into()),
		detail: None,
		meta:   None,
		tone:   None,
	}
}

fn scope_name(scope: Scope) -> String {
	tr!(match scope {
		Scope::User => "settings.user",
		Scope::Local => "settings.local",
		Scope::Custom => "settings.custom",
		Scope::Project => "settings.project",
	})
	.into_owned()
}

/// The order an agent lays its files on each other in, the last on top.
const fn rank(scope: Scope) -> u8 {
	match scope {
		Scope::User => 0,
		Scope::Custom => 1,
		Scope::Project => 2,
		Scope::Local => 3,
	}
}

/// A session can report its model and mode outside `configOptions`.
pub fn session_rows(
	config: &[acp::SessionConfigOption],
	model: Option<&str>,
	mode: Option<&str>,
	synthetic_mode: bool,
) -> Vec<PrefsRow> {
	use acp::SessionConfigOptionCategory::{Mode, Model};
	let mut rows = Vec::new();
	for (category, id, label, current) in [
		(Model, "model", "overlays_info.model", model),
		(Mode, "mode", "overlays_picker.title_modes", mode),
	] {
		if let Some(value) = current
			&& select_of(config, &category).is_none()
		{
			rows.push(PrefsRow {
				id: id.to_owned(),
				label: Some(tr!(label).into_owned()),
				control: Some(choice(value, Vec::new())),
				..PrefsRow::default()
			});
		}
	}
	let primary_model = select_of(config, &Model).map(|(option, _)| &option.id);
	// A synthetic mode needs the same picker as the composer. The agent's
	// own values alone would present Bypass as Auto.
	let primary_mode = select_of(config, &Mode).map(|(option, _)| &option.id);
	for option in config {
		if synthetic_mode
			&& primary_mode == Some(&option.id)
			&& let Some(value) = mode
		{
			rows.push(PrefsRow {
				id: "mode".to_owned(),
				label: Some(option.name.clone()),
				hint: option.description.clone(),
				control: Some(choice(value, Vec::new())),
				..PrefsRow::default()
			});
			continue;
		}
		let is_model = primary_model == Some(&option.id);
		let control = match &option.kind {
			acp::SessionConfigKind::Boolean(b) => Control::Switch { on: b.current_value },
			acp::SessionConfigKind::Select(s) => match &s.options {
				acp::SessionConfigSelectOptions::Ungrouped(options)
					if !is_model && options.len() <= 4 =>
				{
					let labels = options
						.iter()
						.map(|o| self::option(&o.value.0, o.name.clone()))
						.collect();
					choice(&s.current_value.0, labels)
				},
				_ => choice(current_name(s).unwrap_or(&s.current_value.0), Vec::new()),
			},
			_ => continue,
		};
		rows.push(PrefsRow {
			id: if is_model {
				"model".to_owned()
			} else {
				format!("option:{}", option.id.0)
			},
			label: Some(option.name.clone()),
			hint: option.description.clone(),
			control: Some(control),
			..PrefsRow::default()
		});
	}
	rows
}

/// One of the agent's files and what it held when last read.
struct Held {
	file:   File,
	values: Value,
	/// Why it couldn't be read.
	error:  Option<String>,
}

/// A file of MCP servers and those in it when last read.
struct Listed {
	source: mcp::Source,
	found:  Vec<mcp::Server>,
	/// Why they couldn't be read.
	error:  Option<String>,
	/// The file to blame for it.
	broken: PathBuf,
}

/// Where an agent's settings are.
#[derive(Default)]
pub struct Places {
	/// Its files.
	pub files:        Vec<File>,
	/// The files of its instructions.
	pub instructions: Vec<File>,
	/// Where its MCP servers are listed.
	pub servers:      Vec<mcp::Source>,
}

impl Places {
	/// Those of `launch`'s agent, for this user; none of one whose files
	/// aren't known.
	pub fn of(launch: &Launch) -> Self {
		if !configures(launch) {
			return Self::default();
		}
		let (id, cwd, env) = (&launch.agent.id, &launch.cwd, Env::current());
		Self {
			files:        config::files(id, cwd, env),
			instructions: config::instructions(id, cwd, env),
			servers:      mcp::sources(id, cwd, env),
		}
	}
}

/// The models `config` (or `legacy` for agents like Antigravity) offers a
/// session, by the id or name a file stores them with.
pub fn models(
	agent: &str,
	config: &[acp::SessionConfigOption],
	legacy: Option<&legacy::Models>,
) -> Vec<(String, String)> {
	if let Some((_, select)) = select_of(config, &acp::SessionConfigOptionCategory::Model) {
		return choices(select)
			.into_iter()
			.map(|model| (model.value.to_string(), model.name.clone()))
			.collect();
	}
	let Some(legacy) = legacy else {
		return Vec::new();
	};
	legacy
		.available
		.iter()
		.map(|model| {
			let key = if agent == "agy" {
				model.name.clone()
			} else {
				model.id.clone()
			};
			(key, model.name.clone())
		})
		.collect()
}

/// A row the user edits: the option its open menu is on, or its text.
enum Draft {
	Option(String),
	Text(Box<Composer>),
}

pub struct Settings {
	id:           String,
	agent:        String,
	/// Whether files open in Tern's editor.
	opens:        bool,
	/// Whether chats look for the agent's updates unasked.
	updates:      bool,
	files:        Vec<Held>,
	instructions: Vec<File>,
	servers:      Vec<Listed>,
	/// The agent's own pages and its words, when its files are known.
	table:        Option<(&'static Table, Words)>,
	/// The row of a server or an entry that asks whether to remove it.
	removing:     Option<String>,
	session:      Vec<PrefsRow>,
	/// The models the session offers, by id and name.
	models:       Vec<(String, String)>,
	update:       Update,
	snapshot:     Snapshot,
	page:         Tab,
	/// A file was changed since the agent started.
	written:      bool,
	/// The file the controls write.
	scope:        Scope,
	/// The setting that couldn't be written, and why.
	failed:       Option<(String, String)>,
	editing:      Option<(String, Draft)>,
	query:        Composer,
	selected:     Option<String>,
}

impl Settings {
	pub fn new(
		launch: &Launch,
		places: Places,
		session: Vec<PrefsRow>,
		models: Vec<(String, String)>,
		update: Update,
	) -> Option<Self> {
		let agent = &launch.agent;
		let Places { files, instructions, servers } = places;
		if files.is_empty() && session.is_empty() {
			return None;
		}
		let table = schema::table(&agent.id).filter(|_| !files.is_empty());
		let initial = if table.is_some() {
			Tab::Overview
		} else {
			Tab::Session
		};
		let mut settings = Self {
			id: agent.id.clone(),
			agent: agent.name.clone(),
			opens: launch.open_file.is_some(),
			updates: launch.auto_update,
			files: files
				.into_iter()
				.map(|file| Held { file, values: Value::Null, error: None })
				.collect(),
			instructions,
			servers: servers
				.into_iter()
				.map(|source| Listed {
					broken: source.path.clone(),
					source,
					found: Vec::new(),
					error: None,
				})
				.collect(),
			table,
			removing: None,
			page: initial,
			session,
			models,
			update,
			snapshot: Snapshot::default(),
			written: false,
			scope: Scope::User,
			failed: None,
			editing: None,
			query: Composer::new(History::default()),
			selected: None,
		};
		settings.reload();
		Some(settings)
	}

	/// Sets the live account, plan, quota and version snapshot.
	pub fn set_snapshot(&mut self, snapshot: Snapshot) {
		self.snapshot = snapshot;
	}

	pub(super) const fn has_overview(&self) -> bool {
		!self.files.is_empty() && self.table.is_some()
	}

	/// Opens on what `/settings` was asked for: a page by its id, alias or
	/// name, else what these words find.
	pub fn show(&mut self, what: &str) {
		let words = self.words();
		let named = self.pages().into_iter().find(|page| {
			page.id().eq_ignore_ascii_case(what)
				|| page.label(words).to_lowercase() == what.to_lowercase()
				|| match page {
					Tab::Overview => what.eq_ignore_ascii_case("session"),
					Tab::Own(own) => own.aliases.iter().any(|a| a.eq_ignore_ascii_case(what)),
					_ => false,
				}
		});
		match named {
			Some(page) => self.open_page(page),
			None => self.query.set(what, None),
		}
	}

	/// Reads the files again: the agent and the user write them too.
	fn reload(&mut self) {
		for held in &mut self.files {
			let (values, error) = held.file.read();
			held.values = values;
			held.error = error.map(|error| error.to_string());
		}
		for listed in &mut self.servers {
			match listed.source.servers() {
				Ok(found) => (listed.found, listed.error) = (found, None),
				Err(error) => {
					let path = error.path().unwrap_or(&listed.source.path);
					listed.broken = path.to_owned();
					(listed.found, listed.error) = (Vec::new(), Some(error.to_string()));
				},
			}
		}
	}

	fn words(&self) -> Words {
		self.table.map_or(Words("settings"), |(_, words)| words)
	}

	fn held(&self, scope: Scope) -> Option<&Held> {
		self.files.iter().find(|held| held.file.scope == scope)
	}

	/// The pages there is something on, ordered by their navigation groups.
	fn pages(&self) -> Vec<Tab> {
		let mut pages = Vec::new();
		if self.has_overview() {
			pages.push(Tab::Overview);
		} else if !self.session.is_empty() {
			pages.push(Tab::Session);
		}
		let own = self.table.map_or(&[][..], |(table, _)| table.pages);
		let mcp_group = self.table.map_or("", |(table, _)| table.mcp_group);
		let has_mcp = !self.servers.is_empty()
			|| self
				.table
				.is_some_and(|(table, _)| !table.mcp_settings.is_empty());
		let mut placed_mcp = !has_mcp;
		for page in own {
			if !placed_mcp && !mcp_group.is_empty() && page.group == mcp_group {
				pages.push(Tab::Mcp);
				placed_mcp = true;
			}
			pages.push(Tab::Own(page));
		}
		if !placed_mcp {
			pages.push(Tab::Mcp);
		}
		if !self.files.is_empty() {
			pages.extend([Tab::Updates, Tab::Files]);
		}
		pages
	}

	/// Opens a field in row `row` holding `text`.
	fn type_in(&mut self, row: &str, text: &str) {
		let mut draft = Composer::new(History::default());
		draft.set(text, None);
		self.editing = Some((row.to_owned(), Draft::Text(Box::new(draft))));
	}

	fn edit_file(&self) -> Option<Control> {
		self.opens.then(|| Control::Action {
			act:   None,
			label: Some(tr!("overlays_picker.verb_edit").into_owned()),
		})
	}

	fn file_row(&self, id: String, label: String, path: &Path, error: Option<&str>) -> PrefsRow {
		PrefsRow {
			id,
			label: Some(label),
			hint: Some(short(path)),
			warning: error.map(str::to_owned),
			control: self.edit_file(),
			..PrefsRow::default()
		}
	}

	/// The files the agent goes by some setting of `page` in.
	fn scopes(&self, page: &Page) -> Vec<Scope> {
		let settings = || page.sections.iter().flat_map(|section| section.settings);
		self
			.files
			.iter()
			.map(|held| held.file.scope)
			.filter(|scope| settings().any(|setting| setting.applies(*scope)))
			.collect()
	}

	/// Restarting the agent, once one of its files was changed.
	fn restart_group(&self) -> Option<Group> {
		self.written.then(|| Group {
			id: RESTART.to_owned(),
			rows: vec![PrefsRow {
				id: RESTART.to_owned(),
				label: Some(tr!("settings.changed").into_owned()),
				hint: Some(tr!("settings.changed_about", agent = self.agent.as_str())),
				control: Some(Control::Action {
					act:   None,
					label: Some(tr!("settings.restart_now", agent = self.agent.as_str())),
				}),
				..PrefsRow::default()
			}],
			..Group::default()
		})
	}

	/// The agent's version and the button that updates it.
	fn update_row(&self) -> PrefsRow {
		let update = &self.update;
		let values: Vec<_> = self.files.iter().map(|held| held.values.clone()).collect();
		let (mut hint, mut warning) = (None, None);
		if update.running {
			hint = Some(tr!("settings.updating").into_owned());
		} else {
			match &update.ended {
				Some(Ok(Some(version))) => {
					hint = Some(tr!("settings.updated", version = version.as_str()));
				},
				Some(Ok(None)) => hint = Some(tr!("settings.no_update").into_owned()),
				Some(Err(error)) => warning = Some(error.clone()),
				None => {
					hint = update.by.map(|by| match by {
						Updater::Packages(name) => tr!("settings.packages", name = name),
						Updater::Own => match update::opted_out(&self.id, &values, Env::current()) {
							Some(switch) => tr!("settings.opted_out", switch = switch),
							None if self.updates => tr!("settings.daily").into_owned(),
							None => tr!("settings.by_hand").into_owned(),
						},
					});
				},
			}
		}
		PrefsRow {
			id: UPDATE.to_owned(),
			label: Some(match &update.version {
				Some(version) => tr!("settings.version", version = version.as_str()),
				None => self.agent.clone(),
			}),
			hint,
			warning,
			control: (update.by.is_some() && !update.running).then(|| Control::Action {
				act:   None,
				label: Some(tr!("settings.check").into_owned()),
			}),
			..PrefsRow::default()
		}
	}

	/// Quick-open rows for the agent's instructions files (`CLAUDE.md`,
	/// `AGENTS.md`).
	fn instructions_rows(&self) -> Vec<PrefsRow> {
		self
			.instructions
			.iter()
			.map(|file| {
				let id = format!("{INSTRUCTIONS}{}", file.scope.id());
				let name = Words("settings").name("i", file.scope.id());
				self.file_row(id, name, &file.path, None)
			})
			.collect()
	}

	/// The groups of `page`, titled where the page's own heading doesn't say it
	/// already.
	fn groups(&self, page: Tab) -> Vec<Group> {
		let group = |id: &str, title: Option<String>, rows: Vec<PrefsRow>| Group {
			id: id.to_owned(),
			title,
			hint: None,
			rows,
		};
		match page {
			Tab::Overview => vec![
				group("hero", None, Vec::new()),
				group("session", Some(tr!("settings.this_chat").into_owned()), self.session.clone()),
				group("summary", Some(tr!("settings.quick_overview").into_owned()), Vec::new()),
			],
			Tab::Session => vec![group("session", None, self.session.clone())],
			Tab::Mcp => {
				let mut groups = Vec::new();
				if let Some((table, _)) = self.table
					&& !table.mcp_settings.is_empty()
				{
					let rows = self.plain_rows(table.mcp_settings);
					if !rows.is_empty() {
						groups.push(group("mcp-config", None, rows));
					}
				}
				groups.extend(self.server_groups());
				groups
			},
			Tab::Files => {
				let files = self.files.iter().map(|held| {
					let scope = held.file.scope;
					let error = held.error.as_deref();
					self.file_row(scope.id().to_owned(), scope_name(scope), &held.file.path, error)
				});
				// Those in the files above, and in the agent's state, aren't said
				// twice.
				let servers = self
					.servers
					.iter()
					.enumerate()
					.filter_map(|(place, listed)| {
						let path = &listed.source.path;
						let known = self
							.files
							.iter()
							.any(|held| held.file.path == *path || held.file.under.contains(path));
						let error = listed.error.as_deref().filter(|_| listed.broken == *path);
						let id = format!("{SERVERS}{place}");
						(listed.source.plain && !known)
							.then(|| self.file_row(id, scope_name(listed.source.scope), path, error))
					});
				vec![
					group("files", None, files.collect()),
					group(
						"instructions",
						Some(tr!("settings.instructions").into_owned()),
						self.instructions_rows(),
					),
					group("mcp", Some(Tab::Mcp.label(self.words())), servers.collect()),
				]
			},
			Tab::Updates => {
				let mut rows = vec![self.update_row()];
				rows.extend(
					self
						.table
						.map_or_default(|(table, _)| self.plain_rows(table.updates)),
				);
				vec![group("updates", None, rows)]
			},
			Tab::Own(page) => {
				let mut groups = Vec::new();
				if let Some(held) = self.held(self.scope).filter(|held| held.error.is_some()) {
					// Nothing is written over a file that can't be read.
					let scope = held.file.scope;
					let error = held.error.as_deref();
					let id = scope.id().to_owned();
					let row = self.file_row(id, scope_name(scope), &held.file.path, error);
					groups.push(group(page.id, None, vec![row]));
				} else {
					groups.extend(self.own_groups(page));
					if self
						.table
						.is_some_and(|(table, _)| table.instructions_on == page.id)
					{
						let docs = self.instructions_rows();
						if !docs.is_empty() {
							groups.push(group(
								"instructions",
								Some(tr!("settings.instructions").into_owned()),
								docs,
							));
						}
					}
				}
				groups
			},
		}
	}

	fn sections(&self) -> Vec<PrefsSection> {
		let query = self.query.text.to_lowercase();
		let searching = !query.trim().is_empty();
		let pages = if searching {
			self.pages()
		} else {
			vec![self.page]
		};
		// Last, and kept in sight: a row above the others would push the one
		// just pressed from under the pointer.
		let restart = self
			.restart_group()
			.filter(|_| !searching)
			.map(|group| (self.page, group));
		let groups = pages.into_iter().flat_map(|page| {
			self
				.groups(page)
				.into_iter()
				.map(move |group| (page, group))
		});
		let mut sections = Vec::new();
		for (page, Group { id, title, hint, mut rows }) in groups.chain(restart) {
			if searching {
				let page = page.label(self.words());
				let section = title.as_deref().unwrap_or_default();
				rows.retain(|row| row.id != SCOPE && matches(&query, &page, section, row));
			}
			let slotted_overview = !searching
				&& matches!(page, Tab::Overview)
				&& matches!(id.as_str(), "hero" | "summary");
			if !rows.is_empty() || slotted_overview {
				sections.push(PrefsSection {
					pin: (id == RESTART).then_some(true),
					id: Some(id),
					title,
					hint,
					page: Some(page.id().to_owned()),
					rows,
				});
			}
		}
		sections
	}

	fn open_page(&mut self, page: Tab) {
		self.page = page;
		// Back to the user's file on a page with nothing for the one picked.
		if let Tab::Own(own) = page
			&& let scopes = self.scopes(own)
			&& !scopes.contains(&self.scope)
		{
			self.scope = scopes.first().copied().unwrap_or(Scope::User);
		}
		self.query.set("", None);
		self.selected = None;
		self.editing = None;
		self.failed = None;
		self.removing = None;
		self.reload();
	}

	fn change(&mut self, row: &str, change: &Value) -> Step {
		self.editing = None;
		if self.removing.take().as_deref() == Some(row) {
			if change == REMOVE {
				self.remove(row);
			}
			return Step::Stay;
		}
		if row == ADD {
			self.add_server(change.as_str().unwrap_or_default());
			return Step::Stay;
		}
		if row.starts_with(SERVER) {
			match change {
				Value::Bool(on) => {
					self.change_server(row, |source, server| source.turn(server, *on));
				},
				Value::String(state) if state == REMOVE => self.removing = Some(row.to_owned()),
				Value::String(state) => {
					self.change_server(row, |source, server| source.turn(server, state == "on"));
				},
				_ => {},
			}
			return Step::Stay;
		}
		if row == SCOPE {
			let picked = self
				.files
				.iter()
				.map(|held| held.file.scope)
				.chain(self.servers.iter().map(|listed| listed.source.scope))
				.find(|scope| change == scope.id());
			if let Some(scope) = picked {
				self.scope = scope;
				self.failed = None;
				self.reload();
			}
			return Step::Stay;
		}
		if let Some((setting, entry)) = self.setting(row) {
			self.change_setting(row, setting, entry, change);
			return Step::Stay;
		}
		let control = self.session.iter().find(|r| r.id == row);
		let value = match (control.and_then(|row| row.control.as_ref()), change) {
			(Some(Control::Switch { .. }), Value::Bool(on)) => {
				acp::SessionConfigOptionValue::boolean(*on)
			},
			(Some(Control::Choice { options, .. }), Value::String(value))
				if options.iter().any(|option| option.value == *value) =>
			{
				acp::SessionConfigOptionValue::value_id(acp::SessionConfigValueId::new(value.as_str()))
			},
			_ => return Step::Stay,
		};
		let Some(option) = row.strip_prefix("option:") else {
			return Step::Stay;
		};
		Step::Run(Effect::SetConfig { id: acp::SessionConfigId::new(option), value })
	}

	/// Takes the server or the entry of `row` out, which the user confirmed.
	fn remove(&mut self, row: &str) {
		if row.starts_with(SERVER) {
			self.change_server(row, mcp::Source::remove);
		} else {
			self.remove_entry(row);
		}
		// The next entry has its place now: holding Enter is to take out one.
		self.selected = None;
	}

	/// Enter on row `id`, or a press on what opens its editor.
	fn activate(&mut self, id: &str) -> Step {
		self.selected = Some(id.to_owned());
		if self.removing.take().as_deref() == Some(id) {
			self.remove(id);
			return Step::Stay;
		}
		if self.is_entry(id) {
			self.removing = Some(id.to_owned());
			return Step::Stay;
		}
		if id == RESTART {
			return Step::Finish(Effect::Restart);
		}
		let servers = [SERVERS, BROKEN].iter().find_map(|kind| {
			let place = id.strip_prefix(kind)?.parse::<usize>().ok()?;
			let listed = self.servers.get(place)?;
			Some((
				listed,
				if *kind == BROKEN {
					&listed.broken
				} else {
					&listed.source.path
				},
			))
		});
		if let Some((listed, path)) = servers {
			return if self.opens && listed.opens(path) {
				Step::Finish(Effect::EditSettings(path.clone()))
			} else {
				Step::Stay
			};
		}
		if id == UPDATE {
			return if self.update.by.is_some() && !self.update.running {
				Step::Run(Effect::UpdateAgent)
			} else {
				Step::Stay
			};
		}
		let file = match id.strip_prefix(INSTRUCTIONS) {
			Some(scope) => self
				.instructions
				.iter()
				.find(|file| file.scope.id() == scope),
			None => self
				.files
				.iter()
				.map(|held| &held.file)
				.find(|file| file.scope.id() == id),
		};
		if let Some(file) = file.filter(|_| self.opens) {
			return Step::Finish(Effect::EditSettings(file.path.clone()));
		}
		let row = self
			.sections()
			.into_iter()
			.flat_map(|section| section.rows)
			.find(|row| row.id == id);
		match row.and_then(|row| row.control) {
			Some(Control::Switch { on }) => self.change(id, &Value::Bool(!on)),
			Some(Control::Choice { .. }) if self.session.iter().any(|row| row.id == id) => {
				Step::Run(Effect::PickSetting(id.to_owned()))
			},
			Some(Control::Choice { value, .. }) => {
				self.editing = Some((id.to_owned(), Draft::Option(value)));
				Step::Stay
			},
			Some(Control::Text { value, .. }) => {
				self.type_in(id, &value);
				Step::Stay
			},
			// More than a control holds.
			Some(Control::Action { .. }) => {
				let file = self
					.setting(id)
					.and_then(|(setting, _)| self.held(self.target(setting)?))
					.map(|held| held.file.path.clone());
				file.map_or(Step::Stay, |path| Step::Finish(Effect::EditSettings(path)))
			},
			_ => Step::Stay,
		}
	}

	/// A key while row `row` is edited.
	fn edit_key(&mut self, key: &Key) -> Step {
		let Some((row, draft)) = &mut self.editing else {
			return Step::Stay;
		};
		let row = row.clone();
		if key.is("escape") {
			self.editing = None;
			self.failed = None;
			return Step::Stay;
		}
		if key.is("enter") {
			let value = match draft {
				Draft::Option(value) => std::mem::take(value),
				Draft::Text(draft) => draft.take(),
			};
			return self.change(&row, &Value::String(value));
		}
		match draft {
			Draft::Text(draft) => {
				draft.key(key);
			},
			Draft::Option(value) => {
				let value = value.clone();
				let options: Vec<_> = self
					.sections()
					.into_iter()
					.flat_map(|section| section.rows)
					.find(|r| r.id == row)
					.and_then(|row| match row.control {
						Some(Control::Choice { options, .. }) => Some(options),
						_ => None,
					})
					.unwrap_or_default()
					.into_iter()
					.map(|option| option.value)
					.collect();
				if let Some(value) = search::move_selection(key, &options, Some(&value)) {
					self.editing = Some((row, Draft::Option(value)));
				}
			},
		}
		Step::Stay
	}

	/// The page after the open one, or before it.
	fn turn(&mut self, back: bool) {
		let pages = self.pages();
		let at = pages
			.iter()
			.position(|page| page.id() == self.page.id())
			.unwrap_or(0);
		let step = if back { pages.len() - 1 } else { 1 };
		self.open_page(pages[(at + step) % pages.len()]);
	}
}

/// `text` and the sentence `next` after it, apart as its language has them:
/// Chinese puts no space after its full stop.
fn then(mut text: String, next: &str) -> String {
	if text.ends_with(|c: char| c.is_ascii()) {
		text.push(' ');
	}
	text.push_str(next);
	text
}

/// The link to where `agent` documents a page.
fn docs(agent: &str, url: &str) -> ui::TextNode<Msg> {
	ui::text(
		ui::span(tr!("settings.docs", agent = agent))
			.style("link")
			.href(url),
	)
	.key("docs")
}

/// Whether every word of `query` is in what `row` of section `section` on
/// page `page` says or is called.
fn matches(query: &str, page: &str, section: &str, row: &PrefsRow) -> bool {
	let name = ["option:", SET]
		.iter()
		.find_map(|kind| row.id.strip_prefix(kind))
		.unwrap_or(&row.id);
	let mut text =
		[Some(page), Some(section), row.label.as_deref(), row.hint.as_deref(), Some(name)]
			.into_iter()
			.flatten()
			.collect::<Vec<_>>()
			.join(" ");
	if let Some(Control::Choice { options, .. }) = &row.control {
		for label in options.iter().filter_map(|option| option.label.as_deref()) {
			text.push(' ');
			text.push_str(label);
		}
	}
	let text = text.to_lowercase();
	query.split_whitespace().all(|word| text.contains(word))
}

impl Overlay for Settings {
	fn key(&self) -> &str {
		KEY
	}

	fn focus(&self, id: &str) -> Option<String> {
		// The keys of an edited row come to the page.
		self.editing.is_none().then(|| format!("{id}.search"))
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let search = ui::input()
			.key("search")
			.prop("slot", "search")
			.text(self.query.text.as_str())
			.cursor(self.query.cursor)
			.placeholder(tr!("settings.search").into_owned())
			.on_edit(|edit| msg(KEY, Action::Edit(edit.clone())))
			.on_undo(msg(KEY, Action::Undo));
		let words = self.words();
		let table = self.table.map(|(t, _)| t);
		let pages: Vec<_> = self
			.pages()
			.into_iter()
			.map(|page| PrefsPage {
				id: page.id().to_owned(),
				label: Some(page.label(words)),
				group: page.group(table).map(|g| words.name("grp", g)),
				icon: Some(page.icon().into()),
				changed: match page {
					Tab::Own(page) => u32::try_from(self.set_on(page)).ok().filter(|n| *n > 0),
					_ => None,
				},
				..PrefsPage::default()
			})
			.collect();
		let mut page = ui::prefs()
			.key(KEY)
			.role("acp.settings")
			.labels("written")
			.title(self.agent.as_str())
			.pages(pages)
			.page(self.page.id())
			.query(self.query.text.as_str())
			.sections(self.sections())
			.child(search)
			// With a row: a click outside its open menu.
			.on_action_with("close", |action| {
				let act = if action.value.as_ref().is_some_and(Value::is_string) {
					"done"
				} else {
					"close"
				};
				msg(KEY, Action::Act(act.into()))
			})
			.on_action_with("page", |action| {
				let id = action.value.as_ref().and_then(Value::as_str);
				msg(KEY, Action::Act(format!("page:{}", id.unwrap_or_default())))
			})
			.on_action_with("edit", |action| {
				let id = action.value.as_ref().and_then(Value::as_str);
				msg(KEY, Action::Activate(id.unwrap_or_default().to_owned()))
			})
			.on_action_with("remove", |action| {
				let id = action.value.as_ref().and_then(Value::as_str);
				msg(KEY, Action::Act(format!("remove:{}", id.unwrap_or_default())))
			})
			.on_action_with("move-up", |action| {
				let id = action.value.as_ref().and_then(Value::as_str);
				msg(KEY, Action::Act(format!("move-up:{}", id.unwrap_or_default())))
			})
			.on_action_with("move-down", |action| {
				let id = action.value.as_ref().and_then(Value::as_str);
				msg(KEY, Action::Act(format!("move-down:{}", id.unwrap_or_default())))
			})
			.on_select(|id| msg(KEY, Action::Select(id.to_owned())))
			.on_activate(|id| msg(KEY, Action::Activate(id.to_owned())))
			.on_change(|change| {
				let id = change.item.clone().unwrap_or_default();
				msg(KEY, Action::Setting(id, change.value.clone()))
			});
		let searching = !self.query.text.trim().is_empty();
		if !searching {
			if let Some(bar) = self.scope_bar(self.page) {
				page = page.child(bar);
			}
			if matches!(self.page, Tab::Overview) {
				page = page.child(self.hero_card()).child(self.summary_tiles());
			}
		}
		if let Some(foot) = self.nav_footer() {
			page = page.child(foot);
		}
		let lead = match self.page {
			Tab::Overview | Tab::Session | Tab::Files | Tab::Updates => None,
			Tab::Mcp => Some(tr!("settings.mcp_lead").into_owned()),
			Tab::Own(own) => self.words().about("page", own.id),
		};
		if let Some(lead) = lead {
			page = page.lead(lead);
		}
		if let Tab::Own(own) = self.page
			&& !searching
		{
			page = page.child(docs(&self.agent, own.docs));
		}
		if let Some((row, draft)) = &self.editing {
			let mut editing = Editing { row: row.clone(), ..Editing::default() };
			match draft {
				Draft::Option(value) => editing.option = Some(value.clone()),
				Draft::Text(draft) => {
					// A secret is typed as dots, one a UTF-16 unit for the caret.
					editing.draft = Some(if self.hides(row) {
						"•".repeat(draft.text.encode_utf16().count())
					} else {
						draft.text.clone()
					});
					editing.cursor = Some(draft.cursor);
				},
			}
			page = page.editing(editing);
		}
		if let Some(id) = &self.selected {
			page = page.focus(id.as_str());
		}
		page.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if self.editing.is_some() {
			return self.edit_key(key);
		}
		if key.is("escape") {
			if self.removing.take().is_some() {
				return Step::Stay;
			}
			if self.query.text.is_empty() {
				return Step::Close;
			}
			self.query.set("", None);
			self.selected = None;
			return Step::Stay;
		}
		if key.name == "tab" {
			self.turn(key.shift);
			return Step::Stay;
		}
		let ids: Vec<_> = self
			.sections()
			.into_iter()
			.flat_map(|s| s.rows)
			.map(|r| r.id)
			.collect();
		let selected = self.selected.as_ref().filter(|s| ids.contains(s));
		if key.is("enter") {
			// The first find, but no row the user has not come to.
			let first = ids.first().filter(|_| !self.query.text.trim().is_empty());
			return match selected.or(first).cloned() {
				Some(id) => self.activate(&id),
				None => Step::Stay,
			};
		}
		if let Some(id) = search::move_selection(key, &ids, selected.map(String::as_str)) {
			self.selected = Some(id);
		} else {
			self.query.key(key);
			self.selected = None;
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			// Enter twice says it is sure; a second press may have been made
			// before the question showed.
			Action::Activate(id) if self.removing.as_ref() == Some(&id) => {},
			Action::Activate(id) => return self.activate(&id),
			Action::Setting(id, value) => return self.change(&id, &value),
			Action::Select(id) => match &mut self.editing {
				// The pointer over an option of the open menu.
				Some((row, Draft::Option(option)))
					if let Some(value) = id
						.strip_prefix(row.as_str())
						.and_then(|rest| rest.strip_prefix('=')) =>
				{
					value.clone_into(option);
				},
				_ => {
					self.editing = None;
					self.selected = Some(id);
				},
			},
			Action::Act(act) => {
				if act == "close" {
					return Step::Close;
				} else if act == "done" {
					self.editing = None;
				} else if act == "refresh-quota" {
					return Step::Run(Effect::RefreshUsage);
				} else if act == "update-agent" {
					return Step::Run(Effect::UpdateAgent);
				} else if let Some(row) = act.strip_prefix("remove:") {
					self.removing = Some(row.to_owned());
				} else if let Some(row) = act.strip_prefix("move-up:") {
					self.reorder_rule(row, -1);
				} else if let Some(row) = act.strip_prefix("move-down:") {
					self.reorder_rule(row, 1);
				} else {
					let named = act.strip_prefix("page:").and_then(|id| {
						let mut pages = self.pages().into_iter();
						pages.find(|page| page.id() == id)
					});
					if let Some(page) = named {
						self.open_page(page);
					}
				}
			},
			Action::Edit(edit) => {
				self.editing = None;
				self.query.edit(&edit);
				self.selected = None;
			},
			Action::Undo => self.query.undo(),
			_ => {},
		}
		Step::Stay
	}

	fn paste(&mut self, text: &str) -> bool {
		if let Some((_, Draft::Text(draft))) = &mut self.editing {
			draft.insert(text);
			return true;
		}
		self.query.insert(text);
		self.selected = None;
		true
	}

	fn feed(&mut self, feed: Feed) {
		match feed {
			Feed::Settings { rows, models } => {
				self.session = rows;
				self.models = models;
			},
			Feed::Update(update) => self.update = update,
			Feed::Snapshot(snapshot) => self.snapshot = *snapshot,
			_ => {},
		}
	}
}
