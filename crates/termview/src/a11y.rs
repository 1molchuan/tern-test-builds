//! The grid's cells for assistive technologies: the rows the painter draws
//! as one text window, one line per row, with the terminal cursor as its
//! caret ([`AccessibleContent`] on the rows element). Each draw only notes
//! whether what it shows changed; the text is built when an assistive
//! technology reads it.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_term::Run;
use stencil_ui::{
	AccessibleText, Document, NodeId, a11y::AccessibleContent, gfx, input::MAX_ACCESSIBLE_TEXT,
};

use crate::{
	look::{cell_starts, char_cols},
	paint::Frame,
};

/// What a grid shows assistive technologies, shared between the grid (which
/// notes each draw, [`Text::note`]) and its document (which reads it).
#[derive(Default)]
pub struct Text {
	/// What the cells' painter draws.
	frame:      Rc<RefCell<Frame>>,
	/// The rows element the painter draws into.
	el:         NodeId,
	/// How many of the frame's rows are the grid's (the rest are prompt
	/// bars and an IME composition drawn over them).
	rows:       Cell<usize>,
	/// The terminal cursor's (row, column) in the shown rows.
	caret:      Cell<Option<(u16, u16)>>,
	/// Bumped by every draw that changed what shows.
	generation: Cell<u64>,
}

impl Text {
	/// The text of `frame`, painted into `el`.
	pub fn new(frame: Rc<RefCell<Frame>>, el: NodeId) -> Self {
		Self { frame, el, ..Self::default() }
	}

	/// A draw left `rows` grid rows and the cursor at `caret`; `changed`
	/// when it changed the rows it shows.
	pub fn note(&self, rows: usize, caret: Option<(u16, u16)>, changed: bool) {
		if changed || self.rows.get() != rows || self.caret.get() != caret {
			self.rows.set(rows);
			self.caret.set(caret);
			self.generation.set(self.generation.get().wrapping_add(1));
		}
	}
}

impl AccessibleContent for Text {
	fn text(&self, doc: &Document) -> AccessibleText {
		let frame = self.frame.borrow();
		let rows = &frame.rows[..self.rows.get().min(frame.rows.len())];
		let caret = self.caret.get();
		let layout = doc.node(self.el).layout();
		let left = layout.border[3] + layout.padding[3];
		let top = layout.border[0] + layout.padding[0];
		let width = (layout.width - left - layout.border[1] - layout.padding[1]).max(0.0);
		let h = frame.metrics.map_or(0.0, |m| m.h);
		let mut text = String::new();
		let mut chars = 0;
		let mut at = None;
		let mut line_rects = Vec::with_capacity(rows.len());
		for (r, row) in rows.iter().enumerate() {
			let start = text.len() + usize::from(r > 0);
			if r > 0 {
				text.push('\n');
			}
			let col = caret
				.filter(|&(cr, _)| usize::from(cr) == r)
				.map(|(_, c)| c);
			let caret_at = line(row.runs.as_deref().unwrap_or_default(), col, &mut text);
			chars += text[start..].chars().count() + 1;
			if chars > MAX_ACCESSIBLE_TEXT {
				// Whole lines only: the window ends before this one.
				text.truncate(start.saturating_sub(1));
				break;
			}
			if let Some(byte) = caret_at {
				at = Some(start + byte);
			}
			#[expect(clippy::cast_precision_loss, reason = "a visible row index")]
			let y = frame.tops.get(r).copied().unwrap_or(r as f32 * h);
			line_rects.push(gfx::Rect::new(left, top + y, width, h));
		}
		let at = at.unwrap_or(0);
		AccessibleText { text, start_line: 0, selection: (at, at), line_rects }
	}

	fn generation(&self) -> u64 {
		self.generation.get()
	}
}

/// Appends the text of a row's `runs` to `out` (blank cells as spaces,
/// trailing blanks dropped); returns the byte in it of the cell at column
/// `caret`, the line kept up to it.
fn line(runs: &[Run], caret: Option<u16>, out: &mut String) -> Option<usize> {
	let start = out.len();
	let mut col = 0;
	let mut at = None;
	let mut starts = Vec::new();
	for run in runs {
		if let Some(c) = caret
			&& at.is_none()
			&& c < run.col
		{
			at = Some(out.len() - start + usize::from(c.saturating_sub(col)));
		}
		pad(out, run.col.saturating_sub(col));
		if let Some(c) = caret
			&& at.is_none()
			&& c < run.col.saturating_add(run.cols)
		{
			cell_starts(run, &mut starts);
			let cell = usize::from((c - run.col) / char_cols(run).unwrap_or(run.cols.max(1)));
			at = Some(out.len() - start + starts.get(cell).copied().unwrap_or(run.text.len()));
		}
		out.push_str(&run.text);
		col = run.col.saturating_add(run.cols);
	}
	if let Some(c) = caret
		&& at.is_none()
	{
		pad(out, c.saturating_sub(col));
		at = Some(out.len() - start);
	}
	let kept = out[start..].trim_end().len().max(at.unwrap_or(0));
	out.truncate(start + kept);
	at
}

/// Appends `n` spaces to `out`.
fn pad(out: &mut String, n: u16) {
	out.extend(std::iter::repeat_n(' ', usize::from(n)));
}

#[cfg(test)]
mod tests {
	use stencil_term::Screen;

	use super::*;

	/// The text of row 0 of a screen fed `input`, with the caret at
	/// column `caret`.
	fn row(input: &str, caret: Option<u16>) -> (String, Option<usize>) {
		let mut screen = Screen::new(20, 2);
		screen.feed(input.as_bytes());
		let mut out = String::new();
		let at = line(&screen.runs(0), caret, &mut out);
		(out, at)
	}

	#[test]
	fn a_row_reads_as_its_text_with_the_caret_where_the_cursor_is() {
		assert_eq!(row("$ ls", None), ("$ ls".to_owned(), None));
		assert_eq!(row("$ ", Some(2)), ("$ ".to_owned(), Some(2)), "kept up to the caret");
		assert_eq!(row("a\x1b[5Gb", Some(2)), ("a   b".to_owned(), Some(2)), "blank cells");
		assert_eq!(row("日本", Some(2)), ("日本".to_owned(), Some(3)), "a wide cell's text");
	}
}
