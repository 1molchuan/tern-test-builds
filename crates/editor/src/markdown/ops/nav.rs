//! Caret motion over visible characters (plan §4.7.1 "caret model").
//!
//! Hidden syntax is never a stop, escapes and entities are one character,
//! an atom is one stop, empty blocks (gaps, hollow list items and quotes,
//! empty lines inside lists and quotes) are stops of their own, and
//! grapheme and word motion follow the rendered text, not the source.
//!
//! A leaf's [`Visible`] text is what it draws, with a table from visible
//! offsets back to its runs; motion happens there and maps back to source
//! offsets. Vertical motion and visual line edges need layout and live in
//! the editor.

use stencil_markdown::RunKind;
use stencil_textbuf::segment;

use super::{Ctx, block::Unit, empty_stops, ix};

/// The object replacement character an atom draws as in [`Visible`].
pub const ATOM: char = '\u{FFFC}';

/// A leaf's drawn text and where each run's part of it starts.
pub struct Visible {
	/// The text: runs' visible text, soft breaks as spaces, hard breaks as
	/// `\n`, atoms as [`ATOM`].
	pub text: String,
	/// `(visible start, run index)` per drawn run, ascending.
	segs:     Vec<(usize, u32)>,
}

impl Visible {
	/// The visible text of leaf `leaf`.
	pub fn of(ctx: &Ctx, leaf: u32) -> Self {
		let b = ctx.block(leaf);
		let mut text = String::new();
		let mut segs = Vec::new();
		for i in b.runs.clone() {
			let run = &ctx.map.runs[ix(i)];
			let start = text.len();
			match run.kind {
				RunKind::Marker => continue,
				RunKind::Atom(_) => text.push(ATOM),
				RunKind::Break => text.push('\n'),
				_ => text.push_str(&run.visible(ctx.src)),
			}
			segs.push((start, i));
		}
		Self { text, segs }
	}

	/// The visible offset of local source offset `at` (a caret stop).
	pub fn from_source(&self, ctx: &Ctx, at: usize) -> usize {
		for (k, &(v, i)) in self.segs.iter().enumerate() {
			let run = &ctx.map.runs[ix(i)];
			let end = self.segs.get(k + 1).map_or(self.text.len(), |s| s.0);
			if at < ix(run.src.start) {
				return v;
			}
			if at <= ix(run.src.end) {
				return match run.kind {
					RunKind::Text(_) => (v + at - ix(run.src.start)).min(end),
					RunKind::Break => v,
					_ if at == ix(run.src.start) => v,
					_ => end,
				};
			}
		}
		self.text.len()
	}

	/// The local source offset of visible offset `v` (at a run boundary,
	/// the end of the run on the left, except after a hard break).
	pub fn to_source(&self, ctx: &Ctx, v: usize) -> usize {
		for (k, &(start, i)) in self.segs.iter().enumerate() {
			let run = &ctx.map.runs[ix(i)];
			let end = self.segs.get(k + 1).map_or(self.text.len(), |s| s.0);
			if v > end {
				continue;
			}
			match run.kind {
				RunKind::Text(_) => return ix(run.src.start) + (v - start),
				// After a hard break is the next line: the next run's start.
				RunKind::Break if v > start => {},
				RunKind::Break => return ix(run.src.start),
				// After a soft break too, past the line's container prefix.
				RunKind::SoftBreak if v > start => {
					return self
						.segs
						.get(k + 1)
						.map_or_else(|| ix(run.src.end), |&(_, n)| ix(ctx.map.runs[ix(n)].src.start));
				},
				_ if v == start => return ix(run.src.start),
				_ => return ix(run.src.end),
			}
		}
		self
			.segs
			.last()
			.map_or(0, |&(_, i)| ix(ctx.map.runs[ix(i)].src.end))
	}
}

