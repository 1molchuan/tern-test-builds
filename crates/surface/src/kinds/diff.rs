//! `diff` (`docs/src/elements/text.md`): a native diff with word-level
//! emphasis and syntax highlighting.
//!
//! Input is a unified diff in `text` (`@@ -a,b +c,d @@` hunks; `diff
//! --git`, `---`/`+++` and `index` headers are tolerated and name the file;
//! text with no hunk header at all reads as one hunk of `+`/`-`/` ` lines)
//! or `hunks: [{oldStart, newStart, lines}]`. `path` (else the file the
//! headers name) picks the grammar with `lang`; the block draws no header of
//! its own (the enclosing card's head names the file). `mode`: `unified`,
//! `split` (old | new columns, the missing side of an unpaired line left
//! blank) or absent/`auto`: the user's Edits setting ([`Env::split_diffs`]:
//! off, unified; on, split when the block is wider than [`SPLIT_CELLS`]
//! cells, decided in [`fit`]). `wrap` (absent: `true`): a long line wraps
//! inside its row, so its tint spans the row it fills; `false` keeps every
//! row one line tall and the lines scroll sideways together (sideways wheel
//! or Shift+wheel, [`pan`]): one offset (`--sf-dx` on the block) shifts the
//! text of every row and both halves while the numbers and markers stay.
//!
//! [`Env::split_diffs`]: crate::Env::split_diffs
//!
//! Paired removed/added lines (the i-th `-` and i-th `+` of one change
//! block) get word-level emphasis from [`stencil_diff::word_changes`]
//! ([`emphasis`]). Both sides highlight on kit's background job (stream 0
//! the old side, stream 1 the new, restarting at every hunk); spans are kept
//! per line, so switching modes repaints without re-highlighting.
//!
//! A new `text` or `hunks` (a diff streaming in) redraws only what changed:
//! each side's lines the old and new diff share (their common head and tail,
//! by text) keep their spans and cells, renumbered and re-emphasized in
//! place, and the rows drawing only such lines stay ([`DiffState::renew`]),
//! so a streamed line restyles and lays out its own row, not the whole diff.
//!
//! DOM: `div.sf-diff[.split][.nowrap] > div.sf-diff-body > rows`. Rows:
//! `div.sf-dsep` (between hunks: `⋯ N unchanged lines`, then `span.fn` with the
//! enclosing function the `@@` header names) and, unified,
//! `div.sf-dl.{ctx|add|del} > span.sf-dg (number: the old one on a removed
//! line, the new one otherwise) + span.sf-dm (marker) + span.sf-dt (text,
//! `span.sf-em` for emphasis; unwrapped, the text in `span.sf-dx` inside
//! it, `span.sf-dt` its clip)`; split, `div.sf-dr > div.sf-dl.half` ×2, the
//! same cells per side (`.nil` for the blank side). A layout of more than
//! [`GROUP`] rows puts them in `div.sf-dgrp` groups of [`GROUP`], each a
//! `content-visibility: auto` box standing in at its rows' estimated
//! height, so only the groups near view are laid out.

use std::{fmt::NumBuffer, ops::Range, rc::Rc};

use serde_json::Value;
use stencil_hash::HashMap;
use stencil_highlight::{Grammar, Spans};
use stencil_i18n::tr;
use stencil_term::Node;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, ScrollBlock, Tag, Ui,
	css::{Keyword, Length, Property},
};

use crate::{
	find::{self, Query},
	kinds::code::{self, Hl, Lit},
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Cells past which `auto` shows old and new side by side: a 120-column
/// pane less a tool frame's insets.
pub const SPLIT_CELLS: f32 = 112.0;
/// Lines longer than this (bytes) get no word emphasis.
const EMPHASIS_MAX_BYTES: usize = 1000;
/// Rows per lazy `div.sf-dgrp` group, and the most a layout draws ungrouped
/// (kit's `FENCE_GROUP`).
const GROUP: usize = 64;
/// The vertical margins (CSS px) of a fold row (`.sf-dsep`), for group
/// height estimates.
const SEP_MARGINS: f32 = 6.0;
/// The right padding (CSS px) of a line's text box (`.sf-dt`), kept past
/// the widest line's end when the lines scroll sideways.
const PAN_PAD: f32 = 12.0;

/// What a diff line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
	/// Unchanged context.
	Ctx,
	/// Added (`+`).
	Add,
	/// Removed (`-`).
	Del,
}

/// One hunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
	/// First old line (1-based).
	pub old_start: usize,
	/// First new line (1-based).
	pub new_start: usize,
	/// The header's trailing context (`fn main() {`), may be empty.
	pub head:      String,
	/// The lines, markers stripped.
	pub lines:     Vec<(Op, String)>,
}

/// A parsed unified diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
	/// The file the headers name (`+++ b/…`, else `--- a/…`, else `diff
	/// --git`), `None` without headers or for `/dev/null` only.
	pub path:  Option<String>,
	/// The hunks.
	pub hunks: Vec<Hunk>,
}

/// A hunk body line by its marker (an empty line is empty context).
fn classify(line: &str) -> Option<(Op, &str)> {
	let op = match line.as_bytes().first() {
		None => return Some((Op::Ctx, "")),
		Some(b' ') => Op::Ctx,
		Some(b'+') => Op::Add,
		Some(b'-') => Op::Del,
		Some(_) => return None,
	};
	Some((op, &line[1..]))
}

/// A marked line outside a counted hunk: unknown markers read as context.
fn marked(line: &str) -> (Op, String) {
	classify(line).map_or_else(|| (Op::Ctx, line.to_owned()), |(op, t)| (op, t.to_owned()))
}

