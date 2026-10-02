//! GFM tables: cells, Tab/⏎ movement and structural edits (plan §4.7.1).
//!
//! Structural edits rewrite only the rows they change, and in those rows
//! only pipes and padding: cell text is kept byte for byte. A table whose
//! pipes line up (column-aligned with padding) stays aligned: new cells are
//! padded to the column width, and typing in a cell uses up (or gives back)
//! its padding so the row's pipes stay put while there is room. An
//! unaligned table stays unaligned.

use std::ops::Range;

use stencil_markdown::{Align, BlockKind};
use stencil_textbuf::{EditKind, Selection, Transaction};

use super::{Ctx, LocalEdit, Pending, ix, replace};

/// One cell of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
	/// Between its pipes (local).
	pub outer:   Range<usize>,
	/// Its text without the padding around it (local; empty in the middle
	/// of an empty cell's padding).
	pub content: Range<usize>,
}

/// One row: its line and cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
	/// The line (local, no line ending).
	pub line:  Range<usize>,
	/// The cells in order.
	pub cells: Vec<Cell>,
}

/// A table's rows (header, delimiter, body) and layout facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
	/// Rows in order; `rows[1]` is the delimiter row.
	pub rows:     Vec<Row>,
	/// Whether rows start with a pipe (the header's style).
	pub leading:  bool,
	/// Whether rows end with a pipe.
	pub trailing: bool,
	/// Whether every row's pipes sit at the same columns.
	pub aligned:  bool,
}

/// The cells of `line` (local range): split at pipes outside code spans
/// and escapes.
fn row(src: &str, line: Range<usize>) -> (Row, bool, bool) {
	let bytes = src.as_bytes();
	let mut pipes = Vec::new();
	let mut k = line.start;
	while k < line.end {
		match bytes[k] {
			b'\\' => k += 2,
			b'`' => {
				let n = bytes[k..line.end]
					.iter()
					.take_while(|&&b| b == b'`')
					.count();
				let fence = &src[k..k + n];
				k += n;
				if let Some(close) = src[k..line.end].find(fence) {
					k += close + n;
				}
			},
			b'|' => {
				pipes.push(k);
				k += 1;
			},
			_ => k += 1,
		}
	}
	let text = &src[line.clone()];
	let lead_ws = text.len() - text.trim_start().len();
	let leading = pipes.first() == Some(&(line.start + lead_ws));
	let trail_ws = text.len() - text.trim_end().len();
	let trailing =
		pipes.len() > usize::from(leading) && pipes.last() == Some(&(line.end - trail_ws - 1));
	let mut bounds: Vec<usize> = Vec::with_capacity(pipes.len() + 2);
	if !leading {
		bounds.push(line.start);
	}
	for &p in &pipes {
		bounds.push(p);
	}
	if !trailing {
		bounds.push(line.end);
	}
	let mut cells = Vec::new();
	for w in bounds.windows(2) {
		let (a, b) = (w[0], w[1]);
		let a = if src.as_bytes().get(a) == Some(&b'|') {
			a + 1
		} else {
			a
		};
		let t = &src[a..b];
		let s = a + (t.len() - t.trim_start().len());
		let e = b - (t.len() - t.trim_end().len());
		let content = if s <= e {
			s..e
		} else {
			let mid = a + t.len().min(1);
			mid..mid
		};
		cells.push(Cell { outer: a..b, content });
	}
	(Row { line, cells }, leading, trailing)
}

