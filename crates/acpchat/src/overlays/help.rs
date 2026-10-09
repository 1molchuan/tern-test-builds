//! `/help` (← Hermes `help.tsx`): the keyboard shortcuts and every slash
//! command, local and the agent's, in omp's hotkeys sheet
//! (`omp.overlay.hotkeys`).

use serde_json::json;
use tern_sdk::{Key, Node, ui};

use crate::{
	msg::Msg,
	overlay::{Action, Button, Overlay, Step, actions_row},
};

/// The help sheet's key.
pub const KEY: &str = "help";

/// A group of shortcuts: its name and `(keys, action)` rows.
type Group = (&'static str, &'static [(&'static [&'static str], &'static str)]);

/// The shortcuts the chat handles, by group.
const HOTKEYS: &[Group] = &[
	("Editing", &[
		(&["enter"], "Send message"),
		(&["shift+enter", "alt+enter"], "New line"),
		(&["up", "down"], "Move between lines / browse history"),
		(&["tab"], "Accept the completion"),
		(&["alt+left", "alt+right", "alt+b", "alt+f"], "Move by word"),
		(&["ctrl+a", "ctrl+e"], "Start / end of line"),
		(&["ctrl+w", "alt+backspace"], "Delete word backwards"),
		(&["ctrl+u"], "Delete to start of line"),
		(&["alt+d"], "Delete word forward"),
		(&["ctrl+k"], "Delete to end of line"),
		(&["ctrl+y"], "Paste the last deleted text"),
		(&["ctrl+z", "shift+ctrl+z"], "Undo / redo"),
	]),
	("Control", &[
		(&["escape"], "Close the completion / stop the turn"),
		(&["shift+tab"], "Switch mode"),
		(&["alt+up"], "Edit the last queued prompt"),
		(&["ctrl+c"], "Clear the draft / stop / exit (twice)"),
		(&["ctrl+d"], "Exit (empty prompt)"),
	]),
];

/// The help sheet.
pub struct Help {
	/// Local commands, then the agent's: `(name, description)`.
	commands: Vec<(String, String)>,
	/// The agent's name, heading its commands.
	agent:    String,
	/// How many of `commands` are local.
	local:    usize,
}

impl Help {
	/// The sheet listing `local` commands and `agent`'s.
	pub fn new(local: Vec<(String, String)>, agent: &str, theirs: Vec<(String, String)>) -> Self {
		let count = local.len();
		let mut commands = local;
		commands.extend(theirs);
		Self { commands, agent: agent.to_owned(), local: count }
	}
}

/// A key/action table.
fn table(head: &str, rows: Vec<serde_json::Value>) -> Node<Msg> {
	ui::node("table")
		.key("table")
		.role("omp.hotkeys.table")
		.prop(
			"cols",
			json!([{"head": head, "id": "keys"}, {"grow": 1, "head": "Action", "id": "action"}]),
		)
		.prop("rows", rows)
}

impl Overlay for Help {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let keys = HOTKEYS.iter().map(|(group, rows)| {
			let rows = rows
				.iter()
				.enumerate()
				.map(|(i, (keys, action))| {
					let mut spans = Vec::new();
					for (j, k) in keys.iter().enumerate() {
						if j > 0 {
							spans.push(json!({"s": "dim", "t": " "}));
						}
						spans.push(json!({"s": "key", "t": k}));
					}
					json!({"id": i.to_string(), "cells": {"keys": spans, "action": [{"t": action}]}})
				})
				.collect();
			ui::section()
				.head(*group)
				.key(format!("keys-{group}"))
				.role("omp.hotkeys.group")
				.child(table("Key", rows))
		});
		let (local, theirs) = self.commands.split_at(self.local);
		let commands = [("Tern", local), (self.agent.as_str(), theirs)]
			.into_iter()
			.filter(|(_, list)| !list.is_empty())
			.map(|(group, list)| {
				let rows = list
					.iter()
					.enumerate()
					.map(|(i, (name, text))| {
						json!({
							"id": i.to_string(),
							"cells": {"keys": [{"s": "mono", "t": format!("/{name}")}], "action": [{"t": text}]},
						})
					})
					.collect();
				ui::section()
					.head(group)
					.key(format!("cmd-{group}"))
					.role("omp.hotkeys.group")
					.child(table("Command", rows))
			});
		ui::overlay()
			.anchor(ui::Anchor::Center)
			.head("Commands and shortcuts")
			.size("lg")
			.modal(true)
			.key(KEY)
			.role("omp.overlay.hotkeys")
			.child(
				ui::col()
					.gap("lg")
					.key("body")
					.children(keys)
					.children(commands)
					.child(actions_row(KEY, &[Button {
						act:     "close",
						label:   "Close",
						keys:    &["escape"],
						hint:    "escape",
						primary: false,
					}])),
			)
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("enter") || key.is("q") {
			Step::Close
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "close" => Step::Close,
			_ => Step::Stay,
		}
	}
}
