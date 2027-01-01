//! The chat's slash commands and the pickers, viewers and cycles they
//! open.

use std::{
	borrow::Cow,
	fs, io,
	path::{Path, PathBuf},
};

use jiff::Timestamp;
use serde_json::{Value, json};
use stencil_acp::{acp, catalog::Source, traffic};
use tern_sdk::wire;

use super::{
	App, CLAUDE, LogView, Ui,
	lists::CODEX,
	session::{By, Effort, Place, config_pick},
};
use crate::{
	Exit,
	config::{Kind, PERSISTENT, Toggle, choices, current_name, levels, select_of, toggles},
	export,
	model::{Entry, Tone},
	osc,
	overlay::Feed,
	overlays::{
		auth::SignOut,
		completion::Command,
		copy::Copy,
		delete::Delete,
		dirs::Dirs,
		picker::Picker,
		roster::{self, Roster},
		settings,
		traffic::Traffic,
	},
	reference::{self, Here},
	view,
};

/// The chat's own slash commands: `(name, description)`.
const COMMANDS: &[(&str, &str)] = &[
	("agent", "commands.agent"),
	("model", "commands.model"),
	("effort", "commands.effort"),
	("mode", "commands.mode"),
	("settings", "commands.settings"),
	("config", "commands.config"),
	("sessions", "commands.sessions"),
	("new", "commands.new"),
	("clear", "commands.new"),
	("fork", "commands.fork"),
	("rewind", "commands.rewind"),
	("retry", "commands.retry"),
	("btw", "commands.btw"),
	("guided-goal", "commands.guided_goal"),
	("precise", "commands.precise"),
	("plan-review", "commands.plan_review"),
	("agents", "commands.agents"),
	("hub", "commands.hub"),
	("jobs", "commands.jobs"),
	("context", "commands.context"),
	("usage", "commands.usage"),
	("session", "commands.session"),
	("rename", "commands.rename"),
	("copy", "commands.copy"),
	("export", "commands.export"),
	("secrets", "commands.secrets"),
	("move", "commands.move"),
	("dirs", "commands.dirs"),
	("add-dir", "commands.add_dir"),
	("remove-dir", "commands.remove_dir"),
	("delete", "commands.delete"),
	("log", "commands.log"),
	("git", "commands.git"),
	("restart", "commands.restart"),
	("changelog", "commands.changelog"),
	("login", "commands.login"),
	("logout", "commands.logout"),
	("help", "commands.help"),
	("quit", "commands.quit"),
	("exit", "commands.quit"),
];

/// What became of a slash command.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Ran {
	/// It is none of the chat's.
	Not,
	/// The chat did it.
	Done,
	/// The chat has no use for this part of what was typed: the message after
	/// `/new`, or all of a line it can't make out.
	Left(String),
}

/// The chat's commands an agent's own of the same name replaces: Copilot adds
/// and removes folders without reopening the session, the agent's changelog is
/// its own, and so is what it clears. The agent's other commands of the chat's
/// names are typed `//name`.
const THEIRS: &[&str] = &["changelog", "add-dir", "remove-dir", "clear"];

/// What can follow the chat's own command `name`, as the composer shows it.
fn args(name: &str) -> Cow<'static, str> {
	match name {
		"settings" => stencil_i18n::tr!("args.page"),
		"help" => stencil_i18n::tr!("args.words"),
		"btw" => stencil_i18n::tr!("args.question"),
		"guided-goal" => stencil_i18n::tr!("args.goal"),
		"rename" => stencil_i18n::tr!("args.name"),
		"export" => stencil_i18n::tr!("args.file"),
		"move" | "add-dir" | "remove-dir" => stencil_i18n::tr!("args.folder"),
		"git" => stencil_i18n::tr!("args.any_folder"),
		"model" => stencil_i18n::tr!("args.model"),
		"copy" => "[pick]".into(),
		"precise" => "[on|off|model]".into(),
		"secrets" => "[forget $NAME]".into(),
		_ => Cow::Borrowed(""),
	}
}

/// What the command of `toggle` does, in Tern's words for those it knows,
/// else in the agent's.
fn about(toggle: &Toggle) -> String {
	let known = match toggle.command().as_str() {
		"fast" => stencil_i18n::tr!("commands.fast"),
		"ultrafast" => stencil_i18n::tr!("commands.ultrafast"),
		"ultracode" => stencil_i18n::tr!("commands.ultracode"),
		PERSISTENT => stencil_i18n::tr!("commands.persistent"),
		_ => return toggle.about.clone().unwrap_or_else(|| toggle.name.clone()),
	};
	known.into_owned()
}

/// The exported log's file name: `<agent>-<UTC yyyymmdd-hhmmss>.jsonl`.
pub(super) fn log_name(agent: &str, now: Timestamp) -> String {
	format!("{agent}-{}.jsonl", now.strftime("%Y%m%d-%H%M%S"))
}