/// The grid of table leaf `table`.
pub fn grid(ctx: &Ctx, table: u32) -> Option<Grid> {
	let BlockKind::Table { rows } = &ctx.block(table).kind else {
		return None;
	};
	let mut out = Vec::with_capacity(rows.len());
	let (mut leading, mut trailing) = (true, true);
	for (k, r) in rows.iter().enumerate() {
		let (row, l, t) = row(ctx.src, ix(r.start)..ix(r.end));
		if k == 0 {
			(leading, trailing) = (l, t);
		}
		out.push(row);
	}
	let cols = |r: &Row| -> Vec<usize> {
		r.cells
			.iter()
			.map(|c| ctx.src[r.line.start..c.outer.end].chars().count())
			.collect()
	};
	let first = out.first().map(cols);
	let aligned = out.len() > 1 && out.iter().all(|r| Some(cols(r)) == first);
	Some(Grid { rows: out, leading, trailing, aligned })
}

/// The table leaf and cell (row, column) holding local `at`.
pub fn cell_at(ctx: &Ctx, at: usize) -> Option<(u32, usize, usize)> {
	let table = ctx
		.leaf_at(at)
		.filter(|&l| matches!(ctx.block(l).kind, BlockKind::Table { .. }))?;
	let g = grid(ctx, table)?;
	for (r, row) in g.rows.iter().enumerate() {
		if at < row.line.start || at > row.line.end {
			continue;
		}
		for (c, cell) in row.cells.iter().enumerate() {
			if at <= cell.outer.end {
				return Some((table, r, c));
			}
		}
		return Some((table, r, row.cells.len().saturating_sub(1)));
	}
	None
}

/// Where Tab (⇧Tab: `back`) or ⏎ (`down`) goes from the caret in a table.
pub enum Move {
	/// To this local offset (the end of the cell's text).
	To(usize),
	/// Past the last cell: this edit adds a row and moves into it.
	Edit(Transaction),
}

/// Tab / ⇧Tab: the next or previous cell (skipping the delimiter row); Tab
/// past the last cell adds a row. ⏎ (`down`): the cell below; past the last
/// row, a new row.
pub fn step(ctx: &Ctx, sel: Selection, back: bool, down: bool) -> Option<Move> {
	let at = ctx.local(sel.head)?;
	let (table, r, c) = cell_at(ctx, at)?;
	let g = grid(ctx, table)?;
	let body: Vec<usize> = (0..g.rows.len()).filter(|&k| k != 1).collect();
	let ri = body.iter().position(|&k| k == r)?;
	let target = if down {
		body.get(ri + 1).map(|&nr| (nr, c))
	} else if back {
		if c > 0 {
			Some((r, c - 1))
		} else {
			ri.checked_sub(1)
				.map(|p| (body[p], g.rows[body[p]].cells.len().saturating_sub(1)))
		}
	} else if c + 1 < g.rows[r].cells.len() {
		Some((r, c + 1))
	} else {
		body.get(ri + 1).map(|&nr| (nr, 0))
	};
	match target {
		Some((nr, nc)) => {
			let cell = g.rows[nr].cells.get(nc)?;
			Some(Move::To(cell.content.end))
		},
		None if back => None,
		None => {
			let row = body.last().copied()?;
			let t = insert_row(ctx, sel, table, row, true)?;
			let caret = t.after.primary().head;
			// The new row's cell in the column we were in (first for Tab).
			let col = if down { c } else { 0 };
			let caret = cell_in_new_row(ctx, &g, row, col, caret);
			let mut t = t;
			t.after = stencil_textbuf::Selections::caret(caret);
			Some(Move::Edit(t))
		},
	}
}

/// The document offset of column `col`'s text in the row inserted after
/// `row` (its first cell's offset is `first`).
fn cell_in_new_row(ctx: &Ctx, g: &Grid, row: usize, col: usize, first: usize) -> usize {
	let widths = new_row_widths(ctx, g);
	let mut at = first;
	for w in widths.iter().take(col) {
		at += w + 3;
	}
	let _ = row;
	at
}

/// The padded width of each column's text in a new row (0 unaligned).
fn new_row_widths(ctx: &Ctx, g: &Grid) -> Vec<usize> {
	let head = &g.rows[0];
	head
		.cells
		.iter()
		.map(|c| {
			if g.aligned {
				ctx.src[c.outer.clone()].chars().count().saturating_sub(2)
			} else {
				0
			}
		})
		.collect()
}

