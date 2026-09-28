//! The screen: an xterm-256color grid driven by escape sequences, with
//! scrollback, an alternate screen, a scrolled-back viewport and a selection.
//!
//! Rows scrolled off the top of the main screen (full-width region starting at
//! the first row) enter the scrollback; the alternate screen keeps none. Lines
//! are addressed internally by an absolute number — lines ever pushed to the
//! scrollback plus the grid row — so a selection stays on its text while
//! output scrolls it into history.

mod perform;
mod selection;

use std::collections::VecDeque;

use self::selection::Selection;
use crate::cell::{Attrs, Cell, Color, Line, Pen, Width};

/// Most scrollback lines kept for the main screen.
pub const SCROLLBACK: usize = 10_000;

/// A run of cells in one row sharing colors, attributes and selection state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
	/// The run's text (wide characters once, no text for their second cell).
	pub text:     String,
	/// Foreground color.
	pub fg:       Color,
	/// Background color.
	pub bg:       Color,
	/// Attributes; `INVERSE` is not applied to `fg`/`bg`.
	pub attrs:    Attrs,
	/// Whether the run is inside the selection.
	pub selected: bool,
	/// First grid column the run covers.
	pub col:      u16,
	/// Grid columns the run covers (wide characters count two).
	pub cols:     u16,
}

/// Independent DEC/ANSI modes.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools, reason = "each flag is an independent terminal mode")]
struct Modes {
	/// DECCKM: cursor keys send SS3 sequences.
	app_cursor:      bool,
	/// DECTCEM: the cursor is shown.
	show_cursor:     bool,
	/// Mode 2004: pastes are wrapped in `ESC [200~` … `ESC [201~`.
	bracketed_paste: bool,
	/// DECAWM: printing past the last column wraps.
	autowrap:        bool,
	/// DECOM: cursor addressing is relative to the scroll region.
	origin:          bool,
	/// IRM: printing shifts the rest of the row right.
	insert:          bool,
}

impl Default for Modes {
	fn default() -> Self {
		Self {
			app_cursor:      false,
			show_cursor:     true,
			bracketed_paste: false,
			autowrap:        true,
			origin:          false,
			insert:          false,
		}
	}
}

/// A G0/G1 character set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Charset {
	/// Plain ASCII.
	#[default]
	Ascii,
	/// DEC special graphics (line drawing).
	LineDrawing,
}

/// The cursor and the pen it prints with.
#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
	/// Grid row.
	row:          usize,
	/// Grid column.
	col:          usize,
	/// Colors and attributes for printed and erased cells.
	pen:          Pen,
	/// The last column was printed; the next character wraps first.
	wrap_pending: bool,
}

/// State saved by DECSC / mode 1048 / mode 1049.
#[derive(Clone, Copy, Debug)]
struct Saved {
	/// Cursor position, pen and pending wrap.
	cursor:   Cursor,
	/// Origin mode.
	origin:   bool,
	/// Designated G0/G1 sets.
	charsets: [Charset; 2],
	/// Which of G0/G1 is shifted in.
	shift:    usize,
}

/// The terminal screen model; feed it program output with [`Screen::feed`].
pub struct Screen {
	/// Escape-sequence parser state (kept between feeds).
	parser:     vte::Parser,
	/// Columns.
	cols:       usize,
	/// Rows.
	rows:       usize,
	/// The active grid: `rows` lines of `cols` cells.
	grid:       Vec<Line>,
	/// The main grid while the alternate screen is active.
	main_stash: Option<Vec<Line>>,
	/// Lines scrolled off the main screen, oldest first.
	history:    VecDeque<Line>,
	/// Lines ever pushed into `history` (the absolute number of grid row 0).
	pushed:     u64,
	/// How many lines the viewport is scrolled back (0 = live).
	offset:     usize,
	/// The cursor.
	cursor:     Cursor,
	/// Saved cursor for the main (0) and alternate (1) screens.
	saved:      [Option<Saved>; 2],
	/// First row of the scroll region.
	top:        usize,
	/// Last row of the scroll region (inclusive).
	bottom:     usize,
	/// Terminal modes.
	modes:      Modes,
	/// Tab stops per column.
	tabs:       Vec<bool>,
	/// Designated G0/G1 sets.
	charsets:   [Charset; 2],
	/// Which of G0/G1 is shifted in (SO/SI).
	shift:      usize,
	/// Window title (OSC 0/2).
	title:      String,
	/// Last printed character, for REP.
	last_char:  Option<char>,
	/// Current selection.
	selection:  Option<Selection>,
	/// Answers to queries (DA, DSR) waiting to be written to the program.
	replies:    Vec<u8>,
}

