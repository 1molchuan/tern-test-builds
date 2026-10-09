//! Code folding: which lines fold, the fold commands, and the gutter's
//! chevrons and placeholder chips. Block views at the full tier only.
//!
//! **Ranges.** A line ending with an opening bracket whose match (the
//! bracket matcher: strings and comments skipped, at most [`BRACKET_SCAN`]
//! bytes) is on a later line folds the lines up to the closer's line, which
//! stays shown under the header (`fn x() {⋯` above `}`).
//! Any other line folds by indentation when the next non-blank line is
//! more indented: the lines up to the last one indented deeper (trailing
//! blank lines stay shown). Ranges are found on demand — the chevrons of
//! the rows shown (a cheap test, only while the pointer is over the
//! gutter), the lines a command or a press names — never per keystroke;
//! fold all is one pass with an indent stack plus a bracket match per
//! line ending in an opener.
//!
//! **Folds** live in the display map ([`super::display::DisplayMap`]):
//! rows, the scrollbar and line numbers skip the hidden lines, edits carry
//! the folds along, and the accessibility text keeps hidden lines as
//! zero-height lines under their header.
//!
//! **Commands**: fold (every range starting on a multi-line selection's
//! lines, else the innermost range around each caret), unfold (the folds
//! on the selections' lines), toggle (unfold when a fold is on the primary
//! selection's lines, else fold), fold all (every range, nested ones too,
//! so unfolding one keeps the ones inside it folded) and unfold all. A
//! caret a fold hides moves to its header's end; ←/→ step over a fold and
//! ↑/↓ skip it ([`super::display::DisplayMap::skip_folds`]); a caret
//! revealed inside a fold (find, go to line, git changes) unfolds it.
//!
//! **Gutter.** The fold lane (the cell right of the git lane) shows ▸ on
//! folded lines and, while the pointer is over the gutter, ▾ on foldable
//! ones; a press on either toggles it. A folded line ends in a `⋯` chip; a
//! press on it unfolds.

use stencil_textbuf::{Rope, Selection};
use stencil_ui::Ui;

use super::{A11Y_MS, Anchor, BRACKET_SCAN, CodeView, Layout, display::Slot, paint, select};
use crate::{Document, EditorHost, keys::Chord};

/// Lines past a line the chevron test looks for a non-blank one.
const LOOK: usize = 1_000;
/// Characters from a line's end [`opener`] looks back over (trailing
/// blanks and a comment).
const TAIL: usize = 512;
/// Indentation (cells) past which [`indent`] stops reading a line.
const DEEPEST: u32 = 4096;

/// The indentation of line `line` in cells (tab stops every `tab`, at
/// most [`DEEPEST`]); `None` for a blank line.
fn indent(text: &Rope, line: usize, tab: u32) -> Option<u32> {
	let range = text.line_range(line);
	let mut col = 0u32;
	for (at, c) in (range.start..).zip(text.chars_at(range.start)) {
		if at >= range.end {
			return None;
		}
		if col >= DEEPEST {
			return Some(col);
		}
		match c {
			' ' => col += 1,
			'\t' => col += tab - col % tab,
			'\r' | '\n' => return None,
			_ => return Some(col),
		}
	}
	None
}

/// The byte of the opening bracket ending line `line`, trailing blanks and
/// quoted text (a comment) after it skipped.
fn opener(text: &Rope, line: usize, quoted: &dyn Fn(usize) -> bool) -> Option<usize> {
	let range = text.line_range(line);
	let mut at = range.end;
	for c in text.chars_before(range.end).take(TAIL) {
		if at <= range.start {
			break;
		}
		at -= c.len_utf8();
		if matches!(c, ' ' | '\t' | '\r') || quoted(at) {
			continue;
		}
		return matches!(c, '(' | '[' | '{').then_some(at);
	}
	None
}

