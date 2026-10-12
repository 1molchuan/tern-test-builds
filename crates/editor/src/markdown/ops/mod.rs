//! Editorial edits as pure functions from source to [`Transaction`]s.
//!
//! The Markdown source is the only truth: the rendered
//! editor never serializes a tree, it asks these functions what bytes an
//! intent changes. Each op reads a [`Ctx`] — a region of the document's
//! source, the [`SourceMap`] of that region, where the region sits in the
//! document and the document's conventions ([`Style`]) — and a selection,
//! and returns the [`Transaction`] that carries the intent out (or `None`
//! when it does not apply there). Nothing here touches the UI, so every op
//! is unit-tested on before/after sources, and the property tests prove
//! that bytes outside the edited block (plus its seams) never change and
//! that the result re-parses to the intended structure.
//!
//! Inline edits go through the leaf model in [`inline`]; block edits
//! ([`block`]) re-prefix whole lines; tables have their own module
//! ([`table`]). [`nav`] is caret motion over visible characters.
//!
//! Offsets in selections and transactions are document offsets; the region
//! must cover the blocks an op reads (the editor passes the chunks around
//! the selection; ops that reach a neighboring block need it in the
//! region, see each op).

pub mod block;
pub mod inline;
pub mod nav;
pub mod table;
#[cfg(test)]
mod tests;

use std::ops::Range;

use stencil_markdown::{BlockKind, BlockSpan, Definitions, Marks, Options, RunKind, SourceMap};
use stencil_textbuf::{ChangeSet, EditKind, Selection, Selections, Transaction};

use self::inline::{Inline, Kind, Link, NONE, Piece};

/// How the editor parses: as CommonMark, but keeping the spaces that end a
/// paragraph's or heading's lines as text, so the view draws every typed
/// space (the caret moves) and the ops see them as content.
pub const PARSE: Options = Options { skip_title: false, trailing_spaces: true };

/// The document's own conventions, which new syntax follows (marker choice
/// follows the document).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
	/// Emphasis delimiter (`*` or `_`): the document's first emphasis.
	pub em:         &'static str,
	/// Strong delimiter (`**` or `__`).
	pub strong:     &'static str,
	/// Bullet (`-`, `*` or `+`): the document's first bullet list.
	pub bullet:     &'static str,
	/// Hard break before the line ending (`\` or two spaces).
	pub hard_break: &'static str,
	/// Line ending (the file's dominant one).
	pub eol:        &'static str,
	/// Write every `_` emphasis delimiter of an edited block as `*` (a
	/// writer fallback: `_` cannot mark part of a word, as a split
	/// `__a__b__c__` would need).
	pub stars:      bool,
}

impl Default for Style {
	fn default() -> Self {
		Self {
			em:         "*",
			strong:     "**",
			bullet:     "-",
			hard_break: "\\",
			eol:        "\n",
			stars:      false,
		}
	}
}

impl Style {
	/// The conventions `src` already uses, scanning until each is found
	/// (`map` is `src`'s source map); defaults for what it never uses. Line
	/// endings come from the file's metadata, not from here.
	pub fn scan(&mut self, src: &str, map: &SourceMap, found: &mut Found) {
		if !found.em || !found.strong {
			for pair in &map.pairs {
				let open = &map.runs[pair.open as usize];
				let text = &src[open.src.start as usize..open.src.end as usize];
				if pair.mark == Marks::EM && !found.em {
					self.em = if text.starts_with('_') { "_" } else { "*" };
					found.em = true;
				}
				if pair.mark == Marks::STRONG && !found.strong {
					self.strong = if text.starts_with('_') { "__" } else { "**" };
					found.strong = true;
				}
			}
		}
		for b in &map.blocks {
			if !found.bullet
				&& let BlockKind::ListItem { marker, .. } = &b.kind
			{
				match &src[marker.start as usize..marker.end as usize] {
					"-" => self.bullet = "-",
					"*" => self.bullet = "*",
					"+" => self.bullet = "+",
					_ => continue,
				}
				found.bullet = true;
			}
		}
		if !found.hard_break {
			for r in &map.runs {
				if r.kind == RunKind::Break {
					let text = &src[r.src.start as usize..r.src.end as usize];
					if text.starts_with('\\') {
						self.hard_break = "\\";
						found.hard_break = true;
					} else if text.starts_with(' ') {
						self.hard_break = "  ";
						found.hard_break = true;
					}
					if found.hard_break {
						break;
					}
				}
			}
		}
	}
}

/// Which conventions a [`Style::scan`] has settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
	/// Emphasis.
	pub em:         bool,
	/// Strong.
	pub strong:     bool,
	/// Bullet.
	pub bullet:     bool,
	/// Hard break.
	pub hard_break: bool,
}

impl Found {
	/// Whether every convention is settled (the scan can stop).
	pub const fn all(self) -> bool {
		self.em && self.strong && self.bullet && self.hard_break
	}
}

/// What an op reads (see the module docs).
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
	/// The region's source.
	pub src:   &'a str,
	/// Its source map (offsets relative to `src`).
	pub map:   &'a SourceMap,
	/// Where `src` starts in the document.
	pub base:  usize,
	/// The document's length.
	pub len:   usize,
	/// The document's conventions.
	pub style: &'a Style,
	/// The document's link reference definitions.
	pub defs:  &'a Definitions,
}

/// No link reference definitions.
static NO_DEFS: std::sync::LazyLock<Definitions> = std::sync::LazyLock::new(Definitions::default);

/// Marks a collapsed caret applies to the next typed text (⌘B with no
/// selection): `on` marks are added, `off` marks removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending {
	/// Marks to add.
	pub on:  Marks,
	/// Marks to remove.
	pub off: Marks,
}

impl Pending {
	/// Whether nothing is pending.
	pub const fn is_empty(self) -> bool {
		self.on.is_empty() && self.off.is_empty()
	}

	/// Flips `mark` given whether the caret's text has it.
	#[must_use]
	pub const fn toggle(self, mark: Marks, has: bool) -> Self {
		let (on, off) = (self.on, self.off);
		if on.contains(mark) {
			Self { on: inline::without(on, mark), off }
		} else if off.contains(mark) {
			Self { on, off: inline::without(off, mark) }
		} else if has {
			Self { on, off: off.union(mark) }
		} else {
			Self { on: on.union(mark), off }
		}
	}
}

/// `x` as an index.
pub(crate) const fn ix(x: u32) -> usize {
	x as usize
}

/// A local edit: `range` of the region's source becomes `text`.
pub(crate) type LocalEdit = (Range<usize>, String);

impl<'a> Ctx<'a> {
	/// A context over the whole document `src`, without reference
	/// definitions beyond its own.
	pub fn whole(src: &'a str, map: &'a SourceMap, style: &'a Style) -> Self {
		Self { src, map, base: 0, len: src.len(), style, defs: &NO_DEFS }
	}

	/// Document offset `at` in the region, if it is inside.
	pub fn local(&self, at: usize) -> Option<usize> {
		at.checked_sub(self.base).filter(|&l| l <= self.src.len())
	}

