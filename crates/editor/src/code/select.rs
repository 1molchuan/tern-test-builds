//! Caret motion and multi-cursor operations on selections, as pure functions.
//!
//! They work over the text and the display map (visual rows: wrapped
//! lines move by row, and vertical motion keeps each caret's goal display
//! column).
//!
//! Motions follow the macOS text system: ←/→ collapse a selection to its
//! side before moving, ⌥ moves by words (the word semantics shared with
//! every text field, `stencil_textbuf::segment`), ⌘←/→ go to the visual
//! row's start (first non-blank first, then column 0) and end, ⌘↑/↓ to the
//! document's ends, ⇧ extends every motion.
//!
//! Multi-cursor (plan §4.4.1): ⌘D adds the next occurrence of the primary
//! selection (or selects the word under the caret, then matches whole words
//! case-sensitively), ⌥⌘D moves the primary to the next occurrence, ⇧⌘L
//! selects every occurrence, ⌃⇧↑/↓ add a caret on the row above the
//! topmost / below the bottommost caret, ⌥⇧I puts a caret at each line end
//! of the selections, Esc collapses to the primary.

use std::ops::Range;

use smallvec::SmallVec;
use stencil_textbuf::{
	Rope, Selection, Selections,
	search::{Matcher, Query},
	segment,
};

use super::display::DisplayMap;
use crate::limits;

/// A caret motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
	/// ← one grapheme.
	Left,
	/// → one grapheme.
	Right,
	/// ⌥← to a word start.
	WordLeft,
	/// ⌥→ to a word end.
	WordRight,
	/// ⌘← the visual row's start (smart: first non-blank, then column 0).
	RowStart,
	/// ⌘→ the visual row's end.
	RowEnd,
	/// ↑ one visual row.
	Up,
	/// ↓ one visual row.
	Down,
	/// ⇞/⇟ by this many rows (negative: up).
	Page(i64),
	/// ⌘↑ the document's start.
	DocStart,
	/// ⌘↓ the document's end.
	DocEnd,
}

/// Moves every selection by `motion`; `extend` keeps the anchors.
pub fn motion(
	text: &Rope,
	map: &mut DisplayMap,
	sels: &Selections,
	motion: Motion,
	extend: bool,
) -> Selections {
	let mut out = sels.clone();
	out.transform(|sel| move_one(text, map, sel, motion, extend));
	out
}

/// One selection moved by `motion`.
fn move_one(
	text: &Rope,
	map: &mut DisplayMap,
	sel: Selection,
	motion: Motion,
	extend: bool,
) -> Selection {
	let head = sel.head;
	let collapse = !extend && !sel.is_empty();
	let (to, goal) = match motion {
		Motion::Left if collapse => (sel.start(), None),
		Motion::Right if collapse => (sel.end(), None),
		Motion::Left => (segment::prev_grapheme(text, head), None),
		Motion::Right => (segment::next_grapheme(text, head), None),
		Motion::WordLeft => (segment::word_left(text, head), None),
		Motion::WordRight => (segment::word_right(text, head), None),
		Motion::RowStart => (row_start(text, map, head), None),
		Motion::RowEnd => (row_end(text, map, head), None),
		Motion::Up | Motion::Down | Motion::Page(_) => {
			let rows = match motion {
				Motion::Up => -1,
				Motion::Down => 1,
				Motion::Page(n) => n,
				_ => 0,
			};
			let from = if collapse {
				if rows < 0 { sel.start() } else { sel.end() }
			} else {
				head
			};
			vertical(text, map, from, sel.goal, rows)
		},
		Motion::DocStart => (0, None),
		Motion::DocEnd => (text.len(), None),
	};
	if extend {
		Selection { anchor: sel.anchor, head: to, goal }
	} else {
		Selection { anchor: to, head: to, goal }
	}
}

/// The position `rows` visual rows from `from` at the goal column (the
/// column of `from` when there is none yet); past either end: the
/// document's start or end.
pub fn vertical(
	text: &Rope,
	map: &mut DisplayMap,
	from: usize,
	goal: Option<u32>,
	rows: i64,
) -> (usize, Option<u32>) {
	let (_, row, col) = map.point(text, from);
	let goal = goal.unwrap_or(col);
	let mut target = row as i64 + rows;
	// Phantom rows (an inline diff's deleted lines) hold no text: going up
	// lands above them, going down on the line below them.
	if rows < 0 && target >= 0 && map.is_phantom(target as u64) {
		let (line, _) = map.line_of(target as u64);
		target = map.top_of(line) as i64 - 1;
	}
	if target < 0 {
		return (0, Some(goal));
	}
	if target as u64 >= map.rows() {
		return (text.len(), Some(goal));
	}
	(map.hit(text, target as u64, f64::from(goal)), Some(goal))
}