/// The exported log: one `{at, dir, method?, id?, error, bytes, json}` line
/// per message (`json` as sent when it parses, else the cut text), then
/// `{stderr, initialize}` with the agent's stderr tail and what
/// `initialize` said.
pub(super) fn log_text(
	messages: &[traffic::Message],
	stderr: &[String],
	init: Option<&acp::InitializeResponse>,
) -> String {
	let mut text = String::new();
	for message in messages {
		let json = serde_json::from_str::<Value>(&message.json)
			.unwrap_or_else(|_| Value::String(message.json.clone()));
		let line = json!({
			"at": message.at.to_string(),
			"dir": message.direction.as_str(),
			"method": message.method,
			"id": message.id,
			"error": message.error,
			"bytes": message.bytes,
			"json": json,
		});
		text.push_str(&line.to_string());
		text.push('\n');
	}
	let initialize = init.map_or(Value::Null, |init| {
		json!({
			"protocolVersion": init.protocol_version,
			"agentInfo": init.agent_info,
			"agentCapabilities": init.agent_capabilities,
			"authMethods": init.auth_methods.iter().map(acp::AuthMethod::id).collect::<Vec<_>>(),
		})
	});
	text.push_str(&json!({"stderr": stderr, "initialize": initialize}).to_string());
	text.push('\n');
	text
}

fn owned(words: &[&str]) -> Vec<String> {
	words.iter().map(|&word| word.to_owned()).collect()
}

/// `command` of an agent's table as typed `name`, which does `detail`.
fn documented(name: &str, command: &reference::Command, detail: String) -> Command {
	Command {
		name: name.to_owned(),
		detail,
		value: None,
		args: command.args.to_owned(),
		words: owned(&reference::words(command.args)),
	}
}

/// Writes `text` to `path`, creating its directory.
fn write_log(path: &Path, text: &str) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	fs::write(path, text)
}

impl App {
	/// A local slash command of the user's; what is none goes to the agent as
	/// prompt text.
	pub(super) fn local(&mut self, ui: &mut Ui, name: &str, arg: &str) -> Ran {
		self.local_by(ui, name, arg, By::User)
	}

	/// [`Self::local`], given `by` the user or by Tern.
	pub(super) fn local_by(&mut self, ui: &mut Ui, name: &str, arg: &str, by: By) -> Ran {
		if THEIRS.contains(&name) && self.agent_has(name) {
			return Ran::Not;
		}
		let whole = || Ran::Left(format!("/{name} {arg}"));
		// The message that can follow is the user's to send.
		let message = || {
			if arg.is_empty() {
				Ran::Done
			} else {
				Ran::Left(arg.to_owned())
			}
		};
		if matches!(name, "model" | "effort" | "mode" | "config") && self.no_session_yet() {
			return if arg.is_empty() { Ran::Done } else { whole() };
		}
		match name {
			"agent" => self.overlays.open(Picker::agents(&self.launch)),
			"model" if arg.is_empty() => self.open_model(),
			"model" if self.apply_model(arg, None, by) => {},
			"model" => return whole(),
			"effort" if arg.is_empty() => self.open_effort(),
			"effort" => {
				// As Claude Code takes it: `/effort ultracode`, `/effort ultracode
				// off`.
				let (mode, word) = arg.split_once(char::is_whitespace).unwrap_or((arg, "on"));
				let config = &self.transcript.session.config;
				let category = acp::SessionConfigOptionCategory::ThoughtLevel;
				let level = config_pick(config, &category, arg).is_some();
				let mut toggles = toggles(config).into_iter();
				if !level && toggles.any(|t| t.kind == Kind::Mode && !t.plain && t.command() == mode) {
					return match self.switch(mode, word) {
						Ran::Left(_) => whole(),
						ran => ran,
					};
				}
				let level = acp::SessionConfigValueId::new(arg);
				if !self.apply_effort(&Effort { level, by }) {
					return whole();
				}
			},
			"mode" if arg.is_empty() => self.open_mode(),
			"mode" if self.apply_mode(arg) => {},
			"mode" => return whole(),
			"setting" if self.agent_has(name) => return Ran::Not,
			"settings" | "setting" => {
				self.look_version();
				self.refresh_quota();
				let update = self.updates.state.clone();
				let models = settings::models(
					&self.launch.agent.id,
					&self.transcript.session.config,
					self.session.legacy.as_ref(),
				);
				let places = settings::Places::of(&self.launch);
				let rows = self.setting_rows();
				let snapshot = self.settings_snapshot();
				if let Some(mut page) =
					settings::Settings::new(&self.launch, places, rows, models, update)
				{
					page.set_snapshot(snapshot);
					if !arg.is_empty() {
						page.show(arg);
					}
					self.overlays.open(page);
				} else if !self.no_session_yet() {
					self.hint(stencil_i18n::tr!(
						"app_commands.has_no_settings_to_change",
						agent = self.name()
					));
				}
			},
			"config" => {
				if self.transcript.session.config.is_empty() {
					self.hint(stencil_i18n::tr!(
						"app_commands.has_no_settings_to_change",
						agent = self.name()
					));
				} else {
					let config = &self.transcript.session.config;
					self
						.overlays
						.open(Picker::config(config, self.session.bypass));
				}
			},
			"sessions" if self.agent.can_list() || self.session.index.is_some() => {
				let current = self.session.id.as_ref().map(|s| s.0.to_string());
				self.open_sessions(Picker::sessions(current.as_deref()));
			},
			// Words after it are the user's, and an agent Tern has a table of
			// commands for says there what its own does ([`App::stand_in`]).
			"clear" if !arg.is_empty() || !self.clears() => return Ran::Not,
			"new" | "clear" => {
				if self.prompts.turn.is_some() {
					self.cancel_turn(ui);
				}
				self.new_session();
				return message();
			},
			"sessions" => {
				self.hint(stencil_i18n::tr!("app_commands.can_t_list_sessions", agent = self.name()));
			},
			"fork" => {
				self.fork();
				return message();
			},
			"rewind" => self.open_rewind(None),
			"retry" => {
				let last = self
					.transcript
					.items()
					.iter()
					.rposition(|item| matches!(item.entry, Entry::User(_)));
				match last {
					Some(entry) => self.retry(entry),
					None => {
						self.hint(stencil_i18n::tr!("app_commands.nothing_to_retry"));
					},
				}
				return message();
			},
			"plan-review" => self.review_plan(),
			"btw" => self.ask_aside(arg),
			"guided-goal" => self.guided_goal(ui, arg),
			"precise" => self.precise_command(ui, arg),
			"git" => self.open_git(ui, arg),
			"restart" => self.restart_command(),
			"rename" => self.rename_command(arg),
			"context" => self.open_context(),
			"usage" => self.open_usage(),
			"session" => self.open_info(),
			"jobs" => self.open_jobs(),
			"export" => self.export_chat(arg),
			"move" => match self.folder(arg).filter(|_| !arg.is_empty()) {
				Some(cwd) => self.move_session(ui, cwd),
				None => self.no_folder("/move", arg),
			},
			"dirs" => self
				.overlays
				.open(Dirs::new(self.launch.cwd.clone(), &self.launch.add_dirs)),
			"add-dir" => self.add_dir(ui, arg),
			"remove-dir" => {
				let known = |dir: &PathBuf| dir == Path::new(arg);
				let dir = self.folder(arg).filter(|_| !arg.is_empty());
				let dir = dir.or_else(|| self.launch.add_dirs.iter().find(|d| known(d)).cloned());
				match dir {
					Some(dir) => self.remove_dir(ui, &dir),
					None => self.no_folder("/remove-dir", arg),
				}
			},
			"delete" => self.confirm_delete(),
			"secrets" => self.secrets_command(arg),
			"login" if self.sign_in.auth.is_empty() => {
				self.hint(stencil_i18n::tr!("app_commands.no_sign_in", agent = self.name()));
			},
			"login" => self.open_auth(),
			"log" => {
				let (messages, log_view) = match (&self.agent.client, &self.agent.last_run) {
					(Some(client), _) => {
						let (messages, after) = client.traffic_since(0);
						(messages, Some(LogView { after, _watch: client.watch_traffic() }))
					},
					(None, Some(last)) => (last.traffic.clone(), None),
					(None, None) => (Vec::new(), None),
				};
				self.agent.log_view = log_view;
				let sheet = Traffic::new(self.name(), messages);
				self.overlays.open(sheet);
			},
			"copy" if !arg.is_empty() => {
				let query = if arg == "pick" { "" } else { arg };
				match Copy::new(&self.transcript, query.to_owned()) {
					Some(chooser) => self.overlays.open(chooser),
					None => self.hint(stencil_i18n::tr!("app_commands.nothing_to_copy_yet")),
				}
			},
			"copy" => match self.transcript.last_assistant_text() {
				Some(text) => {
					let bytes = osc::copy(&text);
					ui.raw(&bytes);
					self.hint(stencil_i18n::tr!("app_commands.copied_the_last_answer").into_owned());
				},
				None => {
					self.hint(stencil_i18n::tr!("app_commands.nothing_to_copy_yet").into_owned());
				},
			},
			"agents" => self.open_roster(),
			"hub" => self.open_tape(),
			"changelog" if self.has_news() => self.ask_news(),
			"logout" if self.agent.can_logout() => {
				let note = (self.launch.agent.id == CLAUDE).then(|| {
					stencil_i18n::tr!("app_commands.this_also_signs_you_out_of_the_claude_command_line")
						.into_owned()
				});
				let sheet = SignOut::new(self.name(), note);
				self.overlays.open(sheet);
			},
			"logout" => {
				self.hint(stencil_i18n::tr!("app_commands.can_t_sign_out", agent = self.name()));
			},
			"help" => self.open_reference(arg),
			"quit" | "exit" => self.leave.exit = Some(Exit::Quit(0)),
			_ => return self.switch(name, arg),
		}
		Ran::Done
	}

