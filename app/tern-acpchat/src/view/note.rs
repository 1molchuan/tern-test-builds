//! A side question's note (`/btw`), as omp draws it: the question over its
//! answer in an accent-washed card (`omp.btw.note`), or one line once folded
//! (`omp.btw.note.folded`).

use tern_sdk::ui::{self, Actions, MenuItem, Node};

use super::Action;
use crate::{
	model::{Aside, AsideState},
	msg::Msg,
};

/// Something the note offers: a tool in its corner, and an entry of its
/// context and hold menus.
struct Tool {
	/// Its action name.
	act:    &'static str,
	/// Its icon.
	icon:   &'static str,
	/// Its name.
	label:  String,
	/// What it does.
	action: Action,
}

impl Tool {
	/// What the note `aside` of entry `id` offers.
	fn all(aside: &Aside, id: u64) -> Vec<Self> {
		let mut tools = Vec::with_capacity(3);
		if !aside.answer.trim().is_empty() {
			tools.push(Self {
				act:    "btw-copy",
				icon:   "copy",
				label:  stencil_i18n::tr!("view_note.copy").into_owned(),
				action: Action::CopyAside(id),
			});
		}
		if aside.state == AsideState::Asking {
			tools.push(Self {
				act:    "btw-stop",
				icon:   "stop",
				label:  stencil_i18n::tr!("view_note.stop").into_owned(),
				action: Action::StopAside(id),
			});
		}
		if !aside.folded {
			tools.push(Self {
				act:    "btw-fold",
				icon:   "x",
				label:  stencil_i18n::tr!("view_note.fold").into_owned(),
				action: Action::FoldAside(id, true),
			});
		}
		tools
	}

	/// The menus offering `tools`.
	fn menus(tools: &[Self]) -> Actions {
		tools.iter().fold(Actions::new(), |actions, tool| {
			let item = MenuItem::new(tool.act, tool.label.as_str()).icon(tool.icon);
			actions.menu(item.clone()).hold(item)
		})
	}

	/// Its icon in the note's corner.
	fn node(&self) -> Node<Msg> {
		ui::icon(self.icon)
			.key(self.act)
			.role("omp.btw.note.tool")
			.title(self.label.as_str())
			.aria(self.label.as_str())
			.actions(Actions::new().click(self.act))
			.on_click(Msg::Transcript(self.action.clone()))
			.into()
	}
}

/// The note `aside` of entry `id`, keyed `key`.
pub fn node(aside: &Aside, id: u64, key: &str) -> Node<Msg> {
	let tools = Tool::all(aside, id);
	let menus = Tool::menus(&tools);
	if aside.folded {
		let row = ui::row()
			.key(key)
			.role("omp.btw.note.folded")
			.gap("sm")
			.align("center")
			.title(stencil_i18n::tr!("view_note.show").into_owned())
			.actions(menus.click("btw-expand"))
			.on_click(Msg::Transcript(Action::FoldAside(id, false)))
			.child(ui::icon("chev-r").key("chev"))
			.child(
				ui::text(vec![
					ui::span("btw").style("accent"),
					ui::span("  "),
					ui::span(aside.question.as_str()),
				])
				.key("topic")
				.role("omp.btw.note.topic")
				.truncate("end")
				.prop("lines", 1),
			);
		return tools
			.into_iter()
			.fold(row, |row, tool| row.on_action(tool.act, Msg::Transcript(tool.action)))
			.into();
	}
	let mut turn = ui::col().key("turn").role("omp.btw.note.turn").gap("sm");
	turn = if aside.answer.trim().is_empty() {
		if aside.state == AsideState::Asking {
			turn.child(
				ui::text(ui::span(stencil_i18n::tr!("view_transcript.thinking")).style("dim"))
					.key("pending")
					.role("omp.btw.pending"),
			)
		} else {
			turn
		}
	} else {
		turn.child(
			ui::md(aside.answer.as_str())
				.key("answer")
				.stream(aside.state == AsideState::Asking),
		)
	};
	let mut note = ui::col()
		.key(key)
		.role("omp.btw.note")
		.gap("sm")
		.actions(menus)
		.child(
			ui::row()
				.key("head")
				.role("omp.btw.note.head")
				.gap("sm")
				.align("start")
				.child(
					ui::text(ui::span("btw").style("accent"))
						.key("tag")
						.role("omp.btw.note.tag"),
				)
				.child(
					ui::md(aside.question.as_str())
						.key("question")
						.role("omp.btw.note.question"),
				)
				.child(
					ui::row()
						.key("tools")
						.role("omp.btw.note.tools")
						.gap("xs")
						.align("center")
						.children(tools.iter().map(Tool::node)),
				),
		)
		.child(turn);
	for tool in tools {
		note = note.on_action(tool.act, Msg::Transcript(tool.action));
	}
	let status = match &aside.state {
		AsideState::Asking => {
			let doing = aside.call.as_ref().map_or_else(
				|| stencil_i18n::tr!("view_note.answering"),
				|(_, title)| title.as_str().into(),
			);
			Some(ui::text(vec![
				ui::span("●").style("accent").fx("pulse"),
				ui::span(format!(" {doing}")).style("accent"),
			]))
		},
		AsideState::Failed(why) => Some(ui::text(ui::span(why.as_str()).style("error"))),
		AsideState::Stopped => {
			Some(ui::text(ui::span(stencil_i18n::tr!("view_note.stopped")).style("dim")))
		},
		AsideState::Done => None,
	};
	if let Some(status) = status {
		note = note.child(
			status
				.key("status")
				.role("omp.btw.note.status")
				.wrap("word"),
		);
	}
	if let Some(left) = &aside.left {
		note = note.child(
			ui::text(ui::span(left.as_str()).style("dim"))
				.key("left")
				.role("omp.btw.note.status")
				.wrap("word"),
		);
	}
	note.into()
}