/// Adapts shared parsed hunks to the surface's rendering model.
pub fn parse(text: &str) -> Patch {
	use stencil_diff::patch::{LineKind, parse_patch};
	let files = parse_patch(text);
	let path = files
		.iter()
		.find_map(|file| file.path.as_deref())
		.map(|path| String::from_utf8_lossy(path).into_owned());
	let mut hunks: Vec<Hunk> = files
		.iter()
		.flat_map(|file| &file.hunks)
		.map(|hunk| {
			let head = std::str::from_utf8(hunk.context())
				.unwrap_or_default()
				.trim()
				.to_owned();
			Hunk {
				old_start: usize::try_from(hunk.old_start).unwrap_or(usize::MAX),
				new_start: usize::try_from(hunk.new_start).unwrap_or(usize::MAX),
				head,
				lines: hunk
					.lines
					.iter()
					.map(|line| {
						let op = match line.kind {
							LineKind::Context => Op::Ctx,
							LineKind::Added => Op::Add,
							LineKind::Removed => Op::Del,
						};
						(op, String::from_utf8_lossy(line.text).into_owned())
					})
					.collect(),
			}
		})
		.collect();
	if hunks.is_empty() {
		let lines: Vec<_> = text
			.lines()
			.filter(|line| {
				!["diff --git ", "index ", "--- a/", "+++ b/", "--- /dev/null", "+++ /dev/null"]
					.iter()
					.any(|prefix| line.starts_with(prefix))
			})
			.map(marked)
			.collect();
		if !lines.is_empty() {
			hunks.push(Hunk { old_start: 1, new_start: 1, head: String::new(), lines });
		}
	}
	Patch { path, hunks }
}

/// The `hunks` prop: `[{oldStart, newStart, lines}]`, each line with its
/// marker.
pub fn from_hunks(values: &[Value]) -> Vec<Hunk> {
	values
		.iter()
		.filter_map(|v| {
			let h = Props(v.as_object()?);
			let lines = h
				.arr("lines")
				.iter()
				.filter_map(Value::as_str)
				.filter(|l| !l.starts_with('\\'))
				.map(marked)
				.collect();
			Some(Hunk {
				old_start: h.count("oldStart").unwrap_or(1),
				new_start: h.count("newStart").unwrap_or(1),
				head: String::new(),
				lines,
			})
		})
		.collect()
}

/// Word-level emphasis of removed line `old` paired with added line `new`.
///
/// The changed byte ranges of each side (adjacent ranges joined over
/// whitespace); `None` when there is nothing to show: identical words, a
/// line too long, or both sides mostly rewritten (emphasis would be noise).
pub fn emphasis(old: &str, new: &str) -> Option<[Vec<Range<usize>>; 2]> {
	if old.len() > EMPHASIS_MAX_BYTES
		|| new.len() > EMPHASIS_MAX_BYTES
		|| old.trim().is_empty()
		|| new.trim().is_empty()
	{
		return None;
	}
	let texts = [old, new];
	let mut ranges: [Vec<Range<usize>>; 2] = [Vec::new(), Vec::new()];
	let mut at = [0_usize; 2];
	for change in stencil_diff::word_changes(old, new) {
		let word = change.value.trim();
		if word.is_empty() {
			continue;
		}
		let sides: &[usize] = if change.added {
			&[1]
		} else if change.removed {
			&[0]
		} else {
			&[0, 1]
		};
		for &side in sides {
			let text = texts[side];
			let found = text.get(at[side]..)?.find(word)? + at[side];
			let r = found..found + word.len();
			at[side] = r.end;
			if change.added || change.removed {
				let list = &mut ranges[side];
				match list.last_mut() {
					Some(last) if text[last.end..r.start].trim().is_empty() => last.end = r.end,
					_ => list.push(r),
				}
			}
		}
	}
	if ranges.iter().all(Vec::is_empty) {
		return None;
	}
	// Mostly rewritten on both sides: whole-line color says it better.
	let rewritten = (0..2).all(|side| {
		let marked: usize = ranges[side].iter().map(ExactSizeIterator::len).sum();
		marked * 10 > texts[side].trim().len() * 7
	});
	(!rewritten).then_some(ranges)
}

/// One line of one side.
struct SideLine {
	/// Its text.
	text:  String,
	/// Its line number.
	num:   usize,
	/// Word emphasis.
	emph:  Vec<Range<usize>>,
	/// Highlighted spans, once landed.
	spans: Option<Spans>,
	/// The cells showing it, when drawn.
	cells: Option<Cells>,
}

/// A drawn line's number and text elements.
#[derive(Clone, Copy)]
struct Cells {
	/// `span.sf-dg`.
	num:  NodeId,
	/// The element holding the text: `span.sf-dt`, or unwrapped its
	/// `span.sf-dx`.
	text: NodeId,
}

/// Where each of `old`'s lines is in `new`: the lines of their longest
/// common head and tail (by text; a streamed change edits one stretch),
/// `None` for those between.
fn carried(old: &[SideLine], new: &[SideLine]) -> Vec<Option<usize>> {
	let head = old
		.iter()
		.zip(new)
		.take_while(|(a, b)| a.text == b.text)
		.count();
	let room = old.len().min(new.len()) - head;
	let tail = old
		.iter()
		.rev()
		.zip(new.iter().rev())
		.take(room)
		.take_while(|(a, b)| a.text == b.text)
		.count();
	(0..old.len())
		.map(|i| {
			if i < head {
				Some(i)
			} else if i >= old.len() - tail {
				Some(i + new.len() - old.len())
			} else {
				None
			}
		})
		.collect()
}

/// A diff row, by side-line index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
	/// Hunk `n`'s header.
	Sep(usize),
	/// Context: old and new line.
	Ctx(usize, usize),
	/// Aligned removed and added lines of a change block.
	Change(Option<usize>, Option<usize>),
}

/// The render-ready diff.
#[derive(Default)]
struct Model {
	/// Old (0) and new (1) side lines.
	sides: [Vec<SideLine>; 2],
	/// Aligned rows, including fold markers between hunks.
	rows:  Vec<Row>,
	/// Per hunk, the unchanged lines hidden before it (the gap from the
	/// previous hunk; the first hunk's is never shown).
	gaps:  Vec<usize>,
	/// Per hunk, the header's trailing context (`fn main() {`).
	heads: Vec<String>,
	/// Per side, each hunk's line range (highlight runs).
	runs:  [Vec<Range<usize>>; 2],
}