	/// Block `i`.
	pub fn block(&self, i: u32) -> &'a BlockSpan {
		&self.map.blocks[ix(i)]
	}

	/// The source of local range `r`.
	pub fn text(&self, r: Range<usize>) -> &'a str {
		&self.src[r]
	}

	/// The leaf whose caret stops hold local offset `at` (after snapping
	/// out of hidden syntax to the right).
	pub fn leaf_at(&self, at: usize) -> Option<u32> {
		// The leaf whose span holds `at` (an empty table cell has no stop
		// but is its table's), else the leaf whose first line `at` is on
		// (inside its container prefix). Between blocks: none.
		let mut next = None;
		for l in self.leaves() {
			let span = &self.block(l).span;
			if ix(span.start) <= at && at <= ix(span.end) {
				return Some(l);
			}
			if ix(span.start) > at {
				next = Some(l);
				break;
			}
		}
		next.filter(|&l| line_start(self.src, ix(self.block(l).span.start)) <= at)
	}

	/// The block an action at local `at` acts on: its leaf, else the empty
	/// list item or quote on its line ([`hollow_at`]), else the next leaf.
	pub fn block_at(&self, at: usize) -> Option<u32> {
		self
			.leaf_at(at)
			.or_else(|| hollow_at(self, at))
			.or_else(|| self.leaves().find(|&l| ix(self.block(l).span.start) >= at))
	}

	/// Whether local offset `at` lies inside some top-level block's span.
	pub fn inside(&self, at: usize) -> bool {
		self
			.map
			.blocks
			.iter()
			.filter(|b| b.parent == BlockSpan::ROOT)
			.any(|b| ix(b.span.start) <= at && at <= ix(b.span.end))
	}

	/// Whether leaf `leaf` holds inline content the model edits.
	pub fn is_inline(&self, leaf: u32) -> bool {
		matches!(
			self.block(leaf).kind,
			BlockKind::Heading { .. } | BlockKind::Paragraph | BlockKind::Table { .. }
		)
	}

	/// The local offset of leaf `leaf`'s first caret stop.
	pub fn first_stop(&self, leaf: u32) -> usize {
		let b = self.block(leaf);
		self.map.runs[ix(b.runs.start)..ix(b.runs.end)]
			.iter()
			.find(|r| r.kind != RunKind::Marker)
			.map_or_else(|| ix(b.span.end), |r| ix(r.src.start))
	}

	/// The local offset of leaf `leaf`'s last caret stop.
	pub fn last_stop(&self, leaf: u32) -> usize {
		let b = self.block(leaf);
		self.map.runs[ix(b.runs.start)..ix(b.runs.end)]
			.iter()
			.rev()
			.find(|r| r.kind != RunKind::Marker)
			.map_or_else(
				|| ix(b.span.end),
				|r| {
					if r.kind == RunKind::Break {
						ix(r.src.start)
					} else {
						ix(r.src.end)
					}
				},
			)
	}

	/// The leaves in document order.
	pub fn leaves(&self) -> impl Iterator<Item = u32> + '_ {
		(0..u32::try_from(self.map.blocks.len()).expect("blocks fit u32"))
			.filter(|&i| self.block(i).kind.is_leaf())
	}

	/// The leaf before `leaf`.
	pub fn prev_leaf(&self, leaf: u32) -> Option<u32> {
		(0..leaf).rev().find(|&i| self.block(i).kind.is_leaf())
	}

	/// The leaf after `leaf`.
	pub fn next_leaf(&self, leaf: u32) -> Option<u32> {
		let n = u32::try_from(self.map.blocks.len()).expect("blocks fit u32");
		(leaf + 1..n).find(|&i| self.block(i).kind.is_leaf())
	}

	/// The list item whose first block is `leaf`.
	pub fn item_of(&self, leaf: u32) -> Option<u32> {
		let parent = self.block(leaf).parent;
		(parent != BlockSpan::ROOT
			&& matches!(self.block(parent).kind, BlockKind::ListItem { .. })
			&& parent + 1 == leaf)
			.then_some(parent)
	}

	/// The top-level block holding block `b`.
	pub fn top(&self, mut b: u32) -> u32 {
		while self.block(b).parent != BlockSpan::ROOT {
			b = self.block(b).parent;
		}
		b
	}

	/// What a new line inside `block`'s containers starts with: the text
	/// before the block on its first line, list markers and task boxes
	/// turned into spaces (`> ` stays, `- ` becomes two spaces).
	pub fn cont_prefix(&self, block: u32) -> String {
		let start = ix(self.block(block).span.start);
		let line = line_start(self.src, start);
		let mut out: Vec<u8> = self.src.as_bytes()[line..start].to_vec();
		let mut b = self.block(block).parent;
		while b != BlockSpan::ROOT {
			if let BlockKind::ListItem { marker, task } = &self.block(b).kind {
				for r in [Some(marker), task.as_ref()].into_iter().flatten() {
					for k in ix(r.start)..ix(r.end) {
						if k >= line && k < start {
							out[k - line] = b' ';
						}
					}
				}
			}
			b = self.block(b).parent;
		}
		String::from_utf8(out).unwrap_or_default()
	}

	/// The prefix of a blank line inside `block`'s containers (`>` in a
	/// quote, nothing at the top level or in a list).
	pub fn blank_prefix(&self, block: u32) -> String {
		self.cont_prefix(block).trim_end().to_owned()
	}

	/// The local model of inline leaf `leaf`.
	pub fn model(&self, leaf: u32) -> Inline<'a> {
		Inline::of(self.src, self.map, leaf)
	}

	/// The minimal edit rewriting `model`'s content as its (edited)
	/// pieces, with the local offsets of `carets` after it.
	pub fn rewrite(&self, model: &Inline, carets: &[(usize, usize)]) -> (LocalEdit, Vec<usize>) {
		let mut out = String::with_capacity(model.end - model.start + 16);
		let at = inline::write(
			&model.pieces,
			&model.links,
			self.src,
			self.map,
			self.style,
			carets,
			&mut out,
		);
		let edit = trimmed(self.src, model.start..model.end, &out);
		(edit, at.into_iter().map(|a| model.start + a).collect())
	}

	/// A transaction of local `edits` (ascending, disjoint) moving the
	/// selection from `before` to local `after`.
	pub fn tx(
		&self,
		edits: Vec<LocalEdit>,
		before: Selection,
		after: Selection,
		kind: EditKind,
	) -> Transaction {
		let mut b = ChangeSet::builder(self.len);
		for (range, text) in edits {
			if range.is_empty() && text.is_empty() {
				continue;
			}
			b.replace(self.base + range.start..self.base + range.end, text);
		}
		let after = Selection::new(self.base + after.anchor, self.base + after.head);
		Transaction {
			changes: b.finish(),
			before: Selections::single(before),
			after: Selections::single(after),
			kind,
			at_ms: 0.0,
		}
	}
}

/// The edit replacing `range` of `src` with `new`, trimmed to where they
/// differ (whole characters).
pub(crate) fn trimmed(src: &str, range: Range<usize>, new: &str) -> LocalEdit {
	let old = &src[range.clone()];
	let pre = old
		.bytes()
		.zip(new.bytes())
		.take_while(|(a, b)| a == b)
		.count();
	let mut pre = pre;
	while !old.is_char_boundary(pre) || !new.is_char_boundary(pre) {
		pre -= 1;
	}
	let max = old.len().min(new.len()) - pre;
	let mut suf = old
		.bytes()
		.rev()
		.zip(new.bytes().rev())
		.take(max)
		.take_while(|(a, b)| a == b)
		.count();
	while !old.is_char_boundary(old.len() - suf) || !new.is_char_boundary(new.len() - suf) {
		suf -= 1;
	}
	(range.start + pre..range.end - suf, new[pre..new.len() - suf].to_owned())
}

/// The start of the line holding `at`.
pub(crate) fn line_start(src: &str, at: usize) -> usize {
	src.as_bytes()[..at]
		.iter()
		.rposition(|&b| b == b'\n' || b == b'\r')
		.map_or(0, |k| k + 1)
}

/// The end of the line holding `at` (before its line ending).
pub(crate) fn line_end(src: &str, at: usize) -> usize {
	src.as_bytes()[at..]
		.iter()
		.position(|&b| b == b'\n' || b == b'\r')
		.map_or(src.len(), |k| at + k)
}

/// The start of the line after the one holding `at` (the source's end on
/// the last line).
pub(crate) fn next_line(src: &str, at: usize) -> usize {
	let end = line_end(src, at);
	match src.as_bytes().get(end) {
		Some(b'\r') if src.as_bytes().get(end + 1) == Some(&b'\n') => end + 2,
		Some(_) => end + 1,
		None => end,
	}
}

/// Whether the line starting at `start` is blank.
pub(crate) fn blank_line(src: &str, start: usize) -> bool {
	src[start..line_end(src, start)].trim().is_empty()
}

