//! `/delete`'s confirm, docked over the composer: Enter deletes the open
//! session, Esc keeps it.

use tern_sdk::{Key, Node, ui};

use crate::{
	msg::Msg,
	overlay::{Action, Effect, Overlay, Step, msg},
};

/// The confirm's key.
const KEY: &str = "delete-session";

/// The confirm.
pub struct Delete {
	/// The session's title.
	title: Option<String>,
	/// What deleting means for this agent, when known.
	note:  Option<String>,
	/// The agent archives what it is asked to delete (Codex).
	keeps: bool,
}

impl Delete {
	/// The confirm for the session named `title`; `keeps`: the agent only
	/// archives it.
	pub const fn new(title: Option<String>, note: Option<String>, keeps: bool) -> Self {
		Self { title, note, keeps }
	}
}

impl Overlay for Delete {
	fn key(&self) -> &str {
		KEY
	}

	fn docked(&self) -> bool {
		true
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let button = |act: &str, label: &str, key: &str| {
			ui::row()
				.align("center")
				.gap("xs")
				.key(act)
				.role("omp.btn")
				.on_click(msg(KEY, Action::Act(act.to_owned())))
				.child(ui::text(label).key("label"))
				.child(ui::kbd([key]).key("keys"))
		};
		let (question, confirm) = if self.keeps {
			(
				stencil_i18n::tr!("overlays_delete.archive_question"),
				stencil_i18n::tr!("overlays_picker.archive"),
			)
		} else {
			(
				stencil_i18n::tr!("overlays_delete.question"),
				stencil_i18n::tr!("overlays_delete.delete"),
			)
		};
		let mut body = ui::col().gap("md").key("body").child(
			ui::text(question.into_owned())
				.key("question")
				.role("omp.ask.question"),
		);
		if let Some(title) = &self.title {
			body = body.child(ui::text(title.as_str()).key("title").wrap("word"));
		}
		if let Some(note) = &self.note {
			body = body.child(
				ui::text(ui::span(note.as_str()).style("dim"))
					.key("note")
					.wrap("word"),
			);
		}
		ui::col()
			.key(KEY)
			.role("omp.overlay.ask")
			.child(body)
			.child(
				ui::row()
					.align("center")
					.gap("sm")
					.key("actions")
					.role("omp.actions")
					.child(ui::spacer().grow(1.0).key("fill"))
					.child(button("cancel", &stencil_i18n::tr!("overlays_auth.cancel"), "escape"))
					.child(button("delete", &confirm, "enter").tone(if self.keeps {
						"accent"
					} else {
						"error"
					})),
			)
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("enter") {
			Step::Finish(Effect::DeleteOpen)
		} else if key.is("escape") {
			Step::Close
		} else {
			Step::Stay
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) if act == "delete" => Step::Finish(Effect::DeleteOpen),
			Action::Act(act) if act == "cancel" => Step::Close,
			_ => Step::Stay,
		}
	}
}
