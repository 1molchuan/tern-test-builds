//! The text-input document [`StencilView`](super::view::StencilView) shows
//! the input system: the focused field's value with the IME's marked text
//! spliced in over its selection, addressed by UTF-16 offsets (`UIKit`'s
//! `NSString` indices), and the field's glyph geometry, which Apple Pencil's
//! writing and gestures (scratching words out, circling them, writing between
//! them) are measured against.
//!
//! Without a field (an element whose app owns its text, such as a terminal,
//! or a password) the document is the marked text alone and every position
//! sits at the caret. Platform-independent: tested everywhere.

use std::borrow::Cow;

use crate::{Point, Rect, TextField, TextInput, TextLine, input::utf16_to_byte};

/// What the input system reads and edits.
#[derive(Debug, Default)]
pub struct Document {
	/// The text input the app last set; `None` while text input is off.
	input:            Option<TextInput>,
	/// The IME's marked text, spliced in over the field's selection.
	marked:           String,
	/// The IME's selection inside `marked` (UTF-16 start, end).
	marked_selection: (usize, usize),
}

/// What [`Document::set_input`] changed, for the input delegate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
	/// The document's text (another field, its value, or the composition
	/// ended).
	pub text:      bool,
	/// The selection.
	pub selection: bool,
}

/// One rect of a range's highlight (`selectionRectsForRange:`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Highlight {
	/// Its box, view points.
	pub rect:  Rect,
	/// It holds the range's start.
	pub start: bool,
	/// It holds the range's end.
	pub end:   bool,
}

impl Document {
	/// Whether text input is on.
	pub const fn is_on(&self) -> bool {
		self.input.is_some()
	}

	/// The focused field, when the app reported one.
	pub fn field(&self) -> Option<&TextField> {
		self.input.as_ref()?.field.as_ref()
	}

	/// The caret the app reported (at least a point wide), where the IME
	/// places its candidates; empty while text input is off.
	pub fn caret(&self) -> Rect {
		let caret = self
			.input
			.as_ref()
			.map_or_else(Rect::default, |input| input.caret);
		Rect { width: caret.width.max(1.0), ..caret }
	}

	/// Whether writing that starts at `at` goes to the focused field.
	pub fn writes_at(&self, at: Point) -> bool {
		self.field().is_some_and(|field| contains(field.frame, at))
	}

	/// What taking the app's text input `input` changes.
	pub fn changes(&self, input: Option<&TextInput>) -> Changes {
		let ended = input.is_none() && self.is_composing();
		let old = self.field();
		let new = input.and_then(|input| input.field.as_ref());
		Changes {
			text:      ended || old.map(|f| (f.id, &f.text)) != new.map(|f| (f.id, &f.text)),
			selection: old.map(|f| f.selection) != new.map(|f| f.selection),
		}
	}

	/// Takes the app's text input (`None`: text input off, which ends any
	/// composition).
	pub fn set_input(&mut self, input: Option<TextInput>) {
		if input.is_none() {
			self.marked.clear();
			self.marked_selection = (0, 0);
		}
		self.input = input;
	}

	/// Whether an IME composition is open.
	pub const fn is_composing(&self) -> bool {
		!self.marked.is_empty()
	}

	/// Replaces the marked text; `location` and `length` select inside it
	/// (UTF-16). Returns the selection as byte offsets into `text`.
	pub fn set_marked(&mut self, text: String, location: usize, length: usize) -> (usize, usize) {
		let len = utf16_len(&text);
		let start = location.min(len);
		let end = location.saturating_add(length).min(len);
		self.marked_selection = (start, end);
		let cursor = (utf16_to_byte(&text, start), utf16_to_byte(&text, end));
		self.marked = text;
		cursor
	}

	/// Ends the composition, returning its marked text.
	pub fn take_marked(&mut self) -> String {
		self.marked_selection = (0, 0);
		std::mem::take(&mut self.marked)
	}

	/// The document's end: its length in UTF-16 units.
	pub fn end(&self) -> usize {
		let (before, marked, after) = self.parts();
		utf16_len(before) + utf16_len(marked) + utf16_len(after)
	}

	/// The document's text between UTF-16 offsets `start` and `end`.
	pub fn text_in(&self, start: usize, end: usize) -> String {
		utf16_slice(&self.text(), start, end).to_owned()
	}

