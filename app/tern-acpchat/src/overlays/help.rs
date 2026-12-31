//! `?` (← Hermes `help.tsx`): the keyboard shortcuts in omp's hotkeys sheet
//! (`omp.overlay.hotkeys`). The commands have a reference of their own
//! ([`super::picker::Picker::commands`]), which `/` opens from here.

use serde_json::json;
use tern_sdk::{Key, Node, ui};

use crate::{
	msg::Msg,
	overlay::{Action, Button, Effect, Overlay, Step, actions_row},
};

/// The help sheet's key.
pub const KEY: &str = "help";

/// A group of shortcuts: its stable id, title key and `(keys, action)` rows.
type Group = (&'static str, &'static str, &'static [(&'static [&'static str], &'static str)]);

/// The shortcuts the chat handles, by group.
const HOTKEYS: &[Group] = &[
	("Editing", "overlays_help.editing", &[
		(&["enter", "ctrl+q"], "overlays_help.send_after_the_turn"),
		(&["ctrl+enter"], "overlays_help.steer"),
		(&["shift+enter", "alt+enter", "ctrl+j"], "overlays_help.new_line"),
		(&["up", "down"], "overlays_help.move_between_lines_browse_history"),
		(&["tab"], "overlays_help.accept_the_completion"),
		(&["@ tab"], "overlays_help.files_changed_in_git"),
		(&["!"], "overlays_help.run_a_shell_command"),
		(&["!!"], "overlays_help.run_one_only_you_see"),
		(&["alt+left", "alt+right", "alt+b", "alt+f"], "overlays_help.move_by_word"),
		(&["ctrl+a", "ctrl+e"], "overlays_help.start_end_of_line"),
		(&["ctrl+w", "alt+backspace"], "overlays_help.delete_word_backwards"),
		(&["ctrl+u"], "overlays_help.delete_to_start_of_line"),
		(&["alt+d"], "overlays_help.delete_word_forward"),
		(&["ctrl+k"], "overlays_help.delete_to_end_of_line"),
		(&["ctrl+y"], "overlays_help.paste_the_last_deleted_text"),
		(&["ctrl+z", "ctrl+_", "shift+ctrl+z"], "overlays_help.undo_redo"),
		(&["ctrl+v"], "overlays_help.paste_text_or_an_image"),
		(&["ctrl+r"], "overlays_help.search_prompt_history"),
		(&["ctrl+g"], "overlays_help.edit_in_an_editor"),
		(&["alt+shift+l"], "overlays_help.copy_the_line"),
		(&["alt+shift+c"], "overlays_help.copy_the_draft"),
	]),
	("Control", "overlays_help.control", &[
		(&["escape"], "overlays_help.close_the_completion_stop_the_turn"),
		(&["escape"], "overlays_help.clear_the_draft_twice"),
		(&["alt+m"], "overlays_help.switch_mode"),
		(&["alt+p"], "overlays_help.switch_model"),
		(&["ctrl+p"], "overlays_help.next_recent_model"),
		(&["shift+tab", "alt+t"], "overlays_help.change_thinking_level"),
		(&["ctrl+o"], "overlays_help.show_every_tool_output"),
		(&["ctrl+shift+o", "alt+shift+o"], "overlays_help.show_hide_tools"),
		(&["ctrl+t"], "overlays_help.show_hide_thinking"),
		(&["alt+shift+t"], "overlays_help.show_hide_the_to_do_list"),
		(&["f5", "alt+r"], "overlays_help.retry_the_failed_turn"),
		(&["alt+a"], "overlays_help.show_the_subagents"),
		(&["alt+up"], "overlays_help.edit_the_last_queued_prompt"),
		(&["?"], "overlays_help.show_shortcuts_empty_prompt"),
		(&["ctrl+c"], "overlays_help.clear_the_draft_stop_exit_twice"),
		(&["ctrl+d"], "overlays_help.exit_empty_prompt"),
	]),
];

/// The shortcuts sheet.
pub struct Help;

/// A key/action table.
fn table(rows: Vec<serde_json::Value>) -> Node<Msg> {
	let head = |key: &'static str| stencil_i18n::tr!(key).into_owned();
	ui::node("table")
		.key("table")
		.role("omp.hotkeys.table")
		.prop(
			"cols",
			// The sheet sizes the columns; a growing one never hides the other.
			json!([
				{"grow": 1, "head": head("overlays_help.key"), "id": "keys"},
				{"grow": 1, "head": head("overlays_help.action"), "id": "action"},
			]),
		)
		.prop("rows", rows)
}

impl Overlay for Help {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let keys = HOTKEYS.iter().map(|(id, title, rows)| {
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
					json!({"id": i.to_string(), "cells": {"keys": spans, "action": [{"t": stencil_i18n::tr!(action)}]}})
				})
				.collect();
			ui::section()
				.head(stencil_i18n::tr!(*title).into_owned())
				.key(format!("keys-{id}"))
				.role("omp.hotkeys.group")
				.child(table(rows))
		});
		ui::overlay()
			.anchor(ui::Anchor::Center)
			.head(stencil_i18n::tr!("overlays_help.shortcuts").into_owned())
			.size("lg")
			.modal(true)
			.key(KEY)
			.role("omp.overlay.hotkeys")
			.child(
				ui::col()
					.gap("lg")
					.key("body")
					.children(keys)
					.child(actions_row(KEY, &[
						Button {
							act:     "commands",
							label:   &stencil_i18n::tr!("reference.title"),
							keys:    &["/"],
							hint:    "/",
							primary: false,
						},
						Button {
							act:     "close",
							label:   &stencil_i18n::tr!("overlays_help.close"),
							keys:    &["escape"],
							hint:    "escape",
							primary: false,
						},
					])),
			)
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") || key.is("enter") || key.is("q") {
			Step::Close
		} else if key.typed() == Some("/") {
			Step::Finish(Effect::Reference)
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "close" => Step::Close,
			Action::Act(act) if act == "commands" => Step::Finish(Effect::Reference),
			_ => Step::Stay,
		}
	}
}