impl std::fmt::Debug for Screen {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Screen")
			.field("cols", &self.cols)
			.field("rows", &self.rows)
			.field("history", &self.history.len())
			.field("offset", &self.offset)
			.field("alt", &self.main_stash.is_some())
			.finish_non_exhaustive()
	}
}

impl Screen {
	/// An empty `cols`×`rows` screen (each at least 1).
	#[must_use]
	pub fn new(cols: u16, rows: u16) -> Self {
		let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
		Self {
			parser: vte::Parser::new(),
			cols,
			rows,
			grid: blank_grid(cols, rows),
			main_stash: None,
			history: VecDeque::new(),
			pushed: 0,
			offset: 0,
			cursor: Cursor::default(),
			saved: [None, None],
			top: 0,
			bottom: rows - 1,
			modes: Modes::default(),
			tabs: default_tabs(cols),
			charsets: [Charset::Ascii; 2],
			shift: 0,
			title: String::new(),
			last_char: None,
			selection: None,
			replies: Vec::new(),
		}
	}

	/// Parses program output into the screen.
	pub fn feed(&mut self, bytes: &[u8]) {
		let mut parser = std::mem::take(&mut self.parser);
		parser.advance(self, bytes);
		self.parser = parser;
	}

	/// Columns.
	#[must_use]
	pub const fn cols(&self) -> u16 {
		self.cols as u16
	}

	/// Rows.
	#[must_use]
	pub const fn rows(&self) -> u16 {
		self.rows as u16
	}

	/// Window title set by OSC 0/2 (empty until set).
	#[must_use]
	pub fn title(&self) -> &str {
		&self.title
	}

	/// Whether cursor keys use application mode (DECCKM).
	#[must_use]
	pub const fn app_cursor(&self) -> bool {
		self.modes.app_cursor
	}

	/// Whether the program asked for bracketed paste (mode 2004).
	#[must_use]
	pub const fn bracketed_paste(&self) -> bool {
		self.modes.bracketed_paste
	}

	/// Whether the alternate screen (full-screen programs) is active.
	#[must_use]
	pub const fn alt_screen(&self) -> bool {
		self.main_stash.is_some()
	}

	/// Lines in the scrollback.
	#[must_use]
	pub fn history_len(&self) -> usize {
		self.history.len()
	}

	/// How many lines the viewport is scrolled back into history (0 = live).
	#[must_use]
	pub const fn display_offset(&self) -> usize {
		self.offset
	}

	/// Scrolls the viewport `delta` lines back into history (negative:
	/// towards the live screen), clamped. No-op on the alternate screen.
	pub fn scroll_display(&mut self, delta: i32) {
		if self.alt_screen() {
			return;
		}
		let offset = self.offset as i64 + i64::from(delta);
		self.offset = offset.clamp(0, self.history.len() as i64) as usize;
	}

	/// The cursor's visible (row, column), or `None` when hidden or scrolled
	/// out of the viewport.
	#[must_use]
	pub fn cursor(&self) -> Option<(u16, u16)> {
		if !self.modes.show_cursor {
			return None;
		}
		let row = self.cursor.row + self.offset;
		(row < self.rows).then_some((row as u16, self.cursor.col as u16))
	}

	/// Visible row `row` (honouring the scroll offset) as attribute runs.
	/// Trailing default blanks outside the selection are omitted.
	#[must_use]
	pub fn runs(&self, row: u16) -> Vec<Run> {
		let row = usize::from(row);
		let Some(line) = self.visible_line(row) else {
			return Vec::new();
		};
		let span = self
			.selection
			.and_then(|s| s.span(self.abs_row(row), line.cells.len()));
		let selected =
			|col: usize| span.is_some_and(|span| selection::covers(span, &line.cells, col));
		let end = line
			.cells
			.iter()
			.enumerate()
			.rposition(|(col, cell)| !cell.is_default_blank() || selected(col))
			.map_or(0, |last| last + 1);
		let mut runs: Vec<Run> = Vec::new();
		for (col, cell) in line.cells[..end].iter().enumerate() {
			let selected = selected(col);
			match runs.last_mut() {
				Some(run)
					if run.fg == cell.pen.fg
						&& run.bg == cell.pen.bg
						&& run.attrs == cell.pen.attrs
						&& run.selected == selected =>
				{
					cell.push_text(&mut run.text);
					run.cols += 1;
				},
				_ => {
					let mut text = String::new();
					cell.push_text(&mut text);
					runs.push(Run {
						text,
						fg: cell.pen.fg,
						bg: cell.pen.bg,
						attrs: cell.pen.attrs,
						selected,
						col: col as u16,
						cols: 1,
					});
				},
			}
		}
		runs
	}

