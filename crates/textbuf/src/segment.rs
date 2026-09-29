//! Grapheme, word and line boundaries and display widths, shared by every
//! text surface (fields, code view, Markdown editor) so caret motion and
//! double-click selection agree everywhere.
//!
//! Every boundary function is generic over [`Text`], implemented for `str`,
//! `String` and [`Rope`], so a field passes its `&str` and the code view its
//! rope (whose leaves are walked lazily: nothing is copied).
//!
//! - Graphemes are Unicode extended grapheme clusters (UAX #29, via
//!   `unicode-segmentation`'s chunk-aware cursor): combining marks, emoji
//!   modifiers and ZWJ sequences, flag pairs, Hangul syllables, Indic conjuncts
//!   and `\r\n` stay together.
//! - Words follow macOS option-arrow motion: runs of alphanumerics, `_`,
//!   combining marks and in-word apostrophes (`don't`); whitespace and
//!   punctuation are skipped by word motion and form their own runs for
//!   double-click.
//! - Lines break at `\n`, `\r\n` and a lone `\r` (see [`crate::lines`]).
//! - Widths are terminal-style cells (`unicode-width`): CJK and emoji 2,
//!   combining marks 0, tabs to the next stop, other controls 1 (they are drawn
//!   as control pictures).

use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{lines, rope::Rope};

/// Text the boundary functions can walk: a contiguous string or a rope.
pub trait Text {
	/// Length in bytes.
	fn text_len(&self) -> usize;

	/// The chunk holding byte `at` and its start (the last chunk at the
	/// end).
	fn chunk_at(&self, at: usize) -> (&str, usize);

	/// The chunk holding byte `end - 1`, cut at `end`, and its start.
	fn chunk_ending(&self, end: usize) -> (&str, usize);

	/// The largest char boundary `<= at` (clamped).
	fn floor_char(&self, at: usize) -> usize;

	/// The chars from char boundary `at` on.
	fn chars_from(&self, at: usize) -> impl Iterator<Item = char> + '_;

	/// The chars before char boundary `at`, nearest first.
	fn chars_until(&self, at: usize) -> impl Iterator<Item = char> + '_;

	/// The line around `at` without its terminator.
	fn line_around(&self, at: usize) -> (usize, usize);
}

impl Text for str {
	fn text_len(&self) -> usize {
		self.len()
	}

	fn chunk_at(&self, _at: usize) -> (&str, usize) {
		(self, 0)
	}

	fn chunk_ending(&self, end: usize) -> (&str, usize) {
		(&self[..end], 0)
	}

	fn floor_char(&self, at: usize) -> usize {
		self.floor_char_boundary(at)
	}

	fn chars_from(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self[at..].chars()
	}

	fn chars_until(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self[..at].chars().rev()
	}

	fn line_around(&self, at: usize) -> (usize, usize) {
		let b = self.as_bytes();
		let at = back_off_crlf(b, self.floor_char_boundary(at));
		let start = lines::last_break_before(b, at).map_or(0, |r| r.end);
		let end = lines::next_break(b, at).map_or(b.len(), |r| r.start);
		(start, end)
	}
}

impl Text for String {
	fn text_len(&self) -> usize {
		self.len()
	}

	fn chunk_at(&self, at: usize) -> (&str, usize) {
		self.as_str().chunk_at(at)
	}

	fn chunk_ending(&self, end: usize) -> (&str, usize) {
		self.as_str().chunk_ending(end)
	}

	fn floor_char(&self, at: usize) -> usize {
		self.floor_char_boundary(at)
	}

	fn chars_from(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self.as_str().chars_from(at)
	}

	fn chars_until(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self.as_str().chars_until(at)
	}

	fn line_around(&self, at: usize) -> (usize, usize) {
		self.as_str().line_around(at)
	}
}

impl Text for Rope {
	fn text_len(&self) -> usize {
		self.len()
	}

	fn chunk_at(&self, at: usize) -> (&str, usize) {
		let c = self.cursor(at);
		(c.chunk(), c.offset())
	}

	fn chunk_ending(&self, end: usize) -> (&str, usize) {
		let c = self.cursor(end - 1);
		(&c.chunk()[..end - c.offset()], c.offset())
	}

	fn floor_char(&self, at: usize) -> usize {
		Self::floor_char(self, at)
	}

	fn chars_from(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self.chars_at(at)
	}

	fn chars_until(&self, at: usize) -> impl Iterator<Item = char> + '_ {
		self.chars_before(at)
	}

	fn line_around(&self, at: usize) -> (usize, usize) {
		let r = self.line_range(self.byte_to_line(self.floor_char(at)));
		(r.start, r.end)
	}
}

/// `at` moved off the middle of a `\r\n` pair onto the `\r`.
const fn back_off_crlf(b: &[u8], at: usize) -> usize {
	if at > 0 && at < b.len() && b[at - 1] == b'\r' && b[at] == b'\n' {
		at - 1
	} else {
		at
	}
}

