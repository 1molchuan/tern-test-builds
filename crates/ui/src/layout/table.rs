//! Table layout: the automatic column algorithm over
//! `table > (thead|tbody)? > tr > (th|td)`, cells spanning `colspan` columns
//! (`rowspan` is ignored: every cell takes one row), with `border-collapse`
//! (no spacing between cells) and the separated model (2px `border-spacing`,
//! Chrome's default).

use stencil_layout::{
	AvailableSpace, Baselines, Bfc, Layout, LayoutInput, LayoutOutput, LayoutTree, Point, Rect,
	RequestedAxis, RunMode, Size,
};

use super::{
	computed,
	convert::{BORDER, PADDING, edges},
	tree::{Kind, Ref, Tree, decode, request, tid},
};
use crate::{
	Atom, AttrValue, NodeId, Tag,
	css::{Keyword as K, Property as P},
	gfx, style, text,
};

/// Chrome's default `border-spacing` for separated borders.
const SEPARATED_SPACING: f32 = 2.0;

/// Rows of a table grouped by their row group (`None` = row directly in the
/// table).
fn rows(tree: &Tree<'_>, table: NodeId) -> Vec<(Option<NodeId>, NodeId)> {
	let mut out = Vec::new();
	for &c in &tree.doc.nodes[table].layout.data.children {
		let Ref::Node(c) = decode(c) else { continue };
		match tree.doc.nodes[c].layout.data.kind {
			Kind::Group => {
				for &r in &tree.doc.nodes[c].layout.data.children {
					if let Ref::Node(r) = decode(r)
						&& tree.doc.nodes[r].layout.data.kind == Kind::Row
					{
						out.push((Some(c), r));
					}
				}
			},
			Kind::Row => out.push((None, c)),
			_ => {},
		}
	}
	out
}

/// Cells of a row.
fn cells(tree: &Tree<'_>, row: NodeId) -> impl Iterator<Item = NodeId> {
	tree.doc.nodes[row]
		.layout
		.data
		.children
		.iter()
		.filter_map(|&c| match decode(c) {
			Ref::Node(c) => Some(c),
			Ref::Anon(_) => None,
		})
}

/// The most columns a cell spans (HTML's `colspan` limit).
const MAX_COLSPAN: u32 = 1000;

/// A cell placed on the table's grid of slots.
struct Slot {
	/// The cell.
	cell: NodeId,
	/// Index of its row in the table's rows.
	row:  usize,
	/// Index of its first column.
	col:  usize,
	/// Columns it spans (`colspan`), at least 1.
	cols: usize,
}

/// The table's cells on its grid, in row order, and the column count: each
/// cell takes the `colspan` columns after the previous cell of its row.
fn grid(tree: &Tree<'_>, rows: &[(Option<NodeId>, NodeId)]) -> (Vec<Slot>, usize) {
	// Unset on every cell when the document has never named it.
	let colspan = Atom::lookup("colspan");
	let mut slots = Vec::new();
	let mut columns = 0;
	for (index, &(_, row)) in rows.iter().enumerate() {
		let mut col = 0;
		for cell in cells(tree, row) {
			let cols = span(tree, cell, colspan)
				.filter(|&n| n > 0)
				.map_or(1, |n| n.min(MAX_COLSPAN)) as usize;
			slots.push(Slot { cell, row: index, col, cols });
			col += cols;
		}
		columns = columns.max(col);
	}
	(slots, columns)
}

/// Span attribute `name` of `cell` by HTML's rules for parsing non-negative
/// integers (leading whitespace, an optional `+` and digits, trailing text
/// ignored; a number counts its whole part); `None` when absent or not one,
/// or when `cell` is not a `td` or `th` (only they span).
fn span(tree: &Tree<'_>, cell: NodeId, name: Option<Atom>) -> Option<u32> {
	let node = &tree.doc.nodes[cell];
	if !matches!(node.tag(), Some(Tag::Td | Tag::Th)) {
		return None;
	}
	match node.attr(name?)? {
		// `as` saturates: a huge number reads as `u32::MAX`, clamped later.
		AttrValue::Num(n) if *n >= 0.0 => Some(*n as u32),
		AttrValue::Num(_) | AttrValue::Bool(_) => None,
		AttrValue::Str(s) => {
			let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
			let s = s.strip_prefix('+').unwrap_or(s);
			let digits = s.bytes().take_while(u8::is_ascii_digit).count();
			(digits > 0).then(|| {
				s.bytes()
					.take(digits)
					.fold(0u32, |n, d| n.saturating_mul(10).saturating_add(u32::from(d - b'0')))
			})
		},
	}
}