	/// Whether no session is open yet, which a hint says then: what there is
	/// to choose comes with it.
	pub(super) fn no_session_yet(&mut self) -> bool {
		let none = self.session.id.is_none();
		if none {
			self.hint(stencil_i18n::tr!("app_commands.no_session"));
		}
		none
	}

	/// The command of one of the agent's switches (`/fast`, `/ultrafast`,
	/// `/ultracode`): turns it `on` or `off`, or without a word the other way.
	fn switch(&mut self, name: &str, arg: &str) -> Ran {
		let toggles = toggles(&self.transcript.session.config);
		let mut named = toggles.iter().filter(|toggle| !toggle.plain);
		let Some(toggle) = named.find(|toggle| toggle.command().eq_ignore_ascii_case(name)) else {
			return Ran::Not;
		};
		let on = match arg.trim().to_ascii_lowercase().as_str() {
			"" => !toggle.on,
			"on" => true,
			"off" => false,
			_ => {
				self.hint(stencil_i18n::tr!("app_commands.on_or_off", command = format!("/{name}")));
				return Ran::Left(format!("/{name} {arg}"));
			},
		};
		if let Some(value) = toggle.turn(on, &toggles) {
			self.set_config(toggle.option.clone(), value, By::User);
		} else {
			let state = super::picker_toggle(toggle.on);
			self.hint(format!("{}: {state}", toggle.name));
		}
		Ran::Done
	}

	/// The commands of the agent's switches, with what they do and whether
	/// they are on.
	fn switch_commands(&self) -> Vec<(String, String, bool)> {
		toggles(&self.transcript.session.config)
			.iter()
			.filter(|toggle| !toggle.plain)
			.map(|toggle| (toggle.command(), about(toggle), toggle.on))
			.collect()
	}