/// Whether `at` is an empty block (a *gap*, where "Type / for blocks" shows).
///
/// An empty line outside every top-level block whose previous
/// line is blank (or the document start) and which is followed by a blank
/// line or the end. Markdown has no empty paragraph; a run of three or more
/// line endings between blocks is how the editor stores one.
pub fn is_gap(ctx: &Ctx, at: usize) -> bool {
	let src = ctx.src;
	if src.is_empty() {
		// An empty document is one empty block.
		return ctx.len == 0 && at == 0;
	}
	// The empty tail after a final line ending is not a line; a region's
	// end is the next region's first line.
	if at >= src.len() || line_start(src, at) != at || line_end(src, at) != at || ctx.inside(at) {
		return false;
	}
	// A region's first line continues the previous region, whose trailing
	// blank lines hold any gap before it.
	let prev_blank = if at == 0 {
		ctx.base == 0
	} else {
		blank_line(src, line_start(src, at - 1))
	};
	let next = next_line(src, at);
	let next_blank = if next >= src.len() {
		ctx.base + src.len() == ctx.len
	} else {
		blank_line(src, next)
	};
	prev_blank && next_blank
}

/// Whether block `b` is hollow: a list item, quote or callout holding no
/// block.
///
/// Such as `- `, `- [ ] `, `> ` or `> [!NOTE]` (with or without an empty
/// `> ` line under it). No leaf gives it a caret stop, so it is a stop of its
/// own at its last line's end ([`hollow_stop`]), where typed text becomes its
/// content.
pub fn is_hollow(ctx: &Ctx, b: u32) -> bool {
	matches!(ctx.block(b).kind, BlockKind::ListItem { .. } | BlockKind::Quote | BlockKind::Callout)
		&& ctx.map.blocks.get(ix(b) + 1).is_none_or(|n| n.parent != b)
}

/// Hollow block `b`'s caret stop (local): the end of its last line (its
/// marker line; a callout's empty `> ` line under its `[!KIND]` line).
pub fn hollow_stop(ctx: &Ctx, b: u32) -> usize {
	line_end(ctx.src, ix(ctx.block(b).span.end))
}

/// The hollow block ([`is_hollow`]) whose marker line holds local `at`.
pub fn hollow_at(ctx: &Ctx, at: usize) -> Option<u32> {
	(0..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32")).find(|&b| {
		is_hollow(ctx, b)
			&& line_start(ctx.src, ix(ctx.block(b).span.start)) <= at
			&& at <= hollow_stop(ctx, b)
	})
}

/// The empty lines inside list items, quotes and callouts that hold a
/// caret, in order: (local caret stop, the list item, quote or callout
/// whose line it is).
///
/// No block draws such a line, and [`is_gap`] and [`is_hollow`] see only
/// the top level and blocks holding nothing:
/// - a list item's marker line above the blocks it holds (`- ` over a nested
///   list: what ⏎ at the end of an item with children leaves, or deleting such
///   an item's text);
/// - an empty line of a quote, callout or list item between empty lines or at
///   its edge (an empty paragraph, which ⏎ at the end of a quoted or continued
///   paragraph leaves); one empty line alone separates blocks. A list item's
///   own span ends at its last block, so its empty lines after that are its
///   list's, indented to the item's content.
///
/// The stop is the line's end, after its prefix (`> `, the indent, the
/// marker and task box).
pub fn empty_lines(ctx: &Ctx) -> Vec<(usize, u32)> {
	let src = ctx.src;
	let n = u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32");
	let mut out = Vec::new();
	for b in 0..n {
		let block = ctx.block(b);
		let (item, list) = match block.kind {
			BlockKind::ListItem { .. } => (true, false),
			BlockKind::List { .. } => (false, true),
			BlockKind::Quote | BlockKind::Callout => (false, false),
			_ => continue,
		};
		let end = ix(block.span.end);
		let kids: Vec<u32> = (b + 1..n)
			.take_while(|&k| ix(ctx.block(k).span.start) <= end)
			.filter(|&k| ctx.block(k).parent == b)
			.collect();
		let Some(&first_kid) = kids.first() else {
			// Hollow: its marker line is its stop ([`hollow_stop`]).
			continue;
		};
		let first = line_start(src, ix(block.span.start));
		if item && line_start(src, ix(ctx.block(first_kid).span.start)) > first {
			out.push((line_end(src, first), b));
		}
		// The block's lines: (start, end, holds nothing but its prefix).
		let mut lines = Vec::new();
		let mut ls = first;
		loop {
			let le = line_end(src, ls);
			let touched = kids.iter().any(|&k| {
				let s = &ctx.block(k).span;
				ix(s.start) <= le && ix(s.end) >= ls
			});
			let blank = src[ls..le]
				.trim_matches(|c: char| c == '>' || c.is_whitespace())
				.is_empty();
			lines.push((ls, le, !touched && blank));
			let next = next_line(src, ls);
			if le >= end || next >= src.len() {
				break;
			}
			ls = next;
		}
		for (k, &(ls, le, empty)) in lines.iter().enumerate() {
			let prev = k == 0 || lines[k - 1].2;
			let next = k + 1 == lines.len() || lines[k + 1].2;
			if !(empty && prev && next) {
				continue;
			}
			if !list {
				out.push((le, b));
				continue;
			}
			// Between a list's items: the item above's, when indented to its
			// content (less is the list's own separator).
			let owner = kids
				.iter()
				.rev()
				.find(|&&k| ix(ctx.block(k).span.end) < ls)
				.copied();
			let content = owner.and_then(|o| {
				let kid = o + 1;
				(ix(kid) < ctx.map.blocks.len() && ctx.block(kid).parent == o)
					.then(|| ctx.cont_prefix(kid).len())
			});
			if let (Some(owner), Some(col)) = (owner, content)
				&& le - ls >= col
			{
				out.push((le, owner));
			}
		}
	}
	out.sort_unstable();
	out
}