/// The part of a spanning cell's extra width that a spanned column with
/// max-content width `weight` takes: its share of the `n` spanned columns'
/// max-content widths summing to `total`, or an equal share when that is
/// zero.
const fn share(weight: f32, total: f32, n: usize) -> f32 {
	if total > 0.0 {
		weight / total
	} else {
		1.0 / n as f32
	}
}

/// Which columns give up width when the table is narrower than their
/// max-content widths (`-stencil-table-shrink`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shrink {
	/// Every column by the same fraction of its max-content minus
	/// min-content width, as Blink does: a short column with a break
	/// opportunity (`06-14`, `Last edit`) wraps once any column has to.
	Auto,
	/// The widest columns first: a column no wider than the wide ones'
	/// common cap ([`widest_cap`], as terminal table renderers like Rich
	/// share width) keeps its max-content width, and the wide ones share the
	/// rest as `Auto` does, each keeping [`WIDEST_KEEP`] of the cap.
	Widest,
}

/// Distributes `width` over columns with `min`/`max` content widths (CSS
/// 2.1 automatic table layout as implemented by Blink),
/// taking width from columns as `shrink` says when it falls short of their
/// max-content widths.
fn distribute(min: &[f32], max: &[f32], width: f32, shrink: Shrink) -> Vec<f32> {
	let sum_min: f32 = min.iter().sum();
	let sum_max: f32 = max.iter().sum();
	if width <= sum_min {
		return min.to_vec();
	}
	if width <= sum_max && sum_max > sum_min {
		if shrink == Shrink::Widest {
			return share_widest(min, max, width);
		}
		let t = (width - sum_min) / (sum_max - sum_min);
		return min.iter().zip(max).map(|(a, b)| a + (b - a) * t).collect();
	}
	if sum_max > 0.0 {
		let scale = width / sum_max;
		return max.iter().map(|m| m * scale).collect();
	}
	let each = width / max.len().max(1) as f32;
	vec![each; max.len()]
}

/// The share of the wide columns' common cap ([`widest_cap`]) each wide
/// column keeps under [`Shrink::Widest`], so a column wanting a little more
/// than the cap is not squeezed for one wanting much more.
const WIDEST_KEEP: f32 = 0.75;

/// The one width capping every column (each kept within its own
/// `min`/`max`) so the columns sum to `width`: narrower columns keep their
/// max-content width. Needs `sum(min) < width <= sum(max)` and
/// `min[i] <= max[i]`.
fn widest_cap(min: &[f32], max: &[f32], width: f32) -> f32 {
	let total = |cap: f32| {
		min.iter()
			.zip(max)
			.map(|(&lo, &hi)| cap.clamp(lo, hi))
			.sum()
	};
	solve(min.iter().chain(max).copied().collect(), total, width)
}

/// [`Shrink::Widest`]'s widths summing to `width`: a column no wider than
/// [`widest_cap`] keeps its max-content width; a wider one keeps
/// [`WIDEST_KEEP`] of the cap (or its min-content width) and above that takes
/// Blink's interpolation between its min- and max-content widths, so the wide
/// columns share the rest by the width they want. Needs `sum(min) < width <=
/// sum(max)` and `min[i] <= max[i]`.
fn share_widest(min: &[f32], max: &[f32], width: f32) -> Vec<f32> {
	let cap = widest_cap(min, max, width);
	let floor: Vec<f32> = min
		.iter()
		.zip(max)
		.map(|(&lo, &hi)| {
			if hi <= cap {
				hi
			} else {
				(cap * WIDEST_KEEP).max(lo)
			}
		})
		.collect();
	if floor.iter().sum::<f32>() >= width {
		return floor;
	}
	let at = |t: f32| {
		min.iter()
			.zip(max)
			.zip(&floor)
			.map(move |((&lo, &hi), &f)| (lo + (hi - lo) * t).max(f))
	};
	// A column leaves its floor where its interpolation passes it.
	let bounds = min
		.iter()
		.zip(max)
		.zip(&floor)
		.filter(|((lo, hi), _)| hi > lo);
	let bounds = bounds
		.map(|((&lo, &hi), &f)| (f - lo) / (hi - lo))
		.chain([0.0, 1.0]);
	let t = solve(bounds.collect(), |t| at(t).sum(), width);
	at(t).collect()
}