/// ⌘←: the first non-blank of the row (on a line's first row), then its
/// start.
fn row_start(text: &Rope, map: &mut DisplayMap, at: usize) -> usize {
	let (line, row, _) = map.point(text, at);
	let (_, sub) = map.line_of(row);
	let line_start = text.line_to_byte(line);
	let (start, _) = map.row(text, line, sub);
	let begin = line_start + start.byte as usize;
	if sub > 0 {
		return begin;
	}
	let range = text.line_range(line);
	let mut first = range.start;
	for c in text.chars_at(range.start) {
		if first >= range.end || !(c == ' ' || c == '\t') {
			break;
		}
		first += 1;
	}
	if at == first { begin } else { first }
}

/// ⌘→: the row's end (before a wrapped row's break).
fn row_end(text: &Rope, map: &mut DisplayMap, at: usize) -> usize {
	let (line, row, _) = map.point(text, at);
	let (_, sub) = map.line_of(row);
	let line_start = text.line_to_byte(line);
	let (_, next) = map.row(text, line, sub);
	let last = sub + 1 >= map.line_rows(line);
	if last {
		text.line_range(line).end
	} else {
		segment::prev_grapheme(text, line_start + next)
	}
}

/// The word around the caret of `sel`, or `sel` when it selects text.
pub fn word_of(text: &Rope, sel: Selection) -> Selection {
	if !sel.is_empty() {
		return sel;
	}
	let (a, b) = segment::word_at(text, sel.head);
	Selection::new(a, b)
}

/// A literal query for `needle` (whole word, case-sensitive when the
/// needle came from expanding a caret to a word).
fn query(needle: &str, word: bool) -> Option<Matcher> {
	Matcher::new(&Query { pattern: needle.to_owned(), case: word, word, regex: false, within: None })
		.ok()
}

/// ⌘D: selects the word under the primary caret, or adds the next occurrence.
///
/// The occurrence of the primary selection after the last one (wrapping)
/// becomes primary. `word`: the first ⌘D expanded a caret (matches whole
/// words, case-sensitively); returns it for the next press.
pub fn add_next(text: &Rope, sels: &Selections, word: bool) -> (Selections, bool) {
	let primary = sels.primary();
	if primary.is_empty() {
		let w = word_of(text, primary);
		if w.is_empty() {
			return (sels.clone(), word);
		}
		let mut out: SmallVec<[Selection; 1]> = sels.iter().copied().collect();
		out[sels.primary_index()] = w;
		return (Selections::new(out, sels.primary_index()), true);
	}
	let needle = text.text(primary.range());
	let Some(matcher) = query(&needle, word) else {
		return (sels.clone(), word);
	};
	let last = sels.iter().map(Selection::end).max().unwrap_or(0);
	let found = next_free(text, &matcher, sels, last);
	let mut out = sels.clone();
	if let Some(r) = found {
		out.push(Selection::new(r.start, r.end));
	}
	(out, word)
}

/// ⌥⌘D: replaces the primary with the next occurrence after it.
pub fn skip_next(text: &Rope, sels: &Selections, word: bool) -> (Selections, bool) {
	let primary = sels.primary();
	if primary.is_empty() {
		return add_next(text, sels, word);
	}
	let needle = text.text(primary.range());
	let Some(matcher) = query(&needle, word) else {
		return (sels.clone(), word);
	};
	let Some(r) = next_free(text, &matcher, sels, primary.end()) else {
		return (sels.clone(), word);
	};
	let mut out: SmallVec<[Selection; 1]> = sels
		.iter()
		.enumerate()
		.filter(|&(i, _)| i != sels.primary_index())
		.map(|(_, s)| *s)
		.collect();
	out.push(Selection::new(r.start, r.end));
	let last = out.len() - 1;
	(Selections::new(out, last), word)
}

/// The next match at or after `from` (wrapping past the end, as
/// `find_next` does) that no selection holds yet.
fn next_free(
	text: &Rope,
	matcher: &Matcher,
	sels: &Selections,
	from: usize,
) -> Option<Range<usize>> {
	let taken = |r: &Range<usize>| {
		sels
			.iter()
			.any(|s| s.start() == r.start && s.end() == r.end)
	};
	let mut at = from;
	let mut wrapped = false;
	// Each taken match is passed once: at most one step per selection.
	for _ in 0..=sels.len() {
		let r = matcher.find_next(text, at, false)?;
		if r.start < at {
			if wrapped {
				return None;
			}
			wrapped = true;
		}
		if wrapped && r.start >= from {
			return None;
		}
		if !taken(&r) {
			return Some(r);
		}
		at = r.end.max(r.start + 1);
	}
	None
}