	/// The selection (UTF-16, ordered): the IME's inside the marked text
	/// while composing, else the field's.
	pub fn selection(&self) -> (usize, usize) {
		if self.is_composing() {
			let base = self.marked_start();
			return (base + self.marked_selection.0, base + self.marked_selection.1);
		}
		let Some(field) = self.field() else {
			return (0, 0);
		};
		let (anchor, focus) = field.selection;
		let (a, b) = (to_utf16(&field.text, anchor), to_utf16(&field.text, focus));
		(a.min(b), a.max(b))
	}

	/// The marked text's range (UTF-16), while composing.
	pub fn marked_range(&self) -> Option<(usize, usize)> {
		let base = self.marked_start();
		self
			.is_composing()
			.then(|| (base, base + utf16_len(&self.marked)))
	}

	/// Moves the selection to UTF-16 `start..end`: inside the marked text
	/// while composing (returns `None`), else the field's, returned as the
	/// `(anchor, focus)` byte offsets the app moves its own to. `None`
	/// without a field.
	pub fn select(&mut self, start: usize, end: usize) -> Option<(usize, usize)> {
		if self.is_composing() {
			let (base, len) = (self.marked_start(), utf16_len(&self.marked));
			let clamp = |at: usize| at.saturating_sub(base).min(len);
			self.marked_selection = (clamp(start), clamp(end));
			return None;
		}
		let field = self.input.as_mut()?.field.as_mut()?;
		let bytes = (utf16_to_byte(&field.text, start), utf16_to_byte(&field.text, end));
		field.selection = bytes;
		Some(bytes)
	}

	/// Replaces UTF-16 `start..end` of the field's value with `text`,
	/// returning the byte range the app replaces; the caret lands after the
	/// text and the geometry waits for the app's next report. `None` while
	/// composing or without a field.
	pub fn replace(&mut self, start: usize, end: usize, text: &str) -> Option<(usize, usize)> {
		if self.is_composing() {
			return None;
		}
		let field = self.input.as_mut()?.field.as_mut()?;
		let (from, to) = (utf16_to_byte(&field.text, start), utf16_to_byte(&field.text, end));
		let (from, to) = (from.min(to), from.max(to));
		field.text.replace_range(from..to, text);
		field.selection = (from + text.len(), from + text.len());
		field.lines.clear();
		Some((from, to))
	}

	/// The caret's rect at UTF-16 position `at`.
	pub fn caret_rect(&self, at: usize) -> Rect {
		let caret = self.caret();
		let Some((field, lines)) = self.geometry() else {
			return caret;
		};
		let byte = utf16_to_byte(&field.text, at);
		let line = line_of(lines, byte);
		Rect {
			x:      x_at(line, byte),
			y:      line.rect.y,
			width:  caret.width,
			height: line.rect.height,
		}
	}

	/// The rect of UTF-16 `start..end` on the line where it starts.
	pub fn first_rect(&self, start: usize, end: usize) -> Rect {
		let Some((field, lines)) = self.geometry() else {
			return self.caret();
		};
		let (from, to) = (utf16_to_byte(&field.text, start), utf16_to_byte(&field.text, end));
		if from >= to {
			return self.caret_rect(start);
		}
		let line = line_of(lines, from);
		span(line, from, to.min(end_of(line)))
	}

	/// The highlight of UTF-16 `start..end`: one rect per line it covers.
	pub fn highlights(&self, start: usize, end: usize) -> Vec<Highlight> {
		let Some((field, lines)) = self.geometry() else {
			return vec![Highlight { rect: self.caret(), start: true, end: true }];
		};
		let (from, to) = (utf16_to_byte(&field.text, start), utf16_to_byte(&field.text, end));
		if from >= to {
			return vec![Highlight { rect: self.caret_rect(start), start: true, end: true }];
		}
		let mut rects: Vec<Highlight> = lines
			.iter()
			.filter(|line| start_of(line) < to && end_of(line) > from)
			.map(|line| Highlight {
				rect:  span(line, from.max(start_of(line)), to.min(end_of(line))),
				start: false,
				end:   false,
			})
			.collect();
		if let Some(first) = rects.first_mut() {
			first.start = true;
		}
		if let Some(last) = rects.last_mut() {
			last.end = true;
		}
		rects
	}

