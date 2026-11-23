//! Palette discovery and ordinary action dispatch: Carly's `actions` and
//! `run_command` tools and `cx.actions`.

use serde_json::{Value, json};

use crate::{
	session::file::Where,
	view::{Tern, commands::Command},
};

/// The id prefix of a palette "New <title> block" row (`block:hello.counter`).
const BLOCK: &str = "block:";

/// Discovery retains unavailable rows and the direct tool's original fields.
pub fn rows(app: &Tern) -> Vec<Value> {
	let mut rows: Vec<_> = Command::ALL
		.into_iter()
		.map(|command| {
			json!({ "id": command.id(), "label": command.label(),
			"group": "Tern", "kind": "builtin" })
		})
		.collect();
	for command in app.plugins.commands() {
		rows.push(json!({ "id": command.action, "label": command.title,
			"group": command.group, "kind": "plugin", "icon": command.icon }));
	}
	// The palette's "New <title> block" rows for the current host's blocks.
	let s = &app.session;
	if let Some(host) = s.host(s.current_host()) {
		for entry in host.plugins.catalog.ready() {
			for block in entry.blocks.iter().filter(|block| block.palette) {
				rows.push(json!({ "id": format!("{BLOCK}{}.{}", entry.id, block.id),
					"label": format!("New {} block", block.title), "group": entry.name,
					"kind": "plugin", "icon": block.icon }));
			}
		}
	}
	for (chord, action) in app.plugins.binds() {
		if !rows
			.iter()
			.any(|row| row["id"].as_str() == Some(action.as_str()))
		{
			rows.push(json!({ "id": action, "label": action, "group": "Plugin keybinds",
				"kind": "plugin", "chord": chord }));
		}
	}
	rows
}

/// Matches every whitespace-separated word against id, label and group.
pub fn matches(row: &Value, query: &str) -> bool {
	let text = format!("{} {} {}", row["id"], row["label"], row["group"]).to_lowercase();
	query.split_whitespace().all(|word| text.contains(word))
}

/// Runs an id or unique exact palette label through the ordinary handler.
pub fn run(app: &mut Tern, action: &str) -> Result<String, String> {
	let rows = rows(app);
	let by_id = rows.iter().find(|row| row["id"].as_str() == Some(action));
	let matching: Vec<_> = rows
		.iter()
		.filter(|row| {
			row["label"]
				.as_str()
				.is_some_and(|label| label.eq_ignore_ascii_case(action))
		})
		.collect();
	let row = if let Some(row) = by_id {
		row
	} else {
		match matching.as_slice() {
			[row] => row,
			[] => {
				if crate::plugins::run_action(app, action) {
					return Ok(format!("Ran {action}."));
				}
				return Err(format!("Unknown action `{action}`. actions lists action ids."));
			},
			_ => return Err(format!("Ambiguous action label `{action}`; use its id.")),
		}
	};
	let id = row["id"].as_str().unwrap_or_default();
	if Command::from_id(id).is_some() {
		return run_command(app, id);
	}
	if let Some(kind) = id.strip_prefix(BLOCK) {
		let host = app.session.current_host();
		let opened = app
			.session
			.new_plugin_block(host, kind, Vec::new(), None, Where::Default);
		app.render();
		return match opened {
			Some(_) => Ok(format!("Ran {}.", row["label"].as_str().unwrap_or(id))),
			None => Err(format!("No Ready plugin here defines block type `{kind}`.")),
		};
	}
	if crate::plugins::run_action(app, id) {
		Ok(format!("Ran {}.", row["label"].as_str().unwrap_or(id)))
	} else {
		Err(format!("Action `{id}` is no longer registered."))
	}
}

/// Runs a builtin using Carly's noninteractive close semantics.
pub fn run_command(app: &mut Tern, id: &str) -> Result<String, String> {
	if let Some(command) = Command::from_id(id) {
		match command {
			Command::ClosePane => {
				if let Some(pane) = app.session.focus_id() {
					app.session.close_pane(pane);
				}
			},
			Command::CloseTab => {
				if app.session.tab().is_some() {
					app.session.close_tab(app.session.nav.active);
				}
			},
			Command::CloseSession => app.session.close_space(app.session.space),
			_ => command.run(app),
		}
		return Ok(format!("Ran {}.", command.label()));
	}
	let ids: Vec<_> = Command::ALL
		.into_iter()
		.map(|c| format!("{} ({})", c.id(), c.label()))
		.collect();
	Err(format!("Unknown command `{id}`. Commands: {}", ids.join(", ")))
}
