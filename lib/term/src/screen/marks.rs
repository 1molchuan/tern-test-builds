//! User marks: coloring the cells a pattern matches, so an
//! embedder can highlight search hits in the grid.
//!
//! A mark is a group number 1…3 carried by a cell (kitty stores it in two bits
//! of the cell attributes); the embedder draws each group with its own
//! `mark1_foreground`/`mark1_background` … color. [`Screen::set_marker`] takes
//! a [`Marker`] — a literal text, a case-insensitive literal or a regular
//! expression — and applies it virtually without mutating or re-packing cold
//! scrollback pages (kitty re-marks each line as the renderer draws it);
//! [`Run::mark`](crate::Run::mark) reports the group of each cell a renderer
//! draws, and [`Screen::scroll_to_mark`] jumps between marked lines.
//!
//! A pattern is matched against lines as they were printed: the rows an
//! automatic wrap broke one into are joined again (kitty matches each row
//! alone), so a match may start on one row and end on another. Whatever looks
//! for matches reads the rows through a [`Joiner`] and so finds the same ones:
//! the hits and their count ([`Scan`]), the marks drawn ([`Shown::marks`]) and
//! the check of folded output ([`Screen::finds_before`]).
//!
//! A line can be megabytes long. One longer than [`LINE_CELLS`] is matched in
//! stretches of about that length, and a match across the cut between two of
//! them is not found. Whether a line is cut above a row can be told from the
//! rows near it ([`Joiner::push`]), so drawing a row reads a bounded number of
//! them, never the whole line.

use std::{
	cell::{Ref, RefCell},
	ops::Range,
	sync::atomic::{AtomicBool, Ordering},
};

use bytes::Bytes;
use regex::Regex;

use super::{
	Screen, Shown,
	pack::{self, Codec},
	scrollback::PAGE,
};
use crate::cell::{Cell, Line, Width};

/// The highest mark group a cell can carry.
pub const MAX_MARK_GROUP: u8 = 3;

/// Cells of a line joined before it may be cut: a line up to this long is
/// matched whole. No more are ever joined than a `u16` counts, as the columns
/// of a hit do ([`Screen::marker_hits`]).
const LINE_CELLS: usize = 16 * 1024;
/// The most rows joined before a line may be cut, on a screen so narrow that
/// [`LINE_CELLS`] take more: a draw reads up to twice as many, fewer pages of
/// the scrollback than it keeps unpacked.
const LINE_ROWS: usize = 512;

/// A pattern to mark cells with.
///
/// Every line is matched as one string, its rows joined where the terminal
/// wrapped it: `^` and `$` are the line's ends, not a row's. Erased cells read
/// as spaces, except those at a row's end, which are no text (a wide character
/// that did not fit there leaves one behind). A wide character reads once
/// (matching it marks both of its columns), and a tab is not distinguishable
/// from the spaces it skipped because this crate moves the cursor over a tab
/// instead of storing one in a cell.
#[derive(Clone, Debug)]
pub struct Marker {
	/// The pattern and group of every alternative, in matching order.
	patterns: Vec<(u8, Regex)>,
}

impl Marker {
	/// Literal case-sensitive text in `group` (`1..=3`).
	///
	/// # Errors
	/// Never fails in practice; returns [`regex::Error`] for uniformity with
	/// [`Self::regex`].
	pub fn text(text: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(&regex::escape(text))?)] })
	}

	/// Literal case-insensitive text in `group` (`1..=3`).
	///
	/// # Errors
	/// Never fails in practice; returns [`regex::Error`] for uniformity with
	/// [`Self::regex`].
	pub fn itext(text: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(&format!("(?i){}", regex::escape(text)))?)] })
	}

	/// Regular expression in `group` (`1..=3`).
	///
	/// # Errors
	/// When `pattern` is not a valid regular expression.
	pub fn regex(pattern: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(pattern)?)] })
	}

	/// Case-insensitive regular expression in `group` (`1..=3`).
	///
	/// # Errors
	/// When `pattern` is not a valid regular expression.
	pub fn iregex(pattern: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(&format!("(?i){pattern}"))?)] })
	}

	/// Combines alternatives so earlier ones take precedence over later ones
	/// on overlapping cells.
	#[must_use]
	pub fn combine(markers: impl IntoIterator<Item = Self>) -> Self {
		let patterns = markers
			.into_iter()
			.flat_map(|marker| marker.patterns)
			.collect();
		Self { patterns }
	}

	/// Clamps every pattern's group into `1..=MAX_MARK_GROUP`.
	fn clamped(mut self) -> Self {
		for (group, _) in &mut self.patterns {
			*group = (*group).clamp(1, MAX_MARK_GROUP);
		}
		self
	}
}

/// A character of a [`LineText`] and the cells it takes.
#[derive(Clone, Copy, Debug)]
struct Glyph {
	/// The byte of the text it starts at.
	start: u32,
	/// Its column.
	col:   u16,
	/// The columns it takes.
	cols:  u16,
}

/// The text of a line, or of a stretch of a long one: its rows joined.
#[derive(Debug, Default)]
struct LineText {
	/// The rows' text. Where the line is cut, the character across the cut is
	/// there too, for a pattern's `\b`, `^` and `$` to look at but not match.
	text:   String,
	/// The byte the rows' text ends at.
	end:    usize,
	/// The characters of the rows' text.
	glyphs: Vec<Glyph>,
	/// The rows, one after another: each one's range row and its first
	/// character in `glyphs`.
	rows:   Vec<(i64, usize)>,
}

impl LineText {
	/// Appends range row `row`, which reads `line`.
	///
	/// Erased cells read as one space each, the second column of a wide
	/// character carries no character of its own, and the erased cells trailing
	/// the row's text are dropped, as kitty does when it hands a line to a
	/// marker and as copying and rewrapping a wrapped line do.
	fn push(&mut self, row: i64, line: &Line) {
		self.rows.push((row, self.glyphs.len()));
		let cells = line.cells();
		let len = text_len(cells);
		let mut col = 0;
		while col < len {
			let cols = glyph_cols(cells, col);
			if cols == 0 {
				col += 1;
				continue;
			}
			let cell = cells[col];
			let start = self.text.len() as u32;
			self
				.glyphs
				.push(Glyph { start, col: col as u16, cols: cols as u16 });
			self.text.push(shown_char(cell));
			if let Some(extra) = line.extra_of(cell) {
				self.text.push_str(extra);
			}
			col += cols;
		}
		self.end = self.text.len();
	}

	/// Forgets the rows, keeping the storage.
	fn clear(&mut self) {
		self.text.clear();
		self.end = 0;
		self.glyphs.clear();
		self.rows.clear();
	}