/// The last line the bracket fold of line `line` hides: the line above
/// its opener's match.
fn bracketed(text: &Rope, line: usize, quoted: &dyn Fn(usize) -> bool) -> Option<usize> {
	let open = opener(text, line, quoted)?;
	let (_, close) = select::bracket_pair(text, open, quoted, BRACKET_SCAN)?;
	let closer = text.byte_to_line(close);
	(closer > line + 1).then(|| closer - 1)
}

/// The last line the indent fold of line `line` hides.
fn indented(text: &Rope, line: usize, tab: u32) -> Option<usize> {
	let base = indent(text, line, tab)?;
	let mut last = None;
	for l in line + 1..text.len_lines() {
		match indent(text, l, tab) {
			None => {},
			Some(i) if i > base => last = Some(l),
			Some(_) => break,
		}
	}
	last
}

/// The last line folding line `line` hides (see the module docs); `None`
/// when it folds nothing.
pub fn range(text: &Rope, line: usize, tab: u32, quoted: &dyn Fn(usize) -> bool) -> Option<usize> {
	bracketed(text, line, quoted).or_else(|| indented(text, line, tab))
}

/// Whether line `line` folds ([`range`] finds one), without walking an
/// indent fold to its end.
pub fn foldable(text: &Rope, line: usize, tab: u32, quoted: &dyn Fn(usize) -> bool) -> bool {
	let Some(base) = indent(text, line, tab) else {
		return false;
	};
	let next = (line + 1..text.len_lines())
		.take(LOOK)
		.find_map(|l| indent(text, l, tab));
	next.is_some_and(|i| i > base) || bracketed(text, line, quoted).is_some()
}

/// The innermost fold around line `line`: its own, else the nearest line
/// above whose fold reaches it. Only lines less indented than every
/// non-blank line between are candidates, so the walk ends at the first
/// unindented one.
pub fn around(
	text: &Rope,
	line: usize,
	tab: u32,
	quoted: &dyn Fn(usize) -> bool,
) -> Option<(usize, usize)> {
	if let Some(last) = range(text, line, tab, quoted) {
		return Some((line, last));
	}
	let mut below = indent(text, line, tab).unwrap_or(u32::MAX);
	for header in (0..line).rev() {
		if below == 0 {
			break;
		}
		let Some(i) = indent(text, header, tab) else {
			continue;
		};
		if i >= below {
			continue;
		}
		below = i;
		if let Some(last) = range(text, header, tab, quoted)
			&& last >= line
		{
			return Some((header, last));
		}
	}
	None
}

/// Every fold of the text, (header, last hidden line) by header: indent
/// folds from one pass with a stack, a bracket fold instead wherever a line
/// has one.
pub fn all(text: &Rope, tab: u32, quoted: &dyn Fn(usize) -> bool) -> Vec<(usize, usize)> {
	let n = text.len_lines();
	let mut indents: Vec<(usize, usize)> = Vec::new();
	let mut open: Vec<(usize, u32)> = Vec::new();
	let mut prev = 0;
	let mut close = |open: &mut Vec<(usize, u32)>, below: Option<u32>, prev: usize| {
		while let Some(&(header, i)) = open.last()
			&& below.is_none_or(|b| i >= b)
		{
			open.pop();
			if prev > header {
				indents.push((header, prev));
			}
		}
	};
	for line in 0..n {
		let Some(i) = indent(text, line, tab) else {
			continue;
		};
		close(&mut open, Some(i), prev);
		open.push((line, i));
		prev = line;
	}
	close(&mut open, None, prev);
	indents.sort_unstable();
	let mut out = Vec::with_capacity(indents.len());
	let mut k = 0;
	for line in 0..n {
		let by_indent = indents.get(k).is_some_and(|f| f.0 == line).then(|| {
			k += 1;
			indents[k - 1].1
		});
		if let Some(last) = bracketed(text, line, quoted).or(by_indent) {
			out.push((line, last));
		}
	}
	out
}

impl CodeView {
	/// Whether this view folds: a block at the full tier.
	pub(crate) fn folding(&self, doc: &Document) -> bool {
		self.layout == Layout::Block && doc.meta.tier().folds()
	}