/// The caret stops outside every leaf, in order (local offsets): gaps,
/// hollow blocks and the empty lines inside lists and quotes
/// ([`empty_lines`]).
pub fn empty_stops(ctx: &Ctx) -> Vec<usize> {
	let mut out = gaps(ctx);
	out.extend(
		(0..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
			.filter(|&b| is_hollow(ctx, b))
			.map(|b| hollow_stop(ctx, b)),
	);
	out.extend(empty_lines(ctx).into_iter().map(|(at, _)| at));
	out.sort_unstable();
	out
}

/// Whether local `at` is a caret stop outside every leaf ([`empty_stops`]).
pub fn is_empty_stop(ctx: &Ctx, at: usize) -> bool {
	is_gap(ctx, at)
		|| hollow_at(ctx, at).is_some_and(|b| hollow_stop(ctx, b) == at)
		|| empty_lines(ctx).iter().any(|&(stop, _)| stop == at)
}

/// The gaps of the region, in order (local offsets).
pub fn gaps(ctx: &Ctx) -> Vec<usize> {
	let mut out = Vec::new();
	if ctx.src.is_empty() {
		if is_gap(ctx, 0) {
			out.push(0);
		}
		return out;
	}
	let mut at = 0;
	while at < ctx.src.len() {
		if is_gap(ctx, at) {
			out.push(at);
		}
		at = next_line(ctx.src, at);
	}
	out
}

/// Inserting an empty block (a gap) after the line ending at local `end`
/// (a block's last line): the edit and the gap's local offset.
pub fn gap_after(ctx: &Ctx, end: usize) -> (LocalEdit, usize) {
	let eol = ctx.style.eol;
	let src = ctx.src;
	let at_eof = end >= src.len();
	let mut text = format!("{eol}{eol}");
	if at_eof && ctx.base + src.len() == ctx.len {
		// The gap needs a line of its own after the last one.
		text.push_str(eol);
	} else {
		let after = next_line(src, end);
		if after < src.len() && !blank_line(src, after) {
			text.push_str(eol);
		}
	}
	((end..end, text), end + 2 * eol.len())
}

/// Inserting an empty block before the block whose first line starts at
/// local `start`: the edit and the gap's local offset.
pub fn gap_before(ctx: &Ctx, start: usize) -> (LocalEdit, usize) {
	let eol = ctx.style.eol;
	let prev_blank = start == 0 || blank_line(ctx.src, line_start(ctx.src, start - 1));
	if prev_blank {
		((start..start, format!("{eol}{eol}")), start)
	} else {
		((start..start, format!("{eol}{eol}{eol}")), start + eol.len())
	}
}

/// Inserts typed `text` at the selection, replacing it (see
/// [`replace`]); `pending` marks from a collapsed ⌘B/⌘I apply to it.
pub fn insert(ctx: &Ctx, sel: Selection, text: &str, pending: Pending) -> Option<Transaction> {
	let (edits, caret) = replace(ctx, sel.range(), text, pending, true)?;
	Some(ctx.tx(edits, sel, Selection::caret(caret), EditKind::Insert))
}

/// Inserts pasted Markdown source at the selection, replacing it.
///
/// The text goes in as written (pasting Markdown renders it), except that
/// inside a table cell line breaks become spaces and pipes are escaped.
pub fn paste(ctx: &Ctx, sel: Selection, text: &str) -> Option<Transaction> {
	let (edits, caret) = replace(ctx, sel.range(), text, Pending::default(), false)?;
	Some(ctx.tx(edits, sel, Selection::caret(caret), EditKind::Paste))
}

/// Deletes the selection's visible content (⌫/⌦ over a range, Cut).
pub fn delete(ctx: &Ctx, sel: Selection) -> Option<Transaction> {
	if sel.is_empty() {
		return None;
	}
	let (edits, caret) = replace(ctx, sel.range(), "", Pending::default(), false)?;
	Some(ctx.tx(edits, sel, Selection::caret(caret), EditKind::Delete))
}

/// Escapes `text` for a table cell: pipes escaped, line breaks as spaces.
fn cell_text(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for c in text.chars() {
		match c {
			'|' => out.push_str("\\|"),
			'\n' | '\r' => out.push(' '),
			c => out.push(c),
		}
	}
	out
}

/// Whether the run after local offset `at` (a caret at a text run's end)
/// closes a link: text typed there goes after the link.
fn at_link_end(ctx: &Ctx, at: usize) -> bool {
	let map = ctx.map;
	let i = map.runs.partition_point(|r| ix(r.src.end) <= at);
	let Some(next) = map.runs.get(i).filter(|r| ix(r.src.start) == at) else {
		return false;
	};
	next.kind == RunKind::Marker
		&& map
			.pairs
			.iter()
			.any(|p| p.mark == Marks::LINK && ix(p.close) == i)
}

/// Whether local offset `at` is at the end of a text run followed by a
/// delimiter.
fn at_run_end(ctx: &Ctx, at: usize) -> bool {
	let map = ctx.map;
	let i = map.runs.partition_point(|r| ix(r.src.end) < at);
	map.runs
		.get(i)
		.is_some_and(|r| matches!(r.kind, RunKind::Text(_)) && ix(r.src.end) == at)
		&& map
			.runs
			.get(i + 1)
			.is_some_and(|r| r.kind == RunKind::Marker && ix(r.src.start) == at)
}

/// Whether local offset `at` is strictly inside, or at the end of, a text
/// run of an inline leaf (typing there is a plain byte insert).
fn in_text(ctx: &Ctx, at: usize) -> bool {
	let map = ctx.map;
	let i = map.runs.partition_point(|r| ix(r.src.end) < at);
	map.runs.get(i).is_some_and(|r| {
		matches!(r.kind, RunKind::Text(_))
			&& ix(r.src.start) < at
			&& at <= ix(r.src.end)
			&& (at < ix(r.src.end) || !at_link_end(ctx, at))
	})
}

/// Replaces document range `range` with `text`.
///
/// Returns the local edits
/// and the caret after them (local). Visible content in the range goes and
/// hidden syntax stays, except that constructs left empty lose their
/// delimiters; a range across blocks joins the last block's rest onto the
/// first (both must be in the region). `typed` text takes the marks of
/// the text to its left (right at a block start, never extending a link
/// at its end) with `pending` applied; pasted text goes in as written.
pub fn replace(
	ctx: &Ctx,
	range: Range<usize>,
	text: &str,
	pending: Pending,
	typed: bool,
) -> Option<(Vec<LocalEdit>, usize)> {
	let (a, b) = (ctx.local(range.start)?, ctx.local(range.end)?);
	let l1 = ctx.leaf_at(a);
	let table = l1.is_some_and(|l| matches!(ctx.block(l).kind, BlockKind::Table { .. }));
	let text = if table {
		std::borrow::Cow::Owned(cell_text(text))
	} else {
		std::borrow::Cow::Borrowed(text)
	};
	// A caret in a gap, or plain typing inside a text run: bytes in. Typed
	// whitespace at a run's end goes through the model, which keeps it
	// outside the construct ending there.
	let edge_space = text.starts_with(char::is_whitespace) && at_run_end(ctx, a);
	if a == b
		&& l1.is_none()
		&& !text.starts_with(char::is_whitespace)
		&& !ctx.src[..a].ends_with([' ', '\t'])
		&& let Some(h) = hollow_at(ctx, a).filter(|&h| hollow_stop(ctx, h) == a)
	{
		let first = line_start(ctx.src, ix(ctx.block(h).span.start));
		if ctx.block(h).kind == BlockKind::Callout && line_start(ctx.src, a) == first {
			// A callout's `> [!NOTE]` line alone: its content goes on a
			// line of its own under it, prefixed as the marker line is.
			let marker = ctx.src[first..a].find("[!").unwrap_or(0);
			let new = format!("{}{}{text}", ctx.style.eol, &ctx.src[first..first + marker]);
			let caret = a + new.len();
			return Some((vec![(a..a, new)], caret));
		}
		// A bare marker (`-`, `>`): its content starts after a space.
		return Some((vec![(a..a, format!(" {text}"))], a + 1 + text.len()));
	}
	if a == b && is_gap(ctx, a) && !text.is_empty() {
		// A gap becoming a paragraph needs a separator beside each
		// neighbouring gap, otherwise that row disappears from the view.
		let eol = ctx.style.eol;
		let before = a
			.checked_sub(eol.len())
			.is_some_and(|p| is_gap(ctx, line_start(ctx.src, p)));
		let after = is_gap(ctx, next_line(ctx.src, a));
		let mut new = String::with_capacity(text.len() + 2 * eol.len());
		if before {
			new.push_str(eol);
		}
		new.push_str(&text);
		let caret = a + new.len();
		if after {
			new.push_str(eol);
		}
		return Some((vec![(a..a, new)], caret));
	}
	if a == b && (l1.is_none() || (pending.is_empty() && !edge_space && in_text(ctx, a))) {
		return Some((vec![(a..a, text.to_string())], a + text.len()));
	}
	if !typed && a == b {
		return Some((vec![(a..a, text.to_string())], a + text.len()));
	}
	let Some(l1) = l1 else {
		// From an empty block: its lines go, then as from the next block.
		let next = ctx.leaves().find(|&l| ix(ctx.block(l).span.start) >= a);
		let Some(next) = next.filter(|&l| ix(ctx.block(l).span.start) < b) else {
			return Some((vec![(a..b, text.to_string())], a + text.len()));
		};
		let start = line_start(ctx.src, ix(ctx.block(next).span.start));
		let first = ctx.first_stop(next);
		let (mut rest, _) =
			replace(ctx, ctx.base + first..ctx.base + b, "", Pending::default(), false)?;
		// Emptying the next block can take the blank lines before it, which
		// this range replaces already.
		if let Some(edit) = rest.first_mut() {
			edit.0.start = edit.0.start.max(start);
		}
		rest.insert(0, (a..start, text.to_string()));
		return Some((rest, a + text.len()));
	};
	let end = if b == a {
		l1
	} else {
		ctx.leaf_at(b).or_else(|| last_leaf_before(ctx, b))?
	};
	// A range running into empty blocks after its last block takes them.
	let trail = ix(ctx.block(end).span.end);
	let trail = (b > trail && !ctx.inside(b)).then(|| (trail..b, String::new()));
	let (mut edits, caret) = if l1 == end && ctx.is_inline(l1) {
		let mut m = ctx.model(l1);
		let (pa, pb) = (m.position(a), m.position(b.min(m.end)));
		let cut = m.cut_range(pa, pb);
		m.pieces.drain(cut.clone());
		let at = splice(ctx, &mut m, cut.start, &text, pending, typed);
		let (edit, carets) = ctx.rewrite(&m, &[at]);
		if text.is_empty()
			&& m.pieces.is_empty()
			&& ctx.block(l1).kind == BlockKind::Paragraph
			&& ctx.block(l1).parent == BlockSpan::ROOT
			&& line_start(ctx.src, a) == line_start(ctx.src, b)
		{
			// Removing the last text turns this paragraph into one gap.
			// Its two separators must not turn into extra editable rows.
			let start = line_start(ctx.src, a);
			let end = line_end(ctx.src, a);
			let prev = start
				.checked_sub(ctx.style.eol.len())
				.map(|p| line_start(ctx.src, p));
			let next = next_line(ctx.src, end);
			let before = prev.filter(|&p| {
				blank_line(ctx.src, p)
					&& (p == 0
						|| p
							.checked_sub(ctx.style.eol.len())
							.is_some_and(|previous| blank_line(ctx.src, line_start(ctx.src, previous))))
			});
			let after = next < ctx.src.len()
				&& blank_line(ctx.src, next)
				&& blank_line(ctx.src, next_line(ctx.src, next));
			let lo = before.unwrap_or(start);
			let hi = if after { next_line(ctx.src, next) } else { end };
			let new = if after {
				ctx.style.eol.to_owned()
			} else {
				String::new()
			};
			let caret = ctx
				.prev_leaf(l1)
				.map_or(lo, |previous| ctx.last_stop(previous));
			return Some((vec![(lo..hi, new)], caret));
		}
		if text.is_empty() && !keeps_drawing(ctx, l1, &edit, &m, false) {
			// Deleting text made literal syntax live (`[a](b c)` losing ` c`
			// becomes a link): escape it next to the cut.
			escape_near(&mut m, cut.start);
			let (edit, carets) = ctx.rewrite(&m, &[at]);
			(vec![edit], carets[0])
		} else {
			(vec![edit], carets[0])
		}
	} else if l1 == end {
		// Code and other non-inline leaves: their text is the source.
		let b = b.min(ix(ctx.block(end).span.end));
		(vec![(a..b, text.to_string())], a + text.len())
	} else {
		join(ctx, l1, end, a, b.min(trail.as_ref().map_or(b, |t| t.0.start)), &text, pending, typed)
	};
	// A join that removed the last block takes its line ending, which the
	// trail starts inside: the trail goes on from the join's end.
	let reached = edits.last().map_or(0, |e| e.0.end);
	edits.extend(
		trail
			.map(|(r, text)| (r.start.max(reached)..r.end, text))
			.filter(|(r, _)| !r.is_empty()),
	);
	Some((edits, caret))
}

/// Leaf `leaf`'s lines with `edit` applied, re-parsed on their own:
/// every drawn character with its marks (links as [`Marks::LINK`]).
fn redrawn(ctx: &Ctx, leaf: u32, edit: &LocalEdit) -> Option<Vec<(char, u8)>> {
	let span = &ctx.block(leaf).span;
	let lines = line_start(ctx.src, ix(span.start))..line_end(ctx.src, ix(span.end));
	if edit.0.start < lines.start || edit.0.end > lines.end {
		return None;
	}
	let mut text = String::with_capacity(lines.len() + edit.1.len());
	text.push_str(&ctx.src[lines.start..edit.0.start]);
	text.push_str(&edit.1);
	text.push_str(&ctx.src[edit.0.end..lines.end]);
	let (_, map) = stencil_markdown::parse_mapped(&text, &PARSE, ctx.defs);
	let mut out = Vec::new();
	for k in 0..u32::try_from(map.blocks.len()).expect("blocks fit u32") {
		if !map.blocks[ix(k)].kind.is_leaf() {
			continue;
		}
		if !out.is_empty() {
			out.push(('\n', 0));
		}
		drawn(&Inline::of(&text, &map, k), &mut out);
	}
	Some(out)
}

/// Appends model `m`'s drawn characters with their marks to `out`.
fn drawn(m: &Inline, out: &mut Vec<(char, u8)>) {
	for p in &m.pieces {
		let text: &str = match p.kind {
			Kind::Text | Kind::Atom => &p.text,
			Kind::Unit => &p.shown,
			Kind::Soft => " ",
			Kind::Break => "\n",
			Kind::Glue => "",
		};
		let bits = p.marks.bits()
			| if p.link == NONE {
				0
			} else {
				Marks::LINK.bits()
			};
		out.extend(text.chars().map(|c| (c, bits)));
	}
}

/// Whether two drawings match: the same characters (up to whitespace at
/// the ends), and, with `marks`, the same marks on every non-space one.
fn same_drawing(a: &[(char, u8)], b: &[(char, u8)], marks: bool) -> bool {
	let trim = |s: &[(char, u8)]| -> (usize, usize) {
		let lo = s
			.iter()
			.position(|c| !c.0.is_whitespace())
			.unwrap_or(s.len());
		let hi = s
			.iter()
			.rposition(|c| !c.0.is_whitespace())
			.map_or(lo, |k| k + 1);
		(lo, hi)
	};
	let ((a0, a1), (b0, b1)) = (trim(a), trim(b));
	let (a, b) = (&a[a0..a1], &b[b0..b1]);
	a.len() == b.len()
		&& a
			.iter()
			.zip(b)
			.all(|(x, y)| x.0 == y.0 && (!marks || x.0.is_whitespace() || x.1 == y.1))
}

/// Whether leaf `leaf` with `edit` applied still draws what model `m`
/// holds (characters only; `marks` also compares marks).
fn keeps_drawing(ctx: &Ctx, leaf: u32, edit: &LocalEdit, m: &Inline, marks: bool) -> bool {
	let Some(got) = redrawn(ctx, leaf, edit) else {
		return true;
	};
	let mut want = Vec::new();
	drawn(m, &mut want);
	same_drawing(&got, &want, marks)
}

/// Escapes syntax characters in the plain text pieces on both sides of
/// piece index `at` (where text was cut out).
fn escape_near(m: &mut Inline, at: usize) {
	let near = [at.checked_sub(1), Some(at)];
	for k in near.into_iter().flatten() {
		let Some(p) = m.pieces.get_mut(k) else {
			continue;
		};
		if p.kind != Kind::Text || p.marks.contains(Marks::CODE) {
			continue;
		}
		let mut out = String::with_capacity(p.text.len() + 4);
		for c in p.text.chars() {
			if matches!(c, '[' | ']' | '*' | '_' | '`' | '~' | '<' | '$' | '!') {
				out.push('\\');
			}
			out.push(c);
		}
		p.text = std::borrow::Cow::Owned(out);
	}
}

/// The last leaf ending at or before local offset `at` (a range ending in
/// a gap).
fn last_leaf_before(ctx: &Ctx, at: usize) -> Option<u32> {
	ctx.leaves()
		.filter(|&l| ix(ctx.block(l).span.end) <= at)
		.last()
}

/// Inserts `text` as a piece at index `at` of `m` with the inherited marks
/// (see [`replace`]); returns the model position after it.
fn splice(
	ctx: &Ctx,
	m: &mut Inline<'_>,
	at: usize,
	text: &str,
	pending: Pending,
	typed: bool,
) -> (usize, usize) {
	if text.is_empty() {
		return if at > 0 {
			(at - 1, m.pieces[at - 1].len())
		} else {
			(0, 0)
		};
	}
	// Neighbors in the same table cell.
	let bound = |p: &&Piece| p.kind == Kind::Glue && p.text.contains('|');
	let left = m.pieces[..at]
		.iter()
		.rev()
		.take_while(|p| !bound(p))
		.find(|p| p.kind.visible());
	let right = m.pieces[at..]
		.iter()
		.take_while(|p| !bound(p))
		.find(|p| p.kind.visible());
	let (mut marks, mut link, pairs) = match (left, right) {
		(Some(l), r) => {
			let link = if r.is_some_and(|r| r.link == l.link) {
				l.link
			} else {
				NONE
			};
			(l.marks, link, l.pairs)
		},
		(None, Some(r)) => (r.marks, NONE, r.pairs),
		(None, None) => (Marks::NONE, NONE, [NONE; 4]),
	};
	if !typed {
		marks = Marks::NONE;
		link = NONE;
	}
	let on = pending.on;
	let off = pending.off;
	for mark in [Marks::STRONG, Marks::EM, Marks::DEL, Marks::CODE] {
		if on.contains(mark) {
			marks |= mark;
		}
		if off.contains(mark) {
			marks = inline::without(marks, mark);
		}
	}
	if on.contains(Marks::CODE) {
		marks = Marks::CODE;
	}
	let _ = ctx;
	let mut piece = Piece::new(text.to_owned(), Kind::Text, marks, link);
	piece.pairs = pairs;
	m.pieces.insert(at, piece);
	(at, text.len())
}

/// Replaces a range from leaf `l1` into leaf `l2` (see [`replace`]).
#[allow(clippy::too_many_arguments, reason = "the parts of one replace")]
fn join(
	ctx: &Ctx,
	l1: u32,
	l2: u32,
	a: usize,
	b: usize,
	text: &str,
	pending: Pending,
	typed: bool,
) -> (Vec<LocalEdit>, usize) {
	if ctx.is_inline(l1) && ctx.is_inline(l2) && !is_table(ctx, l1) && !is_table(ctx, l2) {
		let mut m1 = ctx.model(l1);
		let cut = m1.cut(m1.position(a));
		m1.pieces.truncate(cut);
		let mut m2 = ctx.model(l2);
		let from = m2.cut(m2.position(b));
		let prefix = ctx.cont_prefix(l1);
		let offset = u32::try_from(m1.links.len()).expect("links fit u32");
		m1.links.append(&mut m2.links);
		let mut line_start = false;
		for mut p in m2.pieces.drain(from..) {
			// The second block's container prefixes are its own; its lines
			// continue inside the first block's containers now.
			if p.kind == Kind::Glue && line_start {
				line_start = false;
				if !prefix.is_empty() {
					m1.pieces
						.push(Piece::new(prefix.clone(), Kind::Glue, p.marks, NONE));
				}
				continue;
			}
			line_start = matches!(p.kind, Kind::Soft | Kind::Break);
			if p.link != NONE {
				p.link += offset;
			}
			m1.pieces.push(p);
		}
		let at = cut;
		let caret = splice(ctx, &mut m1, at, text, pending, typed);
		let mut out = String::new();
		let carets =
			inline::write(&m1.pieces, &m1.links, ctx.src, ctx.map, ctx.style, &[caret], &mut out);
		// Keep the first block's suffix (an ATX heading's closing `#`s; a
		// setext underline goes, its line having joined the first).
		let suffix = ctx.text(m1.end..ix(ctx.block(l1).span.end));
		if !suffix.contains(['\n', '\r']) {
			out.push_str(suffix);
		}
		let range = m1.start..ix(ctx.block(l2).span.end);
		let caret = m1.start + carets[0];
		let edit = trimmed(ctx.src, range, &out);
		return (vec![edit], caret);
	}
	// A code block, table or atom at an end: each end block loses its
	// selected text, blocks in between go, and a separator stays.
	let mut edits = Vec::new();
	let (e1, keep1) = tail(ctx, l1, a);
	let (e2, keep2) = head(ctx, l2, b);
	let first_end = if keep1 {
		next_line(ctx.src, ix(ctx.block(l1).span.end))
	} else {
		line_start(ctx.src, ix(ctx.block(l1).span.start))
	};
	let second_start = if keep2 {
		line_start(ctx.src, ix(ctx.block(l2).span.start))
	} else {
		next_line(ctx.src, ix(ctx.block(l2).span.end))
	};
	let between = &ctx.src[first_end.min(second_start)..second_start];
	let sep = if keep1 && keep2 && between.lines().any(|l| l.trim().is_empty()) {
		format!("{}{}", ctx.blank_prefix(l2), ctx.style.eol)
	} else {
		String::new()
	};
	let caret = if let Some(e) = e1 {
		edits.push(e.0);
		e.1
	} else {
		first_end
	};
	edits.push((first_end.min(second_start)..second_start, format!("{sep}{text}")));
	if let Some(e) = e2 {
		edits.push(e.0);
	}
	let caret = if text.is_empty() {
		caret
	} else {
		first_end.min(second_start) + sep.len() + text.len()
	};
	(edits, caret)
}

/// Whether leaf `l` is a table.
fn is_table(ctx: &Ctx, l: u32) -> bool {
	matches!(ctx.block(l).kind, BlockKind::Table { .. })
}

/// Deleting leaf `l`'s text from local `a` to its end: the edit with the
/// caret after it, and whether the block stays.
fn tail(ctx: &Ctx, l: u32, a: usize) -> (Option<(LocalEdit, usize)>, bool) {
	let span = ctx.block(l).span.clone();
	if a <= ctx.first_stop(l) {
		return (None, false);
	}
	match &ctx.block(l).kind {
		BlockKind::Code { body, .. } => {
			let end = ix(body.end);
			(Some(((a.min(end)..end, String::new()), a.min(end))), true)
		},
		_ if ctx.is_inline(l) => {
			let mut m = ctx.model(l);
			let cut = m.cut(m.position(a));
			m.pieces.truncate(cut);
			let at = if cut > 0 {
				(cut - 1, m.pieces[cut - 1].len())
			} else {
				(0, 0)
			};
			let (edit, carets) = ctx.rewrite(&m, &[at]);
			(Some((edit, carets[0])), true)
		},
		_ => {
			let _ = span;
			(None, true)
		},
	}
}

/// Deleting leaf `l`'s text from its start to local `b`: the edit, and
/// whether the block stays.
fn head(ctx: &Ctx, l: u32, b: usize) -> (Option<(LocalEdit, usize)>, bool) {
	if b >= ctx.last_stop(l) {
		return (None, false);
	}
	match &ctx.block(l).kind {
		BlockKind::Code { body, .. } => {
			let start = ix(body.start);
			(Some(((start..b.max(start), String::new()), start)), true)
		},
		_ if ctx.is_inline(l) => {
			let mut m = ctx.model(l);
			let cut = m.cut(m.position(b));
			m.pieces.drain(..cut);
			let (edit, carets) = ctx.rewrite(&m, &[(0, 0)]);
			(Some((edit, carets[0])), true)
		},
		_ => (None, true),
	}
}

/// Adds `mark` to the selection's visible text, or removes it when all of it
/// has it already.
///
/// Bound to ⌘B, ⌘I, ⇧⌘X and typing `` ` ``/`*`/`_`/`~` over
/// a selection. Unwrapping removes exactly the covering construct's
/// delimiters (a partly unmarked construct splits, reusing its
/// delimiters); code takes the text as written and holds no other marks.
pub fn toggle(ctx: &Ctx, sel: Selection, mark: Marks) -> Option<Transaction> {
	let (a, b) = (ctx.local(sel.start())?, ctx.local(sel.end())?);
	if a == b {
		return None;
	}
	let leaves: Vec<u32> = ctx
		.leaves()
		.filter(|&l| ctx.is_inline(l))
		.filter(|&l| {
			let s = ctx.block(l).span.clone();
			ix(s.end) > a && ix(s.start) < b
		})
		.collect();
	if leaves.is_empty() {
		return None;
	}
	// Removing only when every selected visible piece has the mark.
	let mut models: Vec<(Inline, Range<usize>)> = Vec::with_capacity(leaves.len());
	let mut all = true;
	for &l in &leaves {
		let mut m = ctx.model(l);
		let from = m.position(a.max(m.start));
		let to = m.position(b.min(m.end));
		let r = m.cut_range(from, to);
		all &= m.pieces[r.clone()]
			.iter()
			.filter(|p| p.kind.visible() && !matches!(p.kind, Kind::Soft | Kind::Break))
			.all(|p| p.marks.contains(mark));
		models.push((m, r));
	}
	let mut edits = Vec::with_capacity(models.len());
	let (mut first, mut last) = (None, 0);
	let n = models.len();
	for (k, (mut m, mut r)) in models.into_iter().enumerate() {
		if all && mark == Marks::CODE {
			// Former code text as prose: characters that would start syntax
			// become escapes.
			let old: Vec<Piece> = m.pieces.drain(r.clone()).collect();
			let mut new = Vec::with_capacity(old.len());
			for p in old {
				if p.kind == Kind::Text {
					escape_code(&p, &mut new);
				} else {
					new.push(p);
				}
			}
			let n = new.len();
			m.pieces.splice(r.start..r.start, new);
			r = r.start..r.start + n;
		}
		for p in &mut m.pieces[r.clone()] {
			if all {
				p.marks = inline::without(p.marks, mark);
			} else if mark == Marks::CODE {
				if p.kind == Kind::Unit {
					p.text = p.shown.clone();
					p.kind = Kind::Text;
				}
				p.marks = Marks::CODE;
			} else if !p.marks.contains(Marks::CODE) {
				p.marks |= mark;
			}
		}
		let start = (r.start, 0);
		let end = if r.end > r.start {
			(r.end - 1, m.pieces[r.end - 1].len())
		} else {
			start
		};
		let (mut edit, mut carets) = ctx.rewrite(&m, &[start, end]);
		if !keeps_drawing(ctx, leaves[k], &edit, &m, true) {
			// `_` inside a word cannot mark it: try `*` throughout. Markdown
			// cannot mark everything (emphasis on a lone `.` after a word):
			// then the toggle does not apply.
			let stars = Style { stars: true, ..ctx.style.clone() };
			let starred = Ctx { style: &stars, ..*ctx };
			(edit, carets) = starred.rewrite(&m, &[start, end]);
			if !keeps_drawing(ctx, leaves[k], &edit, &m, true) {
				return None;
			}
		}
		if k == 0 {
			first = Some(carets[0]);
		}
		if k + 1 == n {
			last = carets[1];
		}
		edits.push(edit);
	}
	let (start, end) = (first?, last);
	// Positions move with the edits before them.
	let delta: isize = edits[..edits.len() - 1]
		.iter()
		.map(|(r, t)| t.len() as isize - r.len() as isize)
		.sum();
	let end = (end as isize + delta) as usize;
	let after = if sel.is_backward() {
		Selection::new(end, start)
	} else {
		Selection::new(start, end)
	};
	Some(ctx.tx(edits, sel, after, EditKind::Replace))
}

/// Code text piece `p` as prose pieces: runs of plain text, and an escape
/// for each character that would start syntax.
fn escape_code<'a>(p: &Piece<'a>, out: &mut Vec<Piece<'a>>) {
	let text = p.text.as_ref();
	let mut start = 0;
	let push = |s: String, kind: Kind, shown: Option<char>, out: &mut Vec<Piece<'a>>| {
		let mut q = Piece::new(s, kind, p.marks, p.link);
		q.pairs = p.pairs;
		if let Some(c) = shown {
			q.shown = std::borrow::Cow::Owned(c.to_string());
		}
		out.push(q);
	};
	for (i, c) in text.char_indices() {
		if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '~' | '$' | '|') {
			if i > start {
				push(text[start..i].to_owned(), Kind::Text, None, out);
			}
			push(format!("\\{c}"), Kind::Unit, Some(c), out);
			start = i + c.len_utf8();
		}
	}
	if start < text.len() || text.is_empty() {
		push(text[start..].to_owned(), Kind::Text, None, out);
	}
}

