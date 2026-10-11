//! Quadtree bins over a paint's local plane, so a fragment of a mesh or color
//! field paint reads only the triangles or anchors that can reach it
//! (`bin_list` in `shaders/common.wgsl`).
//!
//! Layout at a bin row: `[origin.x, origin.y, cell size, columns]`,
//! `[rows, 0, 0, 0]`, then one node per square top cell in row-major order. A
//! node is a leaf `[list row, length, 0, 0]` or a split
//! `[first child row, -1, 0, 0]` whose four children (left-top, right-top,
//! left-bottom, right-bottom) are consecutive rows, at most
//! [`MAX_PAINT_BIN_DEPTH`] splits below a top cell. A list packs the data rows
//! of its items four per row, in draw order.

use glam::DVec2;

use crate::{
	limits::{MAX_FIELD_ANCHORS, MAX_MESH_TRIANGLES, MAX_PAINT_BIN_DEPTH},
	scene::{ColorField, Mesh, Tile},
};

/// Top cells per axis at most.
const MAX_GRID: usize = 64;

/// Items per top cell the grid is sized for before any split.
const TOP_FILL: usize = 16;

/// Relative margin on the planner's reach tests over the shader's f32
/// arithmetic.
const MARGIN: f64 = 1.05;

/// One binned item.
struct Item {
	/// Data row the shader reads the item from.
	row:    u32,
	/// Local `[x0, y0, x1, y1]` outside which the item affects no point.
	bounds: [f32; 4],
}

/// Signed distance to a line, positive on the inside: `g · p + c`.
#[derive(Copy, Clone)]
struct Line {
	g: DVec2,
	c: f64,
}

impl Line {
	/// The line through `q` along `e`, positive to its left times `sign`.
	fn new(q: DVec2, e: DVec2, sign: f64) -> Self {
		let k = sign / e.length();
		Self { g: DVec2::new(-e.y, e.x) * k, c: (e.y * q.x - e.x * q.y) * k }
	}

	/// Largest and smallest value over `rect` (`[x0, y0, x1, y1]`).
	fn range(&self, rect: [f64; 4]) -> (f64, f64) {
		let (x_hi, x_lo) = if self.g.x > 0.0 {
			(rect[2], rect[0])
		} else {
			(rect[0], rect[2])
		};
		let (y_hi, y_lo) = if self.g.y > 0.0 {
			(rect[3], rect[1])
		} else {
			(rect[1], rect[3])
		};
		(self.g.x * x_hi + self.g.y * y_hi + self.c, self.g.x * x_lo + self.g.y * y_lo + self.c)
	}
}

/// Builds the quadtree for one set of items.
struct Tree<'a, R, C> {
	data:     &'a mut Vec<[f32; 4]>,
	items:    &'a [Item],
	cap:      usize,
	min_size: f32,
	/// How near item `i` comes to a cell (larger is nearer), `None` when it
	/// affects none of its points.
	reach:    R,
	/// Whether item `i` alone decides every point of a cell, so later items
	/// in draw order are never read there.
	covers:   C,
}

impl<R, C> Tree<'_, R, C>
where
	R: Fn(usize, [f64; 4]) -> Option<f64>,
	C: Fn(usize, [f64; 4]) -> bool,
{
	/// The items of `candidates` affecting the cell at `lo` of side `size`,
	/// with their nearness. The cell is judged slightly outset: the shader's
	/// rounding may file a point just outside it here.
	fn filter(&self, lo: [f32; 2], size: f32, candidates: &[usize]) -> Vec<(usize, f64)> {
		let pad = (f64::from(size) + f64::from(lo[0].abs().max(lo[1].abs()))) * 1e-4;
		let rect = [
			f64::from(lo[0]) - pad,
			f64::from(lo[1]) - pad,
			f64::from(lo[0] + size) + pad,
			f64::from(lo[1] + size) + pad,
		];
		let mut list: Vec<(usize, f64)> = candidates
			.iter()
			.filter_map(|&i| (self.reach)(i, rect).map(|near| (i, near)))
			.collect();
		if let Some(k) = list.iter().position(|&(i, _)| (self.covers)(i, rect)) {
			list.truncate(k + 1);
		}
		list
	}

	/// Fills node row `at` for the cell at `lo` of side `size` and its
	/// items. A cell over the cap splits while a quadrant would list fewer
	/// items and neither the depth nor the minimum size stops it; otherwise
	/// it keeps the `cap` nearest items.
	fn node(&mut self, at: usize, lo: [f32; 2], size: f32, mut list: Vec<(usize, f64)>, depth: u32) {
		let half = size * 0.5;
		if list.len() > self.cap && depth < MAX_PAINT_BIN_DEPTH && half >= self.min_size {
			let ids: Vec<usize> = list.iter().map(|&(i, _)| i).collect();
			let quadrant = |q: usize| {
				[
					if q & 1 == 1 { lo[0] + half } else { lo[0] },
					if q & 2 == 2 { lo[1] + half } else { lo[1] },
				]
			};
			let children: [Vec<(usize, f64)>; 4] =
				std::array::from_fn(|q| self.filter(quadrant(q), half, &ids));
			if children.iter().any(|c| c.len() < list.len()) {
				let first = self.data.len();
				self.data.resize(first + 4, [0.0; 4]);
				self.data[at] = [first as f32, -1.0, 0.0, 0.0];
				for (q, child) in children.into_iter().enumerate() {
					self.node(first + q, quadrant(q), half, child, depth + 1);
				}
				return;
			}
		}
		if list.len() > self.cap {
			list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
			list.truncate(self.cap);
			list.sort_unstable_by_key(|&(i, _)| i);
		}
		let start = self.data.len();
		for chunk in list.chunks(4) {
			let mut row = [0.0; 4];
			for (slot, &(i, _)) in row.iter_mut().zip(chunk) {
				*slot = self.items[i].row as f32;
			}
			self.data.push(row);
		}
		self.data[at] = [start as f32, list.len() as f32, 0.0, 0.0];
	}
}