	/// Runs a fold chord: fold, unfold, toggle, fold all, unfold all.
	pub(crate) fn fold_chord<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, chord: Chord) {
		if !self.folding(doc) {
			return;
		}
		let text = &doc.text;
		let lines = |s: &Selection| (text.byte_to_line(s.start()), text.byte_to_line(s.end()));
		let changed = match chord {
			Chord::Fold => self.fold_selections(doc),
			Chord::Unfold => {
				let spans: Vec<(usize, usize)> = self.sels.iter().map(lines).collect();
				self
					.map
					.unfold(|header, last| spans.iter().any(|&(a, b)| header <= b && a <= last))
			},
			Chord::ToggleFold => {
				let (a, b) = lines(&self.sels.primary());
				if self
					.map
					.folds()
					.iter()
					.any(|&(header, last)| header <= b && a <= last)
				{
					return self.fold_chord(ui, doc, Chord::Unfold);
				}
				self.fold_selections(doc)
			},
			Chord::FoldAll => {
				let folds = all(text, self.map.tab(), &|at| self.quoted(doc, at));
				self.map.fold(folds)
			},
			Chord::UnfoldAll => self.map.unfold(|_, _| true),
			_ => false,
		};
		if changed {
			self.folds_changed(ui, doc, true);
		}
	}

	/// Folds every range starting on a multi-line selection's lines, else
	/// the innermost range around each caret; true when a fold is new.
	fn fold_selections(&mut self, doc: &Document) -> bool {
		let text = &doc.text;
		let tab = self.map.tab();
		let quoted = |at: usize| self.quoted(doc, at);
		let mut folds = Vec::new();
		for sel in &self.sels {
			let (first, last) = (text.byte_to_line(sel.start()), text.byte_to_line(sel.end()));
			let before = folds.len();
			let mut line = first;
			while first < last && line <= last {
				match range(text, line, tab, &quoted) {
					Some(end) => {
						folds.push((line, end));
						line = end + 1;
					},
					None => line += 1,
				}
			}
			if folds.len() == before {
				folds.extend(around(text, first, tab, &quoted));
			}
		}
		self.map.fold(folds)
	}

	/// The folds changed: the scroll anchor and the carets leave hidden
	/// lines (to the header; its end for carets), and the view lays out,
	/// revealing the primary caret when `reveal`.
	fn folds_changed<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, reveal: bool) {
		self.clear_wheel();
		if let Some(header) = self.map.header_of(self.anchor.line) {
			self.anchor = Anchor { line: header, sub: 0, px: 0.0 };
		}
		let text = &doc.text;
		let map = &self.map;
		let out = |at: usize| {
			map.header_of(text.byte_to_line(at))
				.map_or(at, |header| text.line_range(header).end)
		};
		self
			.sels
			.transform(|s| Selection { anchor: out(s.anchor), head: out(s.head), ..s });
		self.sync_ticks(ui, doc);
		self.a11y_due = ui.now + A11Y_MS;
		if reveal {
			let head = self.sels.primary().head;
			self.reveal(ui, doc, head, false);
		} else {
			self.layout(ui, doc);
		}
	}

	/// Unfolds every fold hiding document line `line`; true when any went.
	pub(super) fn unfold_hiding(&mut self, line: usize) -> bool {
		self.map.header_of(line).is_some()
			&& self
				.map
				.unfold(|header, last| header < line && line <= last)
	}

	/// A press `x` px right of the text element's left edge on visual row
	/// `row`: on the fold lane of a line with a chevron, toggles its fold.
	/// True when it did.
	pub(crate) fn fold_press<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		row: u64,
		x: f32,
	) -> bool {
		let Some(m) = self.metrics else {
			return false;
		};
		let gutter = self.gutter_cols(doc);
		if !self.folding(doc) || gutter <= paint::GUTTER_PAD {
			return false;
		}
		let lane = paint::fold_lane_x(gutter, m.w);
		if x < lane || x >= lane + m.w * 1.5 {
			return false;
		}
		let Slot::Text(line, 0) = self.map.slot(row) else {
			return false;
		};
		if !self.map.unfold(|header, _| header == line) {
			let Some(last) = range(&doc.text, line, self.map.tab(), &|at| self.quoted(doc, at)) else {
				return false;
			};
			self.map.fold([(line, last)]);
		}
		self.pressed_fold(ui, doc);
		true
	}

	/// A press folded or unfolded: the view follows, and the host hears of
	/// the carets a fold moved.
	fn pressed_fold<A: EditorHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.folds_changed(ui, doc, false);
		let id = self.id;
		ui.after(0.0, move |app: &mut A| app.selection_changed(id));
	}

	/// The folded line whose placeholder chip display column `col`
	/// (fractional) of visual row `row` is on.
	pub(crate) fn chip_at(&mut self, doc: &Document, row: u64, col: f64) -> Option<usize> {
		let Slot::Text(line, sub) = self.map.slot(row) else {
			return None;
		};
		if !self.map.is_folded(line) || sub + 1 < self.map.line_rows(line) {
			return None;
		}
		let (_, _, end) = self.map.point(&doc.text, doc.text.line_range(line).end);
		let past = col - f64::from(end);
		let chip = f64::from(paint::CHIP_GAP + paint::CHIP_COLS);
		(0.25..chip + 0.25).contains(&past).then_some(line)
	}

	/// A press at display column `col` (fractional) of visual row `row`: on
	/// a folded line's placeholder chip, unfolds it. True when it did.
	pub(crate) fn placeholder_press<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		row: u64,
		col: f64,
	) -> bool {
		let Some(line) = self.chip_at(doc, row, col) else {
			return false;
		};
		self.map.unfold(|header, _| header == line);
		self.pressed_fold(ui, doc);
		true
	}

	/// The pointer is over the gutter (`on`) or left it: foldable lines'
	/// chevrons show while it is.
	pub(crate) fn hover_gutter<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on != self.gutter_hover {
			self.gutter_hover = on;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// The fold lane's chevrons and the placeholder chips of the rows.
	pub(super) fn fold_marks(&self, doc: &Document) {
		let hover =
			self.gutter_hover && self.folding(doc) && self.gutter_cols(doc) > paint::GUTTER_PAD;
		let folded = !self.map.folds().is_empty();
		let text = &doc.text;
		let tab = self.map.tab();
		let quoted = |at: usize| self.quoted(doc, at);
		let mut frame = self.frame.borrow_mut();
		for row in &mut frame.rows {
			row.fold = 0;
			row.chip = None;
			if !(hover || folded) || row.line == usize::MAX || row.ghost.is_some() {
				continue;
			}
			let shut = self.map.is_folded(row.line);
			if row.sub == 0 {
				row.fold = if shut {
					paint::FOLD_SHUT
				} else if hover && foldable(text, row.line, tab, &quoted) {
					paint::FOLD_OPEN
				} else {
					0
				};
			}
			if shut && row.sub + 1 >= self.map.line_rows(row.line) {
				let range = text.line_range(row.line);
				row.chip = Self::col_in_row(row, range.start, range.end, tab);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::{Builder, Selections};

	use super::*;
	use crate::code::{
		display::DisplayMap,
		select::{Motion, motion},
	};

	fn rope(s: &str) -> Rope {
		let mut b = Builder::new();
		b.push(s);
		b.finish()
	}

	fn plain(_: usize) -> bool {
		false
	}

	/// [`range`] of every line, unquoted, tab stops of 4.
	fn ranges(s: &str) -> Vec<Option<usize>> {
		let text = rope(s);
		(0..text.len_lines())
			.map(|l| range(&text, l, 4, &plain))
			.collect()
	}

	#[test]
	fn indent_folds_reach_the_last_deeper_line_past_blank_lines() {
		let src = "def f():\n    a\n\n    b\n\nx\n";
		assert_eq!(ranges(src), [Some(3), None, None, None, None, None, None]);
		// Tabs count to their stops; a deeper next line after blank ones.
		assert_eq!(ranges("a:\n\n\tb\nc\n"), [Some(2), None, None, None, None]);
		assert_eq!(ranges("a:\n\n\tb\n  c\n")[0], Some(3), "two spaces are still deeper");
	}

	#[test]
	fn bracket_folds_keep_the_closer_line_and_win_over_indentation() {
		// Unindented body: the bracket match decides.
		let src = "fn x() {\nlet a = 1;\nlet b = 2;\n}\n";
		assert_eq!(ranges(src)[0], Some(2));
		// An empty body folds nothing; a one-line one hides that line.
		assert_eq!(ranges("f() {\n}\n")[0], None);
		assert_eq!(ranges("f(\n  a,\n)\n")[0], Some(1));
		// A trailing comment after the opener still opens (quoted bytes are
		// skipped), and brackets in quoted text never match.
		let src = "f() { // c\n  x\n}\n";
		let text = rope(src);
		let comment = |at: usize| (6..10).contains(&at);
		assert_eq!(range(&text, 0, 4, &comment), Some(1));
		let src = "s = \"{\"\n  y\n";
		let text = rope(src);
		let string = |at: usize| (4..7).contains(&at);
		assert_eq!(range(&text, 0, 4, &string), Some(1), "an indent fold, not a bracket one");
	}

	#[test]
	fn nested_folds_and_fold_all_agree_with_range() {
		let src = "mod m {\n    fn a() {\n        x\n    }\n    fn b() {\n        y\n    }\n}\n";
		let text = rope(src);
		let expect: Vec<(usize, usize)> = (0..text.len_lines())
			.filter_map(|l| range(&text, l, 4, &plain).map(|e| (l, e)))
			.collect();
		assert_eq!(expect, [(0, 6), (1, 2), (4, 5)]);
		assert_eq!(all(&text, 4, &plain), expect);
		for line in 0..text.len_lines() {
			assert_eq!(
				foldable(&text, line, 4, &plain),
				range(&text, line, 4, &plain).is_some(),
				"line {line}"
			);
		}
		// The innermost fold around a line, up to the outer one.
		assert_eq!(around(&text, 2, 4, &plain), Some((1, 2)));
		assert_eq!(around(&text, 3, 4, &plain), Some((0, 6)));
		assert_eq!(around(&text, 7, 4, &plain), None);
		// Indentation alone (Python), nested.
		let text = rope("class A:\n    def f():\n        pass\n    x = 1\ny\n");
		assert_eq!(all(&text, 4, &plain), [(0, 3), (1, 2)]);
	}

	#[test]
	fn carets_skip_folds_vertically_and_step_over_them_sideways() {
		let text = rope("fn a() {\n    x\n    y\n}\nz\n");
		let mut map = DisplayMap::new(0..text.len_lines(), 4);
		assert!(map.fold([(0, 2)]));
		let header_end = text.line_range(0).end;
		let closer = text.line_to_byte(3);
		// ↓ from the header lands on the closer, ↑ comes back.
		let down = motion(&text, &mut map, &Selections::caret(2), Motion::Down, false);
		assert_eq!(text.byte_to_line(down.primary().head), 3);
		let up = motion(&text, &mut map, &down, Motion::Up, false);
		assert_eq!(up.primary().head, 2);
		// → at the header's end steps past the fold, ← steps back.
		let right = motion(&text, &mut map, &Selections::caret(header_end), Motion::Right, false);
		assert_eq!(right.primary().head, closer);
		let left = motion(&text, &mut map, &right, Motion::Left, false);
		assert_eq!(left.primary().head, header_end);
		// ⇧→ selects the hidden lines along.
		let ext = motion(&text, &mut map, &Selections::caret(header_end), Motion::Right, true);
		assert_eq!(ext.primary().range(), header_end..closer);
	}
}
