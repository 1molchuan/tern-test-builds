//! Click to start a text box and type.

use glam::DVec2;
use stencil_ui::Cursor;

use super::{Gesture, Input};
use crate::{
	editor::Core,
	model::{Change, Kind, Op},
};

/// Click to start a text box and type.
#[derive(Debug, Default)]
pub struct TextTool {
	/// The press, page.
	press:   Option<DVec2>,
	created: bool,
}

impl Gesture for TextTool {
	fn down(&mut self, _core: &mut Core, input: Input<'_>) {
		self.press = Some(input.page);
	}

	fn moved(&mut self, _core: &mut Core, _input: Input<'_>) {}

	fn up(&mut self, core: &mut Core, input: Input<'_>) {
		if self.press.take().is_none() {
			return;
		}
		let existing = core.leaf_at(input.page).filter(|&id| {
			core
				.doc
				.shape(id)
				.is_some_and(|s| matches!(s.kind, Kind::Text(_)))
		});
		if let Some(id) = existing {
			core.set_selection(vec![id]);
			core.begin_edit(id, false);
			return;
		}
		let shape = core.new_text(input.page);
		let id = shape.id;
		core.mark();
		core.commit(Change::from(Op::Put(shape)));
		core.set_selection(vec![id]);
		core.begin_edit(id, true);
		self.created = true;
	}

	fn cancel(&mut self, _core: &mut Core) {
		self.press = None;
	}

	fn busy(&self) -> bool {
		self.press.is_some()
	}

	fn created(&mut self) -> bool {
		std::mem::take(&mut self.created)
	}

	fn cursor(&self, _core: &Core) -> Cursor {
		Cursor::Text
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		editor::tools::geo::tests::{core, drag, mouse, only},
		model::Text,
	};

	#[test]
	fn a_click_creates_an_empty_text_box_and_edits_it() {
		let mut core = core();
		let mut tool = TextTool::default();
		drag(&mut tool, &mut core, &[mouse(200.0, 100.0, 0.0), mouse(200.0, 100.0, 10.0)]);
		let shape = only(&core);
		let Kind::Text(Text { text, autosize, style, h, .. }) = &shape.kind else {
			panic!("a text box");
		};
		assert!(text.is_empty() && *autosize);
		assert_eq!(style.size, core.style.text.size);
		assert_eq!(shape.x, 200.0, "starts at the click");
		assert!((shape.y + h * 0.5 - 100.0).abs() < 1e-9, "its line centered on the click");
		let editing = core.editing.as_ref().expect("editing");
		assert_eq!(editing.id, shape.id);
		assert!(editing.fresh && editing.width.is_none());
		assert_eq!(core.selection, vec![shape.id]);
		assert!(tool.created());
	}

	#[test]
	fn a_click_on_a_text_box_edits_it() {
		let mut core = core();
		let mut shape = core.new_text(DVec2::new(100.0, 100.0));
		if let Kind::Text(t) = &mut shape.kind {
			t.text = "hello".into();
			t.w = 80.0;
		}
		let id = shape.id;
		core.commit(Change::from(Op::Put(shape)));
		core.mark();
		core.outbox.clear();
		let mut tool = TextTool::default();
		drag(&mut tool, &mut core, &[mouse(120.0, 100.0, 0.0), mouse(120.0, 100.0, 10.0)]);
		let editing = core.editing.as_ref().expect("editing");
		assert_eq!((editing.id, editing.fresh, editing.text.as_str()), (id, false, "hello"));
		assert!(core.outbox.is_empty(), "nothing created");
		assert!(!tool.created());
	}
}