	/// Whether range row `row` is one of the rows.
	fn holds(&self, row: i64) -> bool {
		self
			.rows
			.first()
			.zip(self.rows.last())
			.is_some_and(|(first, last)| (first.0..=last.0).contains(&row))
	}

	/// The index in `rows` of the row character `glyph` is on.
	fn row_of(&self, glyph: usize) -> usize {
		self.rows.partition_point(|&(_, first)| first <= glyph) - 1
	}

	/// Every match of `marker`, a pattern at a time: its group and its
	/// characters in `glyphs`. An empty match marks nothing and counts for
	/// none, nor does one that goes on past a cut.
	fn matches<'t>(&'t self, marker: &'t Marker) -> impl Iterator<Item = (u8, Range<usize>)> + 't {
		let start = self
			.glyphs
			.first()
			.map_or(self.end, |glyph| glyph.start as usize);
		marker.patterns.iter().flat_map(move |(group, regex)| {
			let mut at = start;
			std::iter::from_fn(move || {
				loop {
					let found = regex
						.find_at(&self.text, at)
						.filter(|found| found.end() <= self.end)?;
					at = found.end();
					if found.is_empty() {
						at += self.text[at..].chars().next()?.len_utf8();
						continue;
					}
					// A match reaching into a character's combining marks takes
					// the character whole.
					let first = self
						.glyphs
						.partition_point(|glyph| glyph.start as usize <= found.start())
						- 1;
					let end = self
						.glyphs
						.partition_point(|glyph| (glyph.start as usize) < found.end());
					return Some((*group, first..end));
				}
			})
		})
	}

	/// The match of the characters `glyphs` in [`Screen::marker_hits`]'s terms,
	/// on a screen of `cols` columns.
	fn hit(&self, glyphs: Range<usize>, cols: usize) -> (i64, u16, u16) {
		let (first, last) = (self.glyphs[glyphs.start], self.glyphs[glyphs.end - 1]);
		let (row, last_row) = (self.row_of(glyphs.start), self.row_of(glyphs.end - 1));
		// Saturating: scrollback a resize has yet to rewrap is wider or narrower.
		let columns = ((last_row - row) * cols + usize::from(last.col) + usize::from(last.cols))
			.saturating_sub(usize::from(first.col));
		(self.rows[row].0, first.col, u16::try_from(columns).unwrap_or(u16::MAX))
	}
}

/// The character `cell` reads as in a line's text.
const fn shown_char(cell: Cell) -> char {
	match cell.ch() {
		'\0' => ' ',
		ch => ch,
	}
}

/// How many of a row's `cells` there are up to the last one that starts a
/// character: after it come only its other columns and erased cells.
fn text_len(cells: &[Cell]) -> usize {
	cells
		.iter()
		.rposition(|cell| cell.width() != Width::Spacer && (cell.ch() != '\0' || cell.has_extra()))
		.map_or_default(|last| last + 1)
}

/// The columns the character in cell `col` takes, 0 for a cell that holds
/// none: the second column of a wide character, or the rest of an OSC 66
/// block, whose origin carries the whole block's text.
fn glyph_cols(cells: &[Cell], col: usize) -> usize {
	let cell = cells[col];
	if cell.width() == Width::Spacer {
		return 0;
	}
	if let Some(block) = cell.multicell() {
		return if block.is_origin() {
			usize::from(block.cells_wide())
		} else {
			0
		};
	}
	let wide = cell.width() == Width::Wide
		&& cells
			.get(col + 1)
			.is_some_and(|next| next.width() == Width::Spacer);
	1 + usize::from(wide)
}

/// Joins rows given oldest first into the lines they were printed as.
#[derive(Debug, Default)]
struct Joiner {
	/// The absolute line of range row 0.
	top:     u64,
	/// Rows joined before a line may be cut: as many as [`LINE_CELLS`] take,
	/// [`LINE_ROWS`] at most.
	stretch: u64,
	/// The rows joined so far of a line that goes on.
	text:    LineText,
	/// Rows of that line above those: `stretch` once it was cut, else none.
	above:   u64,
}

impl Joiner {
	/// One for rows of `cols` columns, range row 0 being absolute line `top`.
	fn new(top: u64, cols: usize) -> Self {
		let mut joiner = Self::default();
		joiner.reset(top, cols);
		joiner
	}

	/// [`Joiner::new`] keeping the storage.
	fn reset(&mut self, top: u64, cols: usize) {
		self.top = top;
		self.stretch = LINE_CELLS.div_ceil(cols.max(1)).min(LINE_ROWS) as u64;
		self.text.clear();
		self.above = 0;
	}

	/// Appends range row `row`, which reads `line`, giving `out` the text of
	/// each line, or stretch of one, complete with it.
	///
	/// A line is cut before a row whose absolute line is a multiple of
	/// `stretch` when it has that many rows above it. So one of no more rows is
	/// whole wherever it lies, the first stretch of a longer one takes up to
	/// twice as many, and the `stretch` rows above a row tell whether the line
	/// is cut there ([`Joiner::rewind`]).
	fn push(&mut self, row: i64, line: &Line, mut out: impl FnMut(&LineText)) {
		let joined = self.text.rows.len() as u64;
		if joined > 0 && self.above + joined >= self.stretch && self.cuts_at(row) {
			let across = line.cells().first().map_or(' ', |&cell| shown_char(cell));
			self.text.text.push(across);
			out(&self.text);
			self.cut();
		}
		self.text.push(row, line);
		if !line.wrapped {
			self.end(out);
		}
	}

	/// Nothing goes on from the last row: gives `out` the line it ends.
	fn end(&mut self, mut out: impl FnMut(&LineText)) {
		if !self.text.rows.is_empty() {
			out(&self.text);
		}
		self.text.clear();
		self.above = 0;
	}

	/// Whether a line with enough rows above range row `row` is cut before it.
	const fn cuts_at(&self, row: i64) -> bool {
		self
			.top
			.wrapping_add_signed(row)
			.is_multiple_of(self.stretch)
	}

	/// Starts the next stretch of a line, cut below the rows joined.
	fn cut(&mut self) {
		let LineText { text, end, glyphs, rows } = &self.text;
		// The last row's last character, unless the row is blank.
		let across = rows
			.last()
			.filter(|&&(_, first)| first < glyphs.len())
			.and_then(|_| text[..*end].chars().next_back());
		self.text.clear();
		self.text.text.push(across.unwrap_or(' '));
		self.above = self.stretch;
	}

	/// Gets ready to join the rows around range row `row`, which `line` reads:
	/// returns the one to start from, where the line starts or is cut last.
	fn rewind<'l>(&mut self, row: i64, line: impl Fn(i64) -> Option<&'l Line>) -> i64 {
		let above = |row: i64| line(row - 1).filter(|above| above.wrapped);
		let mut first = row;
		while let Some(last) = above(first) {
			let joined = |up: i64| above(first - up).is_some();
			if self.cuts_at(first) && (1..self.stretch as i64).all(joined) {
				self.text.push(first - 1, last);
				self.cut();
				break;
			}
			first -= 1;
		}
		first
	}
}