	/// Resizes the grid (no reflow). Rows cut from the top of the main screen
	/// go to the scrollback; the cursor stays on its text where possible.
	pub fn resize(&mut self, cols: u16, rows: u16) {
		let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
		if (cols, rows) == (self.cols, self.rows) {
			return;
		}
		let (cursor_row, cut) = fit_grid(&mut self.grid, cols, rows, self.cursor.row);
		self.cursor.row = cursor_row;
		let cut = if let Some(main) = &mut self.main_stash {
			let saved_row = self.saved[0].map_or(self.rows - 1, |s| s.cursor.row);
			fit_grid(main, cols, rows, saved_row).1
		} else {
			cut
		};
		for line in cut {
			self.push_history(line);
		}
		self.cols = cols;
		self.rows = rows;
		self.cursor.col = self.cursor.col.min(cols - 1);
		self.cursor.wrap_pending = false;
		for saved in self.saved.iter_mut().flatten() {
			saved.cursor.row = saved.cursor.row.min(rows - 1);
			saved.cursor.col = saved.cursor.col.min(cols - 1);
		}
		self.top = 0;
		self.bottom = rows - 1;
		self.tabs = default_tabs(cols);
		self.offset = self.offset.min(self.history.len());
		self.selection = None;
	}

	/// Takes the pending answers to terminal queries.
	pub(crate) fn take_replies(&mut self) -> Vec<u8> {
		std::mem::take(&mut self.replies)
	}

	/// The line shown at visible row `row`.
	fn visible_line(&self, row: usize) -> Option<&Line> {
		if row >= self.rows {
			return None;
		}
		if row < self.offset {
			self.history.get(self.history.len() - self.offset + row)
		} else {
			self.grid.get(row - self.offset)
		}
	}

	/// Absolute line number of visible row `row`.
	const fn abs_row(&self, row: usize) -> u64 {
		self.pushed + row as u64 - self.offset as u64
	}

	/// The line with absolute number `abs`, if still kept.
	fn line_at_abs(&self, abs: u64) -> Option<&Line> {
		let first = self.pushed - self.history.len() as u64;
		let index = usize::try_from(abs.checked_sub(first)?).ok()?;
		if index < self.history.len() {
			self.history.get(index)
		} else {
			self.grid.get(index - self.history.len())
		}
	}

	/// A blank cell in the current background.
	const fn blank(&self) -> Cell {
		Cell::blank(self.cursor.pen.bg)
	}

	/// A blank row in the current background.
	fn blank_line(&self) -> Line {
		Line::blank(self.cols, self.cursor.pen.bg)
	}

	/// Appends a line to the scrollback, trimming its trailing default blanks
	/// and keeping a scrolled-back viewport on the same text.
	fn push_history(&mut self, mut line: Line) {
		let keep = line
			.cells
			.iter()
			.rposition(|c| !c.is_default_blank())
			.map_or(0, |i| i + 1);
		line.cells.truncate(keep);
		line.cells.shrink_to_fit();
		self.history.push_back(line);
		self.pushed += 1;
		if self.history.len() > SCROLLBACK {
			self.history.pop_front();
		}
		if self.offset > 0 {
			self.offset = (self.offset + 1).min(self.history.len());
		}
	}

	/// Moves the cursor to (`row`, `col`), clamped to the grid.
	const fn goto(&mut self, row: usize, col: usize) {
		self.cursor.row = if row < self.rows { row } else { self.rows - 1 };
		self.cursor.col = if col < self.cols { col } else { self.cols - 1 };
		self.cursor.wrap_pending = false;
	}

	/// Moves the cursor to a 0-based `row` that is relative to the scroll
	/// region in origin mode.
	fn goto_origin(&mut self, row: usize, col: usize) {
		let (top, bottom) = if self.modes.origin {
			(self.top, self.bottom)
		} else {
			(0, self.rows - 1)
		};
		self.goto((top + row).min(bottom), col);
	}

	/// Scrolls rows `top..=bottom` up by `n`; with `keep`, rows leaving the
	/// top of a main-screen region anchored at row 0 enter the scrollback.
	fn scroll_up(&mut self, top: usize, bottom: usize, n: usize, keep: bool) {
		let n = n.min(bottom + 1 - top);
		if n == 0 {
			return;
		}
		let keep = keep && top == 0 && !self.alt_screen();
		self.grid[top..=bottom].rotate_left(n);
		for row in bottom + 1 - n..=bottom {
			let blank = self.blank_line();
			let old = std::mem::replace(&mut self.grid[row], blank);
			if keep {
				self.push_history(old);
			}
		}
	}