/// The `x` at which `total`, increasing and linear between consecutive
/// `bounds`, reaches `width`. Needs `total(min bound) < width <= total(max
/// bound)`.
fn solve(mut bounds: Vec<f32>, total: impl Fn(f32) -> f32, width: f32) -> f32 {
	bounds.sort_by(f32::total_cmp);
	let (mut lo, mut at_lo) = (bounds[0], total(bounds[0]));
	for &hi in &bounds[1..] {
		let at_hi = total(hi);
		if at_hi >= width {
			return lo + (hi - lo) * (width - at_lo) / (at_hi - at_lo);
		}
		(lo, at_lo) = (hi, at_hi);
	}
	lo
}

/// The share of what a column wants beyond its min-content width (Blink's
/// interpolation weight) that every column keeps before long words give way
/// under `-stencil-table-break`.
const WHOLE_WORD_ROOM: f32 = 0.25;

/// `-stencil-table-break: longest`: lowers the min-content width of every
/// column whose cells all break inside words toward `longest` (no lower than
/// that), as far as `room` needs to give each column [`WHOLE_WORD_ROOM`] of
/// what it wants beyond its minimum. With room to spare a long word (an
/// identifier, a path) stays whole; short of room it breaks rather than
/// widen its column while the prose beside it is squeezed to one word a
/// line, or the table overflows.
fn yield_long_words(
	tree: &Tree<'_>,
	slots: &[Slot],
	min: &mut [f32],
	max: &[f32],
	longest: f32,
	room: f32,
) {
	let mut floor: Vec<f32> = min.iter().map(|m| m.min(longest)).collect();
	for slot in slots.iter().filter(|slot| !breaks_words(tree, slot.cell)) {
		let cols = slot.col..slot.col + slot.cols;
		floor[cols.clone()].copy_from_slice(&min[cols]);
	}
	let give: f32 = min.iter().zip(&floor).map(|(m, f)| m - f).sum();
	if give <= 0.0 {
		return;
	}
	// Blink gives each column `t = (room - Σmin) / (Σmax - Σmin)` of its
	// max - min beyond its min: the min-content sum that makes `t` the
	// share kept, and how much of `give` reaches it.
	let sum_min: f32 = min.iter().sum();
	let sum_max: f32 = max.iter().sum();
	let wanted = (room - WHOLE_WORD_ROOM * sum_max) / (1.0 - WHOLE_WORD_ROOM);
	let part = ((sum_min - wanted) / give).clamp(0.0, 1.0);
	for (m, f) in min.iter_mut().zip(&floor) {
		*m -= (*m - f) * part;
	}
}

/// Whether cell `cell`'s lines break inside words (`overflow-wrap:
/// break-word | anywhere` on wrapping text).
fn breaks_words(tree: &Tree<'_>, cell: NodeId) -> bool {
	let cs = &tree.doc.nodes[cell].style.computed;
	style::overflow_wrap(cs).breaks_words()
		&& matches!(style::white_space(cs), text::WhiteSpace::Normal | text::WhiteSpace::PreWrap)
}