/// Which marks every visible character of the selection has (a collapsed
/// caret: the marks typed text would take there), and whether it is in a
/// link.
pub fn marks_at(ctx: &Ctx, sel: Selection) -> (Marks, bool) {
	let (Some(a), Some(b)) = (ctx.local(sel.start()), ctx.local(sel.end())) else {
		return (Marks::NONE, false);
	};
	let Some(l) = ctx.leaf_at(a).filter(|&l| ctx.is_inline(l)) else {
		return (Marks::NONE, false);
	};
	let mut m = ctx.model(l);
	if a == b {
		let at = m.position(a);
		let cut = m.cut(at);
		let left = m.pieces[..cut].iter().rev().find(|p| p.kind.visible());
		let right = m.pieces[cut..].iter().find(|p| p.kind.visible());
		return match (left, right) {
			(Some(l), r) => (l.marks, r.is_some_and(|r| r.link == l.link && l.link != NONE)),
			(None, Some(r)) => (r.marks, false),
			_ => (Marks::NONE, false),
		};
	}
	let (from, to) = (m.position(a), m.position(b.min(m.end)));
	let r = m.cut_range(from, to);
	let mut bits = 0x0f_u8;
	let mut link = true;
	let mut any = false;
	for p in m.pieces[r]
		.iter()
		.filter(|p| matches!(p.kind, Kind::Text | Kind::Unit | Kind::Atom))
	{
		bits &= p.marks.bits();
		link &= p.link != NONE;
		any = true;
	}
	if !any {
		return (Marks::NONE, false);
	}
	(inline::marks_from(bits), link)
}