impl Model {
	/// Adds a line to `side`; returns its index.
	fn push(&mut self, side: usize, text: &str, num: usize) -> usize {
		self.sides[side].push(SideLine {
			text: text.to_owned(),
			num,
			emph: Vec::new(),
			spans: None,
			cells: None,
		});
		self.sides[side].len() - 1
	}

	/// The model of `hunks`.
	fn of(hunks: &[Hunk]) -> Self {
		let mut m = Self::default();
		for (k, h) in hunks.iter().enumerate() {
			let starts = [m.sides[0].len(), m.sides[1].len()];
			// Line numbers carry the position: between hunks a quiet fold
			// marker counts the unchanged lines skipped.
			let prev_end = hunks[..k]
				.last()
				.map(|p| p.old_start + p.lines.iter().filter(|(op, _)| *op != Op::Add).count());
			m.gaps
				.push(prev_end.map_or_default(|end| h.old_start.saturating_sub(end)));
			m.heads.push(h.head.clone());
			if k > 0 {
				m.rows.push(Row::Sep(k));
			}
			let mut num = [h.old_start, h.new_start];
			let mut i = 0;
			while i < h.lines.len() {
				if h.lines[i].0 == Op::Ctx {
					let text = &h.lines[i].1;
					let (o, n) = (m.push(0, text, num[0]), m.push(1, text, num[1]));
					num = [num[0] + 1, num[1] + 1];
					m.rows.push(Row::Ctx(o, n));
					i += 1;
					continue;
				}
				let end = h.lines[i..]
					.iter()
					.position(|(op, _)| *op == Op::Ctx)
					.map_or(h.lines.len(), |p| i + p);
				let block = &h.lines[i..end];
				let mut dels = Vec::new();
				for (_, text) in block.iter().filter(|(op, _)| *op == Op::Del) {
					let o = m.push(0, text, num[0]);
					num[0] += 1;
					dels.push(o);
				}
				let mut adds = Vec::new();
				for (_, text) in block.iter().filter(|(op, _)| *op == Op::Add) {
					let n = m.push(1, text, num[1]);
					num[1] += 1;
					adds.push(n);
				}
				for (&o, &n) in dels.iter().zip(&adds) {
					if let Some([eo, en]) = emphasis(&m.sides[0][o].text, &m.sides[1][n].text) {
						m.sides[0][o].emph = eo;
						m.sides[1][n].emph = en;
					}
				}
				for j in 0..dels.len().max(adds.len()) {
					m.rows
						.push(Row::Change(dels.get(j).copied(), adds.get(j).copied()));
				}
				i = end;
			}
			m.runs[0].push(starts[0]..m.sides[0].len());
			m.runs[1].push(starts[1]..m.sides[1].len());
		}
		m
	}

	/// The [`code::Memo`] key of its highlight with `grammar`: each side's
	/// runs of drawn lines.
	fn key(&self, grammar: &Grammar) -> u64 {
		let [old, new] = self.sides.each_ref().map(|side| {
			side
				.iter()
				.map(|l| code::drawn(&l.text))
				.collect::<Vec<_>>()
		});
		code::memo_key(grammar, (&self.runs, old, new))
	}

	/// The widest line number.
	fn max_num(&self) -> usize {
		self
			.sides
			.iter()
			.filter_map(|s| s.last())
			.map(|l| l.num)
			.max()
			.unwrap_or(1)
	}
}

/// The block's fixed elements.
#[derive(Clone, Copy)]
struct Dom {
	/// The rows' container.
	body: NodeId,
}

/// The drawn source (`text`, `hunks`).
type Source = (Option<String>, Option<Value>);

/// A drawn diff.
#[derive(Default)]
struct DiffState {
	/// Fixed elements.
	dom:     Option<Dom>,
	/// The source the model is of.
	source:  Source,
	/// The model.
	model:   Model,
	/// The path the headers named.
	parsed:  Option<String>,
	/// The path shown.
	path:    Option<String>,
	/// The grammar of the running or last highlight.
	grammar: Option<Grammar>,
	/// The running highlight.
	hl:      Option<Hl>,
	/// `mode:auto`.
	auto:    bool,
	/// The layout drawn (`None`: none yet).
	split:   Option<bool>,
	/// Whether the rows drawn wrap long lines (`None`: none drawn yet).
	wrap:    Option<bool>,
	/// Unwrapped: the lines' sideways offset (CSS px, `--sf-dx`).
	dx:      f32,
	/// Unwrapped: the widest line, in cells.
	widest:  usize,
	/// Unwrapped: a cell's width (CSS px).
	cell:    f32,
	/// Unwrapped: a line's text box (`span.sf-dt`) width, as last measured
	/// under the pointer (CSS px).
	view:    f32,
	/// Columns per tab stop the rows were drawn with ([`Env::tab_width`]).
	///
	/// [`Env::tab_width`]: crate::Env::tab_width
	tab:     usize,
	/// A row's estimated height (CSS px: one line) for lazy group
	/// estimates, kept for redraws from [`fit`].
	line:    f32,
	/// The rows must be drawn again ([`draw`]): a new model, a new layout or
	/// rows discarded.
	stale:   bool,
	/// The rows drawn, in order: what each shows (in the model's line
	/// indices) and its element.
	rows:    Vec<(Line, NodeId)>,
	/// The lazy row groups drawn, in order (none when ungrouped).
	groups:  Vec<NodeId>,
}