	/// The local commands this agent supports.
	fn local_commands(&self) -> Vec<(String, String)> {
		let list = self.agent.can_list() || self.session.index.is_some();
		let fork = self.launch.fork.is_some();
		let logout = self.agent.can_logout();
		let news = self.has_news();
		let login = !self.sign_in.auth.is_empty();
		let delete = self.agent.can_delete();
		let dirs = self.takes_dirs();
		let side = self.agent.can_fork();
		let effort = select_of(
			&self.transcript.session.config,
			&acp::SessionConfigOptionCategory::ThoughtLevel,
		)
		.is_some();
		let goals = self.has_goals();
		let files = settings::configures(&self.launch);
		let switches = self.switch_commands();
		let switches = switches.into_iter().map(|(name, detail, _)| (name, detail));
		let mut commands: Vec<(String, String)> = COMMANDS
			.iter()
			.filter(|(name, _)| match *name {
				"settings" => {
					files
						|| !self.transcript.session.config.is_empty()
						|| self.active_mode().is_some()
						|| self.active_model().is_some()
				},
				"sessions" => list,
				"clear" => self.clears(),
				"fork" => fork,
				"logout" => logout,
				"changelog" => news,
				"login" => login,
				"delete" => delete,
				"btw" => side,
				"effort" => effort,
				"guided-goal" => goals,
				"dirs" => dirs,
				"secrets" => self.secrets.guards(),
				"add-dir" | "remove-dir" => dirs && !self.agent_has(name),
				_ => true,
			})
			.map(|&(name, detail)| {
				let detail = if name == "settings" && !files {
					"commands.config"
				} else {
					detail
				};
				(name.to_owned(), stencil_i18n::tr!(detail).into_owned())
			})
			.collect();
		// Beside the model and the level.
		let at = commands
			.iter()
			.position(|(name, _)| name == "mode")
			.unwrap_or(commands.len());
		commands.splice(at..at, switches);
		commands
	}

	/// `/help [WORDS]`: what can be typed here, on what `words` find.
	pub(super) fn open_reference(&mut self, words: &str) {
		let (ours, theirs) = (self.our_commands(), self.their_commands());
		let agent = &self.launch.agent;
		let open = self.session.id.is_some();
		self
			.overlays
			.open(Picker::commands(agent, &ours, &theirs, open, words));
	}

	/// Whether `/changelog` is the chat's: the agent publishes release notes
	/// and has no command of that name itself.
	fn has_news(&self) -> bool {
		self.launch.agent.news().is_some() && !self.agent_has("changelog")
	}

	/// Whether `/clear` starts a new chat as `/new` does: the agent has none of
	/// its own, and no table says what it is.
	fn clears(&self) -> bool {
		!self.agent_has("clear") && reference::find(self.table(), "/clear").is_none()
	}

	/// Whether the agent has a command `name` of its own.
	pub(super) fn agent_has(&self, name: &str) -> bool {
		self.told().any(|told| told == name)
	}

	/// The names of the commands the agent told the chat of.
	pub(super) fn told(&self) -> impl Iterator<Item = &str> {
		let commands = self.transcript.session.commands.iter();
		commands.map(|command| command.name.as_str())
	}

	/// Whether `/name` is the chat's own, whatever the agent has of that name.
	pub(super) fn covers(&self, name: &str) -> bool {
		!THEIRS.contains(&name)
			&& (COMMANDS.iter().any(|(ours, _)| *ours == name)
				|| self.switch_commands().iter().any(|(ours, ..)| ours == name))
	}

	/// Whether sessions of this agent reach folders besides their own.
	fn takes_dirs(&self) -> bool {
		self
			.agent
			.caps()
			.is_some_and(|c| c.session_capabilities.additional_directories.is_some())
	}