	/// Scrolls rows `top..=bottom` down by `n`, blanking the top rows.
	fn scroll_down(&mut self, top: usize, bottom: usize, n: usize) {
		let n = n.min(bottom + 1 - top);
		self.grid[top..=bottom].rotate_right(n);
		for row in top..top + n {
			self.grid[row] = self.blank_line();
		}
	}

	/// LF/IND: moves down a row, scrolling at the bottom of the region.
	fn linefeed(&mut self) {
		self.cursor.wrap_pending = false;
		if self.cursor.row == self.bottom {
			self.scroll_up(self.top, self.bottom, 1, true);
		} else if self.cursor.row + 1 < self.rows {
			self.cursor.row += 1;
		}
	}

	/// RI: moves up a row, scrolling down at the top of the region.
	fn reverse_index(&mut self) {
		self.cursor.wrap_pending = false;
		if self.cursor.row == self.top {
			self.scroll_down(self.top, self.bottom, 1);
		} else if self.cursor.row > 0 {
			self.cursor.row -= 1;
		}
	}

	/// Prints one character at the cursor, wrapping and handling wide and
	/// zero-width characters.
	fn print_char(&mut self, c: char) {
		let c = match self.charsets[self.shift] {
			Charset::Ascii => c,
			Charset::LineDrawing => line_drawing(c),
		};
		let Some(width) = unicode_width::UnicodeWidthChar::width(c) else {
			return;
		};
		if width == 0 {
			self.attach_zero_width(c);
			return;
		}
		let width = width.min(2);
		if self.cursor.wrap_pending {
			self.wrap();
		}
		if width == 2 && self.cursor.col + 1 >= self.cols {
			if self.cols < 2 {
				return;
			}
			if self.modes.autowrap {
				let (row, col) = (self.cursor.row, self.cursor.col);
				self.erase(row, col, col + 1);
				self.wrap();
			} else {
				self.cursor.col = self.cols - 2;
			}
		}
		if self.modes.insert {
			self.insert_blanks(width);
		}
		let (row, col) = (self.cursor.row, self.cursor.col);
		self.split_wide(row, col);
		let pen = self.cursor.pen;
		if width == 2 {
			self.split_wide(row, col + 1);
			self.grid[row].cells[col + 1] = Cell { ch: ' ', extra: None, pen, width: Width::Spacer };
		}
		let role = if width == 2 {
			Width::Wide
		} else {
			Width::Narrow
		};
		self.grid[row].cells[col] = Cell { ch: c, extra: None, pen, width: role };
		self.last_char = Some(c);
		if col + width >= self.cols {
			self.cursor.col = self.cols - 1;
			self.cursor.wrap_pending = self.modes.autowrap;
		} else {
			self.cursor.col = col + width;
		}
	}

	/// Autowrap: marks the row as continued and moves to the next row's start.
	fn wrap(&mut self) {
		self.grid[self.cursor.row].wrapped = true;
		self.linefeed();
		self.cursor.col = 0;
	}

	/// Appends a zero-width character to the previously printed cell.
	fn attach_zero_width(&mut self, c: char) {
		/// Longest combining sequence kept per cell, in bytes.
		const MAX_EXTRA: usize = 32;
		let col = if self.cursor.wrap_pending {
			self.cursor.col
		} else if let Some(col) = self.cursor.col.checked_sub(1) {
			col
		} else {
			return;
		};
		let cells = &mut self.grid[self.cursor.row].cells;
		let col = if cells[col].width == Width::Spacer {
			col.saturating_sub(1)
		} else {
			col
		};
		let cell = &mut cells[col];
		let mut extra = cell.extra.take().map(String::from).unwrap_or_default();
		if extra.len() + c.len_utf8() <= MAX_EXTRA {
			extra.push(c);
		}
		cell.extra = Some(extra.into_boxed_str());
	}

	/// Blanks the other half of a wide character overlapping (`row`, `col`)
	/// before that cell is overwritten.
	fn split_wide(&mut self, row: usize, col: usize) {
		let cells = &mut self.grid[row].cells;
		let partner = match cells[col].width {
			Width::Narrow => return,
			Width::Wide => col + 1,
			Width::Spacer => col.wrapping_sub(1),
		};
		if let Some(cell) = cells.get_mut(partner) {
			cell.ch = ' ';
			cell.extra = None;
			cell.width = Width::Narrow;
		}
		cells[col].width = Width::Narrow;
	}