/// Appends bins of `items` over `domain` (`[x0, y0, x1, y1]`) and returns
/// their row; `None` (nothing appended) for an empty or nonfinite domain.
/// Leaves list at most `cap` items, halving cells down to `min_size`.
fn push<R, C>(
	data: &mut Vec<[f32; 4]>,
	domain: [f32; 4],
	items: &[Item],
	cap: u32,
	min_size: f32,
	reach: R,
	covers: C,
) -> Option<u32>
where
	R: Fn(usize, [f64; 4]) -> Option<f64>,
	C: Fn(usize, [f64; 4]) -> bool,
{
	let [x0, y0, x1, y1] = domain;
	let (w, h) = (x1 - x0, y1 - y0);
	if items.is_empty() || !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
		return None;
	}
	let target = (items.len() / TOP_FILL).clamp(1, MAX_GRID * MAX_GRID) as f32;
	let side = (w * h / target).sqrt();
	let size = (w / ((w / side).ceil().clamp(1.0, MAX_GRID as f32)))
		.max(h / (h / side).ceil().clamp(1.0, MAX_GRID as f32));
	let cols = ((w / size).ceil() as usize).clamp(1, MAX_GRID);
	let rows = ((h / size).ceil() as usize).clamp(1, MAX_GRID);
	let mut buckets = vec![Vec::new(); cols * rows];
	let cell = |v: f32, origin: f32, n: usize| {
		(((v - origin) / size).floor() as isize).clamp(0, n as isize - 1) as usize
	};
	for (i, item) in items.iter().enumerate() {
		let b = item.bounds;
		if b[2] < x0 || b[3] < y0 || b[0] > x1 || b[1] > y1 {
			continue;
		}
		// One more cell each way: the cells' reach tests are outset.
		let (cx0, cx1) = (cell(b[0], x0, cols).saturating_sub(1), cell(b[2], x0, cols) + 1);
		let (cy0, cy1) = (cell(b[1], y0, rows).saturating_sub(1), cell(b[3], y0, rows) + 1);
		for y in cy0..=cy1.min(rows - 1) {
			for x in cx0..=cx1.min(cols - 1) {
				buckets[y * cols + x].push(i);
			}
		}
	}
	let at = data.len();
	data.push([x0, y0, size, cols as f32]);
	data.push([rows as f32, 0.0, 0.0, 0.0]);
	data.resize(at + 2 + cols * rows, [0.0; 4]);
	let mut tree = Tree { data, items, cap: cap as usize, min_size, reach, covers };
	for (index, candidates) in buckets.iter().enumerate() {
		let lo = [x0 + (index % cols) as f32 * size, y0 + (index / cols) as f32 * size];
		let list = tree.filter(lo, size, candidates);
		tree.node(at + 2 + index, lo, size, list, 0);
	}
	Some(at as u32)
}

/// `domain` limited to one tile's local plane `[0, size)` when tiled.
fn tile_domain(domain: [f32; 4], tile: Option<Tile>) -> [f32; 4] {
	tile.map_or(domain, |t| {
		[domain[0].max(0.0), domain[1].max(0.0), domain[2].min(t.size[0]), domain[3].min(t.size[1])]
	})
}