/// Lays out table `table` (out of line: see `Tree::leaf`).
#[inline(never)]
pub(super) fn compute(tree: &mut Tree<'_>, table: NodeId, inputs: LayoutInput) -> LayoutOutput {
	let cs = computed(tree.doc, table);
	let basis = inputs.parent_size.width.unwrap_or(0.0);
	let b = edges(&cs, BORDER, basis);
	let p = edges(&cs, PADDING, basis);
	let spacing = if cs.is(P::BorderCollapse, K::Collapse) {
		0.0
	} else {
		SEPARATED_SPACING
	};
	let inset_w = b.horizontal() + p.horizontal();
	let inset_h = b.vertical() + p.vertical();
	let rows = rows(tree, table);
	let (slots, columns) = grid(tree, &rows);

	// Column min/max-content widths: single-column cells first, then each
	// spanning cell (fewest columns first) widens the columns it spans by
	// what it needs beyond them and the spacing between them.
	let mut min = vec![0.0f32; columns];
	let mut max = vec![0.0f32; columns];
	let mut spanning = Vec::new();
	let parent = Size { width: None, height: None };
	for slot in &slots {
		let lo = tree.intrinsic_width(slot.cell, AvailableSpace::MinContent, parent);
		let hi = tree
			.intrinsic_width(slot.cell, AvailableSpace::MaxContent, parent)
			.max(lo);
		if slot.cols == 1 {
			min[slot.col] = min[slot.col].max(lo);
			max[slot.col] = max[slot.col].max(hi);
		} else {
			spanning.push((slot, lo, hi));
		}
	}
	spanning.sort_by_key(|(slot, ..)| slot.cols);
	for (slot, lo, hi) in spanning {
		let cols = slot.col..slot.col + slot.cols;
		let inner = spacing * (slot.cols - 1) as f32;
		let total: f32 = max[cols.clone()].iter().sum();
		let extra = lo - inner - min[cols.clone()].iter().sum::<f32>();
		if extra > 0.0 {
			for (lo, hi) in min[cols.clone()].iter_mut().zip(&mut max[cols.clone()]) {
				*lo += extra * share(*hi, total, slot.cols);
				*hi = hi.max(*lo);
			}
		}
		let total: f32 = max[cols.clone()].iter().sum();
		let extra = hi - inner - total;
		if extra > 0.0 {
			for hi in &mut max[cols] {
				*hi += extra * share(*hi, total, slot.cols);
			}
		}
	}
	let spacing_total = if columns > 0 {
		spacing * (columns + 1) as f32
	} else {
		0.0
	};
	let styled = cs.px_opt(P::Width, basis).filter(|_| {
		inputs.parent_size.width.is_some()
			|| !matches!(cs.get(P::Width), crate::css::Value::Length(crate::css::Length::Percent(_)))
	});
	let styled = styled.map(|w| {
		if cs.is(P::BoxSizing, K::BorderBox) {
			w
		} else {
			w + inset_w
		}
	});
	let outer = inputs.known_dimensions.width.or(styled);
	// The width the columns share before their min/max-content widths
	// clamp it.
	let room = outer.unwrap_or(match inputs.available_space.width {
		AvailableSpace::Definite(w) => w,
		AvailableSpace::MinContent => 0.0,
		AvailableSpace::MaxContent => f32::INFINITY,
	}) - inset_w
		- spacing_total;
	if let Some(longest) = cs.px_opt(P::StencilTableBreak, basis) {
		yield_long_words(tree, &slots, &mut min, &max, longest, room);
	}
	// `-stencil-table-floor`: a column wanting more than the floor keeps at
	// least that much, so short of room the table overflows (its scroller
	// scrolls) rather than squeezing prose to a few words a line.
	if let Some(floor) = cs.px_opt(P::StencilTableFloor, basis) {
		for (lo, &hi) in min.iter_mut().zip(&max) {
			*lo = lo.max(hi.min(floor));
		}
	}
	let sum_min: f32 = min.iter().sum();
	let sum_max: f32 = max.iter().sum();
	let content_w = if outer.is_some() {
		room.max(sum_min)
	} else {
		sum_max.min(room).max(sum_min)
	};
	let shrink = if cs.is(P::StencilTableShrink, K::Widest) {
		Shrink::Widest
	} else {
		Shrink::Auto
	};
	let widths = distribute(&min, &max, content_w, shrink);
	let table_w = outer
		.unwrap_or(0.0)
		.max(content_w + inset_w + spacing_total);
	if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
		return LayoutOutput::from_outer_size(Size { width: table_w, height: 0.0 });
	}

	let perform = inputs.run_mode == RunMode::PerformLayout;
	let row_w = content_w + spacing * columns.saturating_sub(1) as f32;
	// Column offsets within a row, and a cell's width: its columns and the
	// spacing between them.
	let mut col_x = Vec::with_capacity(columns);
	let mut at = 0.0;
	for w in &widths {
		col_x.push(at);
		at += w + spacing;
	}
	let span_w = |slot: &Slot| {
		widths[slot.col..slot.col + slot.cols].iter().sum::<f32>() + spacing * (slot.cols - 1) as f32
	};

	// Row heights: a row's own `height` and its cells'.
	let mut heights: Vec<f32> = rows
		.iter()
		.map(|&(_, row)| {
			computed(tree.doc, row)
				.px_opt(P::Height, 0.0)
				.unwrap_or(0.0)
		})
		.collect();
	for slot in &slots {
		let w = span_w(slot);
		let h = tree
			.size_of(slot.cell, Some(w), AvailableSpace::Definite(w), Size {
				width:  Some(row_w),
				height: None,
			})
			.size
			.height;
		heights[slot.row] = heights[slot.row].max(h);
	}

	let x0 = b.left + p.left + spacing;
	let mut y = b.top + p.top + spacing;
	let mut group: Option<(NodeId, f32)> = None;
	let mut first_baseline = None;
	let mut slots = slots.iter().peekable();
	for (index, &(row_group, row)) in rows.iter().enumerate() {
		if group.map(|(g, _)| Some(g)) != Some(row_group) {
			if let Some((g, top)) = group.take() {
				set_box(tree, g, gfx::Vec2::new(x0, top), gfx::Size::new(row_w, y - spacing - top));
			}
			group = row_group.map(|g| (g, y));
		}
		let height = heights[index];
		while perform && let Some(slot) = slots.next_if(|slot| slot.row == index) {
			let cell = slot.cell;
			let w = span_w(slot);
			let out = tree.layout_child(
				tid(cell),
				request(
					RunMode::PerformLayout,
					Size { width: Some(w), height: Some(height) },
					Size { width: Some(row_w), height: None },
					Size {
						width:  AvailableSpace::Definite(w),
						height: AvailableSpace::Definite(height),
					},
				),
				Bfc::Own,
			);
			if first_baseline.is_none() {
				first_baseline = out.baselines.first.map(|b| b + y);
			}
			let cell_cs = computed(tree.doc, cell);
			let cb = edges(&cell_cs, BORDER, row_w);
			let cp = edges(&cell_cs, PADDING, row_w);
			tree.doc.nodes[cell].layout.data.unrounded = Layout {
				location:            Point { x: col_x[slot.col], y: 0.0 },
				size:                Size { width: w, height },
				scrollable_overflow: out.scrollable_overflow,
				border:              Rect {
					top:    cb.top,
					right:  cb.right,
					bottom: cb.bottom,
					left:   cb.left,
				},
				padding:             Rect {
					top:    cp.top,
					right:  cp.right,
					bottom: cp.bottom,
					left:   cp.left,
				},
				margin:              Rect::ZERO,
			};
			tree.wrote(tid(cell));
		}
		if perform {
			let top = group.map_or_default(|(_, t)| t);
			let origin = if row_group.is_some() {
				gfx::Vec2::new(0.0, y - top)
			} else {
				gfx::Vec2::new(x0, y)
			};
			set_box(tree, row, origin, gfx::Size::new(row_w, height));
		}
		y += height + spacing;
	}
	if let Some((g, top)) = group {
		set_box(tree, g, gfx::Vec2::new(x0, top), gfx::Size::new(row_w, y - spacing - top));
	}
	let mut height = y + b.bottom + p.bottom;
	if let Some(h) = cs.px_opt(P::Height, inputs.parent_size.height.unwrap_or(0.0)) {
		height = height.max(if cs.is(P::BoxSizing, K::BorderBox) {
			h
		} else {
			h + inset_h
		});
	}
	let height = inputs.known_dimensions.height.unwrap_or(height);
	LayoutOutput {
		baselines: Baselines::from_first(first_baseline),
		..LayoutOutput::from_sizes(Size { width: table_w, height }, Rect {
			left:   0.0,
			right:  table_w - b.horizontal(),
			top:    0.0,
			bottom: height - b.vertical(),
		})
	}
}