	/// The UTF-16 position nearest `at`: the character edge nearest it on
	/// the line nearest it (the selection's end without geometry).
	pub fn closest(&self, at: Point) -> usize {
		let Some((field, lines)) = self.geometry() else {
			return self.selection().1;
		};
		let line = nearest_line(lines, at.y);
		let (byte, _) = line
			.stops
			.iter()
			.min_by(|a, b| (a.1 - at.x).abs().total_cmp(&(b.1 - at.x).abs()))
			.copied()
			.unwrap_or_default();
		to_utf16(&field.text, byte)
	}

	/// The UTF-16 range of the character under `at` on the line nearest it
	/// (the nearest character beside the line's ends; the selection without
	/// geometry).
	pub fn character_at(&self, at: Point) -> (usize, usize) {
		let Some((field, lines)) = self.geometry() else {
			return self.selection();
		};
		let stops = &nearest_line(lines, at.y).stops;
		let index = stops
			.iter()
			.rposition(|&(_, x)| x <= at.x)
			.unwrap_or(0)
			.min(stops.len().saturating_sub(2));
		let start = stops.get(index).map_or(0, |stop| stop.0);
		let end = stops.get(index + 1).map_or(start, |stop| stop.0);
		(to_utf16(&field.text, start), to_utf16(&field.text, end))
	}

	/// The document's text: the field's value with the marked text over its
	/// selection while composing.
	fn text(&self) -> Cow<'_, str> {
		match self.parts() {
			(before, "", "") => Cow::Borrowed(before),
			(before, marked, after) => Cow::Owned([before, marked, after].concat()),
		}
	}

	/// The document as the field's text before the marked text, the marked
	/// text and the field's text after it.
	fn parts(&self) -> (&str, &str, &str) {
		let marked = self.marked.as_str();
		let Some(field) = self.field() else {
			return ("", marked, "");
		};
		if marked.is_empty() {
			return (&field.text, "", "");
		}
		let (start, end) = ordered(field);
		(&field.text[..start], marked, &field.text[end..])
	}

	/// Where the marked text starts (UTF-16): the field's selection start.
	fn marked_start(&self) -> usize {
		self
			.field()
			.map_or(0, |field| to_utf16(&field.text, ordered(field).0))
	}

	/// The field and its lines, when positions have geometry: a field laid
	/// out and not composing.
	fn geometry(&self) -> Option<(&TextField, &[TextLine])> {
		let field = self.field().filter(|_| !self.is_composing())?;
		(!field.lines.is_empty()).then_some((field, field.lines.as_slice()))
	}
}

/// The field's selection, ordered and clamped to its value's character
/// boundaries.
fn ordered(field: &TextField) -> (usize, usize) {
	let (a, b) = field.selection;
	let floor = |at: usize| {
		let mut at = at.min(field.text.len());
		while !field.text.is_char_boundary(at) {
			at -= 1;
		}
		at
	};
	(floor(a.min(b)), floor(a.max(b)))
}

/// Whether `rect` contains `at`.
fn contains(rect: Rect, at: Point) -> bool {
	at.x >= rect.x && at.y >= rect.y && at.x < rect.x + rect.width && at.y < rect.y + rect.height
}

/// The byte offset a line starts at.
fn start_of(line: &TextLine) -> usize {
	line.stops.first().map_or(0, |stop| stop.0)
}

/// The byte offset a line ends at.
fn end_of(line: &TextLine) -> usize {
	line.stops.last().map_or(0, |stop| stop.0)
}

/// The line byte `at` is on: the last starting at or before it (the end of
/// a soft-wrapped line is the next one's start). `lines` is not empty.
fn line_of(lines: &[TextLine], at: usize) -> &TextLine {
	lines
		.iter()
		.rev()
		.find(|line| start_of(line) <= at)
		.unwrap_or(&lines[0])
}

/// The line whose box is nearest `y` (the one containing it, else the
/// closest). `lines` is not empty.
fn nearest_line(lines: &[TextLine], y: f64) -> &TextLine {
	let distance = |line: &TextLine| {
		let (top, bottom) = (line.rect.y, line.rect.y + line.rect.height);
		if y < top {
			top - y
		} else if y > bottom {
			y - bottom
		} else {
			0.0
		}
	};
	lines
		.iter()
		.min_by(|a, b| distance(a).total_cmp(&distance(b)))
		.unwrap_or(&lines[0])
}