/// Appends `mesh`'s triangles that can cover a pixel (rows: position a,
/// premultiplied color a, then b and c alike) and their bins for fragments
/// at `scale` device px per local px. Returns the triangle count and the
/// bins' row; `None`, with nothing appended, when no triangle can show.
///
/// A triangle reaches the points within half a device px of all three of
/// its edge lines, where `mesh_paint` gives it coverage, and covers a cell
/// whose points all lie half a device px inside it. Bins span the
/// triangles' vertices outset by half a device px, so the antialiased
/// fringe past a needle-sharp vertex beyond that is dropped.
pub fn push_mesh(data: &mut Vec<[f32; 4]>, mesh: &Mesh, scale: f32) -> Option<(u32, u32)> {
	let start = data.len();
	let reach = 0.5 / f64::from(scale) * MARGIN;
	let mut items = Vec::new();
	let mut lines: Vec<[Line; 3]> = Vec::new();
	let mut domain = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
	for triangle in mesh.triangles.iter() {
		let [Some(a), Some(b), Some(c)] = triangle.map(|i| mesh.vertices.get(i as usize)) else {
			continue;
		};
		let [pa, pb, pc] = [a, b, c].map(|v| glam::Vec2::from(v.position));
		// The shader skips the same triangles, from the same f32 values.
		let drawable = pa.is_finite()
			&& pb.is_finite()
			&& pc.is_finite()
			&& (pb - pa).perp_dot(pc - pa).abs() > 1e-8;
		if !drawable {
			continue;
		}
		let [da, db, dc] = [pa, pb, pc].map(|p| p.as_dvec2());
		let sign = (db - da).perp_dot(dc - da).signum();
		lines.push([
			Line::new(db, dc - db, sign),
			Line::new(da, dc - da, -sign),
			Line::new(da, db - da, sign),
		]);
		// The points within `reach` of all three edge lines form the
		// triangle scaled about its incenter.
		let sides = [(dc - db).length(), (da - dc).length(), (db - da).length()];
		let perimeter = sides[0] + sides[1] + sides[2];
		let incenter = (da * sides[0] + db * sides[1] + dc * sides[2]) / perimeter;
		let grow = 1.0 + reach * perimeter / (db - da).perp_dot(dc - da).abs();
		let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
		for p in [da, db, dc] {
			let q = incenter + (p - incenter) * grow;
			bounds = [
				bounds[0].min(q.x as f32),
				bounds[1].min(q.y as f32),
				bounds[2].max(q.x as f32),
				bounds[3].max(q.y as f32),
			];
		}
		if !bounds.iter().all(|v| v.is_finite()) {
			bounds = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
		}
		for p in [pa, pb, pc] {
			domain = [domain[0].min(p.x), domain[1].min(p.y), domain[2].max(p.x), domain[3].max(p.y)];
		}
		items.push(Item { row: data.len() as u32, bounds });
		for v in [a, b, c] {
			data.push([v.position[0], v.position[1], 0.0, 0.0]);
			data.push(v.color.clamp().premultiply().0);
		}
	}
	let pad = reach as f32;
	let domain =
		tile_domain([domain[0] - pad, domain[1] - pad, domain[2] + pad, domain[3] + pad], mesh.tile);
	let bins = push(
		data,
		domain,
		&items,
		MAX_MESH_TRIANGLES,
		0.5 / scale,
		|i, rect| {
			let near = lines[i]
				.iter()
				.map(|l| l.range(rect).0)
				.fold(f64::INFINITY, f64::min);
			(near > -reach).then_some(near)
		},
		|i, rect| lines[i].iter().all(|l| l.range(rect).1 >= reach),
	);
	let Some(bins) = bins else {
		data.truncate(start);
		return None;
	};
	Some((items.len() as u32, bins))
}