/// ⇧⌘L: every occurrence of the primary selection (or the word under the
/// caret), the primary's own occurrence staying primary; at most
/// [`limits::FIND_CAP`].
pub fn select_all(text: &Rope, sels: &Selections) -> Selections {
	let primary = sels.primary();
	let word = primary.is_empty();
	let target = word_of(text, primary);
	if target.is_empty() {
		return sels.clone();
	}
	let needle = text.text(target.range());
	let Some(matcher) = query(&needle, word) else {
		return sels.clone();
	};
	let out: Vec<Selection> = matcher
		.matches(text, 0..text.len())
		.take(limits::FIND_CAP)
		.map(|r| Selection::new(r.start, r.end))
		.collect();
	if out.is_empty() {
		return sels.clone();
	}
	let primary = out
		.iter()
		.position(|s| s.start() == target.start())
		.unwrap_or(0);
	Selections::new(out, primary)
}

/// ⌃⇧↑ (`down` false) / ⌃⇧↓: a caret on the row above the topmost caret
/// (below the bottommost), at its goal column.
pub fn add_caret(text: &Rope, map: &mut DisplayMap, sels: &Selections, down: bool) -> Selections {
	let edge = if down {
		sels.iter().max_by_key(|s| s.head)
	} else {
		sels.iter().min_by_key(|s| s.head)
	};
	let Some(edge) = edge.copied() else {
		return sels.clone();
	};
	let (_, row, _) = map.point(text, edge.head);
	if (!down && row == 0) || (down && row + 1 >= map.rows()) {
		return sels.clone();
	}
	let (to, goal) = vertical(text, map, edge.head, edge.goal, if down { 1 } else { -1 });
	let mut out = sels.clone();
	out.push(Selection { anchor: to, head: to, goal });
	out
}

/// ⌥⇧I: a caret at the end of every line each selection spans (the last
/// line's at the selection's end); carets stay.
pub fn line_ends(text: &Rope, sels: &Selections) -> Selections {
	let mut out: Vec<Selection> = Vec::new();
	for sel in sels {
		if sel.is_empty() {
			out.push(*sel);
			continue;
		}
		let (first, last) = (text.byte_to_line(sel.start()), text.byte_to_line(sel.end()));
		for line in first..last {
			out.push(Selection::caret(text.line_range(line).end));
		}
		out.push(Selection::caret(sel.end()));
	}
	let n = out.len().saturating_sub(1);
	Selections::new(out, n)
}

/// Esc: several carets collapse to the primary, a selection to its caret;
/// `None` when there was nothing to collapse (Esc goes on to the next
/// layer).
pub fn collapse(sels: &Selections) -> Option<Selections> {
	if sels.len() > 1 {
		let mut out = sels.clone();
		out.collapse_to_primary();
		return Some(out);
	}
	let p = sels.primary();
	(!p.is_empty()).then(|| Selections::single(Selection::caret(p.head)))
}

