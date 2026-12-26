//! A side question's note (`/btw`), as omp draws it: the question over its
//! answer in an accent-washed card (`omp.btw.note`), or one line once folded.

use tern_sdk::ui::{self, Actions, Node};

use super::Action;
use crate::{
	model::{Aside, AsideState},
	msg::Msg,
};

/// The note `aside` of entry `id`, keyed `key`.
pub fn node(aside: &Aside, id: u64, key: &str) -> Node<Msg> {
	if aside.folded {
		return ui::row()
			.key(key)
			.role("omp.btw.note.folded")
			.gap("sm")
			.align("center")
			.actions(Actions::new().click("btw-expand"))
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
			)
			.into();
	}
	let tool = |name: &str, act: &str, title: String, action: Action| {
		ui::icon(name)
			.key(act)
			.role("omp.btw.note.tool")
			.title(title.clone())
			.aria(title)
			.actions(Actions::new().click(act))
			.on_click(Msg::Transcript(action))
	};
	let mut tools = ui::row()
		.key("tools")
		.role("omp.btw.note.tools")
		.gap("xs")
		.align("center");
	if !aside.answer.trim().is_empty() {
		tools = tools.child(tool(
			"copy",
			"btw-copy",
			stencil_i18n::tr!("view_note.copy").into_owned(),
			Action::CopyAside(id),
		));
	}
	if aside.state == AsideState::Asking {
		tools = tools.child(tool(
			"stop",
			"btw-stop",
			stencil_i18n::tr!("view_note.stop").into_owned(),
			Action::StopAside(id),
		));
	}
	tools = tools.child(tool(
		"x",
		"btw-fold",
		stencil_i18n::tr!("view_note.fold").into_owned(),
		Action::FoldAside(id, true),
	));
	let mut turn = ui::col().key("turn").role("omp.btw.note.turn").gap("sm");
	turn = if aside.answer.trim().is_empty() {
		if aside.state == AsideState::Asking {
			turn.child(
				ui::text(ui::span(stencil_i18n::tr!("view_note.thinking")).style("dim"))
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
				.child(tools),
		)
		.child(turn);
	let status = match &aside.state {
		AsideState::Asking => Some(ui::text(vec![
			ui::span("●").style("accent").fx("pulse"),
			ui::span(format!(" {}", stencil_i18n::tr!("view_note.answering"))).style("accent"),
		])),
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