/// The link around the selection (or the caret): its pair's delimiter
/// runs' local source ranges `(open, close)` and its URL, if any.
pub fn link_at(ctx: &Ctx, at: usize) -> Option<(Range<usize>, Range<usize>, String)> {
	let at = ctx.local(at)?;
	let map = ctx.map;
	for p in map.pairs.iter().filter(|p| p.mark == Marks::LINK) {
		let open = &map.runs[ix(p.open)].src;
		let close = &map.runs[ix(p.close)].src;
		if ix(open.end) <= at && at <= ix(close.start) {
			let close_text = ctx.text(ix(close.start)..ix(close.end));
			let url = close_url(close_text).unwrap_or_default();
			return Some((
				ix(open.start)..ix(open.end),
				ix(close.start)..ix(close.end),
				url.to_owned(),
			));
		}
	}
	None
}

/// The destination written in a link's closing delimiter (`](url "t")`,
/// `>` of an autolink gives none).
fn close_url(close: &str) -> Option<&str> {
	let rest = close.strip_prefix("](")?;
	let rest = rest.strip_suffix(')').unwrap_or(rest);
	let rest = rest.trim();
	if let Some(inner) = rest.strip_prefix('<') {
		return inner.split('>').next();
	}
	Some(rest.split_whitespace().next().unwrap_or(""))
}