/// A new empty row's text for `g`.
fn empty_row(ctx: &Ctx, g: &Grid) -> String {
	let widths = new_row_widths(ctx, g);
	let mut out = String::new();
	for (k, w) in widths.iter().enumerate() {
		if k > 0 || g.leading {
			out.push('|');
		}
		out.push(' ');
		out.push_str(&" ".repeat(*w));
		out.push(' ');
	}
	if g.trailing {
		out.push('|');
	}
	if !g.leading {
		out.remove(0);
	}
	out
}

/// Inserts an empty row above or below body/header row `row`; the caret
/// goes to its first cell.
pub fn insert_row(
	ctx: &Ctx,
	sel: Selection,
	table: u32,
	row: usize,
	below: bool,
) -> Option<Transaction> {
	let g = grid(ctx, table)?;
	let eol = ctx.style.eol;
	let text = empty_row(ctx, &g);
	// Never between the header and the delimiter row.
	let (at, ins, first) = if below || row == 0 {
		let r = if row == 0 { &g.rows[1] } else { &g.rows[row] };
		let at = r.line.end;
		let first_off = at + eol.len() + text.find(' ').map_or(0, |k| k + 1);
		(at, format!("{eol}{text}"), first_off)
	} else {
		let at = g.rows[row].line.start;
		(at, format!("{text}{eol}"), at + text.find(' ').map_or(0, |k| k + 1))
	};
	Some(ctx.tx(vec![(at..at, ins)], sel, Selection::caret(first), EditKind::Replace))
}

/// Deletes body row `row` (the header and delimiter rows stay).
pub fn delete_row(ctx: &Ctx, sel: Selection, table: u32, row: usize) -> Option<Transaction> {
	let g = grid(ctx, table)?;
	if row < 2 || row >= g.rows.len() {
		return None;
	}
	let line = g.rows[row].line.clone();
	let prev_end = g.rows[row - 1].line.end;
	let caret = g.rows[row - 1]
		.cells
		.first()
		.map_or(prev_end, |c| c.content.end);
	Some(ctx.tx(
		vec![(prev_end..line.end, String::new())],
		sel,
		Selection::caret(caret),
		EditKind::Replace,
	))
}

/// Inserts an empty column left or right of column `col`.
pub fn insert_col(
	ctx: &Ctx,
	sel: Selection,
	table: u32,
	col: usize,
	right: bool,
) -> Option<Transaction> {
	let g = grid(ctx, table)?;
	let mut edits: Vec<LocalEdit> = Vec::new();
	let mut caret = None;
	for (r, row) in g.rows.iter().enumerate() {
		let cell = row.cells.get(col)?;
		let text = if r == 1 { " --- " } else { "  " };
		// A new cell goes before the pipe ending `col`, or after the pipe
		// before it.
		let (at, ins) = if right {
			let at = cell.outer.end;
			if at < row.line.end || g.trailing {
				(at, format!("|{text}"))
			} else {
				(at, format!(" |{text}"))
			}
		} else {
			let at = cell.outer.start;
			if at > row.line.start || g.leading {
				(at, format!("{text}|"))
			} else {
				(at, format!("{text}| "))
			}
		};
		if r == 0 {
			caret = Some(at + if right { 2 } else { 1 });
		}
		edits.push((at..at, ins));
	}
	edits.sort_by_key(|e| e.0.start);
	let caret = caret?;
	Some(ctx.tx(edits, sel, Selection::caret(caret), EditKind::Replace))
}