impl DiffState {
	/// Takes `model` for the drawn one ([`Self::model`]): each side's lines
	/// both share ([`carried`]) keep their spans and cells (their number and
	/// emphasis repainted where those changed), and the rows drawing only such
	/// lines are kept for [`draw`] in the new model's indices; the others are
	/// removed.
	fn renew<A: 'static>(&mut self, ui: &mut Ui<A>, model: Model) {
		let old = std::mem::replace(&mut self.model, model);
		let new = &mut self.model;
		let maps = [0, 1].map(|side| carried(&old.sides[side], &new.sides[side]));
		for (side, lines) in old.sides.into_iter().enumerate() {
			for (line, &at) in lines.into_iter().zip(&maps[side]) {
				let Some(n) = at else {
					continue;
				};
				let to = &mut new.sides[side][n];
				to.spans = line.spans;
				let Some(cells) = line.cells else {
					continue;
				};
				if to.num != line.num {
					ui.set_text(cells.num, to.num.format_into(&mut NumBuffer::new()));
				}
				if to.emph != line.emph {
					code::paint_line(ui, cells.text, &to.text, to.spans.as_ref(), &to.emph);
				}
				to.cells = Some(cells);
			}
		}
		let map = |side: usize, i: usize| maps[side][i];
		for (line, el) in std::mem::take(&mut self.rows) {
			let moved = match line {
				Line::Empty => Some(line),
				Line::Sep(k) => {
					let same =
						new.gaps.get(k) == old.gaps.get(k) && new.heads.get(k) == old.heads.get(k);
					same.then_some(line)
				},
				Line::One(class, side, i) => map(side, i).map(|n| Line::One(class, side, n)),
				Line::Pair(change, o, n) => match (o.map(|o| map(0, o)), n.map(|n| map(1, n))) {
					(Some(None), _) | (_, Some(None)) => None,
					(o, n) => Some(Line::Pair(change, o.flatten(), n.flatten())),
				},
			};
			if let Some(line) = moved {
				self.rows.push((line, el));
				continue;
			}
			// Lines it drew that carried over point into it: it goes.
			for (side, i) in line.lines().into_iter().flatten() {
				if let Some(n) = map(side, i) {
					new.sides[side][n].cells = None;
				}
			}
			ui.remove(el);
		}
	}

	/// Removes every drawn row: the next [`draw`] builds them all, for what
	/// changed every row's look (the tab width, the grammar).
	fn discard<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(dom) = self.dom {
			ui.clear_children(dom.body);
		}
		self.rows.clear();
		self.groups.clear();
		for l in self.model.sides.iter_mut().flatten() {
			l.cells = None;
		}
		self.stale = true;
	}
}

impl Lit for DiffState {
	fn hl(&mut self) -> &mut Option<Hl> {
		&mut self.hl
	}

	fn land<A: 'static>(&mut self, ui: &mut Ui<A>, stream: usize, line: usize, spans: Spans) {
		let Some(l) = self
			.model
			.sides
			.get_mut(stream)
			.and_then(|s| s.get_mut(line))
		else {
			return;
		};
		if l.spans.as_ref() == Some(&spans) {
			return;
		}
		l.spans = Some(spans);
		if let Some(cells) = l.cells {
			code::paint_line(ui, cells.text, &l.text, l.spans.as_ref(), &l.emph);
		}
	}
}

/// Appends a `tag` with `class` to `parent`.
fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	ui.add_class(e, class);
	ui.append(parent, e);
	e
}

/// Mounts the fixed elements into `root`.
fn build<A: 'static>(ui: &mut Ui<A>, root: NodeId) -> Dom {
	let body = el(ui, root, Tag::Div, "sf-diff-body");
	Dom { body }
}

/// How rows draw: tab stops every `tab` columns, long lines wrapping or
/// not.
#[derive(Clone, Copy)]
struct Look {
	/// Columns per tab stop.
	tab:  usize,
	/// Long lines wrap.
	wrap: bool,
}

/// Draws a line's number, marker and text into `row` as `look` says;
/// returns the number and text elements.
fn cells<A: 'static>(
	ui: &mut Ui<A>,
	row: NodeId,
	marker: &str,
	line: &SideLine,
	look: Look,
) -> Cells {
	let Look { tab, wrap } = look;
	let g = el(ui, row, Tag::Span, "sf-dg");
	ui.set_attr(g, "aria-hidden", "true");
	ui.append_text(g, line.num.format_into(&mut NumBuffer::new()));
	let m = el(ui, row, Tag::Span, "sf-dm");
	ui.set_attr(m, "aria-hidden", "true");
	ui.append_text(m, marker);
	let mut t = el(ui, row, Tag::Span, "sf-dt");
	if !wrap {
		t = el(ui, t, Tag::Span, "sf-dx");
	}
	code::paint_line(ui, t, &line.text, line.spans.as_ref(), &line.emph);
	// Changed lines: faint guides every indent unit through the leading
	// whitespace (omp's `····` dots).
	if marker != " "
		&& let Some((width, unit)) = indent(&line.text, tab)
	{
		ui.add_class(t, "ind");
		ui.style(t)
			.var("--ind", &format!("calc({width} * var(--sf-cw))"))
			.var("--ind-unit", &format!("calc({unit} * var(--sf-cw))"));
	}
	Cells { num: g, text: t }
}

/// The leading whitespace of `text` in cells (a tab advances to the next
/// stop of every `tab` cells) and its indent unit (`tab` with tabs, 4 for a
/// multiple of 4 spaces, else 2); `None` without any.
fn indent(text: &str, tab: usize) -> Option<(usize, usize)> {
	let (mut width, mut tabs) = (0, false);
	for b in text.bytes() {
		match b {
			b' ' => width += 1,
			b'\t' => {
				width = (width / tab + 1) * tab;
				tabs = true;
			},
			_ => break,
		}
	}
	let unit = if tabs {
		tab
	} else if width.is_multiple_of(4) {
		4
	} else {
		2
	};
	(width >= 2).then_some((width, unit))
}

/// The fold row between two hunks: `⋯ N unchanged lines` (just `⋯` when the
/// gap is unknown or empty), and the enclosing function on the right.
fn sep<A: 'static>(ui: &mut Ui<A>, gap: usize, head: &str) -> NodeId {
	let row = ui.create(Tag::Div);
	ui.add_class(row, "sf-dsep");
	ui.set_attr(row, "aria-hidden", "true");
	let label = match gap {
		0 => String::from("⋯"),
		1 => String::from("⋯ 1 unchanged line"),
		n => tr!("diff.unchanged_lines", count = n),
	};
	ui.append_text(row, &label);
	if !head.is_empty() {
		let f = el(ui, row, Tag::Span, "fn");
		ui.append_text(f, head);
	}
	row
}