/// A link destination as written: bare when it has no spaces, parentheses
/// or angle brackets, else in `<>`.
pub fn destination_of(url: &str) -> String {
	if url.contains([' ', '(', ')', '<', '>']) {
		format!("<{}>", url.replace('<', "%3C").replace('>', "%3E"))
	} else {
		url.to_owned()
	}
}

/// Makes the selection a link to `url` (⇧⌘K then Enter in the link card);
/// inside an existing link, changes its destination instead.
pub fn link(ctx: &Ctx, sel: Selection, url: &str) -> Option<Transaction> {
	if let Some((_, close, _)) = link_at(ctx, sel.head) {
		let text = ctx.text(close.clone());
		if let Some(rest) = text.strip_prefix("](") {
			let title = rest
				.trim_end_matches(')')
				.trim()
				.split_once(char::is_whitespace)
				.map(|(_, t)| t.to_owned());
			let new = match title {
				Some(t) => format!("]({} {t})", destination_of(url)),
				None => format!("]({})", destination_of(url)),
			};
			return Some(ctx.tx(
				vec![(close, new)],
				sel,
				Selection::new(sel.anchor - ctx.base, sel.head - ctx.base),
				EditKind::Replace,
			));
		}
		// A reference or autolink: rewrite as an inline link.
		let new = format!("]({})", destination_of(url));
		return Some(ctx.tx(
			vec![(close, new)],
			sel,
			Selection::new(sel.anchor - ctx.base, sel.head - ctx.base),
			EditKind::Replace,
		));
	}
	let (a, b) = (ctx.local(sel.start())?, ctx.local(sel.end())?);
	if a == b {
		// No text: the URL is the text.
		let text = format!("[{url}]({})", destination_of(url));
		let (edits, _) = replace(ctx, sel.range(), &text, Pending::default(), false)?;
		return Some(ctx.tx(edits, sel, Selection::new(a + 1, a + 1 + url.len()), EditKind::Replace));
	}
	let l = ctx.leaf_at(a).filter(|&l| ctx.is_inline(l))?;
	let mut m = ctx.model(l);
	let (from, to) = (m.position(a), m.position(b.min(m.end)));
	let r = m.cut_range(from, to);
	let id = u32::try_from(m.links.len()).expect("links fit u32");
	m.links.push(Link {
		open:  std::borrow::Cow::Borrowed("["),
		close: std::borrow::Cow::Owned(format!("]({})", destination_of(url))),
	});
	for p in &mut m.pieces[r.clone()] {
		p.link = id;
	}
	let end = if r.end > r.start {
		(r.end - 1, m.pieces[r.end - 1].len())
	} else {
		(r.start, 0)
	};
	let (edit, carets) = ctx.rewrite(&m, &[(r.start, 0), end]);
	let after = if sel.is_backward() {
		Selection::new(carets[1], carets[0])
	} else {
		Selection::new(carets[0], carets[1])
	};
	Some(ctx.tx(vec![edit], sel, after, EditKind::Replace))
}