/// The x of the character edge at byte `at` on `line` (the edge before the
/// character containing it; the line's right edge past its end).
fn x_at(line: &TextLine, at: usize) -> f64 {
	line
		.stops
		.iter()
		.take_while(|stop| stop.0 <= at)
		.last()
		.or_else(|| line.stops.first())
		.map_or(line.rect.x, |stop| stop.1)
}

/// The box of bytes `from..to` on `line`.
fn span(line: &TextLine, from: usize, to: usize) -> Rect {
	let (a, b) = (x_at(line, from), x_at(line, to));
	Rect { x: a.min(b), y: line.rect.y, width: (b - a).abs(), height: line.rect.height }
}

/// `text`'s length in UTF-16 units.
pub fn utf16_len(text: &str) -> usize {
	text.chars().map(char::len_utf16).sum()
}

/// The UTF-16 offset of byte `at` of `text` (clamped to its length and
/// floored to a character boundary).
fn to_utf16(text: &str, at: usize) -> usize {
	let mut at = at.min(text.len());
	while !text.is_char_boundary(at) {
		at -= 1;
	}
	utf16_len(&text[..at])
}

/// The part of `text` between UTF-16 offsets `start` and `end`.
fn utf16_slice(text: &str, start: usize, end: usize) -> &str {
	let from = utf16_to_byte(text, start);
	let to = utf16_to_byte(text, end.max(start));
	&text[from..to]
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A field showing `text` with selection `selection`, `lines` laid out
	/// as monospace 10 pt cells from x 100, each line 20 pt tall from y 50.
	fn field(text: &str, selection: (usize, usize), lines: &[(usize, usize)]) -> TextInput {
		let lines = lines
			.iter()
			.enumerate()
			.map(|(row, &(start, end))| {
				let x = |at: usize| 100.0 + 10.0 * text[start..at].chars().count() as f64;
				let mut stops: Vec<(usize, f64)> = text[start..end]
					.char_indices()
					.map(|(i, _)| (start + i, x(start + i)))
					.collect();
				stops.push((end, x(end)));
				let y = 50.0 + 20.0 * row as f64;
				TextLine { rect: Rect { x: 100.0, y, width: x(end) - 100.0, height: 20.0 }, stops }
			})
			.collect();
		TextInput {
			caret: Rect { x: 1.0, y: 2.0, width: 0.5, height: 18.0 },
			field: Some(TextField {
				id: 7,
				frame: Rect { x: 90.0, y: 40.0, width: 300.0, height: 60.0 },
				text: text.to_owned(),
				selection,
				lines,
			}),
		}
	}

	fn doc(input: TextInput) -> Document {
		let mut doc = Document::default();
		doc.set_input(Some(input));
		doc
	}

	#[test]
	fn positions_are_utf16_units_of_the_value() {
		let doc = doc(field("a😀b", (5, 6), &[(0, 6)]));
		assert_eq!(doc.end(), 4, "the emoji is a surrogate pair");
		assert_eq!(doc.selection(), (3, 4));
		assert_eq!(doc.text_in(1, 3), "😀");
	}

	#[test]
	fn marked_text_splices_in_over_the_selection() {
		let mut doc = doc(field("abcd", (3, 1), &[(0, 4)]));
		assert_eq!(doc.set_marked("かな".into(), 1, 1), (3, 6), "byte cursor inside the marked text");
		assert_eq!(doc.text_in(0, doc.end()), "aかなd");
		assert_eq!(doc.marked_range(), Some((1, 3)));
		assert_eq!(doc.selection(), (2, 3), "the IME's selection, after the field's text before it");
		assert_eq!(doc.select(0, 9), None, "selecting while composing stays in the marked text");
		assert_eq!(doc.selection(), (1, 3));
		assert_eq!(doc.replace(0, 1, "x"), None, "no range edits while composing");
		assert_eq!(doc.caret_rect(0), doc.caret(), "no geometry while composing");
		assert_eq!(doc.take_marked(), "かな");
		assert_eq!(doc.text_in(0, doc.end()), "abcd");
	}

	#[test]
	fn without_a_field_the_document_is_the_composition_at_the_caret() {
		let mut doc = Document::default();
		doc.set_input(Some(TextInput { caret: Rect::default(), field: None }));
		assert_eq!((doc.end(), doc.select(0, 0)), (0, None));
		doc.set_marked("ni".into(), 2, 0);
		assert_eq!((doc.text_in(0, 2).as_str(), doc.marked_range()), ("ni", Some((0, 2))));
		assert_eq!(doc.closest(Point { x: 500.0, y: 500.0 }), 2, "the selection's end");
		assert_eq!(doc.caret().width, 1.0, "a caret is at least a point wide");
	}

	#[test]
	fn turning_text_input_off_ends_the_composition() {
		let mut doc = doc(field("ab", (2, 2), &[]));
		doc.set_marked("x".into(), 1, 0);
		assert_eq!(doc.changes(None), Changes { text: true, selection: true });
		doc.set_input(None);
		assert!(!doc.is_composing() && !doc.is_on());
	}

	#[test]
	fn reports_tell_text_changes_from_selection_moves() {
		let doc = doc(field("ab", (0, 0), &[]));
		assert_eq!(doc.changes(Some(&field("ab", (1, 1), &[(0, 2)]))), Changes {
			text:      false,
			selection: true,
		});
		assert_eq!(doc.changes(Some(&field("abc", (0, 0), &[]))), Changes {
			text:      true,
			selection: false,
		});
		let mut other = field("ab", (0, 0), &[]);
		other.field.as_mut().unwrap().id = 8;
		assert!(doc.changes(Some(&other)).text, "another field is another document");
	}

	#[test]
	fn range_edits_answer_the_bytes_the_app_replaces() {
		let mut doc = doc(field("hé wörld", (0, 0), &[(0, 10)]));
		assert_eq!(doc.select(3, 8), Some((4, 10)));
		assert_eq!(doc.selection(), (3, 8));
		assert_eq!(doc.replace(1, 2, ""), Some((1, 3)), "scratching é out");
		assert_eq!(doc.text_in(0, doc.end()), "h wörld");
		assert_eq!(doc.selection(), (1, 1), "the caret lands where the text went");
		assert_eq!(doc.caret_rect(1), doc.caret(), "geometry waits for the app");
	}

	#[test]
	fn geometry_follows_the_character_stops() {
		// "hello world" soft-wrapped after "hello ", then a hard break.
		let text = "hello world\nok";
		let doc = doc(field(text, (0, 0), &[(0, 6), (6, 11), (12, 14)]));
		let caret = doc.caret_rect(6);
		assert_eq!((caret.x, caret.y), (100.0, 70.0), "a wrap's edge belongs to the next line");
		assert_eq!(doc.caret_rect(11).x, 150.0, "the end of a line before its break");
		assert_eq!(doc.first_rect(4, 9), Rect {
			x:      140.0,
			y:      50.0,
			width:  20.0,
			height: 20.0,
		});
		let rects = doc.highlights(4, 13);
		assert_eq!(rects.len(), 3);
		assert_eq!(rects[0], Highlight {
			rect:  Rect { x: 140.0, y: 50.0, width: 20.0, height: 20.0 },
			start: true,
			end:   false,
		});
		assert_eq!(rects[1].rect, Rect { x: 100.0, y: 70.0, width: 50.0, height: 20.0 });
		assert_eq!((rects[2].rect.width, rects[2].end), (10.0, true));
	}

	#[test]
	fn points_find_the_nearest_edge_and_the_character_under_them() {
		let doc = doc(field("hello world\nok", (0, 0), &[(0, 6), (6, 11), (12, 14)]));
		assert_eq!(doc.closest(Point { x: 114.0, y: 55.0 }), 1, "nearer the edge after h");
		assert_eq!(doc.closest(Point { x: 116.0, y: 55.0 }), 2);
		assert_eq!(doc.closest(Point { x: 0.0, y: 75.0 }), 6, "left of the second line");
		assert_eq!(doc.closest(Point { x: 999.0, y: 999.0 }), 14, "below the last line's end");
		assert_eq!(doc.character_at(Point { x: 125.0, y: 75.0 }), (8, 9), "the r");
		assert_eq!(doc.character_at(Point { x: 999.0, y: 95.0 }), (13, 14), "the last character");
		assert_eq!(doc.character_at(Point { x: 0.0, y: 55.0 }), (0, 1));
	}

	#[test]
	fn writing_goes_to_the_field_only_inside_its_frame() {
		let doc = doc(field("ab", (0, 0), &[]));
		assert!(doc.writes_at(Point { x: 90.0, y: 40.0 }));
		assert!(!doc.writes_at(Point { x: 390.0, y: 60.0 }), "the right edge is outside");
		assert!(!Document::default().writes_at(Point { x: 95.0, y: 45.0 }), "no field");
	}
}