/// One side of a split row: `(side, line)` or the hatched empty side.
fn half<A: 'static>(
	ui: &mut Ui<A>,
	row: NodeId,
	model: &mut Model,
	at: Option<(usize, usize)>,
	class: &str,
	look: Look,
) {
	let h = el(ui, row, Tag::Div, "sf-dl");
	ui.add_class(h, "half");
	let Some((side, i)) = at else {
		ui.add_class(h, "nil");
		ui.set_attr(h, "aria-hidden", "true");
		return;
	};
	ui.add_class(h, class);
	let c = cells(ui, h, marker(class), &model.sides[side][i], look);
	model.sides[side][i].cells = Some(c);
}

/// The marker cell of a line of class `class` (`add`, `del`, `ctx`).
fn marker(class: &str) -> &'static str {
	match class {
		"add" => "+",
		"del" => "−",
		_ => " ",
	}
}

/// One DOM row of a layout.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Line {
	/// "No changes", for a diff without rows.
	Empty,
	/// Hunk `n`'s fold row.
	Sep(usize),
	/// Unified: line `.2` of side `.1`, class `.0` (`ctx`, `del`, `add`).
	One(&'static str, usize, usize),
	/// Split: the old and new halves (`None`: the blank side), a change
	/// (`del` | `add`) or context.
	Pair(bool, Option<usize>, Option<usize>),
}

impl Line {
	/// The `(side, index)` of the lines the row draws.
	fn lines(self) -> [Option<(usize, usize)>; 2] {
		match self {
			Self::Empty | Self::Sep(_) => [None, None],
			Self::One(_, side, i) => [Some((side, i)), None],
			Self::Pair(_, o, n) => [o.map(|o| (0, o)), n.map(|n| (1, n))],
		}
	}
}

/// Maps the shared visual layout to the surface's retained DOM row keys.
fn lines(rows: &[Row], split: bool) -> Vec<Line> {
	use stencil_diff::layout::{self, Kind, Side, Vis};

	let input: Vec<_> = rows
		.iter()
		.map(|row| match row {
			Row::Sep(_) => layout::Row { kind: Kind::Hunk, old: false, new: false },
			Row::Ctx(..) => layout::Row { kind: Kind::Context, old: true, new: true },
			Row::Change(old, new) => {
				layout::Row { kind: Kind::Change, old: old.is_some(), new: new.is_some() }
			},
		})
		.collect();
	let layout = if split {
		layout::split(&input)
	} else {
		layout::unified(&input)
	};
	layout
		.vis
		.into_iter()
		.map(|vis| match vis {
			Vis::Hunk { row, .. } => match rows[row] {
				Row::Sep(k) => Line::Sep(k),
				_ => unreachable!("hunk visual row must reference a separator"),
			},
			Vis::Line { row, side } => match (rows[row], side) {
				(Row::Ctx(_, n), _) => Line::One("ctx", 1, n),
				(Row::Change(Some(o), _), Side::Old) => Line::One("del", 0, o),
				(Row::Change(_, Some(n)), Side::New) => Line::One("add", 1, n),
				_ => unreachable!("line visual row must reference a present side"),
			},
			Vis::Pair { row } => match rows[row] {
				Row::Ctx(o, n) => Line::Pair(false, Some(o), Some(n)),
				Row::Change(o, n) => Line::Pair(true, o, n),
				Row::Sep(_) => unreachable!("pair visual row must reference lines"),
			},
			_ => unreachable!("surface input has no file, gap, or expandable context rows"),
		})
		.collect()
}

/// Builds the row drawing `line` (detached: [`draw`] places it), recording
/// its cells on the lines it draws.
fn build_row<A: 'static>(ui: &mut Ui<A>, m: &mut Model, line: Line, look: Look) -> NodeId {
	let row = |ui: &mut Ui<A>, class: &str| {
		let r = ui.create(Tag::Div);
		ui.add_class(r, class);
		r
	};
	match line {
		Line::Empty => {
			let r = row(ui, "sf-diff-empty");
			ui.append_text(r, &tr!("diff.no_changes"));
			r
		},
		Line::Sep(h) => sep(ui, m.gaps[h], &m.heads[h]),
		Line::One(class, side, i) => {
			let r = row(ui, "sf-dl");
			ui.add_class(r, class);
			let c = cells(ui, r, marker(class), &m.sides[side][i], look);
			m.sides[side][i].cells = Some(c);
			r
		},
		Line::Pair(change, o, n) => {
			let (old, new) = if change {
				("del", "add")
			} else {
				("ctx", "ctx")
			};
			let r = row(ui, "sf-dr");
			half(ui, r, m, o.map(|o| (0, o)), old, look);
			half(ui, r, m, n.map(|n| (1, n)), new, look);
			r
		},
	}
}