/// Removes the link around `at`, keeping its text.
pub fn unlink(ctx: &Ctx, sel: Selection) -> Option<Transaction> {
	let (open, close, _) = link_at(ctx, sel.head)?;
	let shift = open.len();
	let map_pos = |p: usize| {
		let l = p - ctx.base;
		if l >= close.end {
			l - shift - close.len()
		} else if l > close.start {
			close.start - shift
		} else if l >= open.end {
			l - shift
		} else {
			l.min(open.start)
		}
	};
	let after = Selection::new(map_pos(sel.anchor), map_pos(sel.head));
	Some(ctx.tx(vec![(open, String::new()), (close, String::new())], sel, after, EditKind::Replace))
}

/// Replaces the source of the atom run at local `run` range (inline math
/// between its delimiters, a math/mermaid/HTML block's body) with `body`:
/// the source popover's live edit.
pub fn set_atom_source(
	ctx: &Ctx,
	sel: Selection,
	inner: Range<usize>,
	body: &str,
) -> Option<Transaction> {
	let inner = ctx.local(inner.start)?..ctx.local(inner.end)?;
	let edit = trimmed(ctx.src, inner, body);
	let caret = sel.head.saturating_sub(ctx.base).min(ctx.src.len());
	let after = Selection::caret(if caret >= edit.0.end {
		caret + edit.1.len() - edit.0.len()
	} else {
		caret
	});
	Some(ctx.tx(vec![edit], sel, after, EditKind::Replace))
}

/// The editable body of an atom run with local source `src_range`: the
/// TeX between `$`/`$$`/`\(`/`\[` delimiters, a fenced diagram's lines, a
/// display-math block's lines, raw HTML whole.
pub fn atom_body(ctx: &Ctx, src_range: Range<usize>) -> Range<usize> {
	let s = ctx.text(src_range.clone());
	let (start, end) = (src_range.start, src_range.end);
	for (open, close) in [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")] {
		if s.len() >= open.len() + close.len() && s.starts_with(open) && s.ends_with(close) {
			let (mut a, mut b) = (start + open.len(), end - close.len());
			// Block math keeps its own lines.
			if ctx.src.as_bytes().get(a) == Some(&b'\n') {
				a += 1;
			} else if ctx.src.as_bytes().get(a) == Some(&b'\r') {
				a += if ctx.src.as_bytes().get(a + 1) == Some(&b'\n') {
					2
				} else {
					1
				};
			}
			if b > a && matches!(ctx.src.as_bytes()[b - 1], b'\n') {
				b -= 1;
				if b > a && ctx.src.as_bytes()[b - 1] == b'\r' {
					b -= 1;
				}
			}
			return a..b.max(a);
		}
	}
	if s.starts_with("```") || s.starts_with("~~~") {
		let a = next_line(ctx.src, start).min(end);
		let b = line_start(ctx.src, end);
		let b = if b > a {
			b - ctx.style.eol.len().min(b - a)
		} else {
			a
		};
		return a..b.max(a);
	}
	src_range
}

/// The Markdown of the selection, for Copy.
///
/// Fully covered blocks as
/// written; a partly covered block's selected inline content with the
/// constructs around it kept whole (`**bo**` when copying "bo" out of
/// "bold"), without its block syntax.
pub fn copy(ctx: &Ctx, sel: Selection) -> String {
	let (Some(a), Some(b)) = (ctx.local(sel.start()), ctx.local(sel.end())) else {
		return String::new();
	};
	if a == b {
		return String::new();
	}
	let leaves: Vec<u32> = ctx
		.leaves()
		.filter(|&l| {
			let s = &ctx.block(l).span;
			ix(s.end) > a && ix(s.start) < b
		})
		.collect();
	let mut out = String::new();
	let mut k = 0;
	while k < leaves.len() {
		let l = leaves[k];
		let span = ctx.block(l).span.clone();
		let whole = a <= ctx.first_stop(l) && b >= ctx.last_stop(l);
		if !out.is_empty() {
			out.push_str(ctx.style.eol);
			out.push_str(ctx.style.eol);
		}
		if whole {
			// The outermost block covered whole goes as written (a list
			// with its items), dedented to the top level.
			let mut top = l;
			while ctx.block(top).parent != BlockSpan::ROOT {
				let p = ctx.block(top).parent;
				let ps = &ctx.block(p).span;
				if ix(ps.start) >= line_start(ctx.src, a.min(ix(span.start)))
					&& ix(ps.end) <= b.max(ix(ps.start))
					&& a <= ctx.first_stop(p + 1)
					&& b >= ix(ps.end)
				{
					top = p;
				} else {
					break;
				}
			}
			let ts = ctx.block(top).span.clone();
			let indent = ix(ts.start) - line_start(ctx.src, ix(ts.start));
			for (n, line) in ctx
				.text(ix(ts.start)..ix(ts.end))
				.split_inclusive('\n')
				.enumerate()
			{
				let line = if n == 0 {
					line
				} else {
					strip_cols(line, indent)
				};
				out.push_str(line);
			}
			// Skip the leaves inside what was copied.
			while k < leaves.len() && ix(ctx.block(leaves[k]).span.end) <= ix(ts.end) {
				k += 1;
			}
			continue;
		}
		if ctx.is_inline(l) {
			let mut m = ctx.model(l);
			let from = m.position(a.max(m.start));
			let to = m.position(b.min(m.end));
			let r = m.cut_range(from, to);
			let pieces: Vec<Piece> = m.pieces[r].to_vec();
			inline::write(&pieces, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut out);
		} else {
			out.push_str(ctx.text(a.max(ix(span.start))..b.min(ix(span.end))));
		}
		k += 1;
	}
	out
}

/// `line` without up to `cols` leading spaces.
fn strip_cols(line: &str, cols: usize) -> &str {
	let n = line.bytes().take(cols).take_while(|&b| b == b' ').count();
	&line[n..]
}
