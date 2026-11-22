//! embedder can highlight search hits in the grid.
//!
//! A mark is a group number 1…3 carried by a cell (kitty stores it in two bits
//! of the cell attributes); the embedder draws each group with its own
//! `mark1_foreground`/`mark1_background` … color. [`Screen::set_marker`] takes
//! a [`Marker`] — a literal text, a case-insensitive literal or a regular
//! expression — and marks every line in the scrollback, the main grid and the
//! alternate grid; [`Run::mark`](crate::Run::mark) reports the group of each
//! cell a renderer draws, and [`Screen::scroll_to_mark`] jumps between marked
//! lines.

use regex::Regex;

use super::Screen;
use crate::cell::{Cell, Line, Width};

pub const MAX_MARK_GROUP: u8 = 3;

///
/// Every line is matched as one string: erased cells read as spaces, a wide
/// character once (matching it marks both of its columns), and a tab is not
/// distinguishable from the spaces it skipped because this crate moves the
/// cursor over a tab instead of storing one in a cell.
#[derive(Clone, Debug)]
pub struct Marker {
	/// The pattern and group of every alternative, in matching order.
	patterns: Vec<(u8, Regex)>,
}

impl Marker {
	/// A marker for the literal `text`, in `group` (1…3).
	///
	/// Fails only if the escaped text is too large for the regex engine
	/// (`regex::Error::CompiledTooBig`).
	pub fn text(text: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(&regex::escape(text))?)] })
	}

	/// A marker for the literal `text`, ignoring case, in `group` (1…3).
	pub fn itext(text: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(&format!("(?i){}", regex::escape(text)))?)] })
	}

	/// A marker for the regular expression `pattern`, in `group` (1…3).
	pub fn regex(pattern: &str, group: u8) -> Result<Self, regex::Error> {
		Ok(Self { patterns: vec![(group, Regex::new(pattern)?)] })
	}

	/// A marker for several regular expressions, each in its own group
	/// (kitty's multiple-regex marker): the first alternative that matches a
	/// cell wins.
	pub fn regexes(patterns: &[(u8, &str)]) -> Result<Self, regex::Error> {
		let patterns = patterns
			.iter()
			.map(|(group, pattern)| Regex::new(pattern).map(|regex| (*group, regex)))
			.collect::<Result<Vec<_>, _>>()?;
		Ok(Self { patterns })
	}

	/// Whether any alternative matches `line`'s text, as
	/// [`Screen::set_marker`] would mark it.
	pub(super) fn finds(&self, line: &Line) -> bool {
		let (text, _) = line_text(line);
		self.patterns.iter().any(|(_, regex)| regex.is_match(&text))
	}

	/// The group of every alternative, for tests and diagnostics.
	#[must_use]
	pub fn groups(&self) -> Vec<u8> {
		self.patterns.iter().map(|(group, _)| *group).collect()
	}

	/// The same marker with every group folded into 1…3, which is all a cell
	/// can carry.
	fn clamped(self) -> Self {
		Self {
			patterns: self
				.patterns
				.into_iter()
				.map(|(group, regex)| (group.clamp(1, MAX_MARK_GROUP), regex))
				.collect(),
		}
	}
}

impl Screen {
	/// Marks the cells matching `marker`, replacing all existing marks; `None`
	///
	/// Marks are computed for the content the screen holds now, as kitty does
	/// when a marker is set; content printed afterwards is not marked until
	/// draws it).
	pub fn set_marker(&mut self, marker: Option<Marker>) {
		self.touch();
		let marker = marker.map(Marker::clamped);
		self.marker.clone_from(&marker);
		let Some(marker) = marker else {
			self
				.history
				.for_each_mut(|line| clear_marks(line.cells_mut()));
			for line in &mut self.grid {
				clear_marks(line.cells_mut());
			}
			if let Some(main) = &mut self.main_stash {
				for line in main.iter_mut() {
					clear_marks(line.cells_mut());
				}
			}
			return;
		};
		self.history.for_each_mut(|line| mark_cells(line, &marker));
		for line in &mut self.grid {
			mark_cells(line, &marker);
		}
		if let Some(main) = self.main_stash.as_mut() {
			for line in main.iter_mut() {
				mark_cells(line, &marker);
			}
		}
	}

	#[must_use]
	pub const fn has_marker(&self) -> bool {
		self.marker.is_some()
	}

	/// How many matches the marker finds in the active screen's lines: the
	/// scrollback and the grid, or only the alternate grid (which has no
	/// scrollback); 0 without a marker. Lines are matched one at a time, as
	/// [`Screen::set_marker`] marks them, so adjacent matches count apart.
	#[must_use]
	pub fn marker_matches(&self) -> usize {
		let Some(marker) = &self.marker else {
			return 0;
		};
		let mut count = 0;
		let mut visit = |line: &Line| {
			let (text, _) = line_text(line);
			count += marker
				.patterns
				.iter()
				.map(|(_, regex)| regex.find_iter(&text).count())
				.sum::<usize>();
		};
		if !self.alt_screen() {
			if let Some(deferred) = &self.deferred_history {
				deferred.history.visit(&mut visit);
			}
			self.history.visit(&mut visit);
		}
		self.grid.iter().for_each(visit);
		count
	}

