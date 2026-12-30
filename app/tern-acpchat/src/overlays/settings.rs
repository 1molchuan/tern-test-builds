//! `/settings`: the open session's options, the agent's own configuration as
//! pages of controls, its version, and the files behind them, on the same
//! prefs page as omp uses.
//!
//! The controls write the agent's files ([`stencil_acp::config`]), one
//! setting at a time, in the scope the user picked; an agent reads them as it
//! starts, so a change waits for the next chat or `/restart`.

use std::path::Path;

use serde_json::Value;
use stencil_acp::{
	acp,
	catalog::Source,
	config::{self, File, Scope},
	mcp, update,
};
use stencil_i18n::tr;
use stencil_os::user::Env;
use tern_sdk::{
	Key, Node,
	ui::{self, Control, Editing, PrefsPage, PrefsRow, PrefsSection},
};

use self::table::{Kind, Page, Setting};
use super::panel::short;
use crate::{
	Launch,
	composer::Composer,
	config::{current_name, select_of},
	history::History,
	msg::Msg,
	overlay::{Action, Effect, Feed, Overlay, Step, msg},
	search,
};

mod table;

pub const KEY: &str = "settings";
/// The row that picks the file the controls write.
const SCOPE: &str = "scope";
/// The row that updates the agent.
const UPDATE: &str = "update";
/// What the row of a setting in the agent's file is called before its key.
const SET: &str = "set:";
/// The row that adds an MCP server.
const ADD: &str = "mcp-add";
/// What the row of an MCP server is called before the place of its file in
/// [`Settings::servers`] and its name.
const SERVER: &str = "mcp:";
/// What the row of a file of MCP servers is called before its place.
const SERVERS: &str = "mcp-file:";
/// What the row of an instructions file is called before its scope.
const INSTRUCTIONS: &str = "instructions:";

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
	ui::ChoiceOption { value: value.to_owned(), label: Some(label.into()), detail: None }
}

/// The words for `key` after `prefix` in the locale's `settings` table.
fn words(prefix: &str, key: &str) -> String {
	let key = format!("settings.{prefix}_{key}");
	tr!(key.as_str()).into_owned()
}