/// The marks of a line, or of a stretch of a long one.
#[derive(Debug, Default)]
struct LineMarks {
	/// The first of its range rows.
	first:  i64,
	/// The columns of each.
	cols:   usize,
	/// The group of each of their cells (0…[`MAX_MARK_GROUP`]), row by row.
	groups: Vec<u8>,
	/// The range rows matches start on, each with the match's group.
	starts: Vec<(i64, u8)>,
}

impl LineMarks {
	/// Makes them `rows` unmarked rows of `cols` columns, from range row
	/// `first` on.
	fn reset(&mut self, first: i64, rows: usize, cols: usize) {
		self.first = first;
		self.cols = cols;
		self.groups.clear();
		self.groups.resize(rows * cols, 0);
		self.starts.clear();
	}

	/// Whether range row `row` is one of theirs.
	fn holds(&self, row: i64) -> bool {
		let rows = self.groups.len() / self.cols.max(1);
		(self.first..self.first + rows as i64).contains(&row)
	}

	/// The groups of the cells of range row `row`, one of theirs.
	fn row(&self, row: i64) -> &[u8] {
		let at = (row - self.first) as usize * self.cols;
		&self.groups[at..at + self.cols]
	}

	/// Marks the matches of `marker` in the line that reads `text`.
	fn mark(&mut self, text: &LineText, marker: &Marker) {
		let cols = self.cols;
		self.reset(text.rows[0].0, text.rows.len(), cols);
		for (group, glyphs) in text.matches(marker) {
			let mut row = text.row_of(glyphs.start);
			let start = (text.rows[row].0, group);
			let mut shows = false;
			for glyph in glyphs {
				while text
					.rows
					.get(row + 1)
					.is_some_and(|&(_, first)| first <= glyph)
				{
					row += 1;
				}
				let Glyph { col, cols: wide, .. } = text.glyphs[glyph];
				let from = row * cols + usize::from(col);
				let to = (from + usize::from(wide)).min((row + 1) * cols);
				for slot in self.groups.get_mut(from..to).into_iter().flatten() {
					// Earlier alternatives win overlapping cells, as kitty's single
					// combined regular expression does.
					if *slot == 0 {
						*slot = group;
						shows = true;
					}
				}
			}
			if shows && self.starts.last() != Some(&start) {
				self.starts.push(start);
			}
		}
	}
}

/// The marks read for the last row drawn, kept for the rest of its line: the
/// rows of one are drawn one after another.
#[derive(Debug, Default)]
pub(super) struct Marked {
	/// The state of the screen they are of ([`Shown::version`]).
	version: u64,
	/// Range-row `[start, end)` intervals hidden behind multi-row lens blocks.
	hidden:  Vec<(i64, i64)>,
	/// The marks of the row's line.
	line:    LineMarks,
	/// Joins the rows of a line, keeping its storage for the next.
	joiner:  Joiner,
}

impl<'a> Shown<'a> {
	/// The mark group (0…[`MAX_MARK_GROUP`]) of each cell of range row `row`;
	/// `None` without a marker.
	pub(super) fn marks(self, row: i64) -> Option<Ref<'a, [u8]>> {
		Some(Ref::map(self.line_marks(row)?, |line| line.row(row)))
	}

	/// The marks of the line range row `row` is part of; `None` without a
	/// marker.
	fn line_marks(self, row: i64) -> Option<Ref<'a, LineMarks>> {
		let marker = self.marker()?;
		let marked = &self.screen().scroll.marked;
		let read = {
			let marked = marked.borrow();
			marked.version == self.version() && marked.line.holds(row)
		};
		if !read {
			self.read_marks(row, marker, &mut marked.borrow_mut());
		}
		Some(Ref::map(marked.borrow(), |marked| &marked.line))
	}

	/// Reads into `marked` what `marker` marks in the line range row `row` is
	/// part of.
	fn read_marks(self, row: i64, marker: &Marker, marked: &mut Marked) {
		let Marked { version, hidden, line: marks, joiner } = marked;
		if *version != self.version() {
			*version = self.version();
			*hidden = self.hidden_rows();
		}
		let line = |row: i64| {
			self
				.line_at_range(row)
				.filter(|line| line.surface.is_none() && !range_in_hidden(hidden, row))
		};
		let cols = usize::from(self.screen().cols());
		marks.reset(row, 1, cols);
		joiner.reset(self.abs_row_at_range(0), cols);
		let mut mark = |text: &LineText| {
			if text.holds(row) {
				marks.mark(text, marker);
			}
		};
		for at in joiner.rewind(row, line).. {
			let Some(line) = line(at) else { break };
			joiner.push(at, line, &mut mark);
			if at >= row && !joiner.text.holds(row) {
				break;
			}
		}
		joiner.end(mark);
	}

	/// The range-row `[start, end)` intervals hidden behind multi-row lens
	/// blocks, ascending.
	fn hidden_rows(self) -> Vec<(i64, i64)> {
		if self.alt_screen() {
			return Vec::new();
		}
		let live = self.screen();
		let mut hidden = live.covered_range_rows();
		// They count from the live screen's first row.
		let moved = live
			.abs_row_at_range(0)
			.wrapping_sub(self.abs_row_at_range(0))
			.cast_signed();
		for (start, end) in &mut hidden {
			*start += moved;
			*end += moved;
		}
		hidden
	}

	/// The cells match `hit` ([`Screen::marker_hits`]) takes on each row it
	/// runs over, top to bottom, as (range row, first column, columns). On a row
	/// it goes on below, they end with the row's text: the column a wide
	/// character that did not fit left blank is none of them.
	pub fn hit_rows(
		self,
		(row, col, cols): (i64, u16, u16),
	) -> impl Iterator<Item = (i64, u16, u16)> + 'a {
		let (mut from, mut left) = (col, cols);
		(row..)
			.map_while(move |row| {
				let taken = left.min(self.screen().cols().saturating_sub(from));
				if taken == 0 {
					return None;
				}
				left -= taken;
				let start = std::mem::take(&mut from);
				let shown = if left == 0 {
					taken
				} else {
					self.text_cols(row).saturating_sub(start).min(taken)
				};
				Some((row, start, shown))
			})
			.filter(|&(_, _, shown)| shown > 0)
	}

	/// The columns the text of range row `row` takes.
	fn text_cols(self, row: i64) -> u16 {
		let cols = |cells: &[Cell]| {
			let last = text_len(cells).checked_sub(1)?;
			Some((last + glyph_cols(cells, last)) as u16)
		};
		self
			.line_at_range(row)
			.and_then(|line| cols(line.cells()))
			.unwrap_or(0)
	}
}