/// Draws the rows of the unified or split layout: rows still showing what
/// they should ([`DiffState::renew`]) stay, the rest are built, and more
/// than [`GROUP`] rows go in lazy `div.sf-dgrp` groups of [`GROUP`] (see the
/// module docs), moving only the rows a change shifted across a group's
/// edge.
fn draw<A: 'static>(ui: &mut Ui<A>, s: &mut DiffState, dom: Dom, split: bool) {
	let (line, look) = (s.line, Look { tab: s.tab, wrap: s.wrap.unwrap_or(true) });
	let m = &mut s.model;
	let mut wanted = lines(&m.rows, split);
	if wanted.is_empty() {
		wanted.push(Line::Empty);
	}
	let mut kept: HashMap<Line, NodeId> = std::mem::take(&mut s.rows).into_iter().collect();
	let reused: Vec<Option<NodeId>> = wanted.iter().map(|l| kept.remove(l)).collect();
	// Gone before any row is built: a line a new row draws may have been
	// drawn by one of these.
	for (gone, el) in kept {
		for (side, i) in gone.lines().into_iter().flatten() {
			m.sides[side][i].cells = None;
		}
		ui.remove(el);
	}
	let els: Vec<NodeId> = wanted
		.iter()
		.zip(reused)
		.map(|(&l, el)| el.unwrap_or_else(|| build_row(ui, m, l, look)))
		.collect();
	if wanted.len() > GROUP {
		let mut groups = Vec::with_capacity(wanted.len().div_ceil(GROUP));
		for (k, (rows, els)) in wanted.chunks(GROUP).zip(els.chunks(GROUP)).enumerate() {
			let group = s.groups.get(k).copied().unwrap_or_else(|| {
				let g = ui.create(Tag::Div);
				ui.add_class(g, "sf-dgrp");
				ui.style(g).set(Property::ContentVisibility, Keyword::Auto);
				g
			});
			// Stands in at one line per row (a fold row with its margins)
			// until laid out; then at its measured height.
			let px: f32 = rows
				.iter()
				.map(|r| {
					if matches!(r, Line::Sep(_)) {
						line + SEP_MARGINS
					} else {
						line
					}
				})
				.sum();
			ui.style(group)
				.text(Property::ContainIntrinsicHeight, &format!("auto {px}px"));
			code::place(ui, group, els);
			groups.push(group);
		}
		// Emptied: their rows moved to the groups before them or went.
		for &g in s.groups.get(groups.len()..).unwrap_or_default() {
			ui.remove(g);
		}
		code::place(ui, dom.body, &groups);
		s.groups = groups;
	} else {
		code::place(ui, dom.body, &els);
		for g in s.groups.drain(..) {
			ui.remove(g);
		}
	}
	s.rows = wanted.into_iter().zip(els).collect();
	s.split = Some(split);
	s.stale = false;
}

/// The lazy row group drawing find occurrence `nth` of `query` and the
/// occurrence's number within it, scrolled into view inside `main` (the
/// pane around it is the host's to scroll) so it is laid out:
/// counted in each group's drawn text as the find counts them in the
/// block's, the last occurrence when the text holds fewer. `None` for a diff
/// drawn ungrouped (or holding no occurrence).
pub(crate) fn reveal_hit<A: HasUi>(
	cx: &mut Cx<'_, A>,
	m: &Mounted,
	query: &Query,
	nth: usize,
) -> Option<(NodeId, usize)> {
	let body = m.get::<DiffState>()?.dom?.body;
	let ui = &*cx.ui;
	let (mut before, mut last) = (0, None);
	let mut target = None;
	for &g in ui.children(body) {
		if !ui.has_class(g, "sf-dgrp") {
			continue;
		}
		let n = find::count(ui, g, query);
		if nth < before + n {
			target = Some((g, nth - before));
			break;
		}
		if n > 0 {
			last = Some((g, n - 1));
		}
		before += n;
	}
	let (group, nth) = target.or(last)?;
	cx.ui
		.scroll_into_view_within(group, cx.st.regions[0], ScrollBlock::Nearest);
	Some((group, nth))
}

/// Shows layout `split` on the block (and draws it when due).
fn show<A: 'static>(ui: &mut Ui<A>, root: NodeId, s: &mut DiffState, dom: Dom, split: bool) {
	if s.stale || s.split != Some(split) {
		ui.toggle_class(root, "split", split);
		draw(ui, s, dom, split);
	}
}

/// Builds or patches a `diff` node (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let root = m.el;
	let ui = &mut *cx.ui;
	let s = m.state::<DiffState>();
	let fresh = s.dom.is_none();
	let dom = *s.dom.get_or_insert_with(|| build(ui, root));
	let (text, hunks) = (p.str("text"), p.get("hunks").filter(|h| h.is_array()));
	let changed = text != s.source.0.as_deref() || hunks != s.source.1.as_ref();
	if changed {
		let source: Source = (text.map(str::to_owned), hunks.cloned());
		let (parsed, hunks) = match &source {
			(_, Some(Value::Array(hunks))) => (None, from_hunks(hunks)),
			(text, _) => {
				let patch = parse(text.as_deref().unwrap_or_default());
				(patch.path, patch.hunks)
			},
		};
		s.renew(ui, Model::of(&hunks));
		s.parsed = parsed;
		s.source = source;
		s.stale = true;
	}
	let tab = usize::from(cx.env.tab_width.max(1));
	if s.tab != tab {
		s.tab = tab;
		s.discard(ui);
	}
	let wrap = p.bool("wrap").unwrap_or(true);
	if s.wrap != Some(wrap) {
		s.wrap = Some(wrap);
		ui.toggle_class(root, "nowrap", !wrap);
		s.dx = 0.0;
		ui.style(root).var("--sf-dx", Length::Px(0.0));
		s.discard(ui);
	}
	if !wrap && (s.stale || changed) {
		s.widest = s
			.model
			.sides
			.iter()
			.flatten()
			.map(|l| width(code::drawn(&l.text), tab))
			.max()
			.unwrap_or(0);
	}
	s.cell = cx.st.css(cx.env.cell.w);
	s.line = cx.st.css(cx.st.line);
	// The path only picks the grammar: the enclosing card's head names it.
	s.path = p
		.str("path")
		.filter(|x| !x.is_empty())
		.map(str::to_owned)
		.or_else(|| s.parsed.clone());
	let grammar = p
		.str("lang")
		.filter(|l| !l.is_empty())
		.map(|l| Grammar::Name(l.to_owned()))
		.or_else(|| s.path.clone().map(Grammar::Path));
	let mut started = None;
	if changed || grammar != s.grammar {
		s.hl = None;
		if grammar != s.grammar {
			// Another grammar: the spans carried and the rows showing them are
			// stale.
			for l in s.model.sides.iter_mut().flatten() {
				l.spans = None;
			}
			s.discard(ui);
		}
		// Scrolled back in, or shown again: the spans a block of these lines
		// left as it unmounted.
		let kept = grammar
			.as_ref()
			.filter(|_| fresh)
			.and_then(|g| code::recall(s.model.key(g)))
			.filter(|kept| kept.len() == s.model.sides.iter().map(Vec::len).sum::<usize>());
		if let Some(kept) = kept {
			for (l, spans) in s.model.sides.iter_mut().flatten().zip(kept) {
				l.spans = Some(spans);
			}
		} else if let Some(g) = &grammar {
			let streams = [0, 1].map(|side| {
				s.model.runs[side]
					.iter()
					.map(|r| {
						s.model.sides[side][r.clone()]
							.iter()
							.map(|l| code::drawn(&l.text).to_owned())
							.collect()
					})
					.collect()
			});
			let hl = Hl::start(g.clone(), streams);
			started = Some(hl.generation());
			s.hl = Some(hl);
		}
		s.grammar = grammar;
	}
	#[expect(clippy::cast_precision_loss, reason = "a digit count")]
	let gutter = code::digits(s.model.max_num()) as f32 * cx.env.cell.w;
	ui.style(dom.body)
		.var("--sf-gw", Length::Px(cx.st.css(gutter)));
	let mode = match p.str("mode") {
		Some("unified") => Some(false),
		Some("split") => Some(true),
		// Absent or `auto`: the user's Edits setting (Env::split_diffs).
		_ => (!cx.env.split_diffs).then_some(false),
	};
	s.auto = mode.is_none();
	// `auto` decides in `fit`, once the width is known.
	if let Some(split) = mode.or_else(|| s.split.filter(|_| s.auto)) {
		show(ui, root, s, dom, split);
	}
	m.fit = mode
		.is_none()
		.then_some(FitWhen { resize: true, ..FitWhen::default() });
	if fresh {
		let key = node.id().to_owned();
		cx.on(root, EventKind::Wheel, move |st: &mut State, ui, ev| {
			if let Some(m) = st.nodes.get_mut(&key) {
				pan(ui, m.el, m.state::<DiffState>(), ev);
			}
		});
	}
	if let Some(epoch) = started {
		code::poll::<A, DiffState>(cx.ui, Rc::downgrade(cx.rc), node.id().to_owned(), epoch);
	}
}