fn scope_name(scope: Scope) -> String {
	tr!(match scope {
		Scope::User => "settings.user",
		Scope::Local => "settings.local",
		Scope::Custom | Scope::Directory => "settings.custom",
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
		Scope::Local | Scope::Directory => 3,
	}
}

/// A session can report its model and mode outside `configOptions`.
pub fn session_rows(
	config: &[acp::SessionConfigOption],
	model: Option<&str>,
	mode: Option<&str>,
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
	for option in config {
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
	/// Why it couldn't be read.
	error:  Option<String>,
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
	/// The server row that asks whether to remove it.
	removing:     Option<String>,
	session:      Vec<PrefsRow>,
	update:       Update,
	page:         Page,
	/// The file the controls write.
	scope:        Scope,
	/// The setting that couldn't be written, and why.
	failed:       Option<(String, String)>,
	editing:      Option<(String, Draft)>,
	query:        Composer,
	selected:     Option<String>,
}

impl Settings {
	pub fn new(launch: &Launch, session: Vec<PrefsRow>, update: Update) -> Option<Self> {
		let agent = &launch.agent;
		let (files, instructions, servers) = if configures(launch) {
			let env = Env::current();
			(
				config::files(&agent.id, &launch.cwd, env),
				config::instructions(&agent.id, &launch.cwd, env),
				mcp::sources(&agent.id, &launch.cwd, env),
			)
		} else {
			(Vec::new(), Vec::new(), Vec::new())
		};
		if files.is_empty() && session.is_empty() {
			return None;
		}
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
				.map(|source| Listed { source, found: Vec::new(), error: None })
				.collect(),
			removing: None,
			page: if session.is_empty() {
				Page::General
			} else {
				Page::Session
			},
			session,
			update,
			scope: Scope::User,
			failed: None,
			editing: None,
			query: Composer::new(History::default()),
			selected: None,
		};
		settings.reload();
		Some(settings)
	}

	/// Reads the files again: the agent and the user write them too.
	fn reload(&mut self) {
		for held in &mut self.files {
			let (values, error) = held.file.read();
			held.values = values;
			held.error = error.map(|error| error.to_string());
		}
		for listed in &mut self.servers {
			(listed.found, listed.error) = match listed.source.servers() {
				Ok(found) => (found, None),
				Err(error) => (Vec::new(), Some(error.to_string())),
			};
		}
	}

	fn table(&self) -> &'static [Setting] {
		if self.files.is_empty() {
			&[]
		} else {
			table::settings(&self.id)
		}
	}

	fn setting(&self, row: &str) -> Option<&'static Setting> {
		let key = row.strip_prefix(SET)?;
		self.table().iter().find(|setting| setting.key == key)
	}

	fn held(&self, scope: Scope) -> Option<&Held> {
		self.files.iter().find(|held| held.file.scope == scope)
	}

	/// The scope whose file `setting`'s control writes: the one picked, the
	/// user's for what only that has.
	fn target(&self, setting: &Setting) -> Option<Scope> {
		[self.scope, Scope::User]
			.into_iter()
			.find(|scope| setting.applies(*scope) && self.held(*scope).is_some())
			.filter(|scope| *scope == self.scope || setting.page == Page::Updates)
	}

	/// The pages there is something on.
	fn pages(&self) -> Vec<Page> {
		Page::ALL
			.into_iter()
			.filter(|page| match page {
				Page::Session => !self.session.is_empty(),
				Page::Updates | Page::Files => !self.files.is_empty(),
				Page::Mcp => !self.servers.is_empty(),
				page => self.table().iter().any(|setting| setting.page == *page),
			})
			.collect()
	}

	/// The value `setting`'s control shows from `held`.
	fn shown(setting: &Setting, value: Option<&Value>) -> String {
		match value {
			Some(Value::String(text)) => text.clone(),
			Some(value) => value.to_string(),
			None => match setting.kind {
				Kind::Choice(default, _) => default.unwrap_or_default().to_owned(),
				_ => String::new(),
			},
		}
	}

	fn options(setting: &Setting, scope: Scope, value: &str) -> Vec<ui::ChoiceOption> {
		let mut options: Vec<_> = setting
			.options(scope)
			.into_iter()
			.map(|(value, name)| option(value, words("v", name)))
			.collect();
		if matches!(setting.kind, Kind::Choice(None, _)) {
			options.insert(0, option("", tr!("settings.v_default")));
		}
		// One written by hand, or a newer agent's.
		if !options.iter().any(|option| option.value == value) {
			let name = if value.starts_with(['{', '[']) {
				tr!("settings.v_custom").into_owned()
			} else {
				value.to_owned()
			};
			options.push(option(value, name));
		}
		options
	}

	/// `setting`'s row, when the picked file can hold it.
	fn setting_row(&self, setting: &Setting) -> Option<PrefsRow> {
		let scope = self.target(setting)?;
		let held = self.held(scope)?;
		let path = setting.path();
		let value = config::get(&held.values, &path);
		let id = format!("{SET}{}", setting.key);
		if setting.kind == Kind::Text && value.is_some_and(|value| !value.is_string()) {
			// More than a field holds: the file is the place for it.
			return Some(PrefsRow {
				id,
				label: Some(words("k", setting.label)),
				hint: Some(tr!("settings.v_custom").into_owned()),
				..PrefsRow::default()
			});
		}
		let shown = Self::shown(setting, value);
		let (control, default) = match setting.kind {
			Kind::Switch(default) => {
				let on = value.and_then(Value::as_bool).unwrap_or(default);
				(Control::Switch { on }, on_off(default))
			},
			Kind::Off => (Control::Switch { on: !value.is_some_and(table::truthy) }, on_off(true)),
			Kind::Choice(default, _) => (
				choice(&shown, Self::options(setting, scope, &shown)),
				default
					.and_then(|default| {
						let options = setting.options(scope);
						let (_, name) = options.into_iter().find(|(value, _)| *value == default)?;
						Some(words("v", name))
					})
					.unwrap_or_else(|| tr!("settings.v_default").into_owned()),
			),
			Kind::Days(default) => (
				Control::Number {
					value:  value
						.and_then(Value::as_f64)
						.unwrap_or_else(|| f64::from(default)),
					min:    Some(1.0),
					max:    None,
					step:   Some(1.0),
					unit:   Some(tr!("settings.days").into_owned()),
					labels: std::collections::BTreeMap::new(),
				},
				format!("{default} {}", tr!("settings.days")),
			),
			Kind::Text => (
				Control::Text {
					value:       shown.clone(),
					placeholder: Some(tr!("settings.v_default").into_owned()),
					secret:      None,
					mono:        None,
				},
				tr!("settings.v_default").into_owned(),
			),
		};
		// Another file has the last word.
		let over = self
			.files
			.iter()
			.filter(|other| rank(other.file.scope) > rank(scope) && setting.applies(other.file.scope))
			.filter(|other| config::get(&other.values, &path).is_some())
			.max_by_key(|other| rank(other.file.scope))
			.map(|other| tr!("settings.overridden", file = short(&other.file.path)));
		let warning = match &self.failed {
			Some((row, error)) if *row == id => Some(error.clone()),
			_ => setting.risk(&shown).map(|risk| tr!(risk).into_owned()),
		};
		Some(PrefsRow {
			id,
			label: Some(words("k", setting.label)),
			hint: over,
			warning,
			changed: Some(value.is_some()),
			default_label: Some(default),
			control: Some(control),
			..PrefsRow::default()
		})
	}

	fn edit_file(&self) -> Option<Control> {
		self.opens.then(|| Control::Action {
			act:   None,
			label: Some(tr!("overlays_picker.verb_edit").into_owned()),
		})
	}

	fn file_row(&self, id: String, label: String, file: &File, error: Option<&str>) -> PrefsRow {
		PrefsRow {
			id,
			label: Some(label),
			hint: Some(short(&file.path)),
			warning: error.map(str::to_owned),
			control: self.edit_file(),
			..PrefsRow::default()
		}
	}

	/// Which file the controls of `page` write, where there are several.
	fn scope_row(&self, page: Page) -> Option<PrefsRow> {
		let scopes: Vec<_> = self
			.files
			.iter()
			.filter(|held| {
				self
					.table()
					.iter()
					.any(|setting| setting.page == page && setting.applies(held.file.scope))
			})
			.map(|held| held.file.scope)
			.collect();
		if scopes.len() < 2 {
			return None;
		}
		let options = scopes
			.iter()
			.map(|scope| option(scope.id(), words("s", scope.id())))
			.collect();
		let held = self.held(self.scope)?;
		Some(scope_choice(self.scope, &held.file.path, options))
	}

	/// The file a new server goes to: the picked scope's, else the first.
	fn adds_to(&self) -> Option<&Listed> {
		self
			.servers
			.iter()
			.find(|listed| listed.source.scope == self.scope)
			.or_else(|| self.servers.first())
	}

	/// The server of row `row` and its file.
	fn server(&self, row: &str) -> Option<(&mcp::Source, &mcp::Server)> {
		let (place, name) = row.strip_prefix(SERVER)?.split_once(':')?;
		let listed = self.servers.get(place.parse::<usize>().ok()?)?;
		let server = listed.found.iter().find(|server| server.name == name)?;
		Some((&listed.source, server))
	}

	fn server_row(&self, place: usize, source: &mcp::Source, server: &mcp::Server) -> PrefsRow {
		let id = format!("{SERVER}{place}:{}", server.name);
		let removing = self.removing.as_deref() == Some(&id);
		let state = |on: bool| if on { "on" } else { "off" };
		let mut options = vec![option(state(server.on), on_off(server.on))];
		if source.turns() {
			let other = option(state(!server.on), on_off(!server.on));
			options.insert(usize::from(server.on), other);
		}
		options.push(option("remove", tr!("settings.remove")));
		let failed = self.failed.as_ref().filter(|(row, _)| *row == id);
		PrefsRow {
			id,
			label: Some(server.name.clone()),
			hint: Some(server.summary()),
			warning: if removing {
				Some(tr!("settings.remove_from", file = short(&source.path)))
			} else {
				failed.map(|(_, error)| error.clone())
			},
			control: Some(if removing {
				Control::Action { act: None, label: Some(tr!("settings.remove").into_owned()) }
			} else {
				Control::Choice {
					value: state(server.on).to_owned(),
					options,
					style: Some(ui::ChoiceStyle::Menu),
					mono: None,
				}
			}),
			..PrefsRow::default()
		}
	}

	/// The servers of each file under its scope, and the row that adds one.
	fn server_sections(&self) -> Vec<(&'static str, Option<String>, Vec<PrefsRow>)> {
		let mut sections: Vec<(&'static str, Option<String>, Vec<PrefsRow>)> = Vec::new();
		for (place, listed) in self.servers.iter().enumerate() {
			let source = &listed.source;
			let mut rows: Vec<_> = listed
				.found
				.iter()
				.map(|server| self.server_row(place, source, server))
				.collect();
			if let Some(error) = &listed.error {
				rows.push(self.servers_file_row(place, listed, Some(error)));
			}
			let id = source.scope.id();
			match sections.iter_mut().find(|section| section.0 == id) {
				Some(section) => section.2.extend(rows),
				None => sections.push((id, Some(words("s", id)), rows)),
			}
		}
		let mut scopes: Vec<_> = self
			.servers
			.iter()
			.map(|listed| listed.source.scope)
			.collect();
		scopes.dedup();
		let to = self.adds_to();
		let mut rows = Vec::new();
		if scopes.len() > 1 {
			let options = scopes
				.iter()
				.map(|scope| option(scope.id(), words("s", scope.id())))
				.collect();
			rows.extend(to.map(|to| scope_choice(to.source.scope, &to.source.path, options)));
		}
		rows.push(PrefsRow {
			id: ADD.to_owned(),
			label: Some(tr!("settings.add_server").into_owned()),
			warning: self
				.failed
				.as_ref()
				.filter(|(row, _)| row == ADD)
				.map(|(_, error)| error.clone()),
			control: Some(Control::Text {
				value:       String::new(),
				placeholder: Some(tr!("settings.add_server_like").into_owned()),
				secret:      None,
				mono:        None,
			}),
			..PrefsRow::default()
		});
		sections.push(("mcp-new", Some(tr!("settings.new_server").into_owned()), rows));
		sections
	}

	fn servers_file_row(&self, place: usize, listed: &Listed, error: Option<&str>) -> PrefsRow {
		let Listed { source, .. } = listed;
		PrefsRow {
			id: format!("{SERVERS}{place}"),
			label: Some(scope_name(source.scope)),
			hint: Some(short(&source.path)),
			warning: error.map(str::to_owned),
			control: self.edit_file().filter(|_| source.plain),
			..PrefsRow::default()
		}
	}

	/// Adds the server `text` describes; what is wrong with it otherwise,
	/// the text still there to correct.
	fn add_server(&mut self, text: &str) {
		if text.trim().is_empty() {
			return;
		}
		let Some(to) = self.adds_to() else {
			return;
		};
		let added = mcp::New::parse(text).and_then(|new| to.source.add(&new));
		self.failed = added.err().map(|error| {
			let mut draft = Composer::new(History::default());
			draft.set(text, None);
			self.editing = Some((ADD.to_owned(), Draft::Text(Box::new(draft))));
			(ADD.to_owned(), error.to_string())
		});
		self.reload();
	}

	/// Runs `change` on the server of row `row` and shows what came of it.
	fn change_server(
		&mut self,
		row: &str,
		change: impl FnOnce(&mcp::Source, &mcp::Server) -> Result<(), mcp::McpError>,
	) {
		let Some((source, server)) = self.server(row) else {
			return;
		};
		self.failed = change(source, server)
			.err()
			.map(|error| (row.to_owned(), error.to_string()));
		self.reload();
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

	/// The sections of `page`, titled where the page's own heading doesn't
	/// say it already.
	fn page_sections(&self, page: Page) -> Vec<(&'static str, Option<String>, Vec<PrefsRow>)> {
		let settings = || {
			self
				.table()
				.iter()
				.filter(|setting| setting.page == page)
				.filter_map(|setting| self.setting_row(setting))
				.collect::<Vec<_>>()
		};
		match page {
			Page::Session => vec![("session", None, self.session.clone())],
			Page::Mcp => self.server_sections(),
			Page::Files => {
				let files = self.files.iter().map(|held| {
					let scope = held.file.scope;
					let error = held.error.as_deref();
					self.file_row(scope.id().to_owned(), scope_name(scope), &held.file, error)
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
							.any(|held| held.file.path == *path || held.file.under.as_ref() == Some(path));
						(listed.source.plain && !known)
							.then(|| self.servers_file_row(place, listed, listed.error.as_deref()))
					});
				let instructions = self.instructions.iter().map(|file| {
					let id = format!("{INSTRUCTIONS}{}", file.scope.id());
					self.file_row(id, words("i", file.scope.id()), file, None)
				});
				vec![
					("files", None, files.collect()),
					(
						"instructions",
						Some(tr!("settings.instructions").into_owned()),
						instructions.collect(),
					),
					("mcp", Some(tr!(Page::Mcp.label()).into_owned()), servers.collect()),
				]
			},
			Page::Updates => {
				let mut rows = vec![self.update_row()];
				rows.extend(settings());
				vec![("updates", None, rows)]
			},
			_ => {
				let broken = self.held(self.scope).filter(|held| held.error.is_some());
				let rows = match broken {
					// Nothing is written over a file that can't be read.
					Some(held) => vec![self.file_row(
						held.file.scope.id().to_owned(),
						scope_name(held.file.scope),
						&held.file,
						held.error.as_deref(),
					)],
					None => settings(),
				};
				let scope = self.scope_row(page).into_iter().collect();
				vec![(SCOPE, None, scope), (page.id(), None, rows)]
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
		let mut sections = Vec::new();
		for page in pages {
			for (id, title, mut rows) in self.page_sections(page) {
				if searching {
					rows.retain(|row| {
						let label = row.label.as_deref().unwrap_or_default();
						let hint = row.hint.as_deref().unwrap_or_default();
						let name = row
							.id
							.strip_prefix("option:")
							.or_else(|| row.id.strip_prefix(SET))
							.unwrap_or(&row.id);
						let page = tr!(page.label());
						let title = title.as_deref().unwrap_or_default();
						let text = format!("{page} {title} {label} {hint} {name}").to_lowercase();
						row.id != SCOPE && query.split_whitespace().all(|word| text.contains(word))
					});
				}
				if !rows.is_empty() {
					sections.push(PrefsSection {
						id: Some(id.to_owned()),
						title,
						page: Some(page.id().to_owned()),
						rows,
					});
				}
			}
		}
		sections
	}

	fn open_page(&mut self, page: Page) {
		self.page = page;
		self.query.set("", None);
		self.selected = None;
		self.editing = None;
		self.failed = None;
		self.removing = None;
		self.reload();
	}

	/// Writes `value` for the setting of `row`; null takes it out.
	fn write(&mut self, row: &str, value: &Value) {
		let Some(setting) = self.setting(row) else {
			return;
		};
		let Some(held) = self.target(setting).and_then(|scope| self.held(scope)) else {
			return;
		};
		self.failed = held
			.file
			.set(&setting.path(), Some(value).filter(|value| !value.is_null()))
			.err()
			.map(|error| (row.to_owned(), error.to_string()));
		self.reload();
	}

	/// The value `change` from `setting`'s control stands for, null for the
	/// agent's default; `None` when it isn't one of the control's.
	fn value(&self, setting: &Setting, change: &Value) -> Option<Value> {
		Some(match setting.kind {
			_ if change.is_null() => Value::Null,
			Kind::Switch(_) => change.as_bool()?.into(),
			Kind::Off if change.as_bool()? => Value::Null,
			Kind::Off => "1".into(),
			Kind::Choice(..) => match change.as_str()? {
				"" => Value::Null,
				value => {
					let known = setting.options(self.target(setting)?);
					known.iter().find(|(v, _)| *v == value)?.0.into()
				},
			},
			Kind::Days(_) => {
				let days = change.as_f64().filter(|days| *days >= 1.0)?;
				serde_json::from_str(&format!("{days:.0}")).ok()?
			},
			Kind::Text => {
				let text = change
					.as_str()?
					.split_whitespace()
					.collect::<Vec<_>>()
					.join(" ");
				if text.is_empty() {
					Value::Null
				} else {
					text.into()
				}
			},
		})
	}

	fn change(&mut self, row: &str, change: &Value) -> Step {
		self.editing = None;
		self.removing = None;
		if row == ADD {
			self.add_server(change.as_str().unwrap_or_default());
			return Step::Stay;
		}
		if row.starts_with(SERVER) {
			match change.as_str() {
				Some("remove") => self.removing = Some(row.to_owned()),
				Some(state) => {
					self.change_server(row, |source, server| source.turn(server, state == "on"));
				},
				None => {},
			}
			return Step::Stay;
		}
		if row == SCOPE {
			let picked = self
				.files
				.iter()
				.map(|held| held.file.scope)
				.find(|scope| change == scope.id());
			if let Some(scope) = picked {
				self.scope = scope;
				self.failed = None;
				self.reload();
			}
			return Step::Stay;
		}
		if let Some(setting) = self.setting(row) {
			if let Some(value) = self.value(setting, change) {
				self.write(row, &value);
			}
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

	/// Enter on row `id`, or a press on what opens its editor.
	fn activate(&mut self, id: &str) -> Step {
		self.selected = Some(id.to_owned());
		if self.removing.take().as_deref() == Some(id) {
			self.change_server(id, mcp::Source::remove);
			return Step::Stay;
		}
		if let Some(place) = id.strip_prefix(SERVERS) {
			let listed = place
				.parse()
				.ok()
				.and_then(|place: usize| self.servers.get(place));
			return match listed.filter(|listed| self.opens && listed.source.plain) {
				Some(listed) => Step::Finish(Effect::EditSettings(listed.source.path.clone())),
				None => Step::Stay,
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
				let mut draft = Composer::new(History::default());
				draft.set(value, None);
				self.editing = Some((id.to_owned(), Draft::Text(Box::new(draft))));
				Step::Stay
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
			.position(|page| *page == self.page)
			.unwrap_or(0);
		let step = if back { pages.len() - 1 } else { 1 };
		self.open_page(pages[(at + step) % pages.len()]);
	}
}

/// The row that picks the scope to write, `scope`'s file being `path`.
fn scope_choice(scope: Scope, path: &Path, options: Vec<ui::ChoiceOption>) -> PrefsRow {
	PrefsRow {
		id: SCOPE.to_owned(),
		label: Some(tr!("settings.scope").into_owned()),
		hint: Some(short(path)),
		control: Some(Control::Choice {
			value: scope.id().to_owned(),
			options,
			style: Some(ui::ChoiceStyle::Segmented),
			mono: None,
		}),
		..PrefsRow::default()
	}
}

fn on_off(on: bool) -> String {
	words("v", if on { "on" } else { "off" })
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
		let pages: Vec<_> = self
			.pages()
			.into_iter()
			.map(|page| PrefsPage {
				id: page.id().to_owned(),
				label: Some(tr!(page.label()).into_owned()),
				icon: Some(page.icon().into()),
				..PrefsPage::default()
			})
			.collect();
		let mut page = ui::prefs()
			.key(KEY)
			.role("acp.settings")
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
			.on_select(|id| msg(KEY, Action::Select(id.to_owned())))
			.on_activate(|id| msg(KEY, Action::Activate(id.to_owned())))
			.on_change(|change| {
				let id = change.item.clone().unwrap_or_default();
				msg(KEY, Action::Setting(id, change.value.clone()))
			});
		if !matches!(self.page, Page::Session | Page::Files) {
			page = page.lead(if self.page == Page::Mcp {
				tr!("settings.restart_mcp")
			} else {
				tr!("settings.restart")
			});
		}
		if let Some((row, draft)) = &self.editing {
			let mut editing = Editing { row: row.clone(), ..Editing::default() };
			match draft {
				Draft::Option(value) => editing.option = Some(value.clone()),
				Draft::Text(draft) => {
					editing.draft = Some(draft.text.clone());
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
			return match selected.or_else(|| ids.first()).cloned() {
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
			Action::Act(act) if act == "close" => return Step::Close,
			Action::Act(act) if act == "done" => self.editing = None,
			Action::Act(act) => {
				if let Some(page) = act.strip_prefix("page:").and_then(Page::named)
					&& self.pages().contains(&page)
				{
					self.open_page(page);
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
			Feed::Settings(rows) => self.session = rows,
			Feed::Update(update) => self.update = update,
			_ => {},
		}
	}
}