/// Deletes column `col` (a table keeps at least one column).
pub fn delete_col(ctx: &Ctx, sel: Selection, table: u32, col: usize) -> Option<Transaction> {
	let g = grid(ctx, table)?;
	if g.rows[0].cells.len() < 2 {
		return None;
	}
	let mut edits: Vec<LocalEdit> = Vec::new();
	for row in &g.rows {
		let Some(cell) = row.cells.get(col) else {
			continue;
		};
		// The cell and the pipe after it (the one before it for the last).
		let range = if col + 1 < row.cells.len() {
			cell.outer.start..cell.outer.end + 1
		} else {
			cell.outer.start - 1..cell.outer.end
		};
		edits.push((range, String::new()));
	}
	// The caret goes to the header's first remaining cell.
	let head = &g.rows[0].cells;
	let caret = if col == 0 {
		head[1].content.start - (head[0].outer.len() + 1)
	} else {
		head[0].content.start
	};
	Some(ctx.tx(edits, sel, Selection::caret(caret), EditKind::Replace))
}

/// Sets column `col`'s alignment in the delimiter row, keeping its dashes.
pub fn set_align(
	ctx: &Ctx,
	sel: Selection,
	table: u32,
	col: usize,
	align: Option<Align>,
) -> Option<Transaction> {
	let g = grid(ctx, table)?;
	let cell = g.rows.get(1)?.cells.get(col)?;
	let text = &ctx.src[cell.content.clone()];
	let dashes = text.trim_matches(':').len().max(3);
	let width = text.len();
	let mut new = match align {
		Some(Align::Left) => format!(":{}", "-".repeat(dashes)),
		Some(Align::Center) => format!(":{}:", "-".repeat(dashes)),
		Some(Align::Right) => format!("{}:", "-".repeat(dashes)),
		None => "-".repeat(dashes),
	};
	// Aligned tables keep the delimiter cell's width.
	if g.aligned && new.len() < width {
		let fill = "-".repeat(width - new.len());
		let at = usize::from(new.starts_with(':'));
		new.insert_str(at, &fill);
	}
	let head = ctx.local(sel.head).unwrap_or(0);
	let delta = new.len() as isize - text.len() as isize;
	let map = |p: usize| {
		if p >= cell.content.end {
			(p as isize + delta) as usize
		} else {
			p
		}
	};
	let anchor = ctx.local(sel.anchor).unwrap_or(0);
	Some(ctx.tx(
		vec![(cell.content.clone(), new)],
		sel,
		Selection::new(map(anchor), map(head)),
		EditKind::Replace,
	))
}

/// Types `text` in a table cell (or, with empty `text`, deletes the selection
/// there).
///
/// The text is escaped for the cell, and in an aligned
/// table the cell's padding shrinks or grows so the row's pipes stay where
/// they are (while there is padding to give).
pub fn typed(ctx: &Ctx, sel: Selection, text: &str, pending: Pending) -> Option<Transaction> {
	let a = ctx.local(sel.start())?;
	let (table, r, c) = cell_at(ctx, a)?;
	let g = grid(ctx, table)?;
	let (mut edits, caret) = replace(ctx, sel.range(), text, pending, !text.is_empty())?;
	if g.aligned
		&& ctx
			.local(sel.end())
			.is_some_and(|b| cell_at(ctx, b).map(|x| (x.1, x.2)) == Some((r, c)))
	{
		let cell = &g.rows[r].cells[c];
		let delta: isize = edits
			.iter()
			.map(|(rg, t)| t.chars().count() as isize - ctx.src[rg.clone()].chars().count() as isize)
			.sum();
		let pad = cell.outer.end - cell.content.end;
		if delta > 0 && pad > 1 {
			let take = (delta as usize).min(pad - 1);
			edits.push((cell.outer.end - take..cell.outer.end, String::new()));
		} else if delta < 0 {
			edits.push((cell.outer.end..cell.outer.end, " ".repeat(delta.unsigned_abs())));
		}
		edits.sort_by_key(|e| e.0.start);
	}
	let kind = if text.is_empty() {
		EditKind::Delete
	} else {
		EditKind::Insert
	};
	Some(ctx.tx(edits, sel, Selection::caret(caret), kind))
}
