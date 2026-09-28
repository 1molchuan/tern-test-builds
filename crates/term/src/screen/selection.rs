//! Selection by characters, words and lines, and its text.

use super::Screen;
use crate::cell::{Cell, Width};

/// Characters that end a word besides whitespace.
const DELIMITERS: &str = ",│`|:\"'()[]{}<>";

/// A cell position with the line counted absolutely (see the module docs of
/// [`super`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Point {
	/// Absolute line number.
	line: u64,
	/// Column.
	col:  usize,
}

/// An inclusive range of cells in reading order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Selection {
	/// First selected cell.
	start: Point,
	/// Last selected cell.
	end:   Point,
}

impl Selection {
	/// The selection between two points in either order.
	fn new(a: Point, b: Point) -> Self {
		Self { start: a.min(b), end: a.max(b) }
	}

	/// Inclusive column span selected on absolute line `line` of `len` cells.
	pub(super) fn span(self, line: u64, len: usize) -> Option<(usize, usize)> {
		if line < self.start.line || line > self.end.line {
			return None;
		}
		let from = if line == self.start.line {
			self.start.col
		} else {
			0
		};
		let to = if line == self.end.line {
			self.end.col
		} else {
			usize::MAX
		};
		(from < len).then(|| (from, to.min(len - 1)))
	}
}

/// Whether `span` covers the cell at `col`, counting both halves of a wide
/// character when either is inside.
pub(super) fn covers(span: (usize, usize), cells: &[Cell], col: usize) -> bool {
	let inside = |col: usize| (span.0..=span.1).contains(&col);
	inside(col)
		|| match cells[col].width {
			Width::Narrow => false,
			Width::Wide => inside(col + 1),
			Width::Spacer => col > 0 && inside(col - 1),
		}
}

/// Word-selection character classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
	/// Whitespace (and cells past a line's end).
	Space,
	/// A delimiter: selected on its own.
	Delimiter,
	/// Part of a word.
	Word,
}

impl Screen {
	/// Selects the cells from `from` to `to` (visible (row, column), either
	/// order, both inclusive).
	pub fn select(&mut self, from: (u16, u16), to: (u16, u16)) {
		self.selection = Some(Selection::new(self.point(from), self.point(to)));
	}

	/// Selects the word (or whitespace run, or single delimiter) at the
	/// visible (row, column), following wrapped lines.
	pub fn select_word(&mut self, at: (u16, u16)) {
		let at = self.point(at);
		let class = self.class_at(at);
		let same = |screen: &Self, p: Point| class != Class::Delimiter && screen.class_at(p) == class;
		let mut start = at;
		while let Some(prev) = self.prev_point(start).filter(|&p| same(self, p)) {
			start = prev;
		}
		let mut end = at;
		while let Some(next) = self.next_point(end).filter(|&p| same(self, p)) {
			end = next;
		}
		self.selection = Some(Selection { start, end });
	}

	/// Selects the whole logical line (wrapped rows included) at visible
	/// `row`.
	pub fn select_line(&mut self, row: u16) {
		let at = self.point((row, 0)).line;
		let wrapped = |line: u64| self.line_at_abs(line).is_some_and(|l| l.wrapped);
		let mut start = at;
		while start > 0 && wrapped(start - 1) {
			start -= 1;
		}
		let mut end = at;
		while wrapped(end) && self.line_at_abs(end + 1).is_some() {
			end += 1;
		}
		self.selection = Some(Selection {
			start: Point { line: start, col: 0 },
			end:   Point { line: end, col: usize::MAX },
		});
	}

	/// Drops the selection.
	pub const fn clear_selection(&mut self) {
		self.selection = None;
	}

	/// The selected text: wrapped rows join without a newline, other rows end
	/// in one and lose their trailing blanks.
	#[must_use]
	pub fn selection_text(&self) -> Option<String> {
		let selection = self.selection?;
		let mut out = String::new();
		for abs in selection.start.line..=selection.end.line {
			let Some(line) = self.line_at_abs(abs) else {
				continue;
			};
			if let Some(span) = selection.span(abs, line.cells.len()) {
				for (col, cell) in line.cells.iter().enumerate() {
					if covers(span, &line.cells, col) {
						cell.push_text(&mut out);
					}
				}
			}
			if !line.wrapped {
				out.truncate(out.trim_end_matches(' ').len());
				if abs != selection.end.line {
					out.push('\n');
				}
			}
		}
		Some(out)
	}

	/// The absolute point of a visible (row, column), clamped to the grid.
	const fn point(&self, (row, col): (u16, u16)) -> Point {
		let row = if (row as usize) < self.rows {
			row as usize
		} else {
			self.rows - 1
		};
		let col = if (col as usize) < self.cols {
			col as usize
		} else {
			self.cols - 1
		};
		Point { line: self.abs_row(row), col }
	}

	/// The word class of the cell at `p`.
	fn class_at(&self, p: Point) -> Class {
		let Some(cell) = self.line_at_abs(p.line).and_then(|l| l.cells.get(p.col)) else {
			return Class::Space;
		};
		if cell.width == Width::Spacer {
			Class::Word
		} else if cell.ch.is_whitespace() {
			Class::Space
		} else if DELIMITERS.contains(cell.ch) {
			Class::Delimiter
		} else {
			Class::Word
		}
	}

	/// The cell before `p` in reading order, crossing only wrapped breaks.
	fn prev_point(&self, p: Point) -> Option<Point> {
		if p.col > 0 {
			return Some(Point { col: p.col - 1, ..p });
		}
		let line = p.line.checked_sub(1)?;
		let prev = self.line_at_abs(line)?;
		prev
			.wrapped
			.then_some(Point { line, col: prev.cells.len().checked_sub(1)? })
	}

	/// The cell after `p` in reading order, crossing only wrapped breaks.
	fn next_point(&self, p: Point) -> Option<Point> {
		let line = self.line_at_abs(p.line)?;
		if p.col + 1 < line.cells.len() {
			return Some(Point { col: p.col + 1, ..p });
		}
		(line.wrapped && self.line_at_abs(p.line + 1).is_some())
			.then_some(Point { line: p.line + 1, col: 0 })
	}
}