/// Appends `field`'s anchors at its time (rows: center and radius,
/// premultiplied color) and their bins for fragments at `scale` device px
/// per local px. Returns the anchor count and the bins' row; `None`, with
/// nothing appended, when no anchor has a finite center and positive finite
/// radius. An anchor reaches the points of its support disc; a bin cell
/// over the cap keeps the anchors nearest it relative to their radius.
pub fn push_field(data: &mut Vec<[f32; 4]>, field: &ColorField, scale: f32) -> Option<(u32, u32)> {
	let start = data.len();
	let mut items = Vec::new();
	let mut discs: Vec<(DVec2, f64)> = Vec::new();
	let mut domain = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
	for a in field.anchors.iter() {
		// Animation is constant for the draw; the encoder resolves it once.
		let x = a.position[0] + a.amplitude[0] * (field.time * a.frequency[0] + a.phase[0]).sin();
		let y = a.position[1] + a.amplitude[1] * (field.time * a.frequency[1] + a.phase[1]).cos();
		let r = a.radius;
		if !(x.is_finite() && y.is_finite() && r > 0.0 && r.is_finite()) {
			continue;
		}
		let bounds = [x - r, y - r, x + r, y + r];
		domain = [
			domain[0].min(bounds[0]),
			domain[1].min(bounds[1]),
			domain[2].max(bounds[2]),
			domain[3].max(bounds[3]),
		];
		discs.push((DVec2::new(f64::from(x), f64::from(y)), f64::from(r)));
		items.push(Item { row: data.len() as u32, bounds });
		data.push([x, y, r, 0.0]);
		data.push(a.color.clamp().premultiply().0);
	}
	let bins = push(
		data,
		tile_domain(domain, field.tile),
		&items,
		MAX_FIELD_ANCHORS,
		0.5 / scale,
		|i, rect| {
			let (center, radius) = discs[i];
			let nearest = center.clamp(DVec2::new(rect[0], rect[1]), DVec2::new(rect[2], rect[3]));
			let near = 1.0 - center.distance(nearest) / radius;
			(near > 1.0 - MARGIN).then_some(near)
		},
		|_, _| false,
	);
	let Some(bins) = bins else {
		data.truncate(start);
		return None;
	};
	Some((items.len() as u32, bins))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use stencil_color::Rgba;

	use super::*;
	use crate::scene::MeshVertex;

	/// Every leaf of the bins at `at`, as (list row, length).
	fn leaves(data: &[[f32; 4]], at: usize) -> Vec<(usize, usize)> {
		let cells = data[at][3] as usize * data[at + 1][0] as usize;
		let mut stack: Vec<usize> = (at + 2..at + 2 + cells).collect();
		let mut out = Vec::new();
		while let Some(node) = stack.pop() {
			let [x, y, ..] = data[node];
			if y < 0.0 {
				stack.extend(x as usize..x as usize + 4);
			} else {
				out.push((x as usize, y as usize));
			}
		}
		out
	}

	fn vertex(x: f32, y: f32) -> MeshVertex {
		MeshVertex { position: [x, y], color: Rgba::new(x / 64.0, y / 48.0, 0.5, 1.0) }
	}

	#[test]
	fn dense_mesh_cells_stay_within_the_triangle_cap() {
		let (cols, rows) = (64u32, 48u32);
		let vertices: Arc<[MeshVertex]> = (0..=rows)
			.flat_map(|y| (0..=cols).map(move |x| vertex(x as f32, y as f32)))
			.collect();
		let at = |x: u32, y: u32| y * (cols + 1) + x;
		let triangles: Arc<[[u32; 3]]> = (0..rows)
			.flat_map(|y| (0..cols).map(move |x| (x, y)))
			.flat_map(|(x, y)| {
				[[at(x, y), at(x + 1, y), at(x + 1, y + 1)], [at(x, y), at(x + 1, y + 1), at(x, y + 1)]]
			})
			.collect();
		let mut data = Vec::new();
		let mesh = Mesh { vertices, triangles, tile: None };
		let (count, bins) = push_mesh(&mut data, &mesh, 1.0).unwrap();
		assert_eq!(count, cols * rows * 2);
		let leaves = leaves(&data, bins as usize);
		let fullest = leaves.iter().map(|l| l.1).max().unwrap();
		assert!(fullest <= MAX_MESH_TRIANGLES as usize, "{fullest} triangles in one cell");
		assert!(fullest > 0);
	}

	#[test]
	fn fan_past_the_cap_keeps_the_nearest_triangles_at_its_hub() {
		let n = MAX_MESH_TRIANGLES * 3;
		let mut vertices = vec![vertex(32.0, 24.0)];
		vertices.extend((0..n).map(|i| {
			let angle = i as f32 / n as f32 * std::f32::consts::TAU;
			vertex(32.0 + 20.0 * angle.cos(), 24.0 + 20.0 * angle.sin())
		}));
		let triangles: Arc<[[u32; 3]]> = (0..n).map(|i| [0, 1 + i, 1 + (i + 1) % n]).collect();
		let mut data = Vec::new();
		let mesh = Mesh { vertices: vertices.into(), triangles, tile: None };
		let (_, bins) = push_mesh(&mut data, &mesh, 2.0).unwrap();
		let leaves = leaves(&data, bins as usize);
		assert!(leaves.iter().all(|l| l.1 <= MAX_MESH_TRIANGLES as usize));
		assert!(leaves.iter().any(|l| l.1 == MAX_MESH_TRIANGLES as usize), "the hub is capped");
	}
}