/// The cells `text` takes, a tab advancing to the next stop of every `tab`.
fn width(text: &str, tab: usize) -> usize {
	text.chars().fold(0, |w, c| {
		if c == '\t' {
			(w / tab + 1) * tab
		} else {
			w + 1
		}
	})
}

/// Unwrapped: a sideways wheel (or Shift+wheel) over the block at `root`
/// shifts every row's text by the same offset, up to the widest line's end.
/// A sideways scroll the lines cannot take (at either end) is left alone, so
/// it can become a back / forward swipe; a vertical one scrolls as ever.
fn pan<A: 'static>(ui: &mut Ui<A>, root: NodeId, s: &mut DiffState, ev: &mut Event) {
	if s.wrap != Some(false) {
		return;
	}
	let (dx, dy) = (ev.delta.x, ev.delta.y);
	let sideways = dx != 0.0;
	let dx = if ev.mods.shift && dx == 0.0 { dy } else { dx };
	if dx == 0.0 || (dx.abs() < dy.abs() && !ev.mods.shift) {
		return;
	}
	// The text box under the pointer (each row's is as wide in a layout).
	let mut at = Some(ev.target);
	while let Some(n) = at.filter(|&n| n != root) {
		if ui.has_class(n, "sf-dl") && !ui.has_class(n, "nil") {
			if let Some(&t) = ui.children(n).last() {
				s.view = ui.client_size(t).w;
			}
			break;
		}
		at = ui.parent(n);
	}
	if s.view <= 0.0 {
		return;
	}
	// The text box's right padding stays past the widest line's end.
	#[expect(clippy::cast_precision_loss, reason = "a line's cells")]
	let max = (s.widest as f32).mul_add(s.cell, PAN_PAD - s.view).max(0.0);
	let x = (s.dx + dx).clamp(0.0, max);
	if (x - s.dx).abs() < 0.5 {
		if !sideways {
			ev.prevent();
		}
		return;
	}
	ev.prevent();
	s.dx = x;
	ui.style(root).var("--sf-dx", Length::Px(x));
}

/// `mode:auto`: split when the block is wider than [`SPLIT_CELLS`] cells.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let root = m.el;
	let width = cx.ui.box_size(root).w;
	let cell = cx.env.cell.w.max(1.0);
	let s = m.state::<DiffState>();
	let Some(dom) = s.dom.filter(|_| s.auto) else {
		return;
	};
	show(cx.ui, root, s, dom, width / cell > SPLIT_CELLS);
}

/// Whether the mounted diff still has syntax spans arriving.
pub(crate) fn highlight_pending(m: &Mounted) -> bool {
	m.get::<DiffState>()
		.is_some_and(|s| s.hl.as_ref().is_some_and(Hl::running))
}

