//! A session's new name, asked over the sessions picker (F2).

use stencil_acp::acp;
use tern_sdk::{Key, Node, ui};

use crate::{
	composer::{Composer, KeyResult},
	history::History,
	msg::Msg,
	overlay::{Action, Button, Effect, Overlay, Step, actions_row, msg},
};

/// The sheet's key.
const KEY: &str = "rename";

/// The sheet renaming a session.
pub struct Rename {
	/// The session.
	id:   acp::SessionId,
	/// Its name.
	name: Composer,
}

impl Rename {
	/// Renames session `id`, called `name` now.
	pub fn new(id: acp::SessionId, name: &str) -> Self {
		let mut field = Composer::new(History::default());
		field.set(name, None);
		Self { id, name: field }
	}

	/// Enter: the name typed, on one line. An emptied one gives a name given
	/// in Tern back for the agent's own.
	fn submit(&self) -> Step {
		let title = self
			.name
			.text
			.split_whitespace()
			.collect::<Vec<_>>()
			.join(" ");
		Step::Finish(Effect::RenameSession { id: self.id.clone(), title })
	}
}

impl Overlay for Rename {
	fn key(&self) -> &str {
		KEY
	}

	fn focus(&self, id: &str) -> Option<String> {
		Some(format!("{id}.body.field.name"))
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let buttons = [
			Button {
				act:     "cancel",
				label:   &stencil_i18n::tr!("overlays_auth.cancel"),
				keys:    &["escape"],
				hint:    "escape",
				primary: false,
			},
			Button {
				act:     "rename",
				label:   &stencil_i18n::tr!("overlays_picker.rename"),
				keys:    &["enter"],
				hint:    "enter",
				primary: true,
			},
		];
		ui::overlay()
			.anchor(ui::Anchor::Center)
			.head(stencil_i18n::tr!("overlays_picker.rename_session").into_owned())
			.size("sm")
			.modal(true)
			.key(KEY)
			.role("omp.overlay.ask")
			.child(
				ui::col()
					.gap("md")
					.key("body")
					.child(
						// The one-line field of omp's sheets.
						ui::col().key("field").role("omp.mcpAdd.field").child(
							ui::input()
								.key("name")
								.text(self.name.text.as_str())
								.cursor(self.name.cursor)
								.placeholder(stencil_i18n::tr!("overlays_picker.session_name").into_owned())
								.on_edit(|e| msg(KEY, Action::Edit(e.clone())))
								.on_undo(msg(KEY, Action::Undo)),
						),
					)
					.child(actions_row(KEY, &buttons)),
			)
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			return Step::Close;
		}
		match self.name.key(key) {
			KeyResult::Submit => self.submit(),
			KeyResult::Handled | KeyResult::Ignored => Step::Stay,
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Edit(edit) => self.name.edit(&edit),
			Action::Undo => self.name.undo(),
			Action::Act(act) if act == "rename" => return self.submit(),
			Action::Act(act) if act == "cancel" => return Step::Close,
			_ => {},
		}
		Step::Stay
	}

	fn paste(&mut self, text: &str) -> bool {
		let at = self.name.cursor;
		self.name.splice(at, at, text);
		true
	}
}