/// Runs a grapheme-cursor query, feeding it chunks and context on demand.
fn drive<T: Text + ?Sized>(
	t: &T,
	at: usize,
	mut query: impl FnMut(&mut GraphemeCursor, &str, usize) -> Result<Option<usize>, GraphemeIncomplete>,
) -> Option<usize> {
	let mut gc = GraphemeCursor::new(at, t.text_len(), true);
	let (mut chunk, mut start) = t.chunk_at(at);
	loop {
		match query(&mut gc, chunk, start) {
			Ok(b) => return b,
			Err(GraphemeIncomplete::NextChunk) => (chunk, start) = t.chunk_at(start + chunk.len()),
			Err(GraphemeIncomplete::PrevChunk) => (chunk, start) = t.chunk_ending(start),
			Err(GraphemeIncomplete::PreContext(end)) => {
				let (c, s) = t.chunk_ending(end);
				gc.provide_context(c, s);
			},
			Err(GraphemeIncomplete::InvalidOffset) => unreachable!("chunk holds the cursor"),
		}
	}
}

/// Whether char boundary `at` is a grapheme boundary.
fn is_grapheme_boundary<T: Text + ?Sized>(t: &T, at: usize) -> bool {
	if at == 0 || at >= t.text_len() {
		return true;
	}
	drive(t, at, |gc, chunk, start| gc.is_boundary(chunk, start).map(|b| b.then_some(at))).is_some()
}

/// The largest char boundary `<= at` (clamped to the text).
pub fn floor_char<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	t.floor_char(at.min(t.text_len()))
}

/// The end of the grapheme cluster holding `at` (the text's end at the
/// end).
pub fn next_grapheme<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let at = floor_char(t, at);
	drive(t, at, GraphemeCursor::next_boundary).unwrap_or_else(|| t.text_len())
}

/// The start of the grapheme cluster ending at `at`, or holding it when `at`
/// is inside a cluster (0 at the start).
pub fn prev_grapheme<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let at = at.min(t.text_len());
	let floor = floor_char(t, at);
	if floor != at {
		return snap(t, floor);
	}
	drive(t, at, GraphemeCursor::prev_boundary).unwrap_or(0)
}

/// The largest grapheme boundary `<= at`.
pub fn snap<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let at = floor_char(t, at);
	if is_grapheme_boundary(t, at) {
		return at;
	}
	drive(t, at, GraphemeCursor::prev_boundary).unwrap_or(0)
}

/// Zero-width joiner.
const ZWJ: char = '\u{200D}';

/// Whether `c` is a combining mark or variation selector that belongs to
/// the word it follows.
const fn is_mark(c: char) -> bool {
	matches!(
		c as u32,
		0x0300..=0x036F
			| 0x0483..=0x0489
			| 0x0591..=0x05BD
			| 0x05BF
			| 0x05C1..=0x05C2
			| 0x05C4..=0x05C5
			| 0x05C7
			| 0x0610..=0x061A
			| 0x064B..=0x065F
			| 0x0670
			| 0x06D6..=0x06DC
			| 0x06DF..=0x06E4
			| 0x06E7..=0x06E8
			| 0x06EA..=0x06ED
			| 0x0900..=0x0903
			| 0x093A..=0x094F
			| 0x0951..=0x0957
			| 0x0962..=0x0963
			| 0x0E31
			| 0x0E34..=0x0E3A
			| 0x0E47..=0x0E4E
			| 0x1AB0..=0x1AFF
			| 0x1DC0..=0x1DFF
			| 0x200C
			| 0x20D0..=0x20FF
			| 0x302A..=0x302F
			| 0x3099..=0x309A
			| 0xFE00..=0xFE0F
			| 0xFE20..=0xFE2F
			| 0x1F3FB..=0x1F3FF
			| 0xE0020..=0xE007F
			| 0xE0100..=0xE01EF
	)
}

/// Character classes for word motion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
	/// Whitespace.
	Space,
	/// Letters, digits, `_`, combining marks and in-word apostrophes.
	Word,
	/// Everything else.
	Punct,
}

/// Whether `c` is part of a word by itself (letters, digits, `_`, combining
/// marks, ZWJ); apostrophes count only between word chars, see
/// [`word_at`].
#[must_use]
pub fn is_word_char(c: char) -> bool {
	c.is_alphanumeric() || c == '_' || is_mark(c) || c == ZWJ
}

/// The class of `c` between `prev` and `next`.
fn class(c: char, prev: Option<char>, next: Option<char>) -> Class {
	if c.is_whitespace() {
		Class::Space
	} else if is_word_char(c)
		|| (matches!(c, '\'' | '\u{2019}')
			&& prev.is_some_and(char::is_alphanumeric)
			&& next.is_some_and(char::is_alphanumeric))
	{
		Class::Word
	} else {
		Class::Punct
	}
}

/// The smallest char boundary `>= at` (clamped).
fn ceil_char<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let len = t.text_len();
	if at >= len {
		return len;
	}
	let floor = t.floor_char(at);
	if floor == at {
		at
	} else {
		floor + t.chars_from(floor).next().map_or(0, char::len_utf8)
	}
}

