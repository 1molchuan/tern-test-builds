//! The mochi stretch morph: the `stretch-end` body's rects paired with their
//! `stretch-start` counterparts, interpolated by `stretch_t` and offset per
//! stretch-chain segment.

use std::collections::HashMap;

use crate::{
	motion::StretchChain,
	render::scene::{PoseLibrary, RectGeometry, SceneNode},
	state::RenderState,
};

/// Segments of the stretch chain.
pub const SEGMENT_COUNT: usize = StretchChain::SEGMENT_COUNT;

/// A rect identity at 1/1000 pose-unit precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RectKey(i64, i64, i64, i64);

impl RectKey {
	pub fn new(rect: &RectGeometry) -> Self {
		let q = |v: f64| (v * 1000.0).round() as i64;
		Self(q(rect.x), q(rect.y), q(rect.width), q(rect.height))
	}
}

/// A body rect at both ends of the morph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StretchRect {
	key:     RectKey,
	start:   RectGeometry,
	end:     RectGeometry,
	segment: usize,
}

/// Morph geometry derived once from a library's stretch poses.
#[derive(Clone, Debug)]
pub struct StretchMorph {
	body_rects:       HashMap<RectKey, StretchRect>,
	/// `body_rects` in paint order (ascending end `y`).
	pub paint_order:  Vec<StretchRect>,
	/// Body rows (width ≥ 12, height ≥ 5) by end `y`: the pattern grid rows.
	rows:             Vec<StretchRect>,
	body_y_min:       f64,
	segment_height:   f64,
	pub tail_start_y: f64,
	pub tail_end_y:   f64,
}

struct IndexedRect {
	index: usize,
	rect:  RectGeometry,
}

fn base_rects(root: &SceneNode) -> Vec<IndexedRect> {
	fn walk(node: &SceneNode, excluded: bool, rects: &mut Vec<IndexedRect>) {
		let excluded = excluded
			|| node.tag == "defs"
			|| node.tag == "clipPath"
			|| node.has_class("patches")
			|| node.has_class("heat-overlay");
		if node.tag == "rect"
			&& !excluded
			&& let Some(rect) = node.rect(true)
		{
			rects.push(IndexedRect { index: rects.len(), rect });
		}
		node
			.children
			.iter()
			.for_each(|child| walk(child, excluded, rects));
	}
	let mut rects = Vec::new();
	walk(root, false, &mut rects);
	rects
}

/// The y of the first `M` in path data (its second number).
pub fn first_move_y(d: &str) -> Option<f64> {
	let mut values = Vec::with_capacity(2);
	let mut token = String::new();
	let flush = |token: &mut String, values: &mut Vec<f64>| {
		if !token.is_empty() {
			if let Ok(value) = token.parse::<f64>() {
				values.push(value);
			}
			token.clear();
		}
	};
	for ch in d.chars() {
		if ch == '-' || ch == '.' || ch.is_ascii_digit() {
			token.push(ch);
		} else {
			flush(&mut token, &mut values);
			if values.len() >= 2 {
				break;
			}
		}
	}
	flush(&mut token, &mut values);
	values.get(1).copied()
}

/// The chain segment a body point at `center_y` belongs to.
pub fn segment_index(center_y: f64, body_y_min: f64, segment_height: f64) -> usize {
	let raw = ((center_y - body_y_min) / segment_height.max(1.0)).floor();
	(raw.max(0.0) as usize).min(SEGMENT_COUNT - 1)
}

/// The horizontal offset of chain segment `index` (0 when absent).
pub fn segment_dx(index: usize, state: &RenderState) -> f64 {
	state.stretch_segment_dx.get(index).copied().unwrap_or(0.0)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
	a + (b - a) * t
}

impl StretchRect {
	/// The rect at the state's morph position: fully stretched unless the
	/// mochi stretch is live.
	pub fn morphed(&self, state: &RenderState) -> RectGeometry {
		let (t, dx) = if state.mochi_stretch_active {
			(state.stretch_t.clamp(0.0, 1.0), segment_dx(self.segment, state))
		} else {
			(1.0, 0.0)
		};
		RectGeometry {
			x:      lerp(self.start.x, self.end.x, t) + dx,
			y:      lerp(self.start.y, self.end.y, t),
			width:  lerp(self.start.width, self.end.width, t),
			height: lerp(self.start.height, self.end.height, t),
		}
	}
}