/// One page inside a [`SearchSnapshot`]: either shared compressed bytes
/// (unpacked lazily on the search thread) or already-unpacked lines.
pub(crate) enum SnapshotPage {
	/// Compressed cold page sharing its underlying [`Bytes`] slice.
	Packed { bytes: Bytes, codec: Codec, skip: usize },
	/// Lines copied from an already-unpacked page, hot tail, or grid.
	Lines(Vec<Line>),
}

/// Cheaply captured snapshot of a screen's scrollback and grid for off-thread
/// cancellable search. Cold pages share their compressed [`Bytes`] buffers
/// without copying or decompressing on the UI thread.
pub struct SearchSnapshot {
	/// Total lines in history (matching `Screen::history_len()` at capture).
	history_len: usize,
	/// The absolute line of range row 0.
	top:         u64,
	/// The screen's columns.
	cols:        usize,
	/// Pages in oldest-first order covering history and the active grid.
	pages:       Vec<SnapshotPage>,
	/// Range-row `[start, end)` intervals hidden behind multi-row lens blocks.
	hidden:      Vec<(i64, i64)>,
}

/// Whether range row `row` falls inside any sorted half-open `[start, end)`
/// hidden interval.
fn range_in_hidden(hidden: &[(i64, i64)], row: i64) -> bool {
	if hidden.is_empty() {
		return false;
	}
	let i = hidden.partition_point(|r| r.1 <= row);
	hidden.get(i).is_some_and(|r| row >= r.0 && row < r.1)
}

/// A pass over all the rows of a screen, oldest first, for the hits of a
/// marker.
struct Scan<'a> {
	marker: &'a Marker,
	/// Range-row `[start, end)` intervals hidden behind multi-row lens blocks.
	hidden: &'a [(i64, i64)],
	/// The screen's columns.
	cols:   usize,
	/// The next range row.
	row:    i64,
	/// Joins the rows: a line one page of the scrollback leaves unfinished goes
	/// on in the next.
	joiner: Joiner,
	/// The hits so far ([`Screen::marker_hits`]).
	hits:   Vec<(i64, u16, u16)>,
}

impl<'a> Scan<'a> {
	/// One over `history_len` lines of scrollback and the grid of a screen of
	/// `cols` columns, whose range row 0 is absolute line `top`.
	fn new(
		marker: &'a Marker,
		hidden: &'a [(i64, i64)],
		top: u64,
		cols: usize,
		history_len: usize,
	) -> Self {
		let joiner = Joiner::new(top, cols);
		Self { marker, hidden, cols, row: -(history_len as i64), joiner, hits: Vec::new() }
	}

	/// Reads `line`, the next row; `None` after the last one.
	fn read(&mut self, line: Option<&Line>) {
		let Self { marker, hidden, cols, row, joiner, hits } = self;
		let out = |text: &LineText| {
			let found = text.matches(marker);
			hits.extend(found.map(|(_, glyphs)| text.hit(glyphs, *cols)));
		};
		match line {
			Some(line) if line.surface.is_none() && !range_in_hidden(hidden, *row) => {
				joiner.push(*row, line, out);
			},
			// The end, or a row a block shows in place of.
			_ => joiner.end(out),
		}
		*row += 1;
	}
}

impl SearchSnapshot {
	/// Scans every line in the snapshot for `marker`, returning what
	/// [`Screen::marker_hits`] does for the screen it was captured from, or
	/// `None` if `cancel` becomes true.
	#[must_use]
	pub fn find_hits(&self, marker: &Marker, cancel: &AtomicBool) -> Option<Vec<(i64, u16, u16)>> {
		let mut scan = Scan::new(marker, &self.hidden, self.top, self.cols, self.history_len);
		for page in &self.pages {
			if cancel.load(Ordering::Relaxed) {
				return None;
			}
			match page {
				SnapshotPage::Packed { bytes, codec, skip } => {
					let lines = pack::decode_packed(*codec, bytes)
						.ok()
						.filter(|lines| lines.len() == PAGE)
						.unwrap_or_else(|| vec![Line::default(); PAGE]);
					for line in lines.iter().skip(*skip) {
						scan.read(Some(line));
					}
				},
				SnapshotPage::Lines(lines) => {
					for line in lines {
						scan.read(Some(line));
					}
				},
			}
		}
		if cancel.load(Ordering::Relaxed) {
			return None;
		}
		scan.read(None);
		Some(scan.hits)
	}
}

impl Screen {
	/// Marks the cells matching `marker`, replacing all existing marks; `None`
	/// clears them.
	///
	/// Marks are evaluated virtually on draw and query rather than mutating
	/// and re-packing cold scrollback pages, so setting or clearing a marker
	/// is O(1) regardless of scrollback length.
	pub fn set_marker(&mut self, marker: Option<Marker>) {
		self.touch();
		self.scroll.marker_version = self.scroll.marker_version.wrapping_add(1);
		self.scroll.marker = marker.map(Marker::clamped);
		self.scroll.marked = RefCell::default();
	}

	/// Whether a marker is set.
	#[must_use]
	pub const fn has_marker(&self) -> bool {
		self.scroll.marker.is_some()
	}

	/// Captures a lightweight snapshot of the active screen (and scrollback on
	/// the main screen) for off-thread cancellable search without mutating or
	/// decompressing cold pages on the calling thread.
	#[must_use]
	pub fn search_snapshot(&self) -> SearchSnapshot {
		let mut pages = Vec::new();
		let history_len = if self.alt_screen() {
			0
		} else {
			let mut len = 0;
			if let Some(deferred) = &self.scroll.deferred_history {
				len += deferred.history.len();
				deferred.history.push_snapshot_pages(&mut pages);
			}
			len += self.scroll.history.len();
			self.scroll.history.push_snapshot_pages(&mut pages);
			len
		};
		pages.push(SnapshotPage::Lines(self.grid.iter().cloned().collect()));
		SearchSnapshot {
			history_len,
			top: self.scroll.pushed,
			cols: self.cols,
			pages,
			hidden: self.covered_range_rows(),
		}
	}

	/// How many matches the marker finds in the active screen's lines
	/// ([`Screen::marker_hits`]); 0 without a marker.
	#[must_use]
	pub fn marker_matches(&self) -> usize {
		self.marker_hits().len()
	}