	/// Every match of the marker in the active screen's lines, oldest first,
	/// as (range row, first column, columns): grid rows count from 0 at the
	/// top of the grid and scrollback lines from -1 (the newest) down, so a
	/// match shows at visible row `row + display_offset` (see
	/// [`Screen::display_offset`], [`Screen::scroll_display`]). Empty
	/// without a marker; lines are matched one at a time, as they are marked.
	#[must_use]
	pub fn marker_hits(&self) -> Vec<(i64, u16, u16)> {
		let Some(marker) = &self.marker else {
			return Vec::new();
		};
		let history = if self.alt_screen() {
			0
		} else {
			self.history.len()
		};
		let mut out = Vec::new();
		let mut i = 0;
		let mut visit = |line: &Line| {
			let row = i as i64 - history as i64;
			i += 1;
			let (text, columns) = line_text(line);
			for (_, regex) in &marker.patterns {
				for found in regex.find_iter(&text) {
					let mut cells = columns
						.iter()
						.filter(|&&(start, end, ..)| start < found.end() && end > found.start());
					let Some(&(_, _, first, width)) = cells.next() else {
						continue;
					};
					let last = cells
						.next_back()
						.map_or(first + width, |&(_, _, col, w)| col + w);
					out.push((row, first as u16, (last - first) as u16));
				}
			}
		};
		if history > 0 {
			if let Some(deferred) = &self.deferred_history {
				deferred.history.visit(&mut visit);
			}
			self.history.visit(&mut visit);
		}
		self.grid.iter().for_each(visit);
		out
	}

	/// The marks of the visible rows, as (row, column, group), oldest first.
	#[must_use]
	pub fn marked_cells(&self) -> Vec<(u16, u16, u8)> {
		let mut out = Vec::new();
		for row in 0..self.rows {
			let Some(line) = self.visible_line(row) else {
				continue;
			};
			for (col, cell) in line.cells().iter().enumerate() {
				if cell.mark() != 0 {
					out.push((row as u16, col as u16, cell.mark()));
				}
			}
		}
		out
	}
}

/// Clears every cell's mark; true when one had any.
fn clear_marks(cells: &mut [Cell]) -> bool {
	let mut had = false;
	for cell in cells {
		had |= cell.mark() != 0;
		cell.set_mark(0);
	}
	had
}

/// Marks the cells of one row that `marker` matches; true when its marks
/// may have changed (it had some or has some now).
fn mark_cells(line: &mut Line, marker: &Marker) -> bool {
	let had = clear_marks(line.cells_mut());
	let (text, columns) = line_text(line);
	let cells = line.cells_mut();
	if text.is_empty() {
		return had;
	}
	let mut marked = false;
	for (group, regex) in &marker.patterns {
		for found in regex.find_iter(&text) {
			for &(start, end, col, width) in &columns {
				if start >= found.end() || end <= found.start() {
					continue;
				}
				for at in col..(col + width).min(cells.len()) {
					// The earlier alternative wins a cell, as kitty's single
					// combined regular expression does.
					if cells[at].mark() == 0 {
						cells[at].set_mark(*group);
						marked = true;
					}
				}
			}
		}
	}
	had || marked
}

/// The row's text and, for every character of it, the byte range it occupies,
/// the column it starts at and the columns it covers.
///
/// column of a wide character carries no character of its own, and the erased
/// cells trailing the row's text are dropped, as kitty does when it hands a
/// line to a marker.
fn line_text(line: &Line) -> (String, Vec<(usize, usize, usize, usize)>) {
	let cells = line.cells();
	let mut text = String::new();
	let mut columns = Vec::new();
	let mut len = cells.len();
	while len > 0 {
		let cell = &cells[len - 1];
		if cell.width() == Width::Spacer || (cell.ch() == '\0' && !cell.has_extra()) {
			len -= 1;
			continue;
		}
		break;
	}
	let mut col = 0;
	while col < len {
		let cell = &cells[col];
		if cell.width() == Width::Spacer {
			// The second column of a wide character: no character of its own.
			col += 1;
			continue;
		}
		if let Some(block) = cell.multicell()
			&& !block.is_origin()
		{
			// The rest of an OSC 66 block holds no text of its own; the origin
			// carries the whole block.
			col += 1;
			continue;
		}
		let width = match cell.multicell() {
			Some(block) => usize::from(block.cells_wide()),
			None
				if cell.width() == Width::Wide
					&& cells
						.get(col + 1)
						.is_some_and(|next| next.width() == Width::Spacer) =>
			{
				2
			},
			None => 1,
		};
		let start = text.len();
		text.push(if cell.ch() == '\0' { ' ' } else { cell.ch() });
		if let Some(extra) = line.extra(col) {
			text.push_str(extra);
		}
		columns.push((start, text.len(), col, width));
		col += width;
	}
	(text, columns)
}

#[cfg(test)]
mod tests {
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
}