/// The byte range of the bracket pair around `at` (the bracket before or
/// after the caret and its match), skipping brackets in strings and
/// comments (`quoted`) and scanning at most `limit` bytes.
pub fn bracket_pair(
	text: &Rope,
	at: usize,
	quoted: &dyn Fn(usize) -> bool,
	limit: usize,
) -> Option<(usize, usize)> {
	let is_open = |c: char| matches!(c, '(' | '[' | '{');
	let is_close = |c: char| matches!(c, ')' | ']' | '}');
	let partner = |c: char| match c {
		'(' => ')',
		'[' => ']',
		'{' => '}',
		')' => '(',
		']' => '[',
		_ => '{',
	};
	// Prefer the bracket after the caret, then the one before.
	let candidates = [
		text.chars_at(at).next().map(|c| (at, c)),
		text.chars_before(at).next().map(|c| (at - c.len_utf8(), c)),
	];
	for (pos, c) in candidates.into_iter().flatten() {
		if !(is_open(c) || is_close(c)) || quoted(pos) {
			continue;
		}
		let want = partner(c);
		let mut depth = 0usize;
		if is_open(c) {
			let mut p = pos;
			for ch in text.chars_at(pos) {
				if p - pos > limit {
					break;
				}
				if !quoted(p) {
					if ch == c {
						depth += 1;
					} else if ch == want {
						depth -= 1;
						if depth == 0 {
							return Some((pos, p));
						}
					}
				}
				p += ch.len_utf8();
			}
		} else {
			let mut p = pos + c.len_utf8();
			for ch in text.chars_before(pos + c.len_utf8()) {
				p -= ch.len_utf8();
				if pos - p > limit {
					break;
				}
				if !quoted(p) {
					if ch == c {
						depth += 1;
					} else if ch == want {
						depth -= 1;
						if depth == 0 {
							return Some((p, pos));
						}
					}
				}
			}
		}
	}
	None
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::Builder;

	use super::*;

	fn rope(s: &str) -> Rope {
		let mut b = Builder::new();
		b.push(s);
		b.finish()
	}

	fn map(text: &Rope) -> DisplayMap {
		DisplayMap::new(0..text.len_lines(), 4)
	}

	#[test]
	fn vertical_motion_keeps_the_goal_column_across_short_lines() {
		let text = rope("abcdef\nab\nabcdef\n");
		let mut m = map(&text);
		let sels = Selections::single(Selection::caret(5));
		let down = motion(&text, &mut m, &sels, Motion::Down, false);
		assert_eq!(down.primary().head, 9, "clamped to the short line's end");
		let down = motion(&text, &mut m, &down, Motion::Down, false);
		assert_eq!(down.primary().head, 15, "back at column 5");
		let up = motion(&text, &mut m, &Selections::single(Selection::caret(2)), Motion::Up, false);
		assert_eq!(up.primary().head, 0, "first row goes to the start");
	}

	#[test]
	fn arrows_collapse_selections_and_home_is_smart() {
		let text = rope("    let x\n");
		let mut m = map(&text);
		let sel = Selections::single(Selection::new(5, 8));
		assert_eq!(
			motion(&text, &mut m, &sel, Motion::Left, false)
				.primary()
				.head,
			5
		);
		assert_eq!(
			motion(&text, &mut m, &sel, Motion::Right, false)
				.primary()
				.head,
			8
		);
		let home =
			motion(&text, &mut m, &Selections::single(Selection::caret(8)), Motion::RowStart, false);
		assert_eq!(home.primary().head, 4);
		let home = motion(&text, &mut m, &home, Motion::RowStart, false);
		assert_eq!(home.primary().head, 0);
		let ext =
			motion(&text, &mut m, &Selections::single(Selection::caret(4)), Motion::RowEnd, true);
		assert_eq!((ext.primary().anchor, ext.primary().head), (4, 9));
	}

	#[test]
	fn add_next_occurrence_expands_then_adds_and_wraps() {
		let text = rope("foo bar foo foobar foo");
		let sels = Selections::single(Selection::caret(1));
		let (s, word) = add_next(&text, &sels, false);
		assert!(word);
		assert_eq!(s.primary().range(), 0..3);
		let (s, word) = add_next(&text, &s, word);
		assert_eq!(s.len(), 2);
		assert_eq!(s.primary().range(), 8..11, "whole words: `foobar` skipped");
		let (s, word) = add_next(&text, &s, word);
		assert_eq!(s.primary().range(), 19..22);
		// Every occurrence taken: wrapping finds nothing new.
		let (s, _) = add_next(&text, &s, word);
		assert_eq!(s.len(), 3);
		let (s, _) = skip_next(&text, &Selections::single(Selection::new(0, 3)), true);
		assert_eq!((s.len(), s.primary().range()), (1, 8..11));
	}

	#[test]
	fn select_all_occurrences_and_line_ends() {
		let text = rope("a x a\na");
		let s = select_all(&text, &Selections::single(Selection::caret(0)));
		assert_eq!(s.iter().map(|s| s.start()).collect::<Vec<_>>(), [0, 4, 6]);
		let ends = line_ends(&text, &Selections::single(Selection::new(2, 7)));
		assert_eq!(ends.iter().map(|s| s.head).collect::<Vec<_>>(), [5, 7]);
	}

	#[test]
	fn carets_above_and_below_and_escape() {
		let text = rope("abc\nabc\nabc\n");
		let mut m = map(&text);
		let s = add_caret(&text, &mut m, &Selections::single(Selection::caret(6)), true);
		assert_eq!(s.iter().map(|s| s.head).collect::<Vec<_>>(), [6, 10]);
		let s = add_caret(&text, &mut m, &s, false);
		assert_eq!(s.iter().map(|s| s.head).collect::<Vec<_>>(), [2, 6, 10]);
		let one = collapse(&s).expect("collapses");
		assert_eq!((one.len(), one.primary().head), (1, 2));
		assert!(collapse(&one).is_none());
	}

	#[test]
	fn brackets_match_across_nesting_and_skip_strings() {
		let text = rope("f(a[1], \")\", (b))");
		let quoted = |at: usize| (8..11).contains(&at);
		assert_eq!(bracket_pair(&text, 1, &quoted, 10_000), Some((1, 16)));
		assert_eq!(bracket_pair(&text, 17, &quoted, 10_000), Some((1, 16)));
		assert_eq!(bracket_pair(&text, 3, &quoted, 10_000), Some((3, 5)));
		assert_eq!(bracket_pair(&text, 0, &quoted, 10_000), None);
	}
}
