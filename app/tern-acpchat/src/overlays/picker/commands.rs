//! The command reference (`/help`): what can be typed in the chat by what it
//! is for, with what to know of the highlighted one beside the list. Enter
//! puts it in the composer, where its arguments follow.
//!
//! A built-in agent's commands are those of its table ([`reference`]), among
//! them, dimmed, the ones only its own interface has. Tern's commands follow
//! and then what the agent told the chat of, where the table has none of the
//! name: skills, and commands the user made.

use std::borrow::Cow;

use serde_json::{Value, json};
use stencil_acp::catalog::{Agent, Source};
use stencil_textbuf::fuzzy::{self, Ranked};
use tern_sdk::{Node, ui};

use super::{Kind, Pick, Picker, Row, action, fact};
use crate::{
	msg::Msg,
	overlays::completion::Command,
	reference::{self, Group, Here},
};

/// The key of the command reference.
const COMMANDS: &str = "commands";
/// The part of Tern's own commands.
const TERN: &str = "Tern";

/// The command reference's state.
#[derive(Default)]
pub(super) struct Commands {
	/// The agent whose table its rows are from; empty without one.
	agent:            String,
	/// The agent's name.
	name:             String,
	/// The part that shows alone.
	pub(super) scope: Option<String>,
	/// The rows that do nothing here, and why.
	refused:          Vec<(String, String)>,
	/// The command of Tern's that does what a row's does, or is it, with what
	/// it takes.
	ours:             Vec<(String, String)>,
}

/// What `line` is typed as, before its arguments: up to a name to fill in
/// (`/<skill>`), where the completion goes on.
fn typed(line: &str) -> String {
	let bare = line.trim_end_matches(['…', ' ']);
	match bare.split_once('<') {
		Some((head, _)) => head.to_owned(),
		// A mark (`@`, `/mcp:`) runs into what follows.
		None if bare.ends_with(char::is_alphanumeric) => format!("{bare} "),
		None => bare.to_owned(),
	}
}

/// Those of `rows` that `query` finds, with the characters of the name it
/// marks: the ones it is in the name of, best first, then those that tell of
/// each of its words.
pub(super) fn found<'r>(rows: impl Iterator<Item = &'r Row>, query: &str) -> Vec<Ranked<&'r Row>> {
	let rows: Vec<&Row> = rows.collect();
	let mut found = fuzzy::rank(rows.iter().copied(), query, |row| row.label.as_str());
	let words = stencil_i18n::search_key(query);
	let tells = |row: &Row| {
		let text = format!("{} {}", row.detail.as_deref().unwrap_or_default(), row.search);
		let text = stencil_i18n::search_key(&text);
		words.split_whitespace().all(|word| text.contains(word))
	};
	let named: Vec<&str> = found.iter().map(|hit| hit.item.id.as_str()).collect();
	let rest: Vec<_> = rows
		.into_iter()
		.filter(|row| !named.contains(&row.id.as_str()) && tells(row))
		.map(|item| Ranked { item, hits: Vec::new() })
		.collect();
	found.extend(rest);
	found
}

/// The icon of part `part` in the scope column.
pub(super) fn icon(part: &str) -> &'static str {
	let known = Group::ALL.into_iter().find(|group| group.label() == part);
	match known {
		Some(group) => group.icon(),
		None if part == TERN => "tern",
		None => "skill",
	}
}

impl Commands {
	/// Why `row` can't be picked, when it does nothing here.
	pub(super) fn refusal(&self, row: &str) -> Option<&str> {
		let refused = self.refused.iter().find(|(id, _)| id == row);
		refused.map(|(_, why)| why.as_str())
	}

	/// The actions besides picking and Close.
	pub(super) fn actions(&self, selected: Option<&str>, actions: &mut Vec<Value>) {
		if let Some(why) = selected.and_then(|id| self.refusal(id)) {
			actions[0]["disabled"] = json!(why);
		}
		actions.push(action("shortcuts", &["?"], &stencil_i18n::tr!("overlays_help.shortcuts")));
	}

	/// What there is to know of the command in `row`: what it does, how it is
	/// typed, what it does here where that is something else, and where it is
	/// documented.
	pub(super) fn about(&self, row: &Row) -> Vec<Node<Msg>> {
		// Tern's own of the name goes before the agent's.
		let known = reference::find(&self.agent, &row.id);
		let known = known.filter(|_| row.group.as_deref() != Some(TERN));
		let mut nodes = vec![
			ui::text(row.label.as_str())
				.key("name")
				.role("omp.picker.title")
				.into(),
		];
		let mut text = row.detail.clone().unwrap_or_default();
		if let Some(about) = known.and_then(|command| reference::about(&self.agent, command)) {
			text = format!("{text}\n\n{about}");
		}
		if !text.trim().is_empty() {
			nodes.push(ui::md(text).key("about").into());
		}
		let mut facts = Vec::new();
		let code = |text: &str| json!([{"t": text, "s": "code"}]);
		match (self.ours.iter().find(|(id, _)| *id == row.id), known) {
			// Of the same name, there is only its arguments to tell.
			(Some((_, line)), _) if *line == row.id => {},
			(Some((_, line)), _) if line.split(' ').next() == Some(&row.id) => {
				facts.push(fact("reference.usage", code(line)));
			},
			(Some((_, line)), _) => facts.push(fact("reference.here", code(line))),
			(None, Some(command)) if !command.args.is_empty() => {
				// `@file`, but `/goal objective`.
				let apart = command.name.ends_with(|c: char| c.is_ascii_alphanumeric());
				let usage = [command.name, if apart { " " } else { "" }, command.args].concat();
				facts.push(fact("reference.usage", code(&usage)));
			},
			_ => {},
		}
		let aliases = known.map_or(&[][..], |command| command.aliases);
		if !aliases.is_empty() {
			facts.push(fact("reference.aliases", code(&aliases.join("  "))));
		}
		if let Some(why) = self.refusal(&row.id) {
			facts.push(fact("reference.here", why));
		}
		if !facts.is_empty() {
			nodes.push(ui::kv().key("facts").prop("items", facts).into());
		}
		if let Some(url) = known
			.map(|command| command.docs)
			.filter(|url| !url.is_empty())
		{
			let label = stencil_i18n::tr!("reference.docs", agent = self.name.as_str());
			let link = ui::span(label).style("link").href(url);
			nodes.push(ui::text(link).key("docs").into());
		}
		nodes
	}
}

