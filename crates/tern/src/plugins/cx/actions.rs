//! Palette discovery and ordinary action dispatch shared with Carly.

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn actions_list_and_exact_labels_share_dispatch() {
		let settings = crate::settings::Settings {
			confirm_close: crate::settings::ConfirmClose::Never,
			..Default::default()
		};
		let mut app = Tern::new(crate::session::Session::new(settings, std::env::temp_dir(), true));
		let rows = list(&mut app, Some("new tab"));
		assert!(rows.iter().any(|row| row["id"] == "new_tab"));
		let row = list(&mut app, None)
			.into_iter()
			.find(|row| row["id"] == "new_tab")
			.unwrap();
		assert!(row["available"].is_boolean());
		assert!(row["keys"].is_array());
		let label = row["label"].as_str().unwrap();
		assert_eq!(run(&mut app, label).unwrap(), format!("Ran {label}."));
		assert!(
			run(&mut app, "not_registered")
				.unwrap_err()
				.starts_with("Unknown action")
		);
		assert!(keys().is_object());
	}

	#[test]
	fn actions_query_matches_all_words_without_matching_other_fields() {
		let row = json!({"id": "new_tab", "label": "New Tab", "group": "Tern",
			"icon": "secret"});
		assert!(matches(&row, "new tern"));
		assert!(matches(&row, ""));
		assert!(!matches(&row, "new missing"));
		assert!(!matches(&row, "secret"));
	}
}

use mlua::{UserData, UserDataMethods};
use serde_json::{Value, json};
use stencil_plugins::api::json::from_json;

use super::{Shared, borrow};
use crate::{
	session::file::Where,
	view::{Tern, commands::Command, keymap},
};

/// The scoped palette and keymap context.
pub(super) struct ActionsCx<'a> {
	/// The scoped window.
	pub(super) app: Shared<'a>,
}

impl UserData for ActionsCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("list", |lua, cx, query: Option<String>| {
			let mut app = borrow(&cx.app)?;
			from_json(lua, &Value::Array(list(&mut app, query.as_deref())))
		});
		methods.add_method("describe", |lua, cx, id: String| {
			let mut app = borrow(&cx.app)?;
			let row = list(&mut app, None)
				.into_iter()
				.find(|row| row["id"] == id)
				.ok_or_else(|| mlua::Error::runtime(format!("Unknown action `{id}`.")))?;
			from_json(lua, &row)
		});
		methods.add_method("keys", |lua, _, ()| from_json(lua, &keys()));
		methods.add_method("run", |_, cx, id: String| {
			let mut app = borrow(&cx.app)?;
			run(&mut app, &id).map_err(mlua::Error::runtime)
		});
	}
}

/// The id prefix of a palette "New <title> block" row (`block:hello.counter`).
const BLOCK: &str = "block:";

/// Discovery retains unavailable rows and the direct tool's original fields.
pub(crate) fn rows(app: &Tern) -> Vec<Value> {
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
		for entry in host.catalog.ready() {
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
pub(crate) fn matches(row: &Value, query: &str) -> bool {
	let text = format!("{} {} {}", row["id"], row["label"], row["group"]).to_lowercase();
	query.split_whitespace().all(|word| text.contains(word))
}

/// Lists palette actions with current availability and effective bindings.
pub(crate) fn list(app: &mut Tern, query: Option<&str>) -> Vec<Value> {
	let available = crate::plugins::palette_commands(app);
	let map = keymap::current();
	let query = query.unwrap_or("").to_lowercase();
	rows(app)
		.into_iter()
		.filter(|row| matches(row, &query))
		.map(|mut row| {
			let id = row["id"].as_str().unwrap_or_default().to_owned();
			let bound: Vec<_> = id
				.parse::<keymap::Action>()
				.ok()
				.map_or_else(Vec::new, |action| map.keys(&action).map(keymap::spelled).collect());
			row["keys"] = json!(bound);
			row["available"] = json!(Command::from_id(&id).map_or_else(
				|| available.iter().any(|command| command.action == id) || row.get("chord").is_some(),
				|command| command.available(app)
			));
			if let Some(plugin) = id.strip_prefix("plugin.").and_then(|s| s.split('.').next()) {
				row["plugin"] = json!(plugin);
			}
			row
		})
		.collect()
}

/// Returns each effective chord's actions in focus-resolution priority order.
fn keys() -> Value {
	let map = keymap::current();
	let mut rows = serde_json::Map::new();
	for (chords, actions) in map.binds() {
		rows.insert(
			keymap::spelled(chords),
			json!(actions.iter().map(ToString::to_string).collect::<Vec<_>>()),
		);
	}
	Value::Object(rows)
}

/// Keeps the shortcut's named keymap actions beside shared palette dispatch.
pub(crate) fn shortcut(app: &mut Tern, name: &str) -> Result<(), String> {
	if !name.starts_with("plugin.")
		&& Command::from_id(name).is_none()
		&& name.parse::<keymap::Action>().is_ok()
	{
		return crate::view::keys::named(app, name).map_err(|error| error.to_string());
	}
	run(app, name).map(|_| ())
}

/// Runs an id or unique exact palette label through the ordinary handler.
pub(crate) fn run(app: &mut Tern, action: &str) -> Result<String, String> {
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
pub(crate) fn run_command(app: &mut Tern, id: &str) -> Result<String, String> {
	if let Some(command) = Command::from_id(id) {
		match command {
			Command::ClosePane => {
				if let Some(pane) = app.session.focus_id() {
					app.session.close_pane(pane);
				}
			},
			Command::CloseTab => {
				if app.session.tab().is_some() {
					app.session.close_tab(app.session.active);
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