/// Walks back from `at` over the run of chars accepted by `take(class)`
/// (the first non-accepted char stops it); returns where the run starts.
fn run_back<T: Text + ?Sized>(t: &T, at: usize, mut take: impl FnMut(Class) -> bool) -> usize {
	let mut back = t.chars_until(at).peekable();
	let mut next = t.chars_from(at).next();
	let mut pos = at;
	while let Some(c) = back.next() {
		if !take(class(c, back.peek().copied(), next)) {
			break;
		}
		pos -= c.len_utf8();
		next = Some(c);
	}
	pos
}

/// Walks forward from `at` over the run of chars accepted by `take(class)`.
fn run_forward<T: Text + ?Sized>(t: &T, at: usize, mut take: impl FnMut(Class) -> bool) -> usize {
	let mut fwd = t.chars_from(at).peekable();
	let mut prev = t.chars_until(at).next();
	let mut pos = at;
	while let Some(c) = fwd.next() {
		if !take(class(c, prev, fwd.peek().copied())) {
			break;
		}
		pos += c.len_utf8();
		prev = Some(c);
	}
	pos
}

/// Option-left: the start of the word before `at`, skipping the non-word
/// chars between.
pub fn word_left<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let at = ceil_char(t, at);
	let mut in_word = false;
	run_back(t, at, |c| {
		if c == Class::Word {
			in_word = true;
			true
		} else {
			!in_word
		}
	})
}

/// Option-right: the end of the word after `at`, skipping the non-word
/// chars between.
pub fn word_right<T: Text + ?Sized>(t: &T, at: usize) -> usize {
	let at = ceil_char(t, at);
	let mut in_word = false;
	run_forward(t, at, |c| {
		if c == Class::Word {
			in_word = true;
			true
		} else {
			!in_word
		}
	})
}

/// Byte offsets where words start in `s`, ascending: word chars after a
/// non-word char (or at the start), the stops of option-left motion.
#[must_use]
pub fn word_starts(s: &str) -> Vec<usize> {
	let mut out = Vec::new();
	let mut prev_class = None;
	let mut prev = None;
	let mut it = s.char_indices().peekable();
	while let Some((at, c)) = it.next() {
		let cls = class(c, prev, it.peek().map(|&(_, n)| n));
		if cls == Class::Word && prev_class != Some(Class::Word) {
			out.push(at);
		}
		prev_class = Some(cls);
		prev = Some(c);
	}
	out
}

/// The run of same-class chars around caret `at` (double-click selection);
/// a caret right after a word selects that word.
pub fn word_at<T: Text + ?Sized>(t: &T, at: usize) -> (usize, usize) {
	let len = t.text_len();
	if len == 0 {
		return (0, 0);
	}
	let mut start = ceil_char(t, at);
	if start == len {
		start = floor_char(t, len - 1);
	}
	let char_class = |pos: usize| {
		let mut fwd = t.chars_from(pos);
		let c = fwd.next().expect("a char at pos");
		(class(c, t.chars_until(pos).next(), fwd.next()), c.len_utf8())
	};
	let (mut cls, mut width) = char_class(start);
	if start > 0 && start >= at && cls != Class::Word {
		let prev = floor_char(t, start - 1);
		let (prev_cls, prev_width) = char_class(prev);
		if prev_cls == Class::Word {
			(cls, width, start) = (prev_cls, prev_width, prev);
		}
	}
	(run_back(t, start, |c| c == cls), run_forward(t, start + width, |c| c == cls))
}

/// The line around `at` without its terminator (a textarea's triple-click
/// selection).
pub fn line_at<T: Text + ?Sized>(t: &T, at: usize) -> (usize, usize) {
	t.line_around(at.min(t.text_len()))
}

/// Cells `c` occupies outside tab handling: 0 for line terminators and
/// combining marks, 2 for wide (CJK, emoji), 1 for other controls (drawn as
/// control pictures).
#[must_use]
pub fn char_width(c: char) -> usize {
	match c {
		'\n' | '\r' => 0,
		c if c.is_control() => 1,
		c => c.width().unwrap_or(0),
	}
}

/// Cells of `s` without tabs: clusters measured whole, so emoji sequences
/// count once.
#[must_use]
pub fn width(s: &str) -> usize {
	if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
		return s.len();
	}
	if s.chars().any(char::is_control) {
		return s.chars().map(char_width).sum();
	}
	s.width()
}

/// The column after a tab starting at `col`, with stops every `tab` (> 0)
/// cells.
#[must_use]
pub const fn advance_tab(col: usize, tab: usize) -> usize {
	(col / tab + 1) * tab
}

/// The column after `c` starting at `col` (tabs to the next stop of `tab`).
#[must_use]
pub fn advance(col: usize, c: char, tab: usize) -> usize {
	if c == '\t' {
		advance_tab(col, tab)
	} else {
		col + char_width(c)
	}
}

/// The column reached after `s` starting at `col`, tab stops every `tab`.
#[must_use]
pub fn columns(s: &str, col: usize, tab: usize) -> usize {
	s.split('\t').enumerate().fold(col, |col, (i, piece)| {
		let col = if i > 0 { advance_tab(col, tab) } else { col };
		col + width(piece)
	})
}

#[cfg(test)]
mod tests;
