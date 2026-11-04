//! Table layout: the automatic column algorithm over
//! `table > (thead|tbody)? > tr > (th|td)`, with `border-collapse` (no spacing
//! between cells) and the separated model (2px `border-spacing`, Chrome's
//! default).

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
	NodeId,
	css::{Keyword as K, Property as P},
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
fn cells(tree: &Tree<'_>, row: NodeId) -> Vec<NodeId> {
	tree.doc.nodes[row]
		.layout
		.data
		.children
		.iter()
		.filter_map(|&c| match decode(c) {
			Ref::Node(c) => Some(c),
			Ref::Anon(_) => None,
		})
		.collect()
}

/// Which columns give up width when the table is narrower than their
/// max-content widths (`-stencil-table-shrink`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shrink {
	/// Every column by the same fraction of its max-content minus
	/// min-content width, as Blink does: a short column with a break
	/// opportunity (`06-14`, `Last edit`) wraps once any column has to.
	Auto,
	/// The widest columns first, down to the next widest, as terminal table
	/// renderers (Rich) do: a column keeps its max-content width until every
	/// wider one is down to it.
	Widest,
}

/// Distributes `width` over columns with `min`/`max` content widths (CSS
/// 2.1 automatic table layout as implemented by Blink, without colspans),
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
			return cap_widest(min, max, width);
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

/// Widths summing to `width` that cap every column at one width, each kept
/// within its own `min`/`max`: the widest columns give way first and the
/// narrow ones keep their max-content width. Needs `sum(min) < width <=
/// sum(max)` and `min[i] <= max[i]`.
fn cap_widest(min: &[f32], max: &[f32], width: f32) -> Vec<f32> {
	let capped = |cap: f32| min.iter().zip(max).map(move |(&lo, &hi)| cap.clamp(lo, hi));
	let total = |cap: f32| capped(cap).sum::<f32>();
	// The total is linear in the cap between consecutive column bounds: find
	// the span reaching `width` and solve on it. The lowest bound totals the
	// min-content sum, below `width`; the highest the max-content sum.
	let mut bounds: Vec<f32> = min.iter().chain(max).copied().collect();
	bounds.sort_by(f32::total_cmp);
	let (mut lo, mut at_lo) = (bounds[0], total(bounds[0]));
	let mut cap = lo;
	for &hi in &bounds[1..] {
		let at_hi = total(hi);
		if at_hi >= width {
			cap = lo + (hi - lo) * (width - at_lo) / (at_hi - at_lo);
			break;
		}
		(lo, at_lo) = (hi, at_hi);
	}
	capped(cap).collect()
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
	let inset_w = b[1] + b[3] + p[1] + p[3];
	let inset_h = b[0] + b[2] + p[0] + p[2];
	let rows = rows(tree, table);
	let row_cells: Vec<Vec<NodeId>> = rows.iter().map(|&(_, r)| cells(tree, r)).collect();
	let columns = row_cells.iter().map(Vec::len).max().unwrap_or(0);

	let mut min = vec![0.0f32; columns];
	let mut max = vec![0.0f32; columns];
	let parent = Size { width: None, height: None };
	for cells in &row_cells {
		for (i, &cell) in cells.iter().enumerate() {
			let lo = tree
				.size_of(cell, None, AvailableSpace::MinContent, parent)
				.size
				.width;
			let hi = tree
				.size_of(cell, None, AvailableSpace::MaxContent, parent)
				.size
				.width;
			min[i] = min[i].max(lo);
			max[i] = max[i].max(hi.max(lo));
		}
	}
	let spacing_total = if columns > 0 {
		spacing * (columns + 1) as f32
	} else {
		0.0
	};
	let sum_min: f32 = min.iter().sum();
	let sum_max: f32 = max.iter().sum();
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
	let content_w = outer.map_or_else(
		|| {
			let available = match inputs.available_space.width {
				AvailableSpace::Definite(w) => w - inset_w - spacing_total,
				AvailableSpace::MinContent => sum_min,
				AvailableSpace::MaxContent => sum_max,
			};
			sum_max.min(available).max(sum_min)
		},
		|w| (w - inset_w - spacing_total).max(sum_min),
	);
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
	let x0 = b[3] + p[3] + spacing;
	let mut y = b[0] + p[0] + spacing;
	let mut group: Option<(NodeId, f32)> = None;
	let mut first_baseline = None;
	for (index, &(row_group, row)) in rows.iter().enumerate() {
		if group.map(|(g, _)| Some(g)) != Some(row_group) {
			if let Some((g, top)) = group.take() {
				set_box(tree, g, [x0, top], [row_w, y - spacing - top]);
			}
			group = row_group.map(|g| (g, y));
		}
		let row_cs = computed(tree.doc, row);
		let mut height = row_cs.px_opt(P::Height, 0.0).unwrap_or(0.0);
		let cells = &row_cells[index];
		for (i, &cell) in cells.iter().enumerate() {
			let w = widths[i];
			let h = tree.size_of(cell, Some(w), AvailableSpace::Definite(w), Size {
				width:  Some(row_w),
				height: None,
			});
			height = height.max(h.size.height);
		}
		let mut x = 0.0;
		for (i, &cell) in cells.iter().enumerate() {
			let w = widths[i];
			if perform {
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
					location:            Point { x, y: 0.0 },
					size:                Size { width: w, height },
					scrollable_overflow: out.scrollable_overflow,
					border:              Rect {
						top:    cb[0],
						right:  cb[1],
						bottom: cb[2],
						left:   cb[3],
					},
					padding:             Rect {
						top:    cp[0],
						right:  cp[1],
						bottom: cp[2],
						left:   cp[3],
					},
					margin:              Rect::ZERO,
				};
				tree.wrote(tid(cell));
			}
			x += w + spacing;
		}
		if perform {
			let top = group.map_or_default(|(_, t)| t);
			let origin = if row_group.is_some() {
				[0.0, y - top]
			} else {
				[x0, y]
			};
			set_box(tree, row, origin, [row_w, height]);
		}
		y += height + spacing;
	}
	if let Some((g, top)) = group {
		set_box(tree, g, [x0, top], [row_w, y - spacing - top]);
	}
	let mut height = y + b[2] + p[2];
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
			right:  table_w - b[1] - b[3],
			top:    0.0,
			bottom: height - b[0] - b[2],
		})
	}
}

/// Sets a row or row group's unrounded box (no borders or padding of its own).
fn set_box(tree: &mut Tree<'_>, node: NodeId, origin: [f32; 2], size: [f32; 2]) {
	tree.doc.nodes[node].layout.data.unrounded = Layout {
		location: Point { x: origin[0], y: origin[1] },
		size: Size { width: size[0], height: size[1] },
		..Layout::ZERO
	};
	tree.wrote(tid(node));
}