/// Leaves a finished highlight's spans in the app-wide [`code::Memo`] as the
/// block unmounts or its view goes.
pub fn unmount(m: &mut Mounted) {
	let Some(s) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<DiffState>())
		.filter(|s| s.hl.as_ref().is_none_or(|hl| !hl.running()))
	else {
		return;
	};
	let Some(g) = &s.grammar else {
		return;
	};
	let key = s.model.key(g);
	let spans = s
		.model
		.sides
		.iter_mut()
		.flatten()
		.map(|l| l.spans.take())
		.collect();
	if let Some(spans) = spans {
		code::remember(key, spans);
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// `(op, text)` pairs of a hunk.
	fn lines(h: &Hunk) -> Vec<(Op, &str)> {
		h.lines.iter().map(|(op, t)| (*op, t.as_str())).collect()
	}

	#[test]
	fn git_diffs_parse_paths_hunks_and_counts() {
		let text = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ \
		            b/src/a.rs\n@@ -1,3 +1,3 @@ fn main() {\n a\n-b\n+B\n c\n@@ -10 +10,2 @@\n \
		            x\n+y\n\\ No newline at end of file\n";
		let patch = parse(text);
		assert_eq!(patch.path.as_deref(), Some("src/a.rs"));
		assert_eq!(patch.hunks.len(), 2);
		let h = &patch.hunks[0];
		assert_eq!((h.old_start, h.new_start, h.head.as_str()), (1, 1, "fn main() {"));
		assert_eq!(lines(h), [(Op::Ctx, "a"), (Op::Del, "b"), (Op::Add, "B"), (Op::Ctx, "c")]);
		assert_eq!(lines(&patch.hunks[1]), [(Op::Ctx, "x"), (Op::Add, "y")]);
		assert_eq!(patch.hunks[1].old_start, 10);
	}

	#[test]
	fn hunk_counts_keep_header_lookalikes_as_content() {
		// `--- x` inside a hunk is a removed `-- x` line, not a header.
		let patch = parse("@@ -1,2 +1 @@\n--- x\n a\n");
		assert_eq!(lines(&patch.hunks[0]), [(Op::Del, "-- x"), (Op::Ctx, "a")]);
		assert_eq!(patch.path, None);
	}

	#[test]
	fn new_files_take_the_new_path_and_hunkless_text_is_one_hunk() {
		let patch = parse("--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n");
		assert_eq!(patch.path.as_deref(), Some("new.txt"));
		assert_eq!(lines(&patch.hunks[0]), [(Op::Add, "hi")]);
		let bare = parse("-old\n+new\n same\n");
		assert_eq!(bare.hunks.len(), 1);
		assert_eq!(lines(&bare.hunks[0]), [(Op::Del, "old"), (Op::Add, "new"), (Op::Ctx, "same")]);
	}

	#[test]
	fn hunks_prop_reads_marked_lines() {
		let hunks = from_hunks(
			json!([{"oldStart": 4, "newStart": 5, "lines": [" a", "-b", "+c"]}])
				.as_array()
				.unwrap(),
		);
		assert_eq!((hunks[0].old_start, hunks[0].new_start), (4, 5));
		assert_eq!(lines(&hunks[0]), [(Op::Ctx, "a"), (Op::Del, "b"), (Op::Add, "c")]);
	}

	#[test]
	fn model_numbers_lines_and_pairs_emphasis_in_change_blocks() {
		let patch = parse("@@ -3,3 +3,3 @@\n keep\n-let a = 1;\n+let b = 1;\n tail\n");
		let m = Model::of(&patch.hunks);
		assert_eq!(m.rows, [Row::Ctx(0, 0), Row::Change(Some(1), Some(1)), Row::Ctx(2, 2)]);
		assert_eq!(m.sides[0].iter().map(|l| l.num).collect::<Vec<_>>(), [3, 4, 5]);
		assert_eq!(m.sides[0][1].emph, vec![4..5]);
		assert_eq!(m.sides[1][1].emph, vec![4..5]);
	}

	#[test]
	fn visual_layout_preserves_change_order_and_pairs_unequal_sides() {
		let patch =
			parse("@@ -1,4 +1,3 @@\n a\n-old 1\n-old 2\n+new 1\n z\n@@ -10 +9,2 @@\n x\n+y\n");
		let m = Model::of(&patch.hunks);
		let unified = super::lines(&m.rows, false);
		assert!(matches!(unified.as_slice(), [
			Line::One("ctx", 1, 0),
			Line::One("del", 0, 1),
			Line::One("del", 0, 2),
			Line::One("add", 1, 1),
			Line::One("ctx", 1, 2),
			Line::Sep(1),
			Line::One("ctx", 1, 3),
			Line::One("add", 1, 4),
		]));
		let split = super::lines(&m.rows, true);
		assert!(matches!(split.as_slice(), [
			Line::Pair(false, Some(0), Some(0)),
			Line::Pair(true, Some(1), Some(1)),
			Line::Pair(true, Some(2), None),
			Line::Pair(false, Some(3), Some(2)),
			Line::Sep(1),
			Line::Pair(false, Some(4), Some(3)),
			Line::Pair(true, None, Some(4)),
		]));
	}

	#[test]
	fn hunks_after_the_first_fold_the_skipped_lines() {
		let patch = parse("@@ -3,2 +3,2 @@\n a\n-b\n+B\n@@ -10,1 +10,2 @@\n x\n+y\n");
		let m = Model::of(&patch.hunks);
		assert_eq!(m.rows.iter().filter(|r| matches!(r, Row::Sep(_))).count(), 1);
		assert!(matches!(m.rows[2], Row::Sep(1)));
		assert_eq!(m.gaps[1], 5);
	}

	#[test]
	fn lines_carry_over_by_their_common_head_and_tail() {
		let side = |texts: &[&str]| -> Vec<SideLine> {
			texts
				.iter()
				.map(|&text| SideLine {
					text:  text.to_owned(),
					num:   0,
					emph:  Vec::new(),
					spans: None,
					cells: None,
				})
				.collect()
		};
		// A line streamed in: the lines around it carry over.
		assert_eq!(carried(&side(&["a", "b", "z"]), &side(&["a", "b", "c", "z"])), [
			Some(0),
			Some(1),
			Some(3)
		]);
		// The line being typed grew: only it is new.
		assert_eq!(carried(&side(&["a", "b", "z"]), &side(&["a", "bc", "z"])), [
			Some(0),
			None,
			Some(2)
		]);
		// Repeated lines carry once: no two old lines take the same new one.
		assert_eq!(carried(&side(&["x", "x"]), &side(&["x"])), [Some(0), None]);
		assert_eq!(carried(&side(&["x"]), &side(&["x", "x"])), [Some(0)]);
	}

	#[test]
	fn emphasis_marks_changed_words_and_skips_rewrites() {
		let [old, new] = emphasis("return foo(a, b);", "return bar(a, b);").expect("a word changed");
		assert_eq!(&"return foo(a, b);"[old[0].clone()], "foo");
		assert_eq!(&"return bar(a, b);"[new[0].clone()], "bar");
		assert_eq!(emphasis("alpha beta", "gamma delta"), None);
		assert_eq!(emphasis("same", "same"), None);
	}
}