	/// Every match of the marker in the active screen's lines — the scrollback
	/// and the grid, or only the alternate grid (which has no scrollback) —
	/// oldest first, as (range row, first column, columns): grid rows count
	/// from 0 at the top of the grid and scrollback lines from -1 (the newest)
	/// down, so a match shows at visible row `row + display_offset` (see
	/// [`Screen::display_offset`], [`Screen::scroll_display`]).
	///
	/// A match is one however many rows the terminal wrapped it over: the row
	/// is the one it starts on, and its columns run on from the row's end into
	/// the next row ([`Shown::hit_rows`]). Adjacent matches count apart. Empty
	/// without a marker.
	#[must_use]
	pub fn marker_hits(&self) -> Vec<(i64, u16, u16)> {
		let Some(marker) = &self.scroll.marker else {
			return Vec::new();
		};
		let hidden = self.covered_range_rows();
		let history_len = if self.alt_screen() {
			0
		} else {
			self.history_len()
		};
		let mut scan = Scan::new(marker, &hidden, self.scroll.pushed, self.cols, history_len);
		if history_len > 0 {
			if let Some(deferred) = &self.scroll.deferred_history {
				deferred.history.visit(|line| scan.read(Some(line)));
			}
			self.scroll.history.visit(|line| scan.read(Some(line)));
		}
		for line in &self.grid {
			scan.read(Some(line));
		}
		scan.read(None);
		scan.hits
	}

	/// The marks of the visible rows, as (row, column, group), oldest first.
	#[must_use]
	pub fn marked_cells(&self) -> Vec<(u16, u16, u8)> {
		let mut out = Vec::new();
		for row in 0..self.rows {
			let Some(marks) = Shown::live(self).marks(self.range_row(row)) else {
				break;
			};
			for (col, &group) in marks.iter().enumerate() {
				if group != 0 {
					out.push((row as u16, col as u16, group));
				}
			}
		}
		out
	}

	/// Whether a match in `group` (0: any) that shows starts on range row
	/// `row`.
	pub(super) fn mark_starts(&self, row: i64, group: u8) -> bool {
		Shown::live(self).line_marks(row).is_some_and(|line| {
			line
				.starts
				.iter()
				.any(|&(at, of)| at == row && (group == 0 || of == group))
		})
	}

	/// Whether `marker` finds text starting in `lines`, which were taken out
	/// from before range row `at`: where a wrap broke their last one, it goes on
	/// there.
	pub(super) fn finds_before(
		&self,
		at: i64,
		lines: impl Iterator<Item = Line>,
		marker: &Marker,
	) -> bool {
		// Numbered as if they were back, the rows from `at` on moved down.
		let mut joiner = Joiner::new(self.scroll.pushed, self.cols);
		let mut end = at;
		let mut found = false;
		for line in lines {
			joiner.push(end, &line, |text| found |= text.matches(marker).next().is_some());
			if found {
				return true;
			}
			end += 1;
		}
		let mut out = |text: &LineText| {
			found |= text
				.matches(marker)
				.any(|(_, glyphs)| text.rows[text.row_of(glyphs.start)].0 < end);
		};
		for (row, next) in (at..).zip(end..) {
			if !joiner.text.holds(end - 1) {
				break;
			}
			let below = self.line_at_range(row);
			let Some(line) = below.filter(|line| line.surface.is_none()) else {
				break;
			};
			joiner.push(next, line, &mut out);
		}
		joiner.end(out);
		found
	}
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeSet;

	use super::*;
	use crate::config::Config;

	/// A `cols`×2 screen fed `input`.
	fn screen(cols: u16, input: &str) -> Screen {
		let mut screen = Screen::new(cols, 2);
		screen.feed(input.as_bytes());
		screen
	}

