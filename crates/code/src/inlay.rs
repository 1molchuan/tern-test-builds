//! Inline inlay hints: muted type and parameter annotations rendered inside
//! code rows without disturbing logical caret or selection column mapping.

use stencil_textbuf::{Bias, ChangeSet};
use stencil_ui::Ui;

use crate::{CodeView, Document};

/// Kind of an inline inlay hint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InlayKind {
	/// Type annotation (e.g. `: usize`).
	Type,
	/// Parameter name annotation (e.g. `count:`).
	Parameter,
	/// Any other hint.
	#[default]
	Other,
}

impl InlayKind {
	/// Paint code stored in [`super::paint::RowInlay::kind`].
	#[must_use]
	pub const fn code(self) -> u8 {
		match self {
			Self::Type => 1,
			Self::Parameter => 2,
			Self::Other => 0,
		}
	}
}

/// One inline inlay hint anchored at a UTF-8 byte offset in the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHint {
	/// Document byte offset where the hint appears.
	pub byte:          usize,
	/// Display label text (e.g. `": usize"` or `"name:"`).
	pub label:         String,
	/// Hint kind (Type / Parameter / Other).
	pub kind:          InlayKind,
	/// Insert a leading space before the hint label.
	pub padding_left:  bool,
	/// Insert a trailing space after the hint label.
	pub padding_right: bool,
}

impl InlayHint {
	/// Formatted text rendered in cells (including optional padding spaces).
	#[must_use]
	pub fn display_text(&self) -> String {
		let mut out = String::with_capacity(self.label.len() + 2);
		if self.padding_left {
			out.push(' ');
		}
		out.push_str(&self.label);
		if self.padding_right {
			out.push(' ');
		}
		out
	}
}

/// A view's active inlay hints, sorted by byte offset and mapped through edits.
#[derive(Debug, Default)]
pub struct InlayHints {
	/// Sorted hints by `byte`.
	pub list: Vec<InlayHint>,
}

impl InlayHints {
	/// Replaces the hint list (sorted by byte offset; positions clamped to
	/// `len`).
	pub fn set(&mut self, mut list: Vec<InlayHint>, len: usize) {
		for h in &mut list {
			h.byte = h.byte.min(len);
		}
		list.retain(|h| !h.label.is_empty());
		list.sort_by_key(|h| h.byte);
		self.list = list;
	}

	/// Maps hint positions through an edit so hints stay anchored until
	/// refreshed.
	pub fn map(&mut self, changes: &ChangeSet) {
		for h in &mut self.list {
			h.byte = changes.map(h.byte, Bias::After);
		}
	}

	/// Clears all hints.
	pub fn clear(&mut self) {
		self.list.clear();
	}
}

impl CodeView {
	/// Replaces the view's inline inlay hints (empty clears them).
	pub fn set_inlay_hints<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		list: Vec<InlayHint>,
	) {
		self.catch_up(doc);
		self.inlays.set(list, doc.text.len());
		// Force row glyph re-placement so glyphs shift cleanly around hints.
		for row in &mut self.rows.frame.borrow_mut().rows {
			row.dirty = true;
		}
		self.layout(ui, doc);
	}

	/// Returns the view's current inlay hints.
	#[must_use]
	pub fn inlay_hints(&self) -> &[InlayHint] {
		&self.inlays.list
	}
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::ChangeSet;

	use super::*;
	use crate::paint::{Row, RowInlay};

	#[test]
	fn hints_follow_edits_before_them() {
		let mut hints = InlayHints::default();
		hints.set(
			vec![InlayHint {
				byte:          5,
				label:         ": i32".into(),
				kind:          InlayKind::Type,
				padding_left:  false,
				padding_right: false,
			}],
			20,
		);
		let cs = ChangeSet::insert(20, 0, "  ");
		hints.map(&cs);
		assert_eq!(hints.list[0].byte, 7);
	}

	#[test]
	fn visual_and_logical_column_mapping_stays_consistent() {
		let mut row = Row::default();
		// Logical line: `let x = foo(1);`
		// Hint 1 at logical col 5 (`: i32`, width 5) -> visual cols 5..10
		// Hint 2 at logical col 12 (`n: `, width 3)  -> visual cols 17..20
		row.inlays
			.push(RowInlay { col: 5, width: 5, text: ": i32".into(), kind: 1 });
		row.inlays
			.push(RowInlay { col: 12, width: 3, text: "n: ".into(), kind: 2 });

		// Glyphs at or after a hint shift right; caret right at a hint stays
		// before it.
		assert_eq!(row.visual_col_glyph(4), 4);
		assert_eq!(row.visual_col_caret(5), 5);
		assert_eq!(row.visual_col_glyph(5), 10);
		assert_eq!(row.visual_col_caret(6), 11);
		assert_eq!(row.visual_col_caret(12), 17);
		assert_eq!(row.visual_col_glyph(12), 20);
		assert_eq!(row.visual_col_caret(13), 21);

		// Pointer hit-testing maps visual columns back to exact logical columns.
		assert!((row.logical_col(3.5) - 3.5).abs() < 1e-6);
		// Clicking anywhere inside hint 1 (visual 5..10) snaps to logical col 5.
		assert!((row.logical_col(7.2) - 5.0).abs() < 1e-6);
		// Clicking after hint 1 (visual 11.0) maps to logical 6.0.
		assert!((row.logical_col(11.0) - 6.0).abs() < 1e-6);
		// Clicking inside hint 2 (visual 17..20) snaps to logical col 12.
		assert!((row.logical_col(18.5) - 12.0).abs() < 1e-6);
		// Clicking after hint 2 (visual 21.0) maps to logical 13.0.
		assert!((row.logical_col(21.0) - 13.0).abs() < 1e-6);
	}
}