	/// Erases columns `from..to` of `row` to the current background.
	fn erase(&mut self, row: usize, from: usize, to: usize) {
		let to = to.min(self.cols);
		if from >= to {
			return;
		}
		self.split_wide(row, from);
		self.split_wide(row, to - 1);
		let blank = self.blank();
		self.grid[row].cells[from..to].fill(blank);
	}

	/// Erases whole rows `from..to`.
	fn erase_rows(&mut self, from: usize, to: usize) {
		for row in from..to.min(self.rows) {
			self.grid[row] = self.blank_line();
		}
	}

	/// ICH / insert mode: shifts the row right of the cursor by `n` blanks.
	fn insert_blanks(&mut self, n: usize) {
		let (row, col) = (self.cursor.row, self.cursor.col);
		let n = n.min(self.cols - col);
		self.split_wide(row, col);
		let blank = self.blank();
		let cells = &mut self.grid[row].cells;
		cells[col..].rotate_right(n);
		cells[col..col + n].fill(blank);
		if cells.last().is_some_and(|c| c.width == Width::Wide) {
			let last = cells.len() - 1;
			self.split_wide(row, last);
		}
	}

	/// DCH: deletes `n` cells at the cursor, pulling the rest left.
	fn delete_chars(&mut self, n: usize) {
		let (row, col) = (self.cursor.row, self.cursor.col);
		let n = n.min(self.cols - col);
		self.split_wide(row, col);
		self.split_wide(row, col + n - 1);
		let blank = self.blank();
		let cells = &mut self.grid[row].cells;
		cells[col..].rotate_left(n);
		let len = cells.len();
		cells[len - n..].fill(blank);
	}

	/// Saves the cursor state (DECSC).
	const fn save_cursor(&mut self) {
		self.saved[self.alt_screen() as usize] = Some(Saved {
			cursor:   self.cursor,
			origin:   self.modes.origin,
			charsets: self.charsets,
			shift:    self.shift,
		});
	}

	/// Restores the cursor state (DECRC); home with a default pen if none.
	fn restore_cursor(&mut self) {
		let Some(saved) = self.saved[self.alt_screen() as usize] else {
			self.cursor = Cursor::default();
			self.modes.origin = false;
			return;
		};
		self.cursor = saved.cursor;
		self.cursor.row = self.cursor.row.min(self.rows - 1);
		self.cursor.col = self.cursor.col.min(self.cols - 1);
		self.modes.origin = saved.origin;
		self.charsets = saved.charsets;
		self.shift = saved.shift;
	}

	/// Switches to the alternate screen, blanking it when `clear`.
	fn enter_alt(&mut self, clear: bool) {
		if self.alt_screen() {
			if clear {
				self.grid = blank_grid(self.cols, self.rows);
			}
			return;
		}
		let main = std::mem::replace(&mut self.grid, blank_grid(self.cols, self.rows));
		self.main_stash = Some(main);
		self.offset = 0;
		self.selection = None;
	}

	/// Switches back to the main screen.
	fn exit_alt(&mut self) {
		if let Some(main) = self.main_stash.take() {
			self.grid = main;
			self.selection = None;
		}
	}

	/// DECSTR: resets modes, pen, region and charsets, keeping the text.
	fn soft_reset(&mut self) {
		self.modes = Modes::default();
		self.cursor.pen = Pen::default();
		self.cursor.wrap_pending = false;
		self.top = 0;
		self.bottom = self.rows - 1;
		self.charsets = [Charset::Ascii; 2];
		self.shift = 0;
		self.saved = [None, None];
	}

	/// RIS: resets everything except the scrollback.
	fn full_reset(&mut self) {
		let history = std::mem::take(&mut self.history);
		let (pushed, parser) = (self.pushed, std::mem::take(&mut self.parser));
		*self = Self::new(self.cols as u16, self.rows as u16);
		self.history = history;
		self.pushed = pushed;
		self.parser = parser;
	}
}

/// Resizes `lines` to `cols`×`rows`, returning the cursor's new row and the
/// rows cut from the top. Blank rows below the cursor are dropped first.
fn fit_grid(
	lines: &mut Vec<Line>,
	cols: usize,
	rows: usize,
	cursor_row: usize,
) -> (usize, Vec<Line>) {
	for line in lines.iter_mut() {
		line.fit(cols);
	}
	while lines.len() > rows
		&& lines.len() - 1 > cursor_row
		&& lines
			.last()
			.is_some_and(|l| l.cells.iter().all(Cell::is_default_blank))
	{
		lines.pop();
	}
	let cut = lines.len().saturating_sub(rows);
	let removed = lines.drain(..cut).collect();
	lines.resize_with(rows, || Line::blank(cols, Color::Default));
	(cursor_row.saturating_sub(cut).min(rows - 1), removed)
}