/// The caret stop before local `at` by `unit`, crossing into the block or
/// empty block before at a block's start. `None` at the region's start.
pub fn left(ctx: &Ctx, at: usize, unit: Unit) -> Option<usize> {
	let Some(leaf) = ctx.leaf_at(at) else {
		return before_block(ctx, at);
	};
	let vis = Visible::of(ctx, leaf);
	let v = vis.from_source(ctx, at);
	if v == 0 {
		return before_block(ctx, ix(ctx.block(leaf).span.start));
	}
	let to = match unit {
		Unit::Char => segment::prev_grapheme(vis.text.as_str(), v),
		Unit::Word => segment::word_left(vis.text.as_str(), v),
		Unit::Line => 0,
	};
	Some(vis.to_source(ctx, to))
}

/// The caret stop after local `at` by `unit`, crossing into the next block
/// or empty block at a block's end. `None` at the region's end.
pub fn right(ctx: &Ctx, at: usize, unit: Unit) -> Option<usize> {
	let Some(leaf) = ctx.leaf_at(at) else {
		return after(ctx, at);
	};
	let vis = Visible::of(ctx, leaf);
	let v = vis.from_source(ctx, at);
	if v >= vis.text.len() {
		return after(ctx, ix(ctx.block(leaf).span.end));
	}
	let to = match unit {
		Unit::Char => segment::next_grapheme(vis.text.as_str(), v),
		Unit::Word => segment::word_right(vis.text.as_str(), v),
		Unit::Line => vis.text.len(),
	};
	Some(vis.to_source(ctx, to))
}

/// The last stop before local `at` (a block's start or an empty stop): the
/// previous empty stop or leaf end, whichever is nearer.
fn before_block(ctx: &Ctx, at: usize) -> Option<usize> {
	let gap = empty_stops(ctx).into_iter().rfind(|&g| g < at);
	let leaf = ctx
		.leaves()
		.filter(|&l| ix(ctx.block(l).span.end) < at)
		.last();
	let leaf_end = leaf.map(|l| ctx.last_stop(l));
	match (gap, leaf_end) {
		(Some(g), Some(e)) => Some(g.max(e)),
		(g, e) => g.or(e),
	}
}

/// The first stop after local `at` (a block's end or an empty stop).
fn after(ctx: &Ctx, at: usize) -> Option<usize> {
	let gap = empty_stops(ctx).into_iter().find(|&g| g > at);
	let leaf = ctx.leaves().find(|&l| ix(ctx.block(l).span.start) > at);
	let leaf_start = leaf.map(|l| ctx.first_stop(l));
	match (gap, leaf_start) {
		(Some(g), Some(s)) => Some(g.min(s)),
		(g, s) => g.or(s),
	}
}

/// The word around local `at` (double-click), as local offsets.
pub fn word(ctx: &Ctx, at: usize) -> Option<(usize, usize)> {
	let leaf = ctx.leaf_at(at)?;
	let vis = Visible::of(ctx, leaf);
	let v = vis.from_source(ctx, at);
	let (a, b) = segment::word_at(vis.text.as_str(), v);
	Some((vis.to_source(ctx, a), vis.to_source(ctx, b)))
}

/// Leaf `leaf`'s whole visible extent (triple-click), as local offsets.
pub fn block_extent(ctx: &Ctx, leaf: u32) -> (usize, usize) {
	(ctx.first_stop(leaf), ctx.last_stop(leaf))
}

/// Whether the visible text between local stops `a` and `b` is exactly one
/// atom (→ onto an atom selects it): the atom's local source range.
pub fn atom_between(ctx: &Ctx, a: usize, b: usize) -> Option<std::ops::Range<usize>> {
	let (a, b) = (a.min(b), a.max(b));
	let map = ctx.map;
	let i = map.runs.partition_point(|r| ix(r.src.end) <= a);
	let run = map.runs.get(i)?;
	(matches!(run.kind, RunKind::Atom(_)) && ix(run.src.start) >= a && ix(run.src.end) <= b)
		.then(|| ix(run.src.start)..ix(run.src.end))
}