	#[test]
	fn marks_cells_matching_a_regular_expression() {
		let mut s = screen(10, "abaa\r\nxyxyx");
		s.set_marker(Some(Marker::regex("a", 3).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 0, 3), (0, 2, 3), (0, 3, 3)]);
		assert!(s.has_marker());
		s.set_marker(None);
		assert_eq!(s.marked_cells(), []);
		assert!(!s.has_marker());
	}

	#[test]
	fn counts_matches_through_the_scrollback() {
		let mut s = screen(10, "aa\r\nba\r\nxx\r\nna");
		assert_eq!(s.marker_matches(), 0);
		s.set_marker(Some(Marker::text("a", 1).unwrap()));
		// Two lines scrolled into history, two on the grid; adjacent matches
		// count apart even though their cells form one marked run.
		assert_eq!(s.marker_matches(), 4);
		s.feed(b"\x1b[?1049h\x1b[2J\x1b[Hxa");
		s.set_marker(Some(Marker::text("a", 1).unwrap()));
		assert_eq!(s.marker_matches(), 1);
	}

	#[test]
	fn hits_carry_their_range_row_and_columns() {
		let mut s = screen(10, "a moo\r\nmoo\r\nx\r\nmoo moo");
		assert_eq!(s.marker_hits(), []);
		s.set_marker(Some(Marker::text("moo", 1).unwrap()));
		// Two lines in the scrollback (-2, -1), two on the grid (0, 1).
		assert_eq!(s.marker_hits(), [(-2, 2, 3), (-1, 0, 3), (1, 0, 3), (1, 4, 3)]);
		// A wide character counts both of its columns.
		let mut s = screen(10, "中moo");
		s.set_marker(Some(Marker::text("中m", 1).unwrap()));
		assert_eq!(s.marker_hits(), [(0, 0, 3)]);
	}

	#[test]
	fn marks_literal_text_with_and_without_case() {
		let mut s = screen(10, "Moo moo");
		s.set_marker(Some(Marker::text("moo", 1).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 4, 1), (0, 5, 1), (0, 6, 1)]);
		s.set_marker(Some(Marker::itext("moo", 2).unwrap()));
		assert_eq!(s.marked_cells(), [
			(0, 0, 2),
			(0, 1, 2),
			(0, 2, 2),
			(0, 4, 2),
			(0, 5, 2),
			(0, 6, 2)
		]);
	}

	#[test]
	fn marks_whole_wide_characters() {
		let mut s = screen(20, "テスト世界");
		s.set_marker(Some(Marker::regex("テ", 3).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 0, 3), (0, 1, 3)]);
		s.set_marker(Some(Marker::regex("世", 3).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 6, 3), (0, 7, 3)]);
		s.set_marker(Some(Marker::text("世界", 3).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 6, 3), (0, 7, 3), (0, 8, 3), (0, 9, 3)]);
	}

	#[test]
	fn runs_split_on_the_mark_group() {
		let mut s = screen(8, "ab");
		s.set_marker(Some(Marker::text("b", 2).unwrap()));
		let runs = s.runs(0);
		assert_eq!(
			runs
				.iter()
				.map(|run| (run.text.as_str(), run.mark))
				.collect::<Vec<_>>(),
			[("a", 0), ("b", 2)]
		);
	}

	#[test]
	fn marks_are_clamped_to_the_three_groups() {
		let mut s = screen(8, "ab");
		s.set_marker(Some(Marker::text("b", 9).unwrap()));
		assert_eq!(s.marked_cells(), [(0, 1, MAX_MARK_GROUP)]);
	}

	#[test]
	fn scroll_to_mark_walks_marked_lines() {
		let config = Config { scrollback_lines: 10, ..Config::default() };
		let mut s = Screen::with_config(5, 5, config);
		for i in 0..15 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		s.set_marker(Some(Marker::regex(r"\d+", 3).unwrap()));
		for offset in 1..=10 {
			assert!(s.scroll_to_mark(0, true));
			assert_eq!(s.display_offset(), offset);
		}
		assert!(!s.scroll_to_mark(0, true));
		for offset in 1..=10 {
			assert!(s.scroll_to_mark(0, false));
			assert_eq!(s.display_offset(), 10 - offset);
		}
		assert!(!s.scroll_to_mark(0, false));
	}

	#[test]
	fn scroll_to_mark_needs_a_marker_and_a_scrollback() {
		let mut s = Screen::new(5, 5);
		for i in 0..15 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert!(!s.scroll_to_mark(0, true));
		s.feed(b"\x1b[?1049h");
		s.set_marker(Some(Marker::regex(r"\d+", 1).unwrap()));
		assert!(!s.scroll_to_mark(0, true), "the alternate screen has no scrollback");
	}

	#[test]
	fn search_snapshot_matches_sync_hits_and_honors_cancel() {
		let config = Config { scrollback_lines: 1000, ..Config::default() };
		let mut s = Screen::with_config(20, 4, config);
		for i in 0..400 {
			let tag = if i % 37 == 0 { "needle" } else { "straw" };
			s.feed(format!("row {i} {tag}\r\n").as_bytes());
		}
		let marker = Marker::itext("NEEDLE", 1).unwrap();
		s.set_marker(Some(marker.clone()));
		let expected = s.marker_hits();
		let snap = s.search_snapshot();
		let cancel = AtomicBool::new(false);
		assert_eq!(snap.find_hits(&marker, &cancel), Some(expected));
		cancel.store(true, Ordering::Relaxed);
		assert_eq!(snap.find_hits(&marker, &cancel), None);
	}

	/// A `cols`×`rows` screen keeping a long scrollback, fed `input`.
	fn long(cols: u16, rows: u16, input: &str) -> Screen {
		let config = Config { scrollback_lines: 100_000, ..Config::default() };
		let mut screen = Screen::with_config(cols, rows, config);
		screen.feed(input.as_bytes());
		screen
	}

	/// Marks `marker` on `s`: its hits, which its count and a search in the
	/// background agree on.
	fn hits(s: &mut Screen, marker: Marker) -> Vec<(i64, u16, u16)> {
		let snapshot = s.search_snapshot();
		let found = snapshot.find_hits(&marker, &AtomicBool::new(false));
		s.set_marker(Some(marker));
		let hits = s.marker_hits();
		assert_eq!(found.as_ref(), Some(&hits), "in the background");
		assert_eq!(s.marker_matches(), hits.len());
		hits
	}

	/// [`hits`] of the case-sensitive `text`.
	fn find(s: &mut Screen, text: &str) -> Vec<(i64, u16, u16)> {
		hits(s, Marker::text(text, 1).unwrap())
	}

	/// [`hits`] of the regular expression `pattern`.
	fn find_regex(s: &mut Screen, pattern: &str) -> Vec<(i64, u16, u16)> {
		hits(s, Marker::regex(pattern, 1).unwrap())
	}

	/// The stretches of marked cells on the visible rows, as (row, first
	/// column, columns).
	fn marked(s: &Screen) -> Vec<(u16, u16, u16)> {
		let mut out: Vec<(u16, u16, u16)> = Vec::new();
		for (row, col, _) in s.marked_cells() {
			match out.last_mut() {
				Some((at, first, cols)) if *at == row && *first + *cols == col => *cols += 1,
				_ => out.push((row, col, 1)),
			}
		}
		out
	}

	#[test]
	fn a_match_across_a_wrap_counts_once_and_shows_on_both_rows() {
		let mut s = Screen::new(20, 4);
		s.feed(b"error: connection refused\r\nconnection refused");
		// 13 of its columns end the first row, 5 start the second.
		let whole = [(0, 7, 18), (2, 0, 18)];
		assert_eq!(find(&mut s, "connection refused"), whole);
		assert_eq!(marked(&s), [(0, 7, 13), (1, 0, 5), (2, 0, 18)]);
		assert_eq!(hits(&mut s, Marker::itext("Connection REFUSED", 1).unwrap()), whole);
		assert_eq!(find(&mut s, "Connection REFUSED"), []);
		assert_eq!(marked(&s), []);
	}

	#[test]
	fn a_match_runs_on_over_three_rows() {
		let mut s = Screen::new(10, 4);
		s.feed(b"error: connection refused");
		assert_eq!(find(&mut s, "connection refused"), [(0, 7, 18)]);
		assert_eq!(marked(&s), [(0, 7, 3), (1, 0, 10), (2, 0, 5)]);
		// An earlier alternative wins the cells they share.
		let shared = Marker::text("on r", 3).unwrap();
		let whole = Marker::text("connection refused", 1).unwrap();
		s.set_marker(Some(Marker::combine([shared, whole])));
		let mut cells = s.marked_cells();
		assert_eq!(cells.len(), 18);
		cells.retain(|&(_, _, group)| group == 3);
		assert_eq!(cells, [(1, 5, 3), (1, 6, 3), (1, 7, 3), (1, 8, 3)]);
	}

	#[test]
	fn a_chinese_phrase_is_found_across_a_wrap() {
		let mut s = Screen::new(10, 4);
		s.feed("日志：连接被拒绝\r\n连接被拒绝".as_bytes());
		assert_eq!(find(&mut s, "连接被拒绝"), [(0, 6, 10), (2, 0, 10)]);
		assert_eq!(marked(&s), [(0, 6, 4), (1, 0, 6), (2, 0, 10)]);
	}

	#[test]
	fn the_blank_a_wide_character_leaves_at_a_rows_end_is_not_a_space() {
		// Erased in the default colors and in others.
		for erase in ["", "\x1b[44m\x1b[2J"] {
			let mut s = Screen::new(9, 4);
			s.feed(erase.as_bytes());
			// 接 takes two columns and only one is left of the first row.
			s.feed("日志：连接被拒绝".as_bytes());
			for row in [0, -2] {
				// The column left blank lies between the match's ends, unmarked.
				let hit = (row, 6, 11);
				assert_eq!(find(&mut s, "连接被拒绝"), [hit]);
				let rows: Vec<_> = s.shown().hit_rows(hit).collect();
				assert_eq!(rows, [(row, 6, 2), (row + 1, 0, 8)]);
				assert_eq!(find(&mut s, "连 接"), []);
				// Again from the scrollback, which keeps no erased cells.
				s.feed(b"\x1b[m\r\n1\r\n2\r\n3\r\n4");
			}
			assert_eq!(find(&mut s, "连接被拒绝"), [(-6, 6, 11)]);
			s.scroll_display(6);
			assert_eq!(marked(&s), [(0, 6, 2), (1, 0, 8)]);
		}
		// A printed one is.
		let mut s = Screen::new(4, 4);
		s.feed(b"abc def");
		assert_eq!(find(&mut s, "c d"), [(0, 2, 3)]);
		assert_eq!(find(&mut s, "cd"), []);
	}

	#[test]
	fn whole_words_and_regular_expressions_match_across_a_wrap() {
		let mut s = Screen::new(20, 4);
		s.feed(b"error: connection refused");
		assert_eq!(find_regex(&mut s, r"\brefused\b"), [(0, 18, 7)]);
		assert_eq!(find_regex(&mut s, r"con\w+ ref\w+"), [(0, 7, 18)]);
		assert_eq!(marked(&s), [(0, 7, 13), (1, 0, 5)]);
		// What starts a row after a wrap, or ends one before it, is no word.
		assert_eq!(find_regex(&mut s, r"\bfused\b"), []);
		assert_eq!(find_regex(&mut s, r"\bre\b"), []);
	}

	#[test]
	fn anchors_mean_the_ends_of_the_line_not_of_a_row() {
		let mut s = Screen::new(10, 4);
		s.feed(b"error: connection refused\r\nfused");
		assert_eq!(find_regex(&mut s, "^error"), [(0, 0, 5)]);
		assert_eq!(find_regex(&mut s, "^nection"), []);
		assert_eq!(find_regex(&mut s, "^fused"), [(3, 0, 5)]);
		assert_eq!(find_regex(&mut s, "refused$"), [(1, 8, 7)]);
		assert_eq!(find_regex(&mut s, "con$"), []);
		assert_eq!(find_regex(&mut s, "^.*$"), [(0, 0, 25), (3, 0, 5)]);
	}

	#[test]
	fn two_matches_in_one_wrapped_line_count_apart() {
		let mut s = Screen::new(15, 4);
		s.feed(b"connection refused, connection refused");
		assert_eq!(find(&mut s, "connection refused"), [(0, 0, 18), (1, 5, 18)]);
		assert_eq!(marked(&s), [(0, 0, 15), (1, 0, 3), (1, 5, 10), (2, 0, 8)]);
	}

	#[test]
	fn a_newline_ends_a_line_that_fills_its_row() {
		let mut s = Screen::new(20, 4);
		s.feed(b"error: connection re\r\nfused");
		assert_eq!(find(&mut s, "refused"), []);
		assert_eq!(find_regex(&mut s, "^fused$"), [(1, 0, 5)]);
		assert_eq!(find_regex(&mut s, "re$"), [(0, 18, 2)]);
	}

	#[test]
	fn a_line_goes_on_from_one_page_of_the_scrollback_to_the_next() {
		let after = "line\r\n".repeat(3 * PAGE);
		// The line's rows both end the oldest page, lie on either side of its
		// end, and start the next.
		for above in [PAGE - 2, PAGE - 1, PAGE] {
			let above_it = "line\r\n".repeat(above);
			let mut s = long(20, 4, &format!("{above_it}error: connection refused\r\n{after}"));
			assert!(s.scroll.history.cold_pages() >= 2);
			let row = above as i64 - s.history_len() as i64;
			assert_eq!(find(&mut s, "connection refused"), [(row, 7, 18)], "below {above} rows");
		}
		// One that takes two pages, every other row of it ending inside a word.
		let words: Vec<String> = (0..600).map(|n| format!("word{n:03}")).collect();
		let mut s = long(20, 4, &format!("line\r\n{}\r\n{after}", words.join(" ")));
		let top = 1 - s.history_len() as i64;
		let all: Vec<_> = (0..600)
			.map(|n| (top + n * 8 / 20, (n * 8 % 20) as u16, 7))
			.collect();
		assert_eq!(find_regex(&mut s, r"word\d\d\d"), all);
		// From the scrollback into the grid.
		let mut s = long(20, 4, "error: connection refused\r\n1\r\n2\r\n3");
		assert_eq!(find(&mut s, "connection refused"), [(-1, 7, 18)]);
		assert_eq!(marked(&s), [(0, 0, 5)]);
		s.scroll_display(1);
		assert_eq!(marked(&s), [(0, 7, 13), (1, 0, 5)]);
	}

	#[test]
	fn a_match_counts_once_at_every_width() {
		let log: String = (0..600)
			.map(|n| if n % 7 == 0 { "refused" } else { "served" })
			.flat_map(|tag| ["2026-12-31T12:00:00 worker connection ", tag, " in 12 ms\r\n"])
			.collect();
		let mut s = long(120, 10, &log);
		assert_eq!(find(&mut s, "connection refused").len(), 86);
		for cols in [90, 47, 41, 13, 120] {
			// The oldest rows keep their width until the drag ends.
			s.resize_interactive(cols, 10);
			assert!(s.has_deferred_reflow());
			assert_eq!(find(&mut s, "connection refused").len(), 86, "at {cols} columns");
			s.settle_reflow();
			assert_eq!(find(&mut s, "connection refused").len(), 86, "settled at {cols} columns");
		}
	}

	/// Checks, wherever the screen is scrolled to, that the cells it marks are
	/// those of `marker`'s hits, which it returns.
	fn drawn_as_counted(s: &mut Screen, marker: Marker) -> Vec<(i64, u16, u16)> {
		let hits = hits(s, marker);
		let counted: BTreeSet<(i64, u16)> = hits
			.iter()
			.flat_map(|&hit| s.shown().hit_rows(hit))
			.flat_map(|(row, col, cols)| (col..col + cols).map(move |col| (row, col)))
			.collect();
		for offset in 0..=s.history_len() {
			s.set_offset(offset);
			let top = -(offset as i64);
			let cells = s.marked_cells().into_iter();
			let drawn = cells.map(|(row, col, _)| (top + i64::from(row), col));
			let shown = counted.range((top, 0)..(top + s.rows as i64, 0));
			assert!(drawn.eq(shown.copied()), "scrolled up by {offset}");
		}
		hits
	}

	#[test]
	fn what_is_marked_is_what_is_counted_wherever_rows_wrap() {
		// Lines from none to many rows long, of narrow and wide characters,
		// clusters, blanks and tabs.
		let words = ["refused ", "被拒绝", "a", "  ", "e\u{301}tat", "\t", "接。", "x1", "🚀"];
		let mut output = String::new();
		for n in 0..300usize {
			for i in 0..n % 23 {
				output.push_str(words[(n * 7 + i * i) % words.len()]);
			}
			output.push_str("\r\n");
		}
		for cols in [1, 2, 7, 20, 33] {
			let mut s = long(cols, 5, &output);
			for pattern in ["a", "拒绝", r"\w+", r"\S+$", "^.", r"refused\s*被", "🚀|\u{301}", "x*"]
			{
				let marker = Marker::regex(pattern, 1).unwrap();
				drawn_as_counted(&mut s, marker);
			}
		}
	}

	#[test]
	fn a_line_past_the_limit_is_cut_where_every_reader_cuts_it() {
		const COLS: usize = 100;
		let stretch = LINE_CELLS.div_ceil(COLS);
		// Six stretches' worth, not at the first row of the screen.
		let above = 37;
		let needles = 6 * stretch * COLS / 7;
		let line = "needle ".repeat(needles);
		let mut s = long(COLS as u16, 10, &format!("{}{line}\r\n", "\r\n".repeat(above)));
		let top = above as i64 - s.history_len() as i64;
		// All of them but those lying across a cut: before a row numbered a
		// multiple of the stretch, once that many rows lie above it.
		let cut = |row: usize| (above + row).is_multiple_of(stretch) && row >= stretch;
		let kept: Vec<_> = (0..needles)
			.map(|n| n * 7)
			.filter(|at| at / COLS == (at + 5) / COLS || !cut((at + 5) / COLS))
			.map(|at| (top + (at / COLS) as i64, (at % COLS) as u16, 6))
			.collect();
		let missed = needles - kept.len();
		assert!((1..=5).contains(&missed), "{missed} across the cuts");
		assert_eq!(drawn_as_counted(&mut s, Marker::itext("NEEDLE", 1).unwrap()), kept);
		// A cut is no end of the line, nor of a word.
		assert_eq!(drawn_as_counted(&mut s, Marker::regex(r"\bneedle\b", 1).unwrap()), kept);
		assert_eq!(find_regex(&mut s, "^."), [(top, 0, 1)]);
		assert_eq!(find_regex(&mut s, ".$").len(), 1);
		assert_eq!(find_regex(&mut s, r"\b(eedle|edle|dle|le|e|n|ne|nee|need|needl)\b"), []);
		// Up to the limit a line is whole wherever it lies.
		for above in [0, 1, stretch / 2, stretch - 1] {
			let line = "needle ".repeat(stretch * COLS / 7);
			let mut s = long(COLS as u16, 10, &format!("{}{line}\r\n", "\r\n".repeat(above)));
			let whole = drawn_as_counted(&mut s, Marker::text("needle", 1).unwrap());
			assert_eq!(whole.len(), stretch * COLS / 7, "below {above} rows");
		}
	}

	#[test]
	fn drawing_a_row_of_an_endless_line_reads_a_few_pages_around_it() {
		use crate::screen::scrollback::unpack_count;

		for cols in [4, 80] {
			let mut s = long(cols, 50, &"needle ".repeat(300_000 * usize::from(cols) / 100));
			assert!(s.scroll.history.cold_pages() > 80);
			s.set_marker(Some(Marker::text("needle", 1).unwrap()));
			s.set_offset(s.history_len() / 2);
			let before = unpack_count();
			assert!(!s.marked_cells().is_empty());
			let read = unpack_count() - before;
			assert!(read <= 2 * LINE_ROWS / PAGE + 2, "{read} pages at {cols} columns");
			// Until something changes the line is not read again.
			let stamps: Vec<u64> = (0..50).map(|row| s.row_stamp(row)).collect();
			assert_eq!((0..50).map(|row| s.row_stamp(row)).collect::<Vec<_>>(), stamps);
			assert_eq!(unpack_count() - before, read);
		}
	}

	/// The marked text of row `row` as renderers draw it.
	fn marked_text(s: &Screen, row: u16) -> String {
		let runs = s.shown().runs(row).into_iter();
		runs
			.filter(|run| run.mark != 0)
			.map(|run| run.text)
			.collect()
	}

	#[test]
	fn a_row_is_drawn_again_when_the_rows_it_is_joined_to_mark_it_anew() {
		let mut s = Screen::new(20, 4);
		s.set_marker(Some(Marker::text("refused", 1).unwrap()));
		s.feed(b"error: connection refus");
		let unmarked = s.row_stamp(0);
		assert_eq!(marked_text(&s, 0), "");
		s.feed(b"ed");
		let stamp = s.row_stamp(0);
		assert_ne!(stamp, unmarked);
		assert_eq!([marked_text(&s, 0), marked_text(&s, 1)], ["re", "fused"]);
		// Not for text that marks it no differently.
		s.feed(b" again");
		assert_eq!(s.row_stamp(0), stamp);
		s.feed(b"\r\x1b[K");
		assert_ne!(s.row_stamp(0), stamp);
		assert_eq!(marked_text(&s, 0), "");
		// Nor is it only the rows below that count.
		s.feed(b"fused");
		let stamp = s.row_stamp(1);
		assert_eq!(marked_text(&s, 1), "fused");
		s.feed(b"\x1b[1;19HR");
		assert_ne!(s.row_stamp(1), stamp);
		assert_eq!(marked_text(&s, 1), "");
	}

	#[test]
	fn a_held_update_marks_the_rows_it_froze() {
		let mut s = Screen::new(20, 3);
		s.set_marker(Some(Marker::text("refused", 1).unwrap()));
		s.feed(b"error: connection refused\r\n1\x1b[?2026h\x1b[2J\x1b[H");
		assert_eq!([marked_text(&s, 0), marked_text(&s, 1)], ["re", "fused"]);
		// The frame starts below the line's first row, and the live screen goes
		// on scrolling under it.
		let mut s = Screen::new(20, 2);
		s.set_marker(Some(Marker::text("refused", 1).unwrap()));
		s.feed(b"error: connection refused\r\n1\x1b[?2026h\r\n2\r\n3");
		assert_eq!([marked_text(&s, 0), marked_text(&s, 1)], ["fused", ""]);
	}

	#[test]
	fn scroll_to_mark_stops_once_where_a_match_starts() {
		let line = "error: connection refused\r\n";
		let mut s = long(20, 3, &format!("1\r\n{line}2\r\n3\r\n{line}4\r\n5\r\n6"));
		s.set_marker(Some(Marker::text("connection refused", 2).unwrap()));
		for offset in [2, 6] {
			assert!(s.scroll_to_mark(2, true));
			assert_eq!(s.display_offset(), offset);
		}
		assert!(!s.scroll_to_mark(2, true));
		assert!(!s.scroll_to_mark(1, false), "none in that group");
		assert!(s.scroll_to_mark(0, false));
		assert_eq!(s.display_offset(), 2);
		assert!(!s.scroll_to_mark(0, false));
	}
}
