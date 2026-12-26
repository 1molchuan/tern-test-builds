//! `/dirs`: the folders the session reaches, the chat's own first; `x`
//! removes one added with `/add-dir`.

use std::path::PathBuf;

use serde_json::json;
use tern_sdk::{Key, Node, ui};

use super::panel::short;
use crate::{
	msg::Msg,
	overlay::{Action, Effect, Overlay, Step, item_key},
	search,
};

/// The list's key.
pub const KEY: &str = "dirs";

/// The folder list.
pub struct Dirs {
	/// The chat's folder, then the added ones.
	dirs:     Vec<PathBuf>,
	/// The highlighted row.
	selected: usize,
}

impl Dirs {
	/// The list of `cwd` and the `added` folders.
	pub fn new(cwd: PathBuf, added: &[PathBuf]) -> Self {
		let mut dirs = vec![cwd];
		dirs.extend_from_slice(added);
		Self { dirs, selected: 0 }
	}

	fn remove(&self) -> Step {
		match self.dirs.get(self.selected) {
			Some(dir) if self.selected > 0 => Step::Finish(Effect::RemoveDir(dir.clone())),
			_ => Step::Stay,
		}
	}

	fn copy(&self) -> Step {
		match self.dirs.get(self.selected) {
			Some(dir) => Step::Finish(Effect::Copy(dir.display().to_string())),
			None => Step::Stay,
		}
	}
}

impl Overlay for Dirs {
	fn key(&self) -> &str {
		KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let items: Vec<_> = self
			.dirs
			.iter()
			.enumerate()
			.map(|(i, dir)| {
				// The name leads: a long path loses its end on a phone.
				let name = dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy();
				let mut item = json!({
					"id": i.to_string(),
					"label": name,
					"detail": short(dir),
					"icon": "folder",
				});
				if i == 0 {
					item["badges"] =
						json!([{"text": stencil_i18n::tr!("overlays_dirs.own"), "tone": "accent"}]);
				}
				item
			})
			.collect();
		let order: Vec<_> = (0..self.dirs.len()).map(|i| i.to_string()).collect();
		let mut actions = vec![
			json!({"id": "copy", "keys": ["enter"], "label": stencil_i18n::tr!("overlays_traffic.copy"), "primary": true}),
		];
		if self.selected > 0 {
			actions.push(
				json!({"id": "remove", "keys": ["x"], "label": stencil_i18n::tr!("overlays_dirs.remove")}),
			);
		}
		actions.push(json!({"end": true, "id": "close", "keys": ["esc"], "label": stencil_i18n::tr!("overlays_help.close")}));
		let on = |action: Action| Msg::Overlay(KEY.to_owned(), action);
		let mut picker = ui::picker()
			.key(KEY)
			.prop("title", stencil_i18n::tr!("overlays_dirs.title"))
			.prop("icon", "folder")
			.prop("layout", "rows")
			.prop("size", "md")
			.prop("state", "ready")
			.prop("focus", "list")
			.prop("items", items)
			.prop("order", order)
			.prop("total", self.dirs.len())
			.prop("selected", self.selected.to_string())
			.prop("actions", actions)
			.on_select(move |item| on(Action::Select(item.to_owned())))
			.on_activate(move |item| on(Action::Activate(item.to_owned())));
		for act in ["copy", "remove", "close"] {
			picker = picker.on_action_with(act, move |a| on(Action::Act(a.act.clone())));
		}
		picker.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			return Step::Close;
		}
		if key.is("enter") {
			return self.copy();
		}
		if key.is("x") {
			return self.remove();
		}
		let ids: Vec<_> = (0..self.dirs.len()).map(|i| i.to_string()).collect();
		let at = self.selected.to_string();
		if let Some(to) = search::move_selection(key, &ids, Some(&at)).and_then(|id| id.parse().ok())
		{
			self.selected = to;
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Select(item) | Action::Activate(item) => {
				if let Ok(at) = item_key(&item).parse() {
					self.selected = at;
				}
				Step::Stay
			},
			Action::Act(act) if act == "copy" => self.copy(),
			Action::Act(act) if act == "remove" => self.remove(),
			Action::Act(act) if act == "close" => Step::Close,
			_ => Step::Stay,
		}
	}
}