/// `rows` blank lines of `cols` cells.
fn blank_grid(cols: usize, rows: usize) -> Vec<Line> {
	vec![Line::blank(cols, Color::Default); rows]
}

/// Tab stops every 8 columns.
fn default_tabs(cols: usize) -> Vec<bool> {
	(0..cols).map(|col| col % 8 == 0 && col > 0).collect()
}

/// Maps a character through the DEC special graphics set.
const fn line_drawing(c: char) -> char {
	match c {
		'`' => '◆',
		'a' => '▒',
		'f' => '°',
		'g' => '±',
		'j' => '┘',
		'k' => '┐',
		'l' => '┌',
		'm' => '└',
		'n' => '┼',
		'o' => '⎺',
		'p' => '⎻',
		'q' => '─',
		'r' => '⎼',
		's' => '⎽',
		't' => '├',
		'u' => '┤',
		'v' => '┴',
		'w' => '┬',
		'x' => '│',
		'y' => '≤',
		'z' => '≥',
		'{' => 'π',
		'|' => '≠',
		'}' => '£',
		'~' => '·',
		_ => c,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A `cols`×`rows` screen fed `input`.
	fn screen(cols: u16, rows: u16, input: &str) -> Screen {
		let mut screen = Screen::new(cols, rows);
		screen.feed(input.as_bytes());
		screen
	}

	/// Visible row `row` as text (trailing default blanks dropped).
	fn text(screen: &Screen, row: u16) -> String {
		screen.runs(row).into_iter().map(|run| run.text).collect()
	}

	/// Every visible row as text.
	fn rows(screen: &Screen) -> Vec<String> {
		(0..screen.rows()).map(|row| text(screen, row)).collect()
	}

	#[test]
	fn text_wraps_at_the_last_column() {
		let s = screen(5, 4, "hello world");
		assert_eq!(rows(&s), ["hello", " worl", "d", ""]);
		assert_eq!(s.cursor(), Some((2, 1)));
	}

	#[test]
	fn filling_a_row_then_newline_adds_no_blank_row() {
		let s = screen(5, 3, "abcde\r\nx");
		assert_eq!(rows(&s), ["abcde", "x", ""]);
	}

	#[test]
	fn carriage_return_and_linefeed_are_independent() {
		let s = screen(10, 3, "abc\rX\nde");
		assert_eq!(rows(&s), ["Xbc", " de", ""]);
	}

	#[test]
	fn cursor_movement_is_clamped() {
		let mut s = screen(10, 5, "\x1b[3;4HX");
		assert_eq!(text(&s, 2), "   X");
		s.feed(b"\x1b[99;99H");
		assert_eq!(s.cursor(), Some((4, 9)));
		s.feed(b"\x1b[2A\x1b[3D");
		assert_eq!(s.cursor(), Some((2, 6)));
		s.feed(b"\x1b[10B\x1b[C\x1b[G");
		assert_eq!(s.cursor(), Some((4, 0)));
		s.feed(b"\x1b[2;5f\x1b[d");
		assert_eq!(s.cursor(), Some((0, 4)));
		s.feed(b"\x08\x08\t");
		assert_eq!(s.cursor(), Some((0, 8)));
	}

	#[test]
	fn erase_line_and_display() {
		let fill = "aaaa\r\nbbbb\r\ncccc\r\ndddd";
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[K"));
		assert_eq!(rows(&s), ["aaaa", "bb", "cccc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[1K"));
		assert_eq!(rows(&s), ["aaaa", "   b", "cccc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[J"));
		assert_eq!(rows(&s), ["aaaa", "bb", "", ""]);
		let s = screen(4, 4, &format!("{fill}\x1b[3;2H\x1b[1J"));
		assert_eq!(rows(&s), ["", "", "  cc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2J"));
		assert_eq!(rows(&s), ["", "", "", ""]);
		let s = screen(4, 4, &format!("{fill}\x1b[1;2H\x1b[2X"));
		assert_eq!(text(&s, 0), "a  a");
	}

	#[test]
	fn erase_uses_the_current_background() {
		let s = screen(4, 2, "\x1b[44m\x1b[2K");
		let runs = s.runs(0);
		assert_eq!(runs.len(), 1);
		assert_eq!((runs[0].bg, runs[0].cols), (Color::Indexed(4), 4));
	}

	#[test]
	fn sgr_colors_and_attributes_form_runs() {
		let s = screen(
			40,
			2,
			"\x1b[31mred\x1b[0m-\x1b[38;5;200mx\x1b[38;2;1;2;3;48;5;17my\x1b[1;7;94mz\x1b[38:2::10:\
			 20:30mw",
		);
		let runs = s.runs(0);
		let summary: Vec<_> = runs
			.iter()
			.map(|r| (r.text.as_str(), r.fg, r.bg, r.attrs))
			.collect();
		let bold_inverse = {
			let mut a = Attrs::BOLD;
			a.insert(Attrs::INVERSE);
			a
		};
		assert_eq!(summary, [
			("red", Color::Indexed(1), Color::Default, Attrs::EMPTY),
			("-", Color::Default, Color::Default, Attrs::EMPTY),
			("x", Color::Indexed(200), Color::Default, Attrs::EMPTY),
			("y", Color::Rgb(1, 2, 3), Color::Indexed(17), Attrs::EMPTY),
			("z", Color::Indexed(12), Color::Indexed(17), bold_inverse),
			("w", Color::Rgb(10, 20, 30), Color::Indexed(17), bold_inverse),
		]);
		assert_eq!((runs[2].col, runs[2].cols), (4, 1));
		let s = screen(10, 1, "\x1b[1;3;4;9mA\x1b[22;23;24;29;39mB");
		let runs = s.runs(0);
		assert!(runs[0].attrs.contains(Attrs::BOLD) && runs[0].attrs.contains(Attrs::STRIKE));
		assert!(runs[1].attrs.is_empty());
	}

	#[test]
	fn scroll_region_scrolls_only_its_rows() {
		let mut s = screen(4, 5, "r0\r\nr1\r\nr2\r\nr3\r\nr4");
		s.feed(b"\x1b[2;4r\x1b[4;1H\nnew");
		assert_eq!(rows(&s), ["r0", "r2", "r3", "new", "r4"]);
		assert_eq!(s.history_len(), 0);
		s.feed(b"\x1b[2;1H\x1bMtop");
		assert_eq!(rows(&s), ["r0", "top", "r2", "r3", "r4"]);
		s.feed(b"\x1b[3;1H\x1b[L");
		assert_eq!(rows(&s), ["r0", "top", "", "r2", "r4"]);
		s.feed(b"\x1b[M\x1b[M");
		assert_eq!(rows(&s), ["r0", "top", "", "", "r4"]);
	}

	#[test]
	fn alternate_screen_restores_the_main_screen() {
		let mut s = screen(10, 3, "main\r\n$ ");
		s.feed(b"\x1b[?1049h");
		assert!(s.alt_screen());
		assert_eq!(rows(&s), ["", "", ""]);
		s.feed(b"\x1b[Halt\r\n\n\n\n");
		assert_eq!(s.history_len(), 0);
		s.feed(b"\x1b[?1049l");
		assert!(!s.alt_screen());
		assert_eq!(rows(&s), ["main", "$", ""]);
		assert_eq!(s.cursor(), Some((1, 2)));
	}

	#[test]
	fn scrollback_accumulates_and_the_viewport_shows_it() {
		let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
		let mut s = screen(5, 3, &lines.join("\r\n"));
		assert_eq!(s.history_len(), 7);
		assert_eq!(rows(&s), ["l7", "l8", "l9"]);
		s.scroll_display(2);
		assert_eq!(s.display_offset(), 2);
		assert_eq!(rows(&s), ["l5", "l6", "l7"]);
		assert_eq!(s.cursor(), None);
		s.feed(b"\r\nl10");
		assert_eq!(rows(&s), ["l5", "l6", "l7"], "a scrolled-back view stays on its text");
		s.scroll_display(100);
		assert_eq!(s.display_offset(), 8);
		assert_eq!(text(&s, 0), "l0");
		s.scroll_display(-100);
		assert_eq!(rows(&s), ["l8", "l9", "l10"]);
		assert_eq!(s.cursor(), Some((2, 3)));
	}

	#[test]
	fn scrollback_is_capped() {
		let mut s = Screen::new(8, 2);
		for i in 0..SCROLLBACK + 50 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), SCROLLBACK);
		s.scroll_display(i32::MAX);
		assert_eq!(text(&s, 0), "49");
	}

	#[test]
	fn selection_joins_wrapped_rows() {
		let mut s = screen(5, 5, "hello world\r\nnext ");
		s.select((3, 3), (0, 0));
		assert_eq!(s.selection_text().as_deref(), Some("hello world\nnext"));
		s.select((0, 3), (1, 2));
		assert_eq!(s.selection_text().as_deref(), Some("lo wo"));
		let runs = s.runs(0);
		assert_eq!(
			runs
				.iter()
				.map(|r| (r.text.as_str(), r.selected))
				.collect::<Vec<_>>(),
			[("hel", false), ("lo", true)]
		);
		s.select_word((1, 2));
		assert_eq!(s.selection_text().as_deref(), Some("world"));
		s.select_word((0, 1));
		assert_eq!(s.selection_text().as_deref(), Some("hello"));
		s.select_line(2);
		assert_eq!(s.selection_text().as_deref(), Some("hello world"));
		s.clear_selection();
		assert_eq!(s.selection_text(), None);
	}

	#[test]
	fn selection_follows_text_into_history() {
		let mut s = screen(10, 2, "keep\r\n");
		s.select((0, 0), (0, 3));
		s.feed(b"a\r\nb\r\nc");
		assert_eq!(s.selection_text().as_deref(), Some("keep"));
	}

	#[test]
	fn word_selection_stops_at_delimiters() {
		let mut s = screen(30, 1, "cat (src/main.rs) ok");
		s.select_word((0, 8));
		assert_eq!(s.selection_text().as_deref(), Some("src/main.rs"));
		s.select_word((0, 4));
		assert_eq!(s.selection_text().as_deref(), Some("("));
	}

	#[test]
	fn wide_characters_take_two_cells() {
		let s = screen(6, 2, "中a");
		let runs = s.runs(0);
		assert_eq!((runs[0].text.as_str(), runs[0].cols), ("中a", 3));
		assert_eq!(s.cursor(), Some((0, 3)));
		let s = screen(3, 2, "ab中");
		assert_eq!(rows(&s), ["ab", "中"]);
		let s = screen(4, 1, "中\rX");
		assert_eq!(s.runs(0)[0].text, "X");
		let s = screen(4, 1, "中文\x1b[1;2HY");
		assert_eq!(text(&s, 0), " Y文");
		let mut s = screen(6, 1, "a中b");
		s.select((0, 2), (0, 2));
		assert_eq!(s.selection_text().as_deref(), Some("中"));
	}

	#[test]
	fn combining_marks_join_their_base() {
		let s = screen(5, 1, "e\u{301}x");
		assert_eq!(text(&s, 0), "e\u{301}x");
		assert_eq!(s.cursor(), Some((0, 2)));
	}

	#[test]
	fn insert_and_delete_characters() {
		let mut s = screen(6, 1, "abcdef\x1b[1;2H\x1b[2P");
		assert_eq!(text(&s, 0), "adef");
		s.feed(b"\x1b[2@");
		assert_eq!(text(&s, 0), "a  def");
		s.feed(b"\x1b[4hXY\x1b[4l");
		assert_eq!(text(&s, 0), "aXY  d");
	}

	#[test]
	fn modes_and_queries() {
		let mut s = screen(10, 3, "\x1b[?1h\x1b[?2004h\x1b[?25l");
		assert!(s.app_cursor() && s.bracketed_paste());
		assert_eq!(s.cursor(), None);
		s.feed(b"\x1b[?1l\x1b[?2004l\x1b[?25h\x1b[2;3H\x1b[6n\x1b[c");
		assert!(!s.app_cursor() && !s.bracketed_paste());
		assert_eq!(s.take_replies(), b"\x1b[2;3R\x1b[?62;22c");
		s.feed(b"\x1b]2;kraken \xe2\x9c\x93\x07");
		assert_eq!(s.title(), "kraken ✓");
		s.feed(b"\x1b]0;shell\x1b\\");
		assert_eq!(s.title(), "shell");
	}

	#[test]
	fn autowrap_off_overwrites_the_last_column() {
		let s = screen(4, 2, "\x1b[?7labcdef");
		assert_eq!(rows(&s), ["abcf", ""]);
	}

	#[test]
	fn save_restore_cursor_and_line_drawing() {
		let s = screen(10, 3, "\x1b[2;3H\x1b7\x1b[H\x1b(0lqk\x1b(B\x1b8Z");
		assert_eq!(rows(&s), ["┌─┐", "  Z", ""]);
	}

	#[test]
	fn resize_keeps_the_cursor_row_and_pushes_cut_rows_to_history() {
		let mut s = screen(6, 4, "a\r\nb\r\nc\r\nd");
		s.resize(3, 2);
		assert_eq!(rows(&s), ["c", "d"]);
		assert_eq!(s.history_len(), 2);
		assert_eq!(s.cursor(), Some((1, 1)));
		let mut s = screen(6, 4, "a");
		s.resize(6, 2);
		assert_eq!(rows(&s), ["a", ""]);
		assert_eq!(s.history_len(), 0);
	}
}