	/// The text the agent gets for `text`: `//name` is its own command
	/// `/name`, which the chat's of that name hides or its table says is no use
	/// here ([`App::stand_in`]).
	pub(super) fn to_agent<'a>(&self, text: &'a str) -> &'a str {
		let own = text.strip_prefix("//").is_some_and(|rest| {
			let name = rest.split(char::is_whitespace).next().unwrap_or(rest);
			self.agent_has(name) || reference::find(self.table(), &format!("/{name}")).is_some()
		});
		if own { &text[1..] } else { text }
	}

	/// The agent's commands as they are typed after `/`: one the chat's own
	/// of that name hides is `/name` here, typed `//name`.
	fn agent_commands(&self) -> Vec<(String, String)> {
		self
			.transcript
			.session
			.commands
			.iter()
			.map(|c| {
				let hides = if self.covers(&c.name) { "/" } else { "" };
				(format!("{hides}{}", c.name), c.description.clone())
			})
			.collect()
	}

	/// What `/` completes to: the chat's commands, those the agent told of, and
	/// those of its own interface that work here all the same.
	pub(super) fn all_commands(&self) -> Vec<Command> {
		let mut commands = self.our_commands();
		commands.extend(self.their_commands());
		let agent = self.table();
		for command in reference::commands(agent) {
			let Some(name) = command.name.strip_prefix('/') else {
				continue;
			};
			if matches!(command.here, Here::Tern(_) | Here::Untold)
				&& !command.told(commands.iter().map(|known| known.name.as_str()))
			{
				let detail = reference::summary(agent, command).into_owned();
				commands.push(documented(name, command, detail));
			}
		}
		commands
	}

	/// What the draft's `/` completes to: [`Self::all_commands`] and the one it
	/// names besides, as Enter goes by what is typed, not by what is like it.
	pub(super) fn completions(&self) -> Vec<Command> {
		let Some(line) = self.draft.composer.text.strip_prefix('/') else {
			return Vec::new();
		};
		let name = line.split(char::is_whitespace).next().unwrap_or(line);
		let mut commands = self.all_commands();
		if !commands.iter().any(|command| command.name == name) {
			commands.extend(self.unlisted(name));
		}
		commands
	}

	/// The command `name` where [`Self::all_commands`] has it under another
	/// name, or not, as it does nothing here: then with why.
	fn unlisted(&self, name: &str) -> Option<Command> {
		let agent = self.table();
		if let Some(command) = reference::find(agent, &format!("/{name}")) {
			let refusal = command.refusal(self.name(), self.told());
			let detail = refusal.unwrap_or_else(|| reference::summary(agent, command).into_owned());
			return Some(documented(name, command, detail));
		}
		let ours = if name == "setting" { "settings" } else { name };
		let (_, detail) = COMMANDS.iter().find(|(known, _)| *known == ours)?;
		let detail = stencil_i18n::tr!(*detail).into_owned();
		Some(Command { name: name.to_owned(), detail, ..Command::default() })
	}

	/// The agent whose table of commands ([`reference`]) holds here: the
	/// built-in one, not another under its id.
	pub(super) fn table(&self) -> &str {
		let agent = &self.launch.agent;
		if agent.source == Source::BuiltIn {
			&agent.id
		} else {
			""
		}
	}

	/// The agent's commands, but those the chat's own of the name do as well.
	/// What the ones Tern knows do is told in the user's language.
	fn their_commands(&self) -> Vec<Command> {
		let agent = self.table();
		let english = stencil_i18n::active_locale() == stencil_i18n::Locale::EN;
		let told = &self.transcript.session.commands;
		let commands = self.agent_commands().into_iter().zip(told);
		commands
			.filter_map(|((name, detail), told)| {
				let known = reference::find(agent, &format!("/{}", told.name));
				let hidden = name.starts_with('/');
				let ours = |line: &str| !line.starts_with("//");
				if known.is_some_and(|command| match command.here {
					Here::Tern(line) => hidden && ours(line),
					here => here == Here::Gone,
				}) {
					return None;
				}
				let hint = match &told.input {
					Some(acp::AvailableCommandInput::Unstructured(input)) => input.hint.trim(),
					_ => "",
				};
				let documented = known.map_or("", |command| command.args);
				let args = if hint.is_empty() { documented } else { hint };
				let words = match reference::words(args) {
					words if words.is_empty() => reference::words(documented),
					words => words,
				};
				Some(Command {
					name,
					detail: known
						.filter(|_| !english || detail.is_empty())
						.map_or(detail, |command| reference::summary(agent, command).into_owned()),
					value: None,
					args: args.to_owned(),
					words: owned(&words),
				})
			})
			.collect()
	}

	/// The words that can follow the chat's own command `name`, the session's
	/// among them.
	fn words(&self, name: &str) -> Vec<String> {
		let config = &self.transcript.session.config;
		let values = |category| {
			select_of(config, &category).map_or_default(|(_, select)| {
				let values = choices(select).into_iter();
				values.map(|choice| choice.value.0.to_string()).collect()
			})
		};
		match name {
			"effort" => {
				let mut levels: Vec<String> = values(acp::SessionConfigOptionCategory::ThoughtLevel);
				let modes = toggles(config).into_iter();
				let modes = modes.filter(|toggle| toggle.kind == Kind::Mode && !toggle.plain);
				for mode in modes.map(|toggle| toggle.command()) {
					if !levels.contains(&mode) {
						levels.push(mode);
					}
				}
				levels
			},
			"mode" => {
				let mut list: Vec<String> = match &self.session.modes {
					Some(modes) => modes
						.available_modes
						.iter()
						.map(|mode| mode.id.0.to_string())
						.collect(),
					None => values(acp::SessionConfigOptionCategory::Mode),
				};
				if self.has_synthetic_bypass() {
					list.push(super::BYPASS_MODE.to_owned());
				}
				list
			},
			name => owned(&reference::words(&args(name))),
		}
	}

	/// Local commands with their current values.
	fn our_commands(&self) -> Vec<Command> {
		let config = &self.transcript.session.config;
		let set = |category| select_of(config, &category).and_then(|(_, s)| current_name(s));
		let on_off = |on: bool| super::picker_toggle(on);
		let switches = self.switch_commands();
		let value = |name: &str| match name {
			"model" => self.active_model().map(str::to_owned),
			"mode" => self.active_mode().map(str::to_owned),
			"effort" | "thinking" => {
				set(acp::SessionConfigOptionCategory::ThoughtLevel).map(str::to_owned)
			},
			"agent" => Some(self.name().to_owned()),
			"precise" => Some(on_off(self.precise.on())),
			"context" => self
				.transcript
				.session
				.usage
				.as_ref()
				.filter(|usage| !self.transcript.session.outdated && usage.size > 0)
				.map(|usage| format!("{} / {}", view::compact(usage.used), view::compact(usage.size))),
			_ => switches
				.iter()
				.find(|(switch, ..)| switch == name)
				.map(|(.., on)| on_off(*on)),
		};
		let commands = self.local_commands().into_iter();
		commands
			.map(|(name, detail)| {
				let switch = switches.iter().any(|(switch, ..)| *switch == name);
				let words = if switch {
					owned(&["on", "off"])
				} else {
					self.words(&name)
				};
				let args = match args(&name) {
					args if args.is_empty() && !words.is_empty() => format!("[{}]", words.join("|")),
					args => args.into_owned(),
				};
				Command { value: value(&name), name, detail, args, words }
			})
			.collect()
	}

	/// Feeds the open log viewer the messages recorded since it was last
	/// fed; lets go of the traffic once it is closed.
	pub(super) fn refresh_log(&mut self) {
		let (Some(view), Some(client)) = (&mut self.agent.log_view, &self.agent.client) else {
			return;
		};
		if !self.overlays.contains(Traffic::KEY) {
			self.agent.log_view = None;
			return;
		}
		let (new, last) = client.traffic_since(view.after);
		view.after = last;
		if !new.is_empty() {
			self.overlays.feed(Traffic::KEY, Feed::TrafficAppend(new));
			// Host-served requests wake the loop without an event.
			self.screen.dirty = true;
		}
	}

	/// Writes the traffic, the agent's stderr tail and what `initialize`
	/// said to `<state dir>/logs/<agent>-<UTC time>.jsonl`, then says where.
	pub(super) fn export_log(&mut self) {
		let (messages, stderr) = match (&self.agent.client, &self.agent.last_run) {
			(Some(client), _) => (client.traffic_since(0).0, client.stderr_tail()),
			(None, Some(last)) => (last.traffic.clone(), last.stderr.clone()),
			(None, None) => (Vec::new(), Vec::new()),
		};
		let text = log_text(&messages, &stderr, self.agent.init.as_ref());
		let path = self
			.launch
			.state_dir
			.join("logs")
			.join(log_name(&self.launch.agent.id, Timestamp::now()));
		match write_log(&path, &text) {
			Ok(()) => {
				let text = stencil_i18n::tr!(
					"app_commands.saved_the_log_to",
					path = path.display().to_string()
				);
				match stencil_os::path::file_url(&path) {
					Some(url) => self.transcript.notice_link(Tone::Success, text, url),
					None => self.transcript.notice(Tone::Success, text),
				};
			},
			Err(err) => {
				tracing::warn!(%err, path = %path.display(), "exporting the ACP log failed");
				self.transcript.notice(
					Tone::Error,
					stencil_i18n::tr!(
						"app_commands.couldn_t_save_the_log_to",
						path = path.display().to_string(),
						error = err.to_string()
					),
				);
			},
		}
	}

	/// `/export [FILE]`: the conversation as Markdown, to `file` from the
	/// chat's folder, else to `<state dir>/exports`. Never over a file.
	fn export_chat(&mut self, file: &str) {
		let Some(text) = export::markdown(&self.transcript, self.name()) else {
			self.hint(stencil_i18n::tr!("app_commands.nothing_to_export"));
			return;
		};
		let title = self.transcript.session.title.as_deref();
		let name = export::file_name(title, self.name(), Timestamp::now());
		let path = if file.is_empty() {
			self.launch.state_dir.join("exports").join(name)
		} else if let Some(dir) = self.folder(file) {
			dir.join(name)
		} else {
			let file = Path::new(file);
			match file.strip_prefix("~").ok().zip(std::env::home_dir()) {
				Some((rest, home)) => home.join(rest),
				None => self.launch.cwd.join(file),
			}
		};
		let written = path
			.parent()
			.map_or(Ok(()), fs::create_dir_all)
			.and_then(|()| fs::File::create_new(&path))
			.and_then(|mut file| io::Write::write_all(&mut file, text.as_bytes()));
		let shown = path.display().to_string();
		match written {
			Ok(()) => {
				let text = stencil_i18n::tr!("app_commands.exported", path = shown);
				match stencil_os::path::file_url(&path) {
					Some(url) => self.transcript.notice_link(Tone::Success, text, url),
					None => self.transcript.notice(Tone::Success, text),
				};
			},
			Err(err) => {
				tracing::warn!(%err, path = %path.display(), "exporting the chat failed");
				self.transcript.notice(
					Tone::Error,
					stencil_i18n::tr!(
						"app_commands.not_exported",
						path = shown,
						error = err.to_string()
					),
				);
			},
		}
	}

	/// `command` needs a folder and `arg` is none.
	pub(super) fn no_folder(&mut self, command: &str, arg: &str) {
		let text = if arg.is_empty() {
			stencil_i18n::tr!("app_commands.needs_a_folder", command = command)
		} else {
			stencil_i18n::tr!("app_commands.no_such_folder", path = arg)
		};
		self.hint(text);
	}

	/// `/add-dir FOLDER`: the session reopens reaching it too.
	fn add_dir(&mut self, ui: &mut Ui, arg: &str) {
		if !self.takes_dirs() {
			let text = stencil_i18n::tr!("app_session.no_extra_dirs", agent = self.name());
			self.hint(text);
			return;
		}
		let Some(dir) = self.folder(arg).filter(|_| !arg.is_empty()) else {
			return self.no_folder("/add-dir", arg);
		};
		if dir == self.launch.cwd || self.launch.add_dirs.contains(&dir) {
			let path = dir.display().to_string();
			self.hint(stencil_i18n::tr!("app_commands.already_there", path = path));
			return;
		}
		let mut add_dirs = self.launch.add_dirs.clone();
		add_dirs.push(dir);
		self.relocate(ui, Place { cwd: self.launch.cwd.clone(), add_dirs });
	}

	/// `/remove-dir FOLDER`: the session reopens without it.
	pub(super) fn remove_dir(&mut self, ui: &mut Ui, dir: &Path) {
		let mut add_dirs = self.launch.add_dirs.clone();
		add_dirs.retain(|d| d != dir);
		if add_dirs.len() == self.launch.add_dirs.len() {
			let path = dir.display().to_string();
			self.hint(stencil_i18n::tr!("app_commands.not_added", path = path));
			return;
		}
		self.relocate(ui, Place { cwd: self.launch.cwd.clone(), add_dirs });
	}

	/// `/delete`: asks first.
	fn confirm_delete(&mut self) {
		let refusal = if !self.agent.can_delete() {
			Some(stencil_i18n::tr!("app_commands.can_t_delete", agent = self.name()))
		} else if self.prompts.turn.is_some() {
			Some(stencil_i18n::tr!("app_rewind.stop_the_turn_first").into_owned())
		} else if self.session.id.is_none() || self.opening_session() {
			Some(stencil_i18n::tr!("app_commands.no_session").into_owned())
		} else {
			None
		};
		if let Some(text) = refusal {
			self.hint(text);
			return;
		}
		let note = match self.launch.agent.id.as_str() {
			CLAUDE => Some(stencil_i18n::tr!("app_session.this_deletes_its_transcript").into_owned()),
			CODEX => {
				Some(stencil_i18n::tr!("app_session.codex_unarchive_brings_it_back").into_owned())
			},
			_ => None,
		};
		let title = self.transcript.session.title.clone();
		let keeps = self.launch.agent.id == CODEX;
		self.overlays.open(Delete::new(title, note, keeps));
	}

	/// The user confirmed `/delete`: a new session opens, then the old one is
	/// deleted, so a failure leaves the chat as it is.
	pub(super) fn delete_open(&mut self) {
		if self.prompts.turn.is_none() && !self.opening_session() {
			self.session.doomed = self.session.id.clone();
			self.new_session();
		}
	}

	/// `/restart`: the agent starts anew, reading its settings, skills and
	/// tools again, and the session reopens. Not while a turn runs: it would
	/// be lost.
	pub(super) fn restart_command(&mut self) {
		if self.prompts.turn.is_some() {
			self.hint(stencil_i18n::tr!("app_rewind.stop_the_turn_first"));
		} else if self.agent.install.is_some() {
			self.hint(stencil_i18n::tr!("app_commands.still_setting_up", agent = self.name()));
		} else if self.agent.client.is_some() {
			self.restart_agent();
		} else {
			self.restart();
		}
	}

	/// The settings page uses the same choices as the composer's menus,
	/// including agents still reporting separate model and mode lists.
	pub(super) fn setting_rows(&self) -> Vec<tern_sdk::ui::PrefsRow> {
		settings::session_rows(
			&self.transcript.session.config,
			self.active_model(),
			self.active_mode(),
			self.has_synthetic_bypass(),
		)
	}

	/// Pick from the current list, which can change while the page is open.
	pub(super) fn pick_setting(&mut self, id: &str) {
		match id {
			"model" => self.open_model(),
			"mode" => self.open_mode(),
			_ => {
				if let Some(id) = id.strip_prefix("option:")
					&& let Some(option) = self
						.transcript
						.session
						.config
						.iter()
						.find(|o| &*o.id.0 == id)
					&& let Some(picker) = Picker::values(option)
				{
					self.overlays.open(picker);
				}
			},
		}
	}

	/// The subagent roster.
	pub(super) fn open_roster(&mut self) {
		let roster = Roster::new(roster::rows(&self.transcript, &self.launch.cwd));
		self.overlays.open(roster);
	}

	/// Opens a child transcript without replacing the parent session.
	pub(super) fn view_child(&mut self, id: &str) {
		if let Some(child) = self.transcript.observed().find(|a| a.tool.id == id) {
			self.screen.child = Some((id.to_owned(), view::Main::child(child)));
			self.draft.escaped = None;
		}
		self.aside();
	}

	/// Return to the launch itself, including all enclosing task cards.
	pub(super) fn reveal(&mut self, ui: &mut Ui, id: &str) {
		self.screen.child = None;
		// A working subagent's card lists its steps; the calls themselves
		// show in its conversation.
		let within = self
			.transcript
			.tool(id)
			.and_then(|tool| tool.parent.as_deref())
			.and_then(|parent| {
				self
					.transcript
					.observed()
					.find(|agent| agent.tool.id == parent && !agent.tool.status.settled())
			})
			.filter(|_| self.transcript.observed().all(|agent| agent.tool.id != id))
			.map(|agent| agent.tool.id.clone());
		if let Some(call) = within {
			return self.view_child(&call);
		}
		if self.screen.hidden.tools {
			self.hide(view::Hidden { tools: false, ..self.screen.hidden });
		}
		for key in self.transcript.reveal_folds(id) {
			self.transcript.toggle(&key, false);
		}
		// The card shows unfolded before it is scrolled to.
		self.render(ui);
		let Some(node) = view::transcript::tool_node(&self.transcript, id) else {
			return;
		};
		if let Err(err) = ui.tern.reveal(ui.sf, &node, wire::RevealAt::Start) {
			tracing::warn!(%err, "revealing a subagent failed");
		}
	}

	/// The thought levels to pick from.
	fn open_effort(&mut self) {
		let config = &self.transcript.session.config;
		let picker = select_of(config, &acp::SessionConfigOptionCategory::ThoughtLevel)
			.and_then(|(option, _)| Picker::levels(option, &toggles(config)));
		match picker {
			Some(picker) => self.overlays.open(picker),
			None => {
				self.hint(stencil_i18n::tr!("app_commands.no_effort", agent = self.name()));
			},
		}
	}

	/// The mode picker: the session modes, else the mode option's values.
	pub(super) fn open_mode(&mut self) {
		let bypass = self.has_synthetic_bypass();
		let attach = |picker: Picker| {
			if bypass {
				picker.with_bypass(
					stencil_i18n::tr!("app_session.bypass_mode_about").into_owned(),
					self.session.bypass,
				)
			} else {
				picker
			}
		};
		if let Some(modes) = self
			.session
			.modes
			.as_ref()
			.filter(|m| m.available_modes.len() > 1 || (bypass && !m.available_modes.is_empty()))
		{
			let mut modes = modes.clone();
			if let Some(current) = &self.transcript.session.mode {
				modes.current_mode_id = acp::SessionModeId::new(current.as_str());
			}
			return self.overlays.open(attach(Picker::modes(&modes)));
		}
		match select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Mode)
			.and_then(|(option, _)| Picker::values(option))
		{
			Some(picker) => self.overlays.open(attach(picker)),
			None => {
				self.hint(stencil_i18n::tr!("app_commands.has_no_modes", agent = self.name()));
			},
		}
	}

	/// Alt+M: the next session mode, else the mode option's next value.
	pub(super) fn cycle_mode(&mut self) {
		let bypass = self.has_synthetic_bypass();
		if let Some(modes) = self
			.session
			.modes
			.as_ref()
			.filter(|m| m.available_modes.len() > 1 || (bypass && !m.available_modes.is_empty()))
		{
			if bypass {
				if self.session.bypass {
					let first = modes.available_modes[0].id.clone();
					return self.set_mode(first);
				}
				if self.transcript.session.mode.as_deref()
					== modes.available_modes.last().map(|m| &*m.id.0)
				{
					return self.enable_bypass();
				}
			}
			let id = next_mode(modes, self.transcript.session.mode.as_deref());
			return self.set_mode(id);
		}
		if bypass
			&& let Some((option, select)) =
				select_of(&self.transcript.session.config, &acp::SessionConfigOptionCategory::Mode)
		{
			let list: Vec<_> = choices(select)
				.into_iter()
				.filter(|v| &*v.value.0 != PERSISTENT)
				.collect();
			if !list.is_empty() {
				if self.session.bypass {
					let id = option.id.clone();
					let value = acp::SessionConfigOptionValue::value_id(list[0].value.clone());
					return self.set_config(id, value, By::User);
				}
				if list
					.last()
					.is_some_and(|last| last.value == select.current_value)
				{
					return self.enable_bypass();
				}
			}
		}
		self.cycle_option(&acp::SessionConfigOptionCategory::Mode);
	}

	/// The thought level chip: the next value, or the list of them when some
	/// have no place in the phone's menu.
	pub(super) fn press_effort(&mut self) {
		let found = select_of(
			&self.transcript.session.config,
			&acp::SessionConfigOptionCategory::ThoughtLevel,
		);
		match found.filter(|(_, select)| levels(select).is_none()) {
			Some((option, _)) => {
				if let Some(picker) = Picker::values(option) {
					self.overlays.open(picker);
				}
			},
			None => self.cycle_effort(),
		}
	}

	/// The phone's menu of thought levels: `level` by omp's name.
	pub(super) fn pick_effort(&mut self, level: &str) {
		let picked = select_of(
			&self.transcript.session.config,
			&acp::SessionConfigOptionCategory::ThoughtLevel,
		)
		.and_then(|(option, select)| {
			let choice = choices(select)
				.into_iter()
				.find(|choice| crate::config::level(choice) == Some(level))?;
			Some((option.id.clone(), choice.value.clone()))
		});
		if let Some((id, value)) = picked {
			self.set_config(id, acp::SessionConfigOptionValue::value_id(value), By::User);
		}
	}

	/// Shift+Tab or Alt+T: the thought level option's next value.
	pub(super) fn cycle_effort(&mut self) {
		self.cycle_option(&acp::SessionConfigOptionCategory::ThoughtLevel);
	}

	/// Steps the select option of `category` to its next value.
	fn cycle_option(&mut self, category: &acp::SessionConfigOptionCategory) {
		if let Some((id, value)) = next_value(&self.transcript.session.config, category) {
			self.set_config(id, acp::SessionConfigOptionValue::value_id(value), By::User);
		}
	}
}

/// The mode after `current` among `modes` (non-empty), wrapping; the first
/// when `current` isn't one of them.
pub(super) fn next_mode(
	modes: &acp::SessionModeState,
	current: Option<&str>,
) -> acp::SessionModeId {
	let list = &modes.available_modes;
	let at = list.iter().position(|m| Some(&*m.id.0) == current);
	let next = at.map_or_default(|i| (i + 1) % list.len());
	list[next].id.clone()
}

/// The select option of `category` in `config` and its value after the
/// current one, wrapping, but never [`PERSISTENT`]; `None` without one.
pub(super) fn next_value(
	config: &[acp::SessionConfigOption],
	category: &acp::SessionConfigOptionCategory,
) -> Option<(acp::SessionConfigId, acp::SessionConfigValueId)> {
	let (option, select) = select_of(config, category)?;
	let values = choices(select);
	let at = values
		.iter()
		.position(|v| v.value == select.current_value)?;
	let mut after = values.iter().cycle().skip(at + 1).take(values.len());
	let next = after.find(|v| &*v.value.0 != PERSISTENT)?;
	Some((option.id.clone(), next.value.clone()))
}