impl Picker {
	/// The reference of what can be typed in a chat with `agent`: `ours`,
	/// Tern's commands, and `theirs`, those it told the chat of. What Tern has
	/// no command for does nothing in the session once one is `open`. It opens
	/// on what `query` finds.
	pub fn commands(
		agent: &Agent,
		ours: &[Command],
		theirs: &[Command],
		open: bool,
		query: &str,
	) -> Self {
		let mut picker = Self::new(
			COMMANDS,
			stencil_i18n::tr!("reference.title").into_owned(),
			"help",
			"reference.noun",
		);
		picker.verb = "reference.insert";
		let table = match agent.source {
			Source::BuiltIn => reference::commands(&agent.id),
			_ => &[],
		};
		let mut commands = Commands { name: agent.name.clone(), ..Commands::default() };
		if !table.is_empty() {
			commands.agent.clone_from(&agent.id);
		}
		// What it is set to now.
		let value = |row: &mut Row, command: &Command| {
			if let Some(value) = &command.value {
				row.facts.insert("value".into(), json!(value));
			}
		};
		let named = |list: &'_ [Command], name: &str| {
			let name = name.strip_prefix('/')?;
			list.iter().find(|command| command.name == name).cloned()
		};
		// Tern's own of the name runs, whatever the agent's does.
		let covered = |command: &reference::Command| {
			!matches!(command.here, Here::Tern(_)) && named(ours, command.name).is_some()
		};
		let told = || {
			let told = theirs.iter();
			told.map(|command| command.name.trim_start_matches('/'))
		};
		// Whether Tern's command that `line` is typed with isn't offered.
		let lacks = |line: &str| {
			let name = line.split([' ', '…']).next().unwrap_or(line);
			let known = named(ours, name).or_else(|| named(theirs, name));
			open && name.starts_with('/') && !name.starts_with("//") && known.is_none()
		};
		for group in Group::ALL {
			let mut rows = Vec::new();
			let mut table = table.iter().filter(|command| command.group == group);
			while let Some(command) = table.find(|command| !covered(command)) {
				let known = named(ours, command.name).or_else(|| named(theirs, command.name));
				let pick = match command.here {
					Here::Tern(line) if lacks(line) => {
						let name = command.name.trim_start_matches('/');
						let why = stencil_i18n::tr!("reference.not_now", name = name);
						commands.refused.push((command.name.to_owned(), why));
						Pick::Told
					},
					Here::Tern(line) => {
						let bare = line.trim_end_matches(['…', ' ']);
						let takes = named(ours, bare).filter(|_| line != bare);
						let args = takes.map_or_default(|takes| takes.args);
						let line = format!("{bare} {args}").trim_end().to_owned();
						// What follows it stays in the composer, which Tern's own
						// would take for its argument.
						let own = line == bare && !command.args.is_empty();
						commands.ours.push((command.name.to_owned(), line));
						Pick::Prompt(typed(if own { command.name } else { bare }))
					},
					_ => match command.refusal(&agent.name, told()) {
						Some(why) => {
							commands.refused.push((command.name.to_owned(), why));
							Pick::Told
						},
						None => Pick::Prompt(typed(command.name)),
					},
				};
				let mut row = Row::new(command.name, command.name, pick);
				row.detail = Some(reference::summary(&agent.id, command).into_owned());
				row.group = Some(group.label().into_owned());
				let about = reference::about(&agent.id, command);
				let about = about.unwrap_or_default();
				row.search = format!("{} {} {about}", group.label(), command.aliases.join(" "));
				if let Some(known) = known {
					value(&mut row, &known);
				}
				rows.push(row);
			}
			// Those that work here first.
			rows.sort_by_key(|row| matches!(row.pick, Pick::Told));
			picker.rows.append(&mut rows);
		}
		let own = if table.is_empty() {
			Cow::Borrowed(agent.name.as_str())
		} else {
			stencil_i18n::tr!("reference.group_own")
		};
		for (group, list) in [(TERN, ours), (&*own, theirs)] {
			for command in list {
				// A skill of Codex's is typed as it is called (`$imagegen`).
				let mark = if command.name.starts_with('$') {
					""
				} else {
					"/"
				};
				let name = format!("{mark}{}", command.name);
				let mut known = table.iter().filter(|known| known.is(&name));
				if known.any(|known| group != TERN || !covered(known)) {
					continue;
				}
				if group == TERN && !command.args.is_empty() {
					let line = format!("{name} {}", command.args);
					commands.ours.push((name.clone(), line));
				}
				let mut row = Row::new(name.as_str(), name.as_str(), Pick::Prompt(typed(&name)));
				row.detail = Some(command.detail.clone()).filter(|detail| !detail.is_empty());
				row.group = Some(group.to_owned());
				value(&mut row, command);
				picker.rows.push(row);
			}
		}
		if picker.rows.iter().any(|row| !row.facts.is_empty()) {
			picker.columns = vec![json!({"format": "dim", "id": "value"})];
		}
		picker.kind = Kind::Commands(Box::new(commands));
		query.clone_into(&mut picker.query);
		picker
	}
}