/// Sets a row or row group's unrounded box (no borders or padding of its own).
fn set_box(tree: &mut Tree<'_>, node: NodeId, origin: gfx::Vec2, size: gfx::Size) {
	tree.doc.nodes[node].layout.data.unrounded = Layout {
		location: Point { x: origin.x, y: origin.y },
		size: Size { width: size.w, height: size.h },
		..Layout::ZERO
	};
	tree.wrote(tid(node));
}

#[cfg(test)]
mod tests {
	use super::{Shrink, distribute};

	#[test]
	fn widest_keeps_a_column_under_the_cap_whole_and_shares_the_rest_by_content() {
		// A head like "All 20" (min 20, max 110) beside two prose columns: the
		// cap is 125, so it keeps its line, and the prose wanting 600 gets more
		// than the one wanting 300.
		let widths = distribute(&[20.0, 40.0, 40.0], &[110.0, 600.0, 300.0], 360.0, Shrink::Widest);
		assert!((widths[0] - 110.0).abs() < 0.01, "{widths:?}");
		assert!(widths[1] > widths[2] && widths[2] >= 125.0 * 0.75 - 0.01, "{widths:?}");
		assert!((widths.iter().sum::<f32>() - 360.0).abs() < 0.01, "{widths:?}");
	}
}