impl StretchMorph {
	/// Builds the morph from `stretch-start` / `stretch-end`; `None` when
	/// `stretch-end` has no body rects.
	pub fn build(library: &PoseLibrary) -> Option<Self> {
		let start = library.pose("stretch-start");
		let end = library.pose("stretch-end");
		let start_rects = base_rects(&start.root);
		let body: Vec<IndexedRect> = base_rects(&end.root)
			.into_iter()
			.filter(|r| r.rect.y + r.rect.height >= 25.0)
			.collect();
		if body.is_empty() {
			return None;
		}
		let body_y_min = body.iter().map(|r| r.rect.y).fold(f64::INFINITY, f64::min);
		let body_y_max = body
			.iter()
			.map(|r| r.rect.y + r.rect.height)
			.fold(body_y_min, f64::max);
		let segment_height = ((body_y_max - body_y_min) / SEGMENT_COUNT as f64).max(1.0);
		let mut body_rects = HashMap::new();
		let mut rows = Vec::new();
		for end_rect in &body {
			let start_rect = start_rects
				.get(end_rect.index)
				.map_or(end_rect.rect, |r| r.rect);
			let segment =
				segment_index(end_rect.rect.y + end_rect.rect.height / 2.0, body_y_min, segment_height);
			let key = RectKey::new(&end_rect.rect);
			let rect = StretchRect { key, start: start_rect, end: end_rect.rect, segment };
			body_rects.insert(key, rect);
			if end_rect.rect.width >= 12.0 && end_rect.rect.height >= 5.0 {
				rows.push(rect);
			}
		}
		rows.sort_by(|a, b| a.end.y.total_cmp(&b.end.y));
		let mut paint_order: Vec<StretchRect> = body_rects.values().copied().collect();
		paint_order.sort_by(|a, b| a.end.y.total_cmp(&b.end.y).then(a.key.cmp(&b.key)));
		let tail_start_y = start
			.root
			.find("tail-path")
			.and_then(|n| n.attr("d"))
			.and_then(first_move_y)
			.unwrap_or(51.0);
		let tail_end_y = end
			.root
			.find("tail")
			.and_then(SceneNode::patch_frame)
			.map_or(133.0, |frame| {
				frame.y + first_move_y(&library.components().tail_path_d).unwrap_or(0.0) * frame.height
			});
		Some(Self {
			body_rects,
			paint_order,
			rows,
			body_y_min,
			segment_height,
			tail_start_y,
			tail_end_y,
		})
	}

	/// Whether `rect` (by its rounded geometry) is one of the morphing body
	/// rects.
	pub fn is_body_rect(&self, rect: &RectGeometry) -> bool {
		self.body_rects.contains_key(&RectKey::new(rect))
	}

	/// The segment a body point at `center_y` belongs to.
	pub fn segment_for(&self, center_y: f64) -> usize {
		segment_index(center_y, self.body_y_min, self.segment_height)
	}

	/// The one-column patch of body row `block_y` for pattern column
	/// `block_x` (0…21), spread across the row's width at both ends.
	pub fn block(&self, block_x: i32, block_y: i32) -> Option<StretchRect> {
		if block_x < 0 || block_y < 0 || block_x >= 22 {
			return None;
		}
		let row = self.rows.get(block_y as usize)?;
		let cells_max_col = 21.0;
		let column =
			|width: f64| (f64::from(block_x) * (width - 1.0).max(0.0) / cells_max_col).round();
		Some(StretchRect {
			key:     row.key,
			start:   RectGeometry {
				x:      row.start.x + column(row.start.width),
				y:      row.start.y,
				width:  1.0,
				height: row.start.height,
			},
			end:     RectGeometry {
				x:      row.end.x + column(row.end.width),
				y:      row.end.y,
				width:  1.0,
				height: row.end.height,
			},
			segment: row.segment,
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn first_move_y_reads_second_number() {
		assert_eq!(first_move_y("M0 8V7H6"), Some(8.0));
		assert_eq!(first_move_y("M24 31H8"), Some(31.0));
		assert_eq!(first_move_y("M3"), None);
	}
}
