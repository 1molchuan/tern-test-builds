//! CPU execution of resolved SVG filter primitives.

use std::{
	cell::OnceCell,
	collections::BTreeMap,
	simd::{
		Select, Simd, StdFloat,
		cmp::{SimdOrd, SimdPartialOrd},
		num::{SimdFloat, SimdUint},
	},
	sync::{Arc, LazyLock},
};

use stencil_color::Rgb8;
use stencil_math::{Rect, Vec2, Vec3};
use stencil_svg::{
	Align, ColorChannel,
	ColorInterpolation::{self, LinearRGB, SRGB},
	ColorMatrixKind, CompositeOperator, EdgeMode, Filter, FilterImageKind, FilterInput, FilterKind,
	FilterPrimitive, Group, ImageKind, ImageRendering, LightSource, MorphologyOperator,
	PreserveAspectRatio, TransferFunction, TurbulenceKind,
};
use tiny_skia::{
	BlendMode, Color as SkiaColor, Pixmap, PixmapMut, PixmapPaint, PixmapRef, Transform,
};

use super::draw::{sample_raster, to_skia_blend};

type Pixel = [u8; 4];
type PixelLanes = Simd<u8, 4>;
type GroupRenderer<'a> = dyn Fn(&Group, Transform, Rect, &mut PixmapMut<'_>) + 'a;

/// The demanded part of a filter chain in scaled group-local coordinates.
/// Regions retain the enclosing filter and primitive clips, even when only a
/// small part of a raster is materialized.
pub struct FilterPlan<'a> {
	stages:       Vec<Stage<'a>>,
	source:       Bounds,
	source_frame: Bounds,
	output:       Bounds,
	scale:        Vec2,
}

impl<'a> FilterPlan<'a> {
	pub(super) fn new(
		filters: &'a [Arc<Filter>],
		scale: Vec2,
		visible: Option<Rect>,
		source_frame: Bounds,
	) -> Option<Self> {
		let scale = scale.abs();
		let region = Bounds::scaled(filters.last()?.rect, scale);
		let output = visible.map_or(region, |rect| region.intersect(Bounds::scaled(rect, Vec2::ONE)));
		if output.is_empty() {
			return None;
		}
		let mut source = output;
		let mut stages = Vec::new();
		for filter in filters.iter().rev() {
			if source.is_empty() {
				break;
			}
			let stage = Stage::new(filter, source, scale, source_frame);
			source = stage.source;
			stages.push(stage);
		}
		Some(Self { stages, source, source_frame, output, scale })
	}

	pub(super) fn render(
		&self,
		source_extent: impl FnOnce() -> Option<Rect>,
		render_source: impl FnOnce([i32; 2], &mut PixmapMut<'_>),
		current_color: Rgb8,
		render_group: &GroupRenderer<'_>,
	) -> Option<(Pixmap, [i32; 2])> {
		let mut source = View::default();
		let pixels;
		if !self.source.is_empty() {
			// Geometry and shaders are rasterized in the original frame. Moving
			// the raster origin or clip changes f32 sampling and path coverage,
			// even though a filter only needs part of the resulting pixels.
			let bounds = if self.source.intersect(self.source_frame) == self.source {
				self.source_frame
			} else {
				let needed = source_extent().map_or_else(Bounds::default, |extent| {
					self.source.intersect(Bounds::scaled(extent, Vec2::ONE))
				});
				if needed.intersect(self.source_frame).is_empty() {
					needed
				} else {
					self.source_frame.union(needed)
				}
			};
			if !bounds.is_empty() {
				let mut image = bounds.pixmap()?;
				render_source(bounds.origin(), &mut image.as_mut());
				pixels = image;
				source = View::new(pixels.as_ref(), bounds, bounds).restrict(self.source);
			}
		}
		self.execute(source, current_color, render_group)
	}

	fn execute(
		&self,
		source: View<'_>,
		current_color: Rgb8,
		render_group: &GroupRenderer<'_>,
	) -> Option<(Pixmap, [i32; 2])> {
		let mut result: Option<Raster> = None;
		for (i, stage) in self.stages.iter().rev().enumerate() {
			let source = if i == 0 {
				source
			} else {
				result
					.as_ref()
					.map_or_else(View::default, |image| image.view(SRGB))
			};
			result = stage.execute(
				source.in_region(stage.region),
				self.scale,
				current_color,
				render_group,
			)?;
		}
		let pixels = match result {
			None => self.output.pixmap()?,
			Some(image) if image.bounds == self.output => image.pixmap,
			Some(image) => copy_view(self.output, image.view(SRGB), [0; 2])?,
		};
		Some((pixels, self.output.origin()))
	}
}

#[derive(Clone, Copy)]
enum Producer {
	SourceGraphic,
	SourceAlpha,
	Node(usize),
}

#[derive(Clone, Copy)]
struct Edge {
	producer: Producer,
	demand:   Bounds,
}

struct NodePlan {
	region:   Bounds,
	demand:   Bounds,
	inputs:   std::ops::Range<usize>,
	last_use: Option<usize>,
}

struct Stage<'a> {
	filter:    &'a Filter,
	region:    Bounds,
	recursive: Bounds,
	source:    Bounds,
	nodes:     Vec<NodePlan>,
	edges:     Vec<Edge>,
}

impl<'a> Stage<'a> {
	fn new(filter: &'a Filter, output: Bounds, scale: Vec2, recursive_frame: Bounds) -> Self {
		let region = Bounds::scaled(filter.rect, scale);
		let recursive = region.intersect(recursive_frame);
		let mut source = Bounds::default();
		let mut nodes = Vec::with_capacity(filter.primitives.len());
		let mut edges = Vec::new();
		let mut named = BTreeMap::new();
		// Bind each edge to the result in scope at that point. A missing or
		// empty name takes the implicit previous result, or SourceGraphic first.
		for (i, primitive) in filter.primitives.iter().enumerate() {
			let start = edges.len();
			for_each_input(&primitive.kind, |input| {
				let producer = match input {
					FilterInput::SourceGraphic => Producer::SourceGraphic,
					FilterInput::SourceAlpha => Producer::SourceAlpha,
					FilterInput::Reference(name) => named
						.get(name.as_str())
						.copied()
						.or_else(|| i.checked_sub(1))
						.map_or(Producer::SourceGraphic, Producer::Node),
				};
				edges.push(Edge { producer, demand: Bounds::default() });
			});
			if !primitive.result.is_empty() {
				named.insert(primitive.result.as_str(), i);
			}
			nodes.push(NodePlan {
				region:   Bounds::scaled(primitive.rect, scale).intersect(region),
				demand:   Bounds::default(),
				inputs:   start..edges.len(),
				last_use: None,
			});
		}
		if let Some(last) = nodes.last_mut() {
			last.demand = output.intersect(last.region);
		}
		for i in (0..nodes.len()).rev() {
			let output = nodes[i].demand;
			if output.is_empty() {
				continue;
			}
			let kind = &filter.primitives[i].kind;
			let footprint = InputFootprint::new(kind, output, scale, region, recursive);
			for (index, edge) in edges[nodes[i].inputs.clone()].iter_mut().enumerate() {
				match edge.producer {
					Producer::SourceGraphic | Producer::SourceAlpha => {
						edge.demand = footprint.demand(index, region);
						source = source.union(edge.demand);
					},
					Producer::Node(producer) => {
						let node = &mut nodes[producer];
						edge.demand = footprint.demand(index, node.region);
						if !edge.demand.is_empty() {
							node.demand = node.demand.union(edge.demand);
							node.last_use.get_or_insert(i);
						}
					},
				}
			}
		}
		Self { filter, region, recursive, source, nodes, edges }
	}

	fn execute(
		&self,
		source: View<'_>,
		scale: Vec2,
		current_color: Rgb8,
		render_group: &GroupRenderer<'_>,
	) -> Option<Option<Raster>> {
		if self.nodes.last().is_none_or(|node| node.demand.is_empty()) {
			return Some(None);
		}
		let linear_source = OnceCell::new();
		let mut rasters = Vec::with_capacity(self.nodes.len());
		for (i, (primitive, node)) in self.filter.primitives.iter().zip(&self.nodes).enumerate() {
			if node.demand.is_empty() {
				rasters.push(None);
				continue;
			}
			let edges = &self.edges[node.inputs.clone()];
			let engine = Engine {
				scale,
				source,
				recursive: self.recursive,
				linear_source: &linear_source,
				nodes: &self.nodes,
				edges,
				rasters: &rasters,
				current_color,
				render_group,
			};
			let (pixmap, space) = engine.execute(primitive, node.demand, node.region)?;
			for edge in edges {
				if let Producer::Node(producer) = edge.producer
					&& self.nodes[producer].last_use == Some(i)
				{
					rasters[producer] = None;
				}
			}
			rasters.push(Some(Raster {
				pixmap,
				bounds: node.demand,
				region: node.region,
				space,
				converted: OnceCell::new(),
			}));
		}
		Some(rasters.pop().flatten().map(Raster::into_srgb))
	}
}

fn for_each_input(kind: &FilterKind, mut visit: impl FnMut(&FilterInput)) {
	use FilterKind::*;
	match kind {
		Blend { input1, input2, .. }
		| Composite { input1, input2, .. }
		| DisplacementMap { input1, input2, .. } => {
			visit(input1);
			visit(input2);
		},
		ColorMatrix { input, .. }
		| ComponentTransfer { input, .. }
		| ConvolveMatrix { input, .. }
		| DiffuseLighting { input, .. }
		| SpecularLighting { input, .. }
		| DropShadow { input, .. }
		| GaussianBlur { input, .. }
		| Morphology { input, .. }
		| Offset { input, .. }
		| Tile { input } => visit(input),
		Merge { inputs } => inputs.iter().for_each(visit),
		Flood { .. } | Image { .. } | Turbulence { .. } => {},
	}
}

enum InputFootprint {
	Local(Bounds),
	Displacement { source: Bounds, map: Bounds },
	Convolution { taps: Option<[[i64; 2]; 2]>, alpha: Bounds, edge: EdgeMode },
	Whole,
}

impl InputFootprint {
	fn new(
		kind: &FilterKind,
		output: Bounds,
		scale: Vec2,
		region: Bounds,
		recursive: Bounds,
	) -> Self {
		use FilterKind::*;
		let mut demand = output;
		match kind {
			GaussianBlur { std_dev_x, std_dev_y, .. } => {
				let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
				let domain = if uses_box_blur(sigma) {
					region
				} else {
					recursive
				};
				demand = blur_input_bounds(output, domain, sigma);
			},
			DropShadow { dx, dy, std_dev_x, std_dev_y, opacity, .. } => {
				let [dx, dy] = scaled_pair(*dx, *dy, scale);
				if byte(*opacity) != 0 && dx.is_finite() && dy.is_finite() {
					let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
					let domain = if uses_box_blur(sigma) {
						region
					} else {
						recursive
					};
					let shadow = shifted_samples(output, [-dx, -dy], [-dx, -dy]);
					demand = output.union(blur_input_bounds(shadow, domain, sigma));
				}
			},
			Offset { dx, dy, .. } => {
				let shift = scaled_pair(-*dx, -*dy, scale);
				demand = shifted_samples(output, shift, shift);
			},
			Morphology { radius_x, radius_y, .. } => {
				if *radius_x >= 0.0 && *radius_y >= 0.0 {
					demand = output.outset(morphology_radii(scaled_pair(*radius_x, *radius_y, scale)));
				}
			},
			ConvolveMatrix {
				order_x,
				order_y,
				kernel,
				kernel_unit_length,
				target_x,
				target_y,
				edge_mode,
				preserve_alpha,
				..
			} => {
				let (cols, rows) = (*order_x as usize, *order_y as usize);
				if cols == 0
					|| rows == 0
					|| cols.checked_mul(rows) != Some(kernel.len())
					|| *target_x >= *order_x
					|| *target_y >= *order_y
				{
					return Self::Local(Bounds::default());
				}
				let steps = kernel_unit_length.map_or([1.0; 2], |[x, y]| scaled_pair(x, y, scale));
				let target = [f64::from(*target_x), f64::from(*target_y)];
				let mut min = [usize::MAX; 2];
				let mut max = [0; 2];
				for (i, &weight) in kernel.iter().rev().enumerate() {
					if weight != 0.0 {
						for (axis, pos) in [i % cols, i / cols].into_iter().enumerate() {
							min[axis] = min[axis].min(pos);
							max[axis] = max[axis].max(pos);
						}
					}
				}
				let taps = (min[0] != usize::MAX).then(|| {
					let ranges = [[output.x0, output.x1], [output.y0, output.y1]];
					std::array::from_fn(|i| {
						let a = (min[i] as f64 - target[i]) * steps[i];
						let b = (max[i] as f64 - target[i]) * steps[i];
						sample_span(ranges[i], a.min(b), a.max(b))
					})
				});
				return Self::Convolution {
					taps,
					alpha: if *preserve_alpha {
						output
					} else {
						Bounds::default()
					},
					edge: *edge_mode,
				};
			},
			DisplacementMap { scale: amount, .. } => {
				let radius = scaled_pair(*amount, *amount, scale).map(|amount| amount.abs() * 0.5);
				let source = shifted_samples(output, radius.map(|r| -r), radius);
				return Self::Displacement { source, map: output };
			},
			DiffuseLighting { .. } | SpecularLighting { .. } => demand = output.outset([1; 2]),
			Tile { .. } => return Self::Whole,
			_ => {},
		}
		Self::Local(demand)
	}

	fn demand(&self, index: usize, region: Bounds) -> Bounds {
		if region.is_empty() {
			return Bounds::default();
		}
		let demand = match *self {
			Self::Local(bounds) => bounds,
			Self::Displacement { source, map } => {
				if index == 0 {
					source
				} else {
					map
				}
			},
			Self::Convolution { taps, alpha, edge } => {
				let taps = taps.map_or_else(Bounds::default, |[x, y]| {
					let [x0, x1] = map_edge_span(x, region.x0, region.x1, edge);
					let [y0, y1] = map_edge_span(y, region.y0, region.y1, edge);
					Bounds { x0, y0, x1, y1 }
				});
				taps.union(alpha.intersect(region))
			},
			Self::Whole => return region,
		};
		demand.intersect(region)
	}
}

fn sample_span([start, end]: [i32; 2], min: f64, max: f64) -> [i64; 2] {
	// Inclusive: a fractional tap reaches the two neighboring pixels, while
	// an integer tap does not need its unused bilinear neighbor.
	[(f64::from(start) + min).floor() as i64, (f64::from(end - 1) + max).ceil() as i64]
}

fn shifted_samples(output: Bounds, min: [f64; 2], max: [f64; 2]) -> Bounds {
	if !min.into_iter().chain(max).all(f64::is_finite) {
		return Bounds::default();
	}
	let [x0, x1] = sample_span([output.x0, output.x1], min[0], max[0]);
	let [y0, y1] = sample_span([output.y0, output.y1], min[1], max[1]);
	Bounds::from_inclusive([x0, x1], [y0, y1])
}

// Map the footprint into the semantic input region, not into the part of it
// that happens to be cached. One raster stores the rectangular hull when the
// wrapped footprint straddles both edges.
fn map_edge_span([first, last]: [i64; 2], start: i32, end: i32, edge: EdgeMode) -> [i32; 2] {
	let (lo, hi) = (i64::from(start), i64::from(end));
	if lo <= first && last < hi {
		return [first as i32, (last + 1) as i32];
	}
	let (first, last) = match edge {
		EdgeMode::None => (first.max(lo), last.min(hi - 1)),
		EdgeMode::Duplicate => (first.clamp(lo, hi - 1), last.clamp(lo, hi - 1)),
		EdgeMode::Wrap => {
			let width = hi - lo;
			let phase = (first.rem_euclid(width) - lo).rem_euclid(width);
			let reach = last.saturating_sub(first);
			if reach >= width - phase {
				return [start, end];
			}
			(lo + phase, lo + phase + reach)
		},
		EdgeMode::Mirror => {
			let width = hi - lo;
			let period = 2 * width;
			let reach = last.saturating_sub(first);
			if reach >= period {
				return [start, end];
			}
			let phase = (first.rem_euclid(period) - lo).rem_euclid(period);
			let tail = phase + reach;
			let fold = |p: i64| {
				let p = p % period;
				p.min(period - 1 - p)
			};
			let (a, b) = (fold(phase), fold(tail));
			let min = if tail >= period { 0 } else { a.min(b) };
			let max = if phase <= width && tail >= width || tail >= period + width {
				width - 1
			} else {
				a.max(b)
			};
			(lo + min, lo + max)
		},
	};
	if first > last {
		[start; 2]
	} else {
		[first as i32, (last + 1) as i32]
	}
}

fn blur_input_bounds(output: Bounds, domain: Bounds, sigma: [f32; 2]) -> Bounds {
	let sigma = blur_sigma(sigma);
	if sigma == [0.0; 2] {
		return output;
	}
	let mut output = output.intersect(domain);
	if output.is_empty() {
		return output;
	}
	if uses_box_blur(sigma) {
		return output
			.outset(blur_reach(sigma.map(box_radii)))
			.intersect(domain);
	}
	// Recursive passes have unbounded support on active axes. The physical
	// crop must not introduce a new edge for either pass.
	if sigma[0] > 0.0 {
		(output.x0, output.x1) = (domain.x0, domain.x1);
	}
	if sigma[1] > 0.0 {
		(output.y0, output.y1) = (domain.y0, domain.y1);
	}
	output
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Bounds {
	x0: i32,
	y0: i32,
	x1: i32,
	y1: i32,
}

impl Bounds {
	pub(super) fn scaled(rect: Rect, scale: Vec2) -> Self {
		if !(rect.w > 0.0
			&& rect.h > 0.0
			&& scale.x > 0.0
			&& scale.y > 0.0
			&& [rect.x, rect.y, rect.w, rect.h, scale.x, scale.y]
				.into_iter()
				.all(f32::is_finite))
		{
			return Self::default();
		}
		let (x, y, w, h) =
			(f64::from(rect.x), f64::from(rect.y), f64::from(rect.w), f64::from(rect.h));
		let (sx, sy) = (f64::from(scale.x), f64::from(scale.y));
		Self {
			x0: (x * sx).floor() as i32,
			y0: (y * sy).floor() as i32,
			x1: ((x + w) * sx).ceil() as i32,
			y1: ((y + h) * sy).ceil() as i32,
		}
	}

	#[cfg(test)]
	fn with_size([x0, y0]: [i32; 2], width: u32, height: u32) -> Self {
		Self {
			x0,
			y0,
			x1: (i64::from(x0) + i64::from(width)).min(i64::from(i32::MAX)) as i32,
			y1: (i64::from(y0) + i64::from(height)).min(i64::from(i32::MAX)) as i32,
		}
	}

	const fn origin(self) -> [i32; 2] {
		[self.x0, self.y0]
	}

	fn local_rect(self, [x, y]: [i32; 2]) -> Rect {
		Rect::new(
			(i64::from(self.x0) - i64::from(x)) as f32,
			(i64::from(self.y0) - i64::from(y)) as f32,
			(i64::from(self.x1) - i64::from(self.x0)) as f32,
			(i64::from(self.y1) - i64::from(self.y0)) as f32,
		)
	}

	fn union(self, rhs: Self) -> Self {
		if self.is_empty() {
			return rhs;
		}
		if rhs.is_empty() {
			return self;
		}
		Self {
			x0: self.x0.min(rhs.x0),
			y0: self.y0.min(rhs.y0),
			x1: self.x1.max(rhs.x1),
			y1: self.y1.max(rhs.y1),
		}
	}

	fn outset(self, [x, y]: [i64; 2]) -> Self {
		Self {
			x0: narrow(i64::from(self.x0) - x),
			y0: narrow(i64::from(self.y0) - y),
			x1: narrow(i64::from(self.x1) + x),
			y1: narrow(i64::from(self.y1) + y),
		}
	}

	fn from_inclusive([x0, x1]: [i64; 2], [y0, y1]: [i64; 2]) -> Self {
		Self {
			x0: narrow(x0),
			y0: narrow(y0),
			x1: narrow(x1.saturating_add(1)),
			y1: narrow(y1.saturating_add(1)),
		}
	}

	fn intersect(self, rhs: Self) -> Self {
		Self {
			x0: self.x0.max(rhs.x0),
			y0: self.y0.max(rhs.y0),
			x1: self.x1.min(rhs.x1),
			y1: self.y1.min(rhs.y1),
		}
	}

	fn translated(self, [dx, dy]: [i64; 2]) -> Self {
		let shift = |v, d| narrow(i64::from(v).saturating_add(d));
		Self {
			x0: shift(self.x0, dx),
			y0: shift(self.y0, dy),
			x1: shift(self.x1, dx),
			y1: shift(self.y1, dy),
		}
	}

	const fn contains(self, x: i32, y: i32) -> bool {
		x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
	}

	const fn is_empty(self) -> bool {
		self.x1 <= self.x0 || self.y1 <= self.y0
	}

	fn pixmap(self) -> Option<Pixmap> {
		Pixmap::new(
			u32::try_from(i64::from(self.x1) - i64::from(self.x0)).ok()?,
			u32::try_from(i64::from(self.y1) - i64::from(self.y0)).ok()?,
		)
	}
}

fn narrow(value: i64) -> i32 {
	value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[derive(Clone, Copy, Default)]
struct View<'a> {
	pixels:     Option<PixmapRef<'a>>,
	bitmap:     Bounds,
	region:     Bounds,
	available:  Bounds,
	alpha_only: bool,
}

impl<'a> View<'a> {
	fn new(pixels: PixmapRef<'a>, bitmap: Bounds, region: Bounds) -> Self {
		Self {
			pixels: Some(pixels),
			bitmap,
			region,
			available: bitmap.intersect(region),
			alpha_only: false,
		}
	}

	fn in_region(mut self, region: Bounds) -> Self {
		self.region = region;
		self.restrict(region)
	}

	fn restrict(mut self, bounds: Bounds) -> Self {
		self.available = self.available.intersect(bounds);
		self
	}

	fn get(self, x: i32, y: i32) -> Pixel {
		if !self.available.contains(x, y) {
			return [0; 4];
		}
		let Some(pixels) = self.pixels else {
			return [0; 4];
		};
		let index = pixel_index(self.bitmap, pixels.width(), x, y);
		let p = &pixels.data()[index..index + 4];
		if self.alpha_only {
			[0, 0, 0, p[3]]
		} else {
			[p[0], p[1], p[2], p[3]]
		}
	}

	fn sample(self, x: f64, y: f64) -> Pixel {
		if !(x > f64::from(self.available.x0) - 1.0
			&& y > f64::from(self.available.y0) - 1.0
			&& x < f64::from(self.available.x1)
			&& y < f64::from(self.available.y1))
		{
			return [0; 4];
		}
		let (ix, iy) = (x.floor() as i64, y.floor() as i64);
		let (tx, ty) = ((x - ix as f64) as f32, (y - iy as f64) as f32);
		let a = self.get_wide(ix, iy);
		if tx == 0.0 && ty == 0.0 {
			return a;
		}
		let b = self.get_wide(ix + 1, iy);
		let c = self.get_wide(ix, iy + 1);
		let d = self.get_wide(ix + 1, iy + 1);
		std::array::from_fn(|i| {
			let top = lerp(f32::from(a[i]), f32::from(b[i]), tx);
			let bottom = lerp(f32::from(c[i]), f32::from(d[i]), tx);
			lerp(top, bottom, ty).round() as u8
		})
	}

	fn get_wide(self, x: i64, y: i64) -> Pixel {
		match (i32::try_from(x), i32::try_from(y)) {
			(Ok(x), Ok(y)) => self.get(x, y),
			_ => [0; 4],
		}
	}

	const fn alpha_only(self) -> Self {
		Self { alpha_only: true, ..self }
	}
}

struct Raster {
	pixmap:    Pixmap,
	bounds:    Bounds,
	region:    Bounds,
	space:     ColorInterpolation,
	converted: OnceCell<Pixmap>,
}

impl Raster {
	fn view(&self, space: ColorInterpolation) -> View<'_> {
		let pixels = if space == self.space {
			&self.pixmap
		} else {
			self.converted.get_or_init(|| {
				let mut pixels = self.pixmap.clone();
				convert(&mut pixels, space);
				pixels
			})
		};
		View::new(pixels.as_ref(), self.bounds, self.region)
	}

	fn into_srgb(mut self) -> Self {
		if self.space != SRGB {
			if let Some(converted) = self.converted.take() {
				self.pixmap = converted;
			} else {
				convert(&mut self.pixmap, SRGB);
			}
			self.space = SRGB;
		}
		self
	}
}

struct Engine<'a> {
	scale:         Vec2,
	source:        View<'a>,
	recursive:     Bounds,
	linear_source: &'a OnceCell<Option<Pixmap>>,
	nodes:         &'a [NodePlan],
	edges:         &'a [Edge],
	rasters:       &'a [Option<Raster>],
	current_color: Rgb8,
	render_group:  &'a GroupRenderer<'a>,
}

impl Engine<'_> {
	fn input(
		&self,
		index: usize,
		space: Option<ColorInterpolation>,
	) -> (View<'_>, ColorInterpolation) {
		let Edge { producer, demand } = self.edges[index];
		let empty = |region| View { region, ..View::default() };
		if let Producer::Node(i) = producer {
			let image = self.rasters[i].as_ref();
			let space = space
				.or_else(|| image.map(|raster| raster.space))
				.unwrap_or(SRGB);
			let view = if let Some(image) = image.filter(|_| !demand.is_empty()) {
				image.view(space).restrict(demand)
			} else {
				empty(self.nodes[i].region)
			};
			return (view, space);
		}
		let space = space.unwrap_or(SRGB);
		let source = self.source.restrict(demand);
		if matches!(producer, Producer::SourceAlpha) {
			return (source.alpha_only(), space);
		}
		if space == SRGB || source.available.is_empty() {
			return (source, space);
		}
		let linear = self.linear_source.get_or_init(|| {
			let mut pixels = copy_view(self.source.available, self.source, [0; 2])?;
			convert(&mut pixels, LinearRGB);
			Some(pixels)
		});
		let view = linear.as_ref().map_or_else(
			|| empty(self.source.region),
			|pixels| {
				View::new(pixels.as_ref(), self.source.available, self.source.region).restrict(demand)
			},
		);
		(view, space)
	}

	fn blur_region(&self, sigma: [f32; 2]) -> Bounds {
		let region = self.source.region;
		if uses_box_blur(sigma) {
			region
		} else {
			// The recursive passes have infinite support. Keep the actual
			// filter/canvas boundary rather than approximating their tails.
			self.recursive
		}
	}

	fn execute(
		&self,
		primitive: &FilterPrimitive,
		bounds: Bounds,
		region: Bounds,
	) -> Option<(Pixmap, ColorInterpolation)> {
		let space = primitive.color_interpolation;
		let input = |index| self.input(index, Some(space)).0;
		let scale = self.scale;
		let pixels = match &primitive.kind {
			FilterKind::GaussianBlur { std_dev_x, std_dev_y, .. } => {
				if *std_dev_x == 0.0 && *std_dev_y == 0.0 {
					let (source, space) = self.input(0, None);
					return Some((copy_view(bounds, source, [0; 2])?, space));
				}
				let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
				gaussian(bounds, self.blur_region(sigma), input(0), sigma)
			},
			FilterKind::DropShadow { dx, dy, std_dev_x, std_dev_y, color, opacity, .. } => {
				let sigma = [std_dev_x * scale.x, std_dev_y * scale.y];
				drop_shadow(
					bounds,
					self.blur_region(sigma),
					input(0),
					scaled_pair(*dx, *dy, scale),
					sigma,
					in_space(color.resolve(self.current_color), space),
					*opacity,
				)
			},
			FilterKind::Offset { dx, dy, .. } => {
				let (source, space) = self.input(0, None);
				return Some((offset(bounds, source, scaled_pair(*dx, *dy, scale))?, space));
			},
			FilterKind::Flood { color, opacity } => {
				let mut pixels = bounds.pixmap()?;
				let alpha = byte(*opacity);
				if alpha != 0 {
					let [r, g, b] = color.resolve(self.current_color).0;
					pixels.fill(SkiaColor::from_rgba8(r, g, b, alpha));
				}
				return Some((pixels, SRGB));
			},
			FilterKind::ColorMatrix { kind, .. } => color_matrix(bounds, input(0), kind),
			FilterKind::ComponentTransfer { func_r, func_g, func_b, func_a, .. } => {
				transfer(bounds, input(0), [func_r, func_g, func_b, func_a])
			},
			FilterKind::Composite { operator, .. } => composite(bounds, input(0), input(1), *operator),
			FilterKind::Blend { mode, .. } => {
				let mut pixels = copy_view(bounds, input(1), [0; 2])?;
				paint(&mut pixels, bounds, input(0), to_skia_blend(*mode))?;
				Some(pixels)
			},
			FilterKind::Merge { inputs } => {
				let mut pixels = bounds.pixmap()?;
				for index in 0..inputs.len() {
					paint(&mut pixels, bounds, input(index), BlendMode::SourceOver)?;
				}
				Some(pixels)
			},
			FilterKind::Morphology { operator, radius_x, radius_y, .. } => {
				if (*radius_x == 0.0 && *radius_y == 0.0) || *radius_x < 0.0 || *radius_y < 0.0 {
					let (source, space) = self.input(0, None);
					return Some((copy_view(bounds, source, [0; 2])?, space));
				}
				morphology(bounds, input(0), *operator, scaled_pair(*radius_x, *radius_y, scale))
			},
			FilterKind::ConvolveMatrix {
				order_x,
				order_y,
				kernel,
				kernel_unit_length,
				divisor,
				bias,
				target_x,
				target_y,
				edge_mode,
				preserve_alpha,
				..
			} => convolve(
				bounds,
				input(0),
				kernel,
				[*order_x, *order_y],
				[*target_x, *target_y],
				kernel_unit_length.map_or([1.0; 2], |[x, y]| scaled_pair(x, y, scale)),
				*divisor,
				*bias,
				*edge_mode,
				*preserve_alpha,
			),
			FilterKind::DisplacementMap { scale: amount, x_channel, y_channel, .. } => {
				// The working color space only applies to the map, not the
				// displaced image.
				let (source, source_space) = self.input(0, None);
				let map = input(1);
				let [sx, sy] = scaled_pair(*amount, *amount, scale);
				let pixels = generate(bounds, |x, y| {
					let pixel = map.get(x, y);
					let dx = (f64::from(channel(pixel, *x_channel)) - 0.5) * sx;
					let dy = (f64::from(channel(pixel, *y_channel)) - 0.5) * sy;
					source.sample(f64::from(x) + dx, f64::from(y) + dy)
				})?;
				return Some((pixels, source_space));
			},
			FilterKind::Turbulence {
				base_frequency_x,
				base_frequency_y,
				num_octaves,
				seed,
				stitch_tiles,
				kind,
			} => turbulence(
				bounds,
				primitive.rect,
				scale,
				[*base_frequency_x, *base_frequency_y],
				*num_octaves,
				*seed,
				*stitch_tiles,
				*kind,
			),
			FilterKind::Tile { .. } => {
				let (source, space) = self.input(0, None);
				return Some((tile(bounds, source)?, space));
			},
			FilterKind::Image { aspect, rendering_mode, data } => {
				let pixels = render_image(
					bounds,
					region,
					primitive.rect,
					scale,
					*aspect,
					*rendering_mode,
					data,
					self.render_group,
				)?;
				return Some((pixels, SRGB));
			},
			FilterKind::DiffuseLighting {
				surface_scale,
				diffuse_constant,
				lighting_color,
				light_source,
				..
			} => lighting(
				bounds,
				self.source.region,
				self.input(0, None).0,
				scale,
				*surface_scale,
				*diffuse_constant,
				None,
				in_space(lighting_color.resolve(self.current_color), space),
				*light_source,
			),
			FilterKind::SpecularLighting {
				surface_scale,
				specular_constant,
				specular_exponent,
				lighting_color,
				light_source,
				..
			} => lighting(
				bounds,
				self.source.region,
				self.input(0, None).0,
				scale,
				*surface_scale,
				*specular_constant,
				Some(*specular_exponent),
				in_space(lighting_color.resolve(self.current_color), space),
				*light_source,
			),
		}?;
		Some((pixels, space))
	}
}

fn scaled_pair(x: f32, y: f32, scale: Vec2) -> [f64; 2] {
	[f64::from(x) * f64::from(scale.x), f64::from(y) * f64::from(scale.y)]
}

fn pixel_index(bounds: Bounds, width: u32, x: i32, y: i32) -> usize {
	let col = (i64::from(x) - i64::from(bounds.x0)) as usize;
	let row = (i64::from(y) - i64::from(bounds.y0)) as usize;
	(row * width as usize + col) * 4
}

fn generate(bounds: Bounds, mut f: impl FnMut(i32, i32) -> Pixel) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let coords = (bounds.y0..bounds.y1).flat_map(|y| (bounds.x0..bounds.x1).map(move |x| (x, y)));
	for (output, (x, y)) in pixels
		.data_mut()
		.as_chunks_mut::<4>()
		.0
		.iter_mut()
		.zip(coords)
	{
		output.copy_from_slice(&f(x, y));
	}
	Some(pixels)
}

fn copy_view(bounds: Bounds, source: View<'_>, shift: [i64; 2]) -> Option<Pixmap> {
	let mut output = bounds.pixmap()?;
	let overlap = bounds.intersect(source.available.translated(shift));
	if let Some(pixels) = source.pixels.filter(|_| !overlap.is_empty()) {
		let out_width = output.width();
		let len = (overlap.x1 - overlap.x0) as usize * 4;
		let sx = (i64::from(overlap.x0) - shift[0]) as i32;
		for y in overlap.y0..overlap.y1 {
			let sy = (i64::from(y) - shift[1]) as i32;
			let src = pixel_index(source.bitmap, pixels.width(), sx, sy);
			let dst = pixel_index(bounds, out_width, overlap.x0, y);
			let out = &mut output.data_mut()[dst..dst + len];
			let src = &pixels.data()[src..src + len];
			if source.alpha_only {
				for (dst, src) in out
					.as_chunks_mut::<4>()
					.0
					.iter_mut()
					.zip(src.as_chunks::<4>().0)
				{
					dst[3] = src[3];
				}
			} else {
				out.copy_from_slice(src);
			}
		}
	}
	Some(output)
}

fn paint(
	output: &mut Pixmap,
	bounds: Bounds,
	source: View<'_>,
	blend_mode: BlendMode,
) -> Option<()> {
	let overlap = bounds.intersect(source.available);
	if overlap.is_empty() {
		return Some(());
	}
	// PixmapRef has no row-strided views. Only materialize a cropped copy when
	// the destination would expose clipped source pixels or needs alpha alone.
	let cropped;
	let (pixels, bitmap) = if source.alpha_only || bounds.intersect(source.bitmap) != overlap {
		cropped = copy_view(overlap, source, [0; 2])?;
		(cropped.as_ref(), overlap)
	} else {
		(source.pixels?, source.bitmap)
	};
	let paint = PixmapPaint { blend_mode, ..PixmapPaint::default() };
	output.draw_pixmap(
		bitmap.x0 - bounds.x0,
		bitmap.y0 - bounds.y0,
		pixels,
		&paint,
		Transform::identity(),
		None,
	);
	Some(())
}

struct TransferTables {
	srgb_to_linear: [u8; 256],
	linear_to_srgb: [u8; 256],
}

static TABLES: LazyLock<TransferTables> = LazyLock::new(|| TransferTables {
	srgb_to_linear: std::array::from_fn(|i| {
		let x = i as f32 / 255.0;
		byte(if x <= 0.04045 {
			x / 12.92
		} else {
			((x + 0.055) / 1.055).powf(2.4)
		})
	}),
	linear_to_srgb: std::array::from_fn(|i| {
		let x = i as f32 / 255.0;
		byte(if x <= 0.003_130_8 {
			x * 12.92
		} else {
			1.055 * x.powf(1.0 / 2.4) - 0.055
		})
	}),
});

fn byte(value: f32) -> u8 {
	(value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn mul_byte(a: u8, b: u8) -> u8 {
	((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

fn straight_byte(value: u8, a: u8) -> usize {
	if a == 0 {
		0
	} else {
		((usize::from(value) * 255 + usize::from(a) / 2) / usize::from(a)).min(255)
	}
}

fn convert(pixels: &mut Pixmap, to: ColorInterpolation) {
	let lut = match to {
		LinearRGB => &TABLES.srgb_to_linear,
		SRGB => &TABLES.linear_to_srgb,
	};
	for pixel in pixels.data_mut().as_chunks_mut::<4>().0 {
		let a = pixel[3];
		if a != 0 {
			for c in &mut pixel[..3] {
				*c = mul_byte(lut[straight_byte(*c, a)], a);
			}
		}
	}
}

fn in_space(color: Rgb8, space: ColorInterpolation) -> [u8; 3] {
	match space {
		SRGB => color.0,
		LinearRGB => color.0.map(|x| TABLES.srgb_to_linear[usize::from(x)]),
	}
}

fn premul(pixel: [f32; 4]) -> Pixel {
	let [r, g, b, a] = pixel;
	let a = byte(a);
	[byte(r).min(a), byte(g).min(a), byte(b).min(a), a]
}

fn from_straight([r, g, b, a]: [f32; 4]) -> Pixel {
	let a = a.clamp(0.0, 1.0);
	premul([r.clamp(0.0, 1.0) * a, g.clamp(0.0, 1.0) * a, b.clamp(0.0, 1.0) * a, a])
}

fn straight([r, g, b, a]: Pixel) -> [f32; 4] {
	let a_float = f32::from(a);
	if a == 0 {
		[0.0; 4]
	} else {
		[f32::from(r) / a_float, f32::from(g) / a_float, f32::from(b) / a_float, a_float / 255.0]
	}
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
	a + (b - a) * t
}

fn channel([r, g, b, a]: Pixel, channel: ColorChannel) -> f32 {
	let c = match channel {
		ColorChannel::R => r,
		ColorChannel::G => g,
		ColorChannel::B => b,
		ColorChannel::A => return f32::from(a) / 255.0,
	};
	if a == 0 {
		0.0
	} else {
		f32::from(c) / f32::from(a)
	}
}

fn offset(bounds: Bounds, source: View<'_>, [dx, dy]: [f64; 2]) -> Option<Pixmap> {
	if dx.fract() == 0.0 && dy.fract() == 0.0 {
		copy_view(bounds, source, [dx as i64, dy as i64])
	} else {
		generate(bounds, |x, y| source.sample(f64::from(x) - dx, f64::from(y) - dy))
	}
}

fn drop_shadow(
	bounds: Bounds,
	region: Bounds,
	source: View<'_>,
	[dx, dy]: [f64; 2],
	sigma: [f32; 2],
	[r, g, b]: [u8; 3],
	opacity: f32,
) -> Option<Pixmap> {
	let opacity = byte(opacity);
	if opacity == 0 || !dx.is_finite() || !dy.is_finite() {
		return copy_view(bounds, source, [0; 2]);
	}
	let shadow_bounds = Bounds {
		x0: (f64::from(bounds.x0) - dx).floor() as i32,
		y0: (f64::from(bounds.y0) - dy).floor() as i32,
		x1: (f64::from(bounds.x1) - dx).ceil() as i32,
		y1: (f64::from(bounds.y1) - dy).ceil() as i32,
	}
	.intersect(region);
	let no_blur = blur_sigma(sigma) == [0.0; 2];
	let blurred = if no_blur || source.available.is_empty() || shadow_bounds.is_empty() {
		None
	} else {
		Some(gaussian(shadow_bounds, region, source.alpha_only(), sigma)?)
	};
	let shadow = if no_blur {
		source.alpha_only()
	} else if let Some(pixels) = &blurred {
		View::new(pixels.as_ref(), shadow_bounds, shadow_bounds)
	} else {
		View::default()
	};
	generate(bounds, |x, y| {
		let fg = source.get(x, y);
		let a = mul_byte(shadow.sample(f64::from(x) - dx, f64::from(y) - dy)[3], opacity);
		let bg = [mul_byte(r, a), mul_byte(g, a), mul_byte(b, a), a];
		std::array::from_fn(|i| fg[i].saturating_add(mul_byte(bg[i], 255 - fg[3])))
	})
}

fn color_matrix(bounds: Bounds, source: View<'_>, kind: &ColorMatrixKind) -> Option<Pixmap> {
	let rows = kind.rows();
	generate(bounds, |x, y| {
		let [r, g, b, a] = straight(source.get(x, y));
		from_straight(rows.map(|[mr, mg, mb, ma, bias]| mr * r + mg * g + mb * b + ma * a + bias))
	})
}

fn transfer(bounds: Bounds, source: View<'_>, functions: [&TransferFunction; 4]) -> Option<Pixmap> {
	let luts = functions.map(|func| {
		std::array::from_fn::<u8, 256, _>(|i| {
			let x = i as f32 / 255.0;
			byte(match func {
				TransferFunction::Identity => x,
				TransferFunction::Table(table) => match table.as_slice() {
					[] => x,
					[v] => *v,
					_ => {
						let position = f64::from(x) * (table.len() - 1) as f64;
						let index = (position as usize).min(table.len() - 2);
						lerp(table[index], table[index + 1], (position - index as f64) as f32)
					},
				},
				TransferFunction::Discrete(table) => {
					if table.is_empty() {
						x
					} else {
						table[((i as u128 * table.len() as u128 / 255) as usize).min(table.len() - 1)]
					}
				},
				TransferFunction::Linear { slope, intercept } => slope * x + intercept,
				TransferFunction::Gamma { amplitude, exponent, offset } => {
					amplitude * x.powf(*exponent) + offset
				},
			})
		})
	});
	generate(bounds, |x, y| {
		let [r, g, b, a] = source.get(x, y);
		let alpha = luts[3][usize::from(a)];
		[
			mul_byte(luts[0][straight_byte(r, a)], alpha),
			mul_byte(luts[1][straight_byte(g, a)], alpha),
			mul_byte(luts[2][straight_byte(b, a)], alpha),
			alpha,
		]
	})
}

fn composite(
	bounds: Bounds,
	foreground: View<'_>,
	backdrop: View<'_>,
	operator: CompositeOperator,
) -> Option<Pixmap> {
	if let CompositeOperator::Arithmetic { k1, k2, k3, k4 } = operator {
		return arithmetic_composite(bounds, foreground, backdrop, [k1, k2, k3, k4]);
	}
	generate(bounds, |x, y| {
		let src = foreground.get(x, y).map(|p| f32::from(p) / 255.0);
		let dst = backdrop.get(x, y).map(|p| f32::from(p) / 255.0);
		let (sa, da) = (src[3], dst[3]);
		let (s, d) = match operator {
			CompositeOperator::Over => (1.0, 1.0 - sa),
			CompositeOperator::In => (da, 0.0),
			CompositeOperator::Out => (1.0 - da, 0.0),
			CompositeOperator::Atop => (da, 1.0 - sa),
			CompositeOperator::Xor => (1.0 - da, 1.0 - sa),
			CompositeOperator::Lighter => (1.0, 1.0),
			CompositeOperator::Arithmetic { .. } => unreachable!(),
		};
		premul(std::array::from_fn(|i| s * src[i] + d * dst[i]))
	})
}

fn arithmetic_composite(
	bounds: Bounds,
	foreground: View<'_>,
	backdrop: View<'_>,
	coefficients: [f32; 4],
) -> Option<Pixmap> {
	let [k1, k2, k3, k4] = coefficients.map(Simd::splat);
	let zero = Simd::splat(0.0);
	let one = Simd::splat(1.0);
	let scale = Simd::splat(255.0);
	generate(bounds, |x, y| {
		let src = PixelLanes::from_array(foreground.get(x, y)).cast::<f32>() / scale;
		let dst = PixelLanes::from_array(backdrop.get(x, y)).cast::<f32>() / scale;
		let channels = k1 * src * dst + k2 * src + k3 * dst + k4;
		// NaNs convert to zero in `byte`; max with zero also maps them to zero.
		let rounded = (channels.simd_max(zero).simd_min(one) * scale)
			.round()
			.cast::<u32>();
		rounded
			.simd_min(Simd::splat(rounded[3]))
			.cast::<u8>()
			.to_array()
	})
}

fn tile(bounds: Bounds, input: View<'_>) -> Option<Pixmap> {
	let Bounds { x0, y0, x1, y1 } = input.region;
	if input.available.is_empty() {
		return bounds.pixmap();
	}
	generate(bounds, |x, y| {
		let wrap = |v, lo, hi| {
			(i64::from(lo) + (i64::from(v) - i64::from(lo)).rem_euclid(i64::from(hi) - i64::from(lo)))
				as i32
		};
		input.get(wrap(x, x0, x1), wrap(y, y0, y1))
	})
}

#[derive(Clone, Copy)]
enum Axis {
	X,
	Y,
}

impl Axis {
	const fn span(self, b: Bounds) -> std::ops::Range<i32> {
		match self {
			Self::X => b.x0..b.x1,
			Self::Y => b.y0..b.y1,
		}
	}

	fn lines(self, target: Bounds, source: Bounds) -> std::ops::Range<i32> {
		let across = match self {
			Self::X => Self::Y,
			Self::Y => Self::X,
		};
		let (target, source) = (across.span(target), across.span(source));
		target.start.max(source.start)..target.end.min(source.end)
	}

	const fn point(self, along: i32, across: i32) -> (i32, i32) {
		match self {
			Self::X => (along, across),
			Self::Y => (across, along),
		}
	}

	const fn stride(self, width: u32) -> usize {
		match self {
			Self::X => 1,
			Self::Y => width as usize,
		}
	}
}

const fn horizontal_bounds(bounds: Bounds, source: View<'_>) -> Bounds {
	Bounds { y0: source.available.y0, y1: source.available.y1, ..bounds }
}

fn blur_sigma(sigma: [f32; 2]) -> [f32; 2] {
	sigma.map(|s| if s >= 0.05 { s } else { 0.0 })
}

fn gaussian(bounds: Bounds, region: Bounds, source: View<'_>, sigma: [f32; 2]) -> Option<Pixmap> {
	let sigma = blur_sigma(sigma);
	if source.available.is_empty() || sigma == [0.0; 2] {
		return copy_view(bounds, source, [0; 2]);
	}
	let radii = uses_box_blur(sigma).then(|| sigma.map(box_radii));
	let work = if let Some(radii) = radii {
		box_working_bounds(bounds, region, source.available, radii)
	} else {
		// IIR has no finite reach on active axes but never crosses rows or
		// columns on inactive axes.
		let mut work = region;
		if sigma[0] == 0.0 {
			work.x0 = work.x0.max(bounds.x0).max(source.available.x0);
			work.x1 = work.x1.min(bounds.x1).min(source.available.x1);
		}
		if sigma[1] == 0.0 {
			work.y0 = work.y0.max(bounds.y0).max(source.available.y0);
			work.y1 = work.y1.min(bounds.y1).min(source.available.y1);
		}
		work
	};
	if work.intersect(bounds).is_empty() || work.intersect(source.available).is_empty() {
		return bounds.pixmap();
	}
	let mut pixels = copy_view(work, source, [0; 2])?;
	if let Some([horizontal, vertical]) = radii {
		if horizontal != [0; 5] || vertical != [0; 5] {
			let mut scratch = work.pixmap()?;
			let stride = pixels.width() as usize;
			let mut column_sums = if vertical == [0; 5] {
				Vec::new()
			} else {
				vec![BoxSum::splat(0); stride]
			};
			for (rx, ry) in horizontal.into_iter().zip(vertical) {
				if ry != 0 {
					let input = pixels.data().as_chunks::<4>().0;
					let output = scratch.data_mut().as_chunks_mut::<4>().0;
					box_columns(input, output, &mut column_sums, BoxKernel::new(ry));
					std::mem::swap(&mut pixels, &mut scratch);
				}
				if rx != 0 {
					let kernel = BoxKernel::new(rx);
					let input = pixels.data().as_chunks::<4>().0;
					let output = scratch.data_mut().as_chunks_mut::<4>().0;
					for (input, output) in input
						.chunks_exact(stride)
						.zip(output.chunks_exact_mut(stride))
					{
						box_row(input, output, kernel);
					}
					std::mem::swap(&mut pixels, &mut scratch);
				}
			}
		}
	} else {
		iir_blur(&mut pixels, sigma, source.alpha_only);
	}
	if work == bounds {
		Some(pixels)
	} else {
		copy_view(bounds, View::new(pixels.as_ref(), work, work), [0; 2])
	}
}

fn box_working_bounds(
	output: Bounds,
	region: Bounds,
	available: Bounds,
	radii: [[usize; 5]; 2],
) -> Bounds {
	let reach = blur_reach(radii);
	// Keep the full transparent halo through which intermediate passes can
	// propagate, but omit pixels unreachable from either input or output.
	region
		.intersect(output.outset(reach))
		.intersect(available.intersect(region).outset(reach))
}

fn blur_reach(radii: [[usize; 5]; 2]) -> [i64; 2] {
	radii.map(|r| r.into_iter().sum::<usize>() as i64)
}

fn uses_box_blur([sx, sy]: [f32; 2]) -> bool {
	sx >= 2.0 || sy >= 2.0
}

// resvg uses five centered boxes, distributing the variance between the two
// odd widths nearest the ideal width.
fn box_radii(sigma: f32) -> [usize; 5] {
	if sigma == 0.0 {
		return [0; 5];
	}
	let variance = 12.0 * sigma * sigma;
	let lower = ((variance / 5.0).sqrt() + 1.0).floor() as i32;
	let lower = (lower - 1) | 1;
	let w = lower as f32;
	let lower_count =
		((variance - 5.0 * w * w - 20.0 * w - 15.0) / (-4.0 * w - 4.0)).round() as usize;
	let radius = (lower as usize - 1) / 2;
	std::array::from_fn(|i| radius + usize::from(i >= lower_count))
}

type BoxSum = Simd<u32, 4>;

#[derive(Clone, Copy)]
struct BoxKernel {
	radius:   usize,
	rounding: BoxRounding,
}

#[derive(Clone, Copy)]
enum BoxRounding {
	Fixed(FixedBoxRounding),
	Float(Simd<f32, 4>),
}

#[derive(Clone, Copy)]
struct FixedBoxRounding {
	width:      BoxSum,
	half_width: BoxSum,
	reciprocal: BoxSum,
}

impl BoxKernel {
	fn new(radius: usize) -> Self {
		let width = 2 * radius + 1;
		// Up to this width, both width and every possible byte sum are exact
		// f32s. Rounding the reciprocal and product perturbs sum/width by at
		// most 255 * ((1 + 2^-24)^2 - 1) < 2^-15. An odd width puts the exact
		// quotient at least 1/(2*width) > 2^-15 away from a half-integer.
		let rounding = if width < 1 << 14 {
			let width = width as u32;
			BoxRounding::Fixed(FixedBoxRounding {
				width:      BoxSum::splat(width),
				half_width: BoxSum::splat(width / 2),
				reciprocal: BoxSum::splat((1 << 24) / width),
			})
		} else {
			BoxRounding::Float(Simd::splat(1.0 / width as f32))
		};
		Self { radius, rounding }
	}
}

impl FixedBoxRounding {
	#[inline]
	fn pixel(self, sum: BoxSum) -> Pixel {
		let n = sum + self.half_width;
		// n/width < 255.5, so this product fits u32. With n < 2^24,
		// rounding the fixed-point reciprocal down costs less than one
		// unit in the quotient; recover it by testing the remainder.
		let q = (n * self.reciprocal) >> 24;
		let correction = (n - q * self.width).simd_ge(self.width);
		(q + correction.select(BoxSum::splat(1), BoxSum::splat(0)))
			.cast::<u8>()
			.to_array()
	}
}

#[inline]
fn box_pixel_float(sum: BoxSum, reciprocal: Simd<f32, 4>) -> Pixel {
	// The bias has ULP 1 and zero low mantissa bits. Adding it rounds
	// ties to even; the low byte then holds the rounded value (0..=255).
	(sum.cast::<f32>() * reciprocal + Simd::splat(12_582_912.0))
		.to_bits()
		.cast::<u8>()
		.to_array()
}

#[inline]
fn box_sum(pixel: Pixel) -> BoxSum {
	PixelLanes::from_array(pixel).cast()
}

#[inline]
fn box_row(input: &[Pixel], output: &mut [Pixel], kernel: BoxKernel) {
	let BoxKernel { radius, rounding } = kernel;
	match rounding {
		BoxRounding::Fixed(rounding) => {
			box_row_with(input, output, radius, |sum| rounding.pixel(sum));
		},
		BoxRounding::Float(reciprocal) => {
			box_row_with(input, output, radius, |sum| box_pixel_float(sum, reciprocal));
		},
	}
}

fn box_row_with(
	input: &[Pixel],
	output: &mut [Pixel],
	radius: usize,
	pixel: impl Fn(BoxSum) -> Pixel,
) {
	let mut sum = BoxSum::splat(0);
	for &p in input.iter().take(radius) {
		sum += box_sum(p);
	}
	let transparent = [0; 4];
	let incoming = input
		.iter()
		.skip(radius)
		.chain(std::iter::repeat(&transparent));
	let outgoing = std::iter::repeat_n(&transparent, radius + 1).chain(input);
	for ((dst, &add), &sub) in output.iter_mut().zip(incoming).zip(outgoing) {
		sum = sum + box_sum(add) - box_sum(sub);
		*dst = pixel(sum);
	}
}

fn box_columns(input: &[Pixel], output: &mut [Pixel], sums: &mut [BoxSum], kernel: BoxKernel) {
	let BoxKernel { radius, rounding } = kernel;
	match rounding {
		BoxRounding::Fixed(rounding) => {
			box_columns_with(input, output, sums, radius, |sum| rounding.pixel(sum));
		},
		BoxRounding::Float(reciprocal) => {
			box_columns_with(input, output, sums, radius, |sum| box_pixel_float(sum, reciprocal));
		},
	}
}

fn box_columns_with(
	input: &[Pixel],
	output: &mut [Pixel],
	sums: &mut [BoxSum],
	radius: usize,
	pixel: impl Fn(BoxSum) -> Pixel,
) {
	let stride = sums.len();
	sums.fill(BoxSum::splat(0));
	for row in input.chunks_exact(stride).take(radius) {
		for (sum, &p) in sums.iter_mut().zip(row) {
			*sum += box_sum(p);
		}
	}
	let height = input.len() / stride;
	for (y, output) in output.chunks_exact_mut(stride).enumerate() {
		let add = y + radius;
		let sub = y.checked_sub(radius + 1);
		let incoming = (add < height).then(|| &input[add * stride..][..stride]);
		let outgoing = sub.map(|sub| &input[sub * stride..][..stride]);
		for (x, (dst, sum)) in output.iter_mut().zip(sums.iter_mut()).enumerate() {
			let add = incoming.map_or([0; 4], |row| row[x]);
			let sub = outgoing.map_or([0; 4], |row| row[x]);
			*sum = *sum + box_sum(add) - box_sum(sub);
			*dst = pixel(*sum);
		}
	}
}

const IIR_STEPS: i32 = 4;

fn iir_coefficients(sigma: f32) -> (f64, f64) {
	if sigma == 0.0 {
		return (1.0, 1.0);
	}
	let sigma = f64::from(sigma);
	let lambda = sigma * sigma / (2.0 * f64::from(IIR_STEPS));
	let nu = (1.0 + 2.0 * lambda - (1.0 + 4.0 * lambda).sqrt()) / (2.0 * lambda);
	(lambda, nu)
}

fn iir_blur(pixels: &mut Pixmap, [sx, sy]: [f32; 2], alpha_only: bool) {
	let width = pixels.width() as usize;
	let (lx, nx) = iir_coefficients(sx);
	let (ly, ny) = iir_coefficients(sy);
	let scale = ((nx * ny).sqrt() / (lx * ly).sqrt()).powi(2 * IIR_STEPS);
	let pixels = pixels.data_mut().as_chunks_mut::<4>().0;
	let mut plane = vec![0.0; pixels.len()];
	for channel in (if alpha_only { 3 } else { 0 })..4 {
		for (value, pixel) in plane.iter_mut().zip(pixels.iter()) {
			*value = f64::from(pixel[channel]) / 255.0;
		}
		if sx > 0.0 {
			for row in plane.chunks_exact_mut(width) {
				for _ in 0..IIR_STEPS {
					for x in 1..width {
						row[x] += nx * row[x - 1];
					}
					for x in (1..width).rev() {
						row[x - 1] += nx * row[x];
					}
				}
			}
		}
		if sy > 0.0 {
			let height = plane.len() / width;
			for _ in 0..IIR_STEPS {
				for y in 1..height {
					let (prev, row) = plane.split_at_mut(y * width);
					for (dst, src) in row[..width].iter_mut().zip(&prev[prev.len() - width..]) {
						*dst += ny * src;
					}
				}
				for y in (1..height).rev() {
					let (row, next) = plane.split_at_mut(y * width);
					let start = row.len() - width;
					for (dst, src) in row[start..].iter_mut().zip(&next[..width]) {
						*dst += ny * src;
					}
				}
			}
		}
		for (pixel, value) in pixels.iter_mut().zip(&plane) {
			pixel[channel] = ((*value * scale) * 255.0) as u8;
		}
	}
}

fn morphology_radii(radius: [f64; 2]) -> [i64; 2] {
	radius.map(|r| r.round().min(f64::from(u32::MAX)) as i64)
}

fn morphology(
	bounds: Bounds,
	source: View<'_>,
	operator: MorphologyOperator,
	radius: [f64; 2],
) -> Option<Pixmap> {
	let [rx, ry] = morphology_radii(radius);
	match (rx, ry) {
		(0, 0) => copy_view(bounds, source, [0; 2]),
		(_, 0) => morphology_axis(bounds, source, Axis::X, rx, operator),
		(0, _) => morphology_axis(bounds, source, Axis::Y, ry, operator),
		(..) => {
			let rows = horizontal_bounds(bounds, source);
			let horizontal = morphology_axis(rows, source, Axis::X, rx, operator)?;
			morphology_axis(bounds, View::new(horizontal.as_ref(), rows, rows), Axis::Y, ry, operator)
		},
	}
}

fn morphology_axis(
	bounds: Bounds,
	source: View<'_>,
	axis: Axis,
	radius: i64,
	operator: MorphologyOperator,
) -> Option<Pixmap> {
	match operator {
		MorphologyOperator::Erode => morphology_axis_with::<true>(bounds, source, axis, radius),
		MorphologyOperator::Dilate => morphology_axis_with::<false>(bounds, source, axis, radius),
	}
}

fn morphology_axis_with<const ERODE: bool>(
	bounds: Bounds,
	source: View<'_>,
	axis: Axis,
	radius: i64,
) -> Option<Pixmap> {
	let mut output = bounds.pixmap()?;
	let Some(pixels) = source.pixels.filter(|_| !source.available.is_empty()) else {
		return Some(output);
	};
	let input = axis.span(source.available);
	let target = axis.span(bounds);
	let lines = axis.lines(bounds, source.available);
	// Erosion against any missing input is zero; dilation can use the
	// nontransparent part of the window, but cannot go beyond its reach.
	let inset = if ERODE { radius } else { -radius };
	let start = i64::from(target.start).max(i64::from(input.start) + inset);
	let end = i64::from(target.end).min(i64::from(input.end) - inset);
	if start >= end || lines.is_empty() {
		return Some(output);
	}
	let input_start = i64::from(input.start).max(start - radius);
	let input_end = i64::from(input.end).min(end + radius);
	let input_len = (input_end - input_start) as usize;
	let target = start - input_start..end - input_start;
	let mut prefix = if radius == 1 {
		Vec::new()
	} else {
		vec![PixelLanes::splat(0); (2 * radius + 1).min(input_len as i64) as usize]
	};
	let mask = PixelLanes::from_array(if source.alpha_only {
		[0, 0, 0, 255]
	} else {
		[255; 4]
	});
	let (input_width, output_width) = (pixels.width(), output.width());
	let (input_stride, output_stride) = (axis.stride(input_width), axis.stride(output_width));
	let pixels = pixels.data().as_chunks::<4>().0;
	let out = output.data_mut().as_chunks_mut::<4>().0;
	for line in lines {
		let (x, y) = axis.point(input_start as i32, line);
		let input = &pixels[pixel_index(source.bitmap, input_width, x, y) / 4..];
		let (x, y) = axis.point(start as i32, line);
		let out = &mut out[pixel_index(bounds, output_width, x, y) / 4..];
		let read = |i| PixelLanes::from_array(input[i * input_stride]) & mask;
		let write = |i, p: PixelLanes| out[i * output_stride] = p.to_array();
		if radius == 1 {
			morphology_three::<ERODE>(target.clone(), input_len, read, write);
		} else {
			morphology_blocks::<ERODE>(target.clone(), input_len, radius, &mut prefix, read, write);
		}
	}
	Some(output)
}

#[inline]
fn morphology_extremum<const ERODE: bool>(a: PixelLanes, b: PixelLanes) -> PixelLanes {
	if ERODE { a.simd_min(b) } else { a.simd_max(b) }
}

fn morphology_three<const ERODE: bool>(
	target: std::ops::Range<i64>,
	input_len: usize,
	read: impl Fn(usize) -> PixelLanes,
	mut write: impl FnMut(usize, PixelLanes),
) {
	let sample = |i: i64| {
		if ERODE || (0..input_len as i64).contains(&i) {
			read(i as usize)
		} else {
			PixelLanes::splat(0)
		}
	};
	let mut left = sample(target.start - 1);
	let mut center = sample(target.start);
	for (i, pos) in target.enumerate() {
		let right = sample(pos + 1);
		let first = morphology_extremum::<ERODE>(left, center);
		write(i, morphology_extremum::<ERODE>(first, right));
		(left, center) = (center, right);
	}
}

fn morphology_blocks<const ERODE: bool>(
	target: std::ops::Range<i64>,
	input_len: usize,
	radius: i64,
	prefix: &mut [PixelLanes],
	read: impl Fn(usize) -> PixelLanes,
	mut write: impl FnMut(usize, PixelLanes),
) {
	// A window spans at most two blocks of its width. Sweep right-to-left
	// so the forward extrema of the next block share a single scratch block
	// and the backward extrema can be consumed as they are computed.
	let block_width = prefix.len();
	let identity = PixelLanes::splat(if ERODE { 255 } else { 0 });
	// The input was already clipped to the first needed sample, so every
	// nonnegative window start below this exclusive endpoint emits a pixel.
	let lo_end = (target.end - radius).clamp(0, input_len as i64) as usize;
	let mut end = input_len;
	let mut start = (input_len - 1) / block_width * block_width;
	loop {
		let emit_end = end.min(lo_end);
		if start < emit_end {
			let mut suffix = identity;
			for i in (emit_end..end).rev() {
				suffix = morphology_extremum::<ERODE>(suffix, read(i));
			}
			for i in (start..emit_end).rev() {
				suffix = morphology_extremum::<ERODE>(suffix, read(i));
				let hi = (i as i64 + 2 * radius).min(input_len as i64 - 1) as usize;
				let p = if hi >= end {
					morphology_extremum::<ERODE>(suffix, prefix[hi - end])
				} else {
					suffix
				};
				write((i as i64 + radius - target.start) as usize, p);
			}
		}
		if target.start - radius < start as i64 {
			let mut p = identity;
			for (i, dst) in (start..end).zip(prefix.iter_mut()) {
				p = morphology_extremum::<ERODE>(p, read(i));
				*dst = p;
			}
		}
		if start == 0 {
			break;
		}
		end = start;
		start -= block_width;
	}
	// Windows clipped on the left end in the first block; its prefix alone
	// is the answer, including when the window covers the entire input.
	for (i, pos) in (target.start..target.end.min(radius)).enumerate() {
		let hi = (pos + radius).min(input_len as i64 - 1) as usize;
		write(i, prefix[hi]);
	}
}

fn convolve(
	bounds: Bounds,
	source: View<'_>,
	kernel: &[f32],
	[cols, rows]: [u32; 2],
	[target_x, target_y]: [u32; 2],
	[step_x, step_y]: [f64; 2],
	divisor: f32,
	bias: f32,
	edge_mode: EdgeMode,
	preserve_alpha: bool,
) -> Option<Pixmap> {
	let (cols, rows) = (cols as usize, rows as usize);
	if cols == 0
		|| rows == 0
		|| cols.checked_mul(rows) != Some(kernel.len())
		|| target_x as usize >= cols
		|| target_y as usize >= rows
	{
		return bounds.pixmap();
	}
	let divisor = if divisor == 0.0 {
		let sum = kernel.iter().copied().map(f64::from).sum::<f64>() as f32;
		if sum == 0.0 || !sum.is_finite() {
			1.0
		} else {
			sum
		}
	} else {
		divisor
	};
	let edge = |v: i64, lo: i32, hi: i32| {
		let (lo, hi) = (i64::from(lo), i64::from(hi));
		if (lo..hi).contains(&v) {
			return Some(v as i32);
		}
		if hi <= lo {
			return None;
		}
		match edge_mode {
			EdgeMode::None => None,
			EdgeMode::Duplicate => Some(v.clamp(lo, hi - 1) as i32),
			EdgeMode::Wrap => Some((lo + (v.rem_euclid(hi - lo) - lo).rem_euclid(hi - lo)) as i32),
			EdgeMode::Mirror => {
				let width = hi - lo;
				let pos = (v.rem_euclid(2 * width) - lo).rem_euclid(2 * width);
				Some((lo + pos.min(2 * width - 1 - pos)) as i32)
			},
		}
	};
	let region = source.region;
	let fetch = |x, y| {
		let Some(x) = edge(x, region.x0, region.x1) else {
			return [0; 4];
		};
		let Some(y) = edge(y, region.y0, region.y1) else {
			return [0; 4];
		};
		source.get(x, y)
	};
	let normalized = |v| f32::from(v) / 255.0;
	let sample = |x: f64, y: f64| {
		let (left, top) = (x.floor(), y.floor());
		let (fx, fy) = ((x - left) as f32, (y - top) as f32);
		let (left, top) = (left as i64, top as i64);
		let a = fetch(left, top);
		if fx == 0.0 && fy == 0.0 {
			return if preserve_alpha {
				straight(a)
			} else {
				a.map(normalized)
			};
		}
		let right = left.saturating_add(1);
		let bottom = top.saturating_add(1);
		let b = if fx == 0.0 { a } else { fetch(right, top) };
		let c = if fy == 0.0 { a } else { fetch(left, bottom) };
		let d = if fy == 0.0 {
			b
		} else if fx == 0.0 {
			c
		} else {
			fetch(right, bottom)
		};
		let [r, g, b, a] = std::array::from_fn(|i| {
			let top = lerp(normalized(a[i]), normalized(b[i]), fx);
			let bottom = lerp(normalized(c[i]), normalized(d[i]), fx);
			lerp(top, bottom, fy)
		});
		if preserve_alpha && a > 0.0 {
			[r / a, g / a, b / a, a]
		} else {
			[r, g, b, a]
		}
	};
	generate(bounds, |x, y| {
		let mut sum = [0.0; 4];
		for (j, row) in kernel.rchunks_exact(cols).enumerate() {
			let sy = f64::from(y) + (j as f64 - f64::from(target_y)) * step_y;
			for (i, &weight) in row.iter().rev().enumerate() {
				if weight == 0.0 {
					continue;
				}
				let sx = f64::from(x) + (i as f64 - f64::from(target_x)) * step_x;
				let p = sample(sx, sy);
				for (out, v) in sum.iter_mut().zip(p) {
					*out += v * weight;
				}
			}
		}
		let alpha = if preserve_alpha {
			f32::from(source.get(x, y)[3]) / 255.0
		} else {
			sum[3] / divisor + bias
		};
		let [r, g, b, _] = sum.map(|v| v / divisor + bias * alpha);
		if preserve_alpha {
			from_straight([r, g, b, alpha])
		} else {
			premul([r, g, b, alpha])
		}
	})
}

fn render_image(
	bounds: Bounds,
	region: Bounds,
	viewport: Rect,
	scale: Vec2,
	aspect: PreserveAspectRatio,
	rendering: ImageRendering,
	data: &FilterImageKind,
	render_group: &GroupRenderer<'_>,
) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let frame = region.local_rect(bounds.origin());
	let (device_x, device_y) = (f64::from(scale.x), f64::from(scale.y));
	let (x, y, w, h) =
		(f64::from(viewport.x), f64::from(viewport.y), f64::from(viewport.w), f64::from(viewport.h));
	let image = match data {
		FilterImageKind::Image(image) => image,
		FilterImageKind::Use(group) => {
			// A referenced SVG element is rendered like <use>, not stretched to
			// the image viewport according to its ink bounds.
			let transform = Transform::from_row(
				scale.x,
				0.0,
				0.0,
				scale.y,
				(x * device_x - f64::from(bounds.x0)) as f32,
				(y * device_y - f64::from(bounds.y0)) as f32,
			);
			render_group(group, transform, frame, &mut pixels.as_mut());
			return Some(pixels);
		},
	};
	let [width, height] = match image {
		ImageKind::Raster(image) => image.size().map(f64::from),
		ImageKind::Svg(tree) => {
			let size = tree.size();
			[f64::from(size.w), f64::from(size.h)]
		},
	};
	if !(width > 0.0 && height > 0.0) {
		return Some(pixels);
	}
	let mut sx = w / width;
	let mut sy = h / height;
	let (mut tx, mut ty) = (x, y);
	if aspect.align != Align::None {
		let s = if aspect.slice { sx.max(sy) } else { sx.min(sy) };
		let ax = match aspect.align {
			Align::XMinYMin | Align::XMinYMid | Align::XMinYMax => 0.0,
			Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.0,
			_ => 0.5,
		};
		let ay = match aspect.align {
			Align::XMinYMin | Align::XMidYMin | Align::XMaxYMin => 0.0,
			Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.0,
			_ => 0.5,
		};
		tx += (w - width * s) * ax;
		ty += (h - height * s) * ay;
		sx = s;
		sy = s;
	}
	let transform = Transform::from_row(
		(sx * device_x) as f32,
		0.0,
		0.0,
		(sy * device_y) as f32,
		(tx * device_x - f64::from(bounds.x0)) as f32,
		(ty * device_y - f64::from(bounds.y0)) as f32,
	);
	if ![transform.sx, transform.sy, transform.tx, transform.ty]
		.into_iter()
		.all(f32::is_finite)
	{
		return Some(pixels);
	}
	match image {
		ImageKind::Raster(raster) => {
			if let Some((image, transform, quality)) = sample_raster(raster, rendering, transform) {
				let paint = PixmapPaint { quality, ..PixmapPaint::default() };
				pixels.draw_pixmap(0, 0, image, &paint, transform, None);
			}
		},
		ImageKind::Svg(tree) => {
			render_group(tree.root(), transform, frame, &mut pixels.as_mut());
		},
	}
	Some(pixels)
}

fn lighting(
	bounds: Bounds,
	filter_region: Bounds,
	source: View<'_>,
	scale: Vec2,
	surface: f32,
	constant: f32,
	exponent: Option<f32>,
	color: [u8; 3],
	light: LightSource,
) -> Option<Pixmap> {
	let kernel = Lighting {
		surface,
		constant,
		color: color.map(lighting_alpha),
		flat: lighting_normal(surface, [0.0; 2]),
	};
	if constant == 0.0 || color == [0; 3] {
		return fill_lighting(
			bounds,
			if exponent.is_some() {
				[0; 4]
			} else {
				[0, 0, 0, 255]
			},
		);
	}
	if exponent == Some(0.0) && !matches!(light, LightSource::Spot { .. }) {
		return fill_lighting(bounds, kernel.unfocused(1.0));
	}

	// Positions are in absolute coordinates in the scaled local raster. The
	// filter region's origin cancels when subtracting the surface position.
	match light {
		LightSource::Distant { azimuth, elevation } => {
			let (sa, ca) = azimuth.to_radians().sin_cos();
			let (se, ce) = elevation.to_radians().sin_cos();
			let light = Vec3::new(ca * ce, sa * ce, se);
			let flat = surface == 0.0 || source.available.is_empty();
			match exponent {
				None => {
					let shade = |normal: Vec3| kernel.diffuse(normal.dot(light).max(0.0), 1.0);
					if flat {
						return fill_lighting(bounds, shade(kernel.flat));
					}
					render_lighting(bounds, filter_region, source, |_, _, _, gradient| {
						shade(kernel.normal(gradient))
					})
				},
				Some(exponent) => {
					let half = (light + Vec3::Z).normalize_or_zero();
					let cutoff = kernel.specular_cutoff(exponent);
					let shade = |normal: Vec3| kernel.specular(normal.dot(half), exponent, cutoff, 1.0);
					if flat {
						return fill_lighting(bounds, shade(kernel.flat));
					}
					render_lighting(bounds, filter_region, source, |_, _, _, gradient| {
						shade(kernel.normal(gradient))
					})
				},
			}
		},
		LightSource::Point { x, y, z } => {
			let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
			let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
			kernel.positional(bounds, filter_region, source, origin, exponent, |_| 1.0)
		},
		LightSource::Spot {
			x,
			y,
			z,
			points_at_x,
			points_at_y,
			points_at_z,
			specular_exponent,
			limiting_cone_angle,
		} => {
			let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
			let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
			let target = Vec3::new(points_at_x * scale.x, points_at_y * scale.y, points_at_z * sz);
			let direction = (target - origin).normalize_or_zero();
			let cutoff = limiting_cone_angle.map_or(0.0, |a| a.to_radians().cos());
			kernel.positional(bounds, filter_region, source, origin, exponent, |light| {
				let cos = -light.dot(direction);
				if cos > 0.0 && cos >= cutoff {
					lighting_pow(cos.min(1.0), specular_exponent)
				} else {
					0.0
				}
			})
		},
	}
}

// Use the original rounded division, not a multiply by the rounded reciprocal.
const LIGHTING_ALPHA: [f32; 256] = {
	let mut values = [0.0; 256];
	let mut i = 0;
	while i < values.len() {
		values[i] = i as f32 / 255.0;
		i += 1;
	}
	values
};

#[inline]
fn lighting_alpha(alpha: u8) -> f32 {
	LIGHTING_ALPHA[usize::from(alpha)]
}

#[inline]
fn lighting_pow(base: f32, exponent: f32) -> f32 {
	// Other integer powers can round differently from a chain of products.
	if exponent == 1.0 {
		base
	} else {
		base.powf(exponent)
	}
}

#[inline]
fn lighting_normal(surface: f32, [dx, dy]: [f32; 2]) -> Vec3 {
	let (nx, ny) = (-surface * dx, -surface * dy);
	// The last term of the squared length is 1, so a positive reciprocal
	// is necessarily finite. Keep Vec3's add order and reciprocal scaling.
	let reciprocal = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
	if reciprocal > 0.0 {
		Vec3::new(nx * reciprocal, ny * reciprocal, reciprocal)
	} else {
		Vec3::ZERO
	}
}

fn lighting_pixel<const SPECULAR: bool>([r, g, b]: [u8; 3]) -> Pixel {
	[r, g, b, if SPECULAR { r.max(g).max(b) } else { 255 }]
}

fn fill_lighting(bounds: Bounds, pixel: Pixel) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	if pixel != [0; 4] {
		pixels.data_mut().as_chunks_mut::<4>().0.fill(pixel);
	}
	Some(pixels)
}

struct Lighting {
	surface:  f32,
	constant: f32,
	color:    [f32; 3],
	flat:     Vec3,
}

impl Lighting {
	#[inline]
	fn normal(&self, gradient: [f32; 2]) -> Vec3 {
		if gradient == [0.0; 2] {
			self.flat
		} else {
			lighting_normal(self.surface, gradient)
		}
	}

	#[inline]
	fn diffuse(&self, factor: f32, attenuation: f32) -> Pixel {
		lighting_pixel::<false>(
			self
				.color
				.map(|v| byte(v * factor * self.constant * attenuation)),
		)
	}

	const fn specular_cutoff(&self, exponent: f32) -> f32 {
		// (15/16)^16 < 1/2, so the sharp highlight below this dot
		// cuts off below a quarter byte even at constant 64.
		if exponent >= 256.0 && self.constant <= 64.0 {
			0.9375
		} else {
			0.0
		}
	}

	#[inline]
	fn specular(&self, dot: f32, exponent: f32, cutoff: f32, attenuation: f32) -> Pixel {
		let cutoff = if attenuation > 1.0 { 0.0 } else { cutoff };
		if dot > cutoff {
			let factor = lighting_pow(dot.min(1.0), exponent);
			lighting_pixel::<true>(
				self
					.color
					.map(|v| byte(v * factor * self.constant * attenuation)),
			)
		} else {
			[0; 4]
		}
	}

	#[inline]
	fn unfocused(&self, attenuation: f32) -> Pixel {
		// pow(x, 0) is 1 even when the surface faces away from the light.
		// Limit the intensity before tinting to preserve the light's hue.
		lighting_pixel::<true>(
			self
				.color
				.map(|v| byte(v * self.constant.min(1.0) * attenuation)),
		)
	}

	fn positional(
		&self,
		bounds: Bounds,
		filter_region: Bounds,
		source: View<'_>,
		origin: Vec3,
		exponent: Option<f32>,
		attenuation: impl Fn(Vec3) -> f32,
	) -> Option<Pixmap> {
		let direction = |x: i32, y: i32, alpha: f32| {
			let position = Vec3::new(x as f32, y as f32, alpha * self.surface);
			(origin - position).normalize_or_zero()
		};
		match exponent {
			None => render_lighting(bounds, filter_region, source, |x, y, alpha, gradient| {
				let light = direction(x, y, alpha);
				let attenuation = attenuation(light);
				if attenuation == 0.0 {
					return [0, 0, 0, 255];
				}
				self.diffuse(self.normal(gradient).dot(light).max(0.0), attenuation)
			}),
			Some(0.0) => generate(bounds, |x, y| {
				let light = direction(x, y, lighting_alpha(source.get(x, y)[3]));
				self.unfocused(attenuation(light))
			}),
			Some(exponent) => {
				let cutoff = self.specular_cutoff(exponent);
				render_lighting(bounds, filter_region, source, |x, y, alpha, gradient| {
					let light = direction(x, y, alpha);
					let attenuation = attenuation(light);
					if attenuation == 0.0 || light == Vec3::ZERO {
						return [0; 4];
					}
					let half = (light + Vec3::Z).normalize_or_zero();
					self.specular(self.normal(gradient).dot(half), exponent, cutoff, attenuation)
				})
			},
		}
	}
}

const fn lighting_inset(bounds: Bounds) -> Bounds {
	Bounds {
		x0: bounds.x0.saturating_add(1),
		y0: bounds.y0.saturating_add(1),
		x1: bounds.x1.saturating_sub(1),
		y1: bounds.y1.saturating_sub(1),
	}
}

struct LightingColumn {
	alpha: [f32; 3],
	dy:    f32,
}

impl LightingColumn {
	#[inline]
	fn new(top: Pixel, middle: Pixel, bottom: Pixel) -> Self {
		let alpha = [top[3], middle[3], bottom[3]].map(lighting_alpha);
		Self { dy: alpha[2] - alpha[0], alpha }
	}
}

fn render_lighting<F: FnMut(i32, i32, f32, [f32; 2]) -> Pixel>(
	bounds: Bounds,
	filter_region: Bounds,
	source: View<'_>,
	mut shade: F,
) -> Option<Pixmap> {
	let mut pixels = bounds.pixmap()?;
	let width = pixels.width() as usize;
	let interior = bounds
		.intersect(lighting_inset(filter_region))
		.intersect(lighting_inset(source.available));
	let rows = pixels
		.data_mut()
		.as_chunks_mut::<4>()
		.0
		.chunks_exact_mut(width);
	let alpha = |x, y| lighting_alpha(source.get(x, y)[3]);
	let border = |shade: &mut F, row: &mut [Pixel], x0, y| {
		for (i, pixel) in row.iter_mut().enumerate() {
			let x = x0 + i as i32;
			*pixel = shade(x, y, alpha(x, y), lighting_edge(filter_region, x, y, alpha));
		}
	};
	if let Some(input) = source.pixels.filter(|_| !interior.is_empty()) {
		let stride = input.width() as usize;
		let input = input.data().as_chunks::<4>().0;
		let start = pixel_index(source.bitmap, stride as u32, interior.x0 - 1, interior.y0 - 1) / 4;
		let col = (interior.x0 - bounds.x0) as usize;
		let len = (interior.x1 - interior.x0) as usize;
		for (y, row) in (bounds.y0..bounds.y1).zip(rows) {
			if !(interior.y0..interior.y1).contains(&y) {
				border(&mut shade, row, bounds.x0, y);
				continue;
			}
			let (left, row) = row.split_at_mut(col);
			let (middle, right) = row.split_at_mut(len);
			border(&mut shade, left, bounds.x0, y);
			border(&mut shade, right, interior.x1, y);

			let first = start + (y - interior.y0) as usize * stride;
			let [top, center, bottom] =
				[first, first + stride, first + 2 * stride].map(|i| &input[i..i + len + 2]);
			let mut left = LightingColumn::new(top[0], center[0], bottom[0]);
			let mut mid = LightingColumn::new(top[1], center[1], bottom[1]);
			let incoming = top[2..].iter().zip(&center[2..]).zip(&bottom[2..]);
			for ((x, out), ((t, c), b)) in (interior.x0..interior.x1).zip(middle).zip(incoming) {
				let right = LightingColumn::new(*t, *c, *b);
				let [tl, ml, bl] = left.alpha;
				let [tr, mr, br] = right.alpha;
				// Don't combine the Sobel sums in integer space: each
				// difference was taken after rounding alpha to f32.
				let gx = (tr - tl) + 2.0 * (mr - ml) + (br - bl);
				let gy = left.dy + 2.0 * mid.dy + right.dy;
				*out = shade(x, y, mid.alpha[1], [2.0 * gx / 8.0, 2.0 * gy / 8.0]);
				left = mid;
				mid = right;
			}
		}
	} else {
		for (y, row) in (bounds.y0..bounds.y1).zip(rows) {
			border(&mut shade, row, bounds.x0, y);
		}
	}
	Some(pixels)
}

fn lighting_edge(region: Bounds, x: i32, y: i32, alpha: impl Fn(i32, i32) -> f32) -> [f32; 2] {
	let left = if x > region.x0 { x - 1 } else { x };
	let right = if x < region.x1 - 1 { x + 1 } else { x };
	let top = if y > region.y0 { y - 1 } else { y };
	let bottom = if y < region.y1 - 1 { y + 1 } else { y };
	// At an edge, SVG's Sobel kernels omit the missing smoothing
	// taps and use a one-sided difference along the affected axis.
	let mut gx = 0.0;
	let mut gy = 0.0;
	for row in top..=bottom {
		gx += (if row == y { 2.0 } else { 1.0 }) * (alpha(right, row) - alpha(left, row));
	}
	for col in left..=right {
		gy += (if col == x { 2.0 } else { 1.0 }) * (alpha(col, bottom) - alpha(col, top));
	}
	[
		2.0 * gx / ((bottom - top + 2) * (right - left).max(1)) as f32,
		2.0 * gy / ((right - left + 2) * (bottom - top).max(1)) as f32,
	]
}

const LATTICE: usize = 256;
const TABLE_SIZE: usize = 2 * LATTICE + 2;
const PERLIN_OFFSET: i64 = 4096;

struct Noise {
	lattice:   [usize; TABLE_SIZE],
	/// One table per channel, on the heap: together they are 32 KiB.
	gradients: Box<[[[f64; 2]; TABLE_SIZE]]>,
}

impl Noise {
	fn new(seed: i32) -> Self {
		let mut state = Self::setup_seed(seed);
		let mut next = || {
			state = Self::random(state);
			state as usize
		};

		// Generate every channel's gradients before shuffling the shared
		// selector.
		let mut gradients = vec![[[0.0; 2]; TABLE_SIZE]; 4].into_boxed_slice();
		for channel in &mut gradients {
			for gradient in &mut channel[..LATTICE] {
				let mut coord = || ((next() % (2 * LATTICE)) as f64 - LATTICE as f64) / LATTICE as f64;
				let (x, y) = (coord(), coord());
				let length = (x * x + y * y).sqrt();
				*gradient = [x / length, y / length];
			}
		}
		let mut lattice = std::array::from_fn(|i| i & (LATTICE - 1));
		for i in (1..LATTICE).rev() {
			lattice.swap(i, next() % LATTICE);
		}
		for i in 0..LATTICE + 2 {
			lattice[LATTICE + i] = lattice[i];
			for channel in &mut gradients {
				channel[LATTICE + i] = channel[i];
			}
		}
		Self { lattice, gradients }
	}

	const fn setup_seed(seed: i32) -> i32 {
		const MAX_SEED: i32 = 2_147_483_646;
		if seed <= 0 {
			-(seed % MAX_SEED) + 1
		} else if seed > MAX_SEED {
			MAX_SEED
		} else {
			seed
		}
	}

	const fn random(seed: i32) -> i32 {
		let next = 16_807 * (seed % 127_773) - 2_836 * (seed / 127_773);
		if next <= 0 {
			next + 2_147_483_647
		} else {
			next
		}
	}

	fn sum(
		&self,
		mut axes: [NoiseAxis; 2],
		point: [f64; 2],
		octaves: u32,
		fractal: bool,
	) -> [f64; 4] {
		for (axis, coordinate) in axes.iter_mut().zip(point) {
			axis.value *= coordinate;
		}
		let mut sum = [0.0; 4];
		let mut amplitude = 1.0;
		for _ in 0..octaves {
			for (out, sample) in sum.iter_mut().zip(self.at(axes[0], axes[1])) {
				*out += amplitude * if fractal { sample } else { sample.abs() };
			}
			amplitude *= 0.5;
			for axis in &mut axes {
				axis.next_octave();
			}
		}
		sum
	}

	fn at(&self, x: NoiseAxis, y: NoiseAxis) -> [f64; 4] {
		let (x0, x1, dx) = x.lattice();
		let (y0, y1, dy) = y.lattice();
		let ix0 = self.lattice[x0];
		let ix1 = self.lattice[x1];
		let index = |x, y| self.lattice[x + y];
		let indices = [index(ix0, y0), index(ix1, y0), index(ix0, y1), index(ix1, y1)];
		let fade = |t| t * t * (3.0 - 2.0 * t);
		let tx = fade(dx);
		let ty = fade(dy);
		std::array::from_fn(|channel| {
			let g = &self.gradients[channel];
			let dot = |i: usize, x, y| {
				let [gx, gy] = g[i];
				gx * x + gy * y
			};
			let a = dot(indices[0], dx, dy);
			let b = dot(indices[1], dx - 1.0, dy);
			let c = dot(indices[2], dx, dy - 1.0);
			let d = dot(indices[3], dx - 1.0, dy - 1.0);
			let top = a + (b - a) * tx;
			let bottom = c + (d - c) * tx;
			top + (bottom - top) * ty
		})
	}
}

#[derive(Clone, Copy)]
struct NoiseAxis {
	value:  f64,
	period: i64,
	wrap:   i64,
}

impl NoiseAxis {
	fn for_primitive(frequency: [f32; 2], size: [f32; 2], stitch: bool) -> [Self; 2] {
		// As on the GPU, stitch in whole user units, or not at all if an axis is
		// empty.
		let tile = stitch
			.then(|| size.map(|extent| extent as u32))
			.filter(|tile| !tile.contains(&0));
		std::array::from_fn(|i| {
			Self::new(f64::from(frequency[i]), tile.map(|size| f64::from(size[i])))
		})
	}

	fn new(mut frequency: f64, tile: Option<f64>) -> Self {
		let Some(extent) = tile else {
			return Self { value: frequency, period: 0, wrap: 0 };
		};
		if frequency != 0.0 {
			let low = (extent * frequency).floor() / extent;
			let high = (extent * frequency).ceil() / extent;
			frequency = if low != 0.0 && frequency / low < high / frequency {
				low
			} else {
				high
			};
		}
		let period = (extent * frequency + 0.5) as i64;
		let wrap = PERLIN_OFFSET.wrapping_add(period);
		Self { value: frequency, period, wrap }
	}

	fn lattice(self) -> (usize, usize, f64) {
		const MASK: i64 = LATTICE as i64 - 1;
		let p = self.value + PERLIN_OFFSET as f64;
		let cell = p.trunc();
		let low = cell as i64;
		let high = low.wrapping_add(1);
		let index = |i: i64| {
			// Compare before masking so the stitched seam uses the first cell
			// again.
			let i = if self.period != 0 && i >= self.wrap {
				i.wrapping_sub(self.period)
			} else {
				i
			};
			(i & MASK) as usize
		};
		(index(low), index(high), p - cell)
	}

	fn next_octave(&mut self) {
		self.value *= 2.0;
		self.period = self.period.wrapping_mul(2);
		self.wrap = self.wrap.wrapping_mul(2).wrapping_sub(PERLIN_OFFSET);
	}
}

fn turbulence(
	bounds: Bounds,
	rect: Rect,
	device_scale: Vec2,
	frequency: [f32; 2],
	octaves: u32,
	seed: i32,
	stitch: bool,
	kind: TurbulenceKind,
) -> Option<Pixmap> {
	let template = NoiseAxis::for_primitive(frequency, [rect.w, rect.h], stitch);
	let fractal = kind == TurbulenceKind::FractalNoise;
	if octaves == 0 || template.iter().all(|axis| axis.value == 0.0) {
		return if fractal {
			generate(bounds, |_, _| [64, 64, 64, 128])
		} else {
			bounds.pixmap()
		};
	}
	let noise = Noise::new(seed);
	let [inv_x, inv_y] = [f64::from(device_scale.x).recip(), f64::from(device_scale.y).recip()];
	// Later octaves are below f64 precision even before quantization.
	let octaves = octaves.min(54);
	// Browsers read the lattice at the pixel center, half a user unit on
	// (Skia's noise coordinates are one-based), and premultiply before they
	// quantize. The GPU noise shader does the same.
	let byte = |value: f64| (value * 255.0 + 0.5) as u8;
	generate(bounds, |x, y| {
		let point = [(f64::from(x) + 0.5) * inv_x + 0.5, (f64::from(y) + 0.5) * inv_y + 0.5];
		let [r, g, b, a] = noise.sum(template, point, octaves, fractal).map(|s| {
			let straight = if fractal { f64::midpoint(s, 1.0) } else { s };
			straight.clamp(0.0, 1.0)
		});
		[byte(r * a), byte(g * a), byte(b * a), byte(a)]
	})
}

#[cfg(test)]
mod tests {
	use stencil_svg::{Color, ImageHrefResolver, Options, Pixels, Tree};

	use super::*;
	use crate::{RasterOptions, rasterize};

	fn svg_pixels(source: &str, options: &Options<'_>) -> Pixels {
		let tree = Tree::from_str(source, options).unwrap();
		rasterize(&tree, &RasterOptions::default()).unwrap()
	}

	fn pixel(pixels: &Pixels, x: u32, y: u32) -> Pixel {
		pixels.data[(y * pixels.width + x) as usize].0
	}

	#[test]
	fn valid_empty_and_missing_url_filters_have_different_results() {
		for url in ["#missing", "other.svg#f"] {
			let pixels = svg_pixels(
				&format!(
					r#"<svg width="12" height="4">
						<defs><filter id="empty"/></defs>
						<rect x="1" y="1" width="3" height="2" fill="red"
							filter="url(#empty)"/>
						<rect x="7" y="1" width="3" height="2" fill="red"
							filter="grayscale(1) url({url})"/>
					</svg>"#
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 2, 1), [0; 4]);
			assert_eq!(pixel(&pixels, 8, 1), [255, 0, 0, 255], "{url}");
		}
	}

	#[test]
	fn local_fe_image_uses_authored_geometry_without_fitting_its_bounds() {
		let pixels = svg_pixels(
			r##"<svg width="12" height="8">
				<defs>
					<rect id="stamp" width="4" height="4" fill="red"/>
					<filter id="f" filterUnits="userSpaceOnUse" x="4" y="2" width="6" height="4">
						<feImage href="#stamp" x="2" y="1" width="10" height="6"
							preserveAspectRatio="none"/>
					</filter>
				</defs>
				<rect width="12" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 4, 2), [255, 0, 0, 255]);
		assert_eq!(pixel(&pixels, 5, 4), [255, 0, 0, 255]);
		for (x, y) in [(3, 2), (4, 1), (6, 2), (5, 5)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn local_fe_image_uses_primitive_bounding_box_units() {
		let pixels = svg_pixels(
			r##"<svg width="12" height="8">
				<defs><rect id="stamp" width=".25" height=".5" fill="red"/></defs>
				<filter id="f" filterUnits="userSpaceOnUse" primitiveUnits="objectBoundingBox"
					x="0" y="0" width="12" height="8">
					<feImage href="#stamp" x=".25" y=".25" width=".75" height=".75"/>
				</filter>
				<rect x="4" width="8" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		for (x, y) in [(6, 2), (7, 5)] {
			assert_eq!(pixel(&pixels, x, y), [255, 0, 0, 255], "{x}, {y}");
		}
		for (x, y) in [(5, 2), (8, 2), (6, 6)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn external_fe_image_fits_its_intrinsic_size_before_clipping() {
		let options = Options {
			image_href_resolver: ImageHrefResolver {
				resolve_string: Box::new(|href, options| {
					(href == "art.svg").then(|| {
						ImageKind::Svg(Box::new(
							Tree::from_str(
								r#"<svg width="2" height="1"><rect width="2" height="1" fill="red"/></svg>"#,
								options,
							)
							.unwrap(),
						))
					})
				}),
				..ImageHrefResolver::default()
			},
			..Options::default()
		};
		let pixels = svg_pixels(
			r#"<svg width="8" height="8">
				<filter id="f" filterUnits="userSpaceOnUse" x="2" y="0" width="6" height="8">
					<feImage href="art.svg" x="0" y="0" width="8" height="8"/>
				</filter>
				<rect width="8" height="8" filter="url(#f)"/>
			</svg>"#,
			&options,
		);
		assert_eq!(pixel(&pixels, 2, 2), [255, 0, 0, 255]);
		assert_eq!(pixel(&pixels, 7, 5), [255, 0, 0, 255]);
		for (x, y) in [(1, 2), (2, 1), (2, 6)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "{x}, {y}");
		}
	}

	#[test]
	fn unavailable_and_self_referenced_images_produce_transparent_named_results() {
		for href in ["#target", "#missing", "unavailable.svg"] {
			let pixels = svg_pixels(
				&format!(
					r#"<svg width="8" height="8">
						<filter id="f">
							<feImage href="{href}" result="image"/>
							<feOffset in="image"/>
						</filter>
						<rect id="target" width="8" height="8" fill="red" filter="url(#f)"/>
					</svg>"#
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 4, 4), [0; 4], "{href}");
		}
	}

	fn primitive(rect: Rect, kind: FilterKind) -> FilterPrimitive {
		FilterPrimitive { rect, color_interpolation: SRGB, result: String::new(), kind }
	}

	fn filter(rect: Rect, primitives: Vec<FilterPrimitive>) -> Arc<Filter> {
		Arc::new(Filter { id: String::new(), rect, primitives })
	}

	fn row(pixels: &[Pixel]) -> Pixmap {
		let mut row = Pixmap::new(pixels.len() as u32, 1).unwrap();
		for (out, pixel) in row.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
			out.copy_from_slice(pixel);
		}
		row
	}

	fn apply_filters(
		filters: &[Arc<Filter>],
		source: &Pixmap,
		origin: [i32; 2],
		scale: Vec2,
		visible: Option<Rect>,
		current_color: Rgb8,
		render_group: &GroupRenderer<'_>,
	) -> Option<(Pixmap, [i32; 2])> {
		let canvas = Bounds::with_size(origin, source.width(), source.height());
		let plan = FilterPlan::new(filters, scale, visible, canvas)?;
		plan.execute(View::new(source.as_ref(), canvas, canvas), current_color, render_group)
	}

	fn execute(source: &Pixmap, kind: FilterKind) -> Pixmap {
		let rect = Rect::new(0.0, 0.0, source.width() as f32, source.height() as f32);
		apply_filters(
			&[filter(rect, vec![primitive(rect, kind)])],
			source,
			[0; 2],
			Vec2::ONE,
			None,
			Rgb8::BLACK,
			&|_, _, _, _| {},
		)
		.unwrap()
		.0
	}

	#[test]
	fn iir_impulse_is_symmetric_and_preserves_energy_within_rounding() {
		let mut source = [[0; 4]; 31];
		source[15] = [255; 4];
		let result = execute(&row(&source), FilterKind::GaussianBlur {
			input:     FilterInput::SourceGraphic,
			std_dev_x: 1.0,
			std_dev_y: 0.0,
		});
		let alpha: Vec<_> = result.data().iter().skip(3).step_by(4).copied().collect();
		assert!(alpha[..15].iter().eq(alpha[16..].iter().rev()));
		let energy: u32 = alpha.iter().copied().map(u32::from).sum();
		assert!((248..=255).contains(&energy));
	}

	#[test]
	fn reference_box_blur_starts_at_two_on_either_axis() {
		let below = f32::from_bits(2.0_f32.to_bits() - 1);
		let above = f32::from_bits(2.0_f32.to_bits() + 1);
		assert!(!uses_box_blur([below, below]));
		assert!(uses_box_blur([2.0, 0.0]));
		assert!(uses_box_blur([0.0, above]));
		assert_eq!(box_radii(2.0), [1; 5]);
	}

	fn scalar_box_round(sum: u32, width: usize) -> u8 {
		(sum as f32 * (1.0 / width as f32)).round_ties_even() as u8
	}

	#[test]
	fn box_rounding_matches_scalar_near_half_integers() {
		let widths = (1..=511)
			.step_by(2)
			.chain([4095, 8191, 16_383, 16_385, 32_767, 65_535, 65_537]);
		for width in widths {
			let kernel = BoxKernel::new(width / 2);
			for step in 0..=254 {
				let below_half = (step * width + width / 2) as u32;
				let sums = [below_half.saturating_sub(1), below_half, below_half + 1, below_half + 2]
					.map(|sum| sum.min((255 * width) as u32));
				let pixel = match kernel.rounding {
					BoxRounding::Fixed(rounding) => rounding.pixel(BoxSum::from_array(sums)),
					BoxRounding::Float(reciprocal) => {
						box_pixel_float(BoxSum::from_array(sums), reciprocal)
					},
				};
				assert_eq!(
					pixel,
					sums.map(|sum| scalar_box_round(sum, width)),
					"width {width}, sums {sums:?}"
				);
			}
		}
	}

	#[test]
	fn box_passes_match_brute_transparent_windows() {
		const WIDTH: usize = 7;
		const HEIGHT: usize = 11;
		let input: [Pixel; WIDTH * HEIGHT] = std::array::from_fn(|i| {
			if i % 7 == 0 {
				[0; 4]
			} else {
				[(i * 13) as u8, (i * 83) as u8, (i * 37) as u8, 255]
			}
		});
		for radius in [0, 1, 2, 4, 7, 11, 16, 8_192] {
			let kernel = BoxKernel::new(radius);
			let mut horizontal = [[0; 4]; WIDTH * HEIGHT];
			let mut vertical = horizontal;
			for (input, output) in input
				.as_chunks::<WIDTH>()
				.0
				.iter()
				.zip(horizontal.chunks_exact_mut(WIDTH))
			{
				box_row(input, output, kernel);
			}
			box_columns(&input, &mut vertical, &mut [BoxSum::splat(0); WIDTH], kernel);
			for y in 0..HEIGHT {
				for x in 0..WIDTH {
					let expected = |index: usize, len: usize, read: &dyn Fn(usize, usize) -> u8| {
						std::array::from_fn(|c| {
							let sum = (0..len)
								.filter(|&j| j.abs_diff(index) <= radius)
								.map(|j| u32::from(read(j, c)))
								.sum();
							scalar_box_round(sum, 2 * radius + 1)
						})
					};
					assert_eq!(
						horizontal[y * WIDTH + x],
						expected(x, WIDTH, &|j, c| input[y * WIDTH + j][c])
					);
					assert_eq!(
						vertical[y * WIDTH + x],
						expected(y, HEIGHT, &|j, c| input[j * WIDTH + x][c])
					);
				}
			}
		}
	}

	#[test]
	fn box_pass_spreads_an_impulse_evenly_across_its_width() {
		let clear = [0; 4];
		let mut input = [clear; 7];
		input[3] = [255, 0, 0, 255];
		for (radius, value) in [(1, 85), (2, 51)] {
			let mut horizontal = [clear; 7];
			let mut vertical = [clear; 7];
			let kernel = BoxKernel::new(radius);
			box_row(&input, &mut horizontal, kernel);
			box_columns(&input, &mut vertical, &mut [BoxSum::splat(0)], kernel);
			let mut expected = [clear; 7];
			expected[3 - radius..=3 + radius].fill([value, 0, 0, value]);
			assert_eq!(horizontal, expected);
			assert_eq!(vertical, expected);
			assert_eq!(horizontal.iter().map(|p| u32::from(p[3])).sum::<u32>(), 255);
		}
	}

	#[test]
	fn zero_deviation_does_not_spread_impulse_on_that_axis() {
		let mut source = Pixmap::new(13, 13).unwrap();
		source.data_mut()[(6 * 13 + 6) * 4..][..4].fill(255);
		for sigma in [1.0, 2.0] {
			for [sx, sy] in [[sigma, 0.0], [0.0, sigma]] {
				let result = execute(&source, FilterKind::GaussianBlur {
					input:     FilterInput::SourceGraphic,
					std_dev_x: sx,
					std_dev_y: sy,
				});
				let alpha = |x: usize, y: usize| result.data()[(y * 13 + x) * 4 + 3];
				assert_eq!(alpha(5, 6) > 0, sx > 0.0);
				assert_eq!(alpha(6, 5) > 0, sy > 0.0);
				for y in 0..13 {
					for x in 0..13 {
						if (sx == 0.0 && x != 6) || (sy == 0.0 && y != 6) {
							assert_eq!(alpha(x, y), 0);
						}
					}
				}
			}
		}
	}

	#[test]
	fn box_working_area_keeps_only_the_five_pass_halo() {
		let output = Bounds::with_size([5, 5], 200, 200);
		let huge = Bounds::with_size([-500, -500], 1000, 1000);
		let work = box_working_bounds(output, huge, huge, [box_radii(2.0); 2]);
		assert_eq!([work.x0, work.y0, work.x1, work.y1], [0, 0, 210, 210]);
	}

	#[test]
	fn huge_filter_region_blurs_like_a_canvas_sized_region() {
		let mut source = Pixmap::new(21, 21).unwrap();
		source.data_mut()[(10 * 21 + 10) * 4..][..4].fill(255);
		let canvas = Rect::new(0.0, 0.0, 21.0, 21.0);
		let visible = Rect::new(5.0, 5.0, 11.0, 11.0);
		for sigma in [1.0, 2.0] {
			let run = |region| {
				let blur = primitive(region, FilterKind::GaussianBlur {
					input:     FilterInput::SourceGraphic,
					std_dev_x: sigma,
					std_dev_y: sigma,
				});
				let (result, origin) = apply_filters(
					&[filter(region, vec![blur])],
					&source,
					[0; 2],
					Vec2::ONE,
					Some(visible),
					Rgb8::BLACK,
					&|_, _, _, _| {},
				)
				.unwrap();
				assert_eq!(origin, [5, 5]);
				assert_eq!((result.width(), result.height()), (11, 11));
				assert!(result.data()[(5 * 11 + 5) * 4 + 3] > 0);
				result
			};
			assert_eq!(run(Rect::new(-5000.0, -5000.0, 10000.0, 10000.0)).data(), run(canvas).data(),);
		}
	}

	#[test]
	fn matrix_operations_use_straight_color_and_premultiply_the_result() {
		let source = row(&[[128, 0, 0, 128], [64, 0, 0, 128]]);
		let run = |kind| {
			execute(&source, FilterKind::ColorMatrix { input: FilterInput::SourceGraphic, kind })
		};
		assert_eq!(run(ColorMatrixKind::LuminanceToAlpha).data(), &[0, 0, 0, 54, 0, 0, 0, 27]);
		assert_eq!(run(ColorMatrixKind::Saturate(0.0)).data(), &[27, 27, 27, 128, 14, 14, 14, 128]);
		let swap_and_fade = [
			0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
			0.5, 0.0,
		];
		assert_eq!(run(ColorMatrixKind::Matrix(swap_and_fade)).data(), &[0, 0, 64, 64, 0, 0, 32, 64]);
	}

	#[test]
	fn luminance_to_alpha_matches_chrome_weights_in_srgb() {
		let source = row(&[[20, 245, 0, 255]]);
		let result = execute(&source, FilterKind::ColorMatrix {
			input: FilterInput::SourceGraphic,
			kind:  ColorMatrixKind::LuminanceToAlpha,
		});
		// Filter Effects 1's .2126/.7152 weights would round this alpha down to
		// 179.
		assert_eq!(result.data(), &[0, 0, 0, 180]);
	}

	#[test]
	fn flood_and_scaled_offsets_preserve_clipping_and_chained_origin() {
		let rect = Rect::new(-2.0, 1.0, 6.0, 2.0);
		let flood = primitive(Rect::new(-1.0, 1.0, 1.0, 1.0), FilterKind::Flood {
			color:   Color::Rgb(Rgb8::new(200, 100, 0)),
			opacity: 0.5,
		});
		let shift = |input, dx| primitive(rect, FilterKind::Offset { input, dx, dy: 0.0 });
		let filters = [
			filter(rect, vec![flood, shift(FilterInput::Reference(String::new()), 1.0)]),
			filter(rect, vec![shift(FilterInput::SourceGraphic, -0.5)]),
		];
		let (result, origin) = apply_filters(
			&filters,
			&row(&[[0; 4]]),
			[0; 2],
			Vec2::new(2.0, 1.0),
			None,
			Rgb8::BLACK,
			&|_, _, _, _| {},
		)
		.unwrap();
		assert_eq!(origin, [-4, 1]);
		let mut expected = [[0; 4]; 24];
		expected[3..5].fill([100, 50, 0, 128]);
		assert_eq!(result.data(), expected.as_flattened());
	}

	fn compare_filter_crop(filters: &[Arc<Filter>], source: &Pixmap, crop: Rect) -> Pixmap {
		let run = |visible| {
			apply_filters(filters, source, [0; 2], Vec2::ONE, visible, Rgb8::BLACK, &|_, _, _, _| {})
				.unwrap()
		};
		let (full, origin) = run(None);
		let (cropped, cropped_origin) = run(Some(crop));
		let region = Bounds::scaled(crop, Vec2::ONE);
		assert_eq!(cropped_origin, region.origin());
		let bitmap = Bounds::with_size(origin, full.width(), full.height());
		let expected = copy_view(region, View::new(full.as_ref(), bitmap, bitmap), [0; 2]).unwrap();
		assert_eq!(cropped.data(), expected.data());
		cropped
	}

	#[test]
	fn cropped_convolution_reads_the_semantic_input_edges() {
		let colors = [
			[20, 0, 0, 255],
			[40, 0, 0, 255],
			[60, 0, 0, 255],
			[80, 0, 0, 255],
			[100, 0, 0, 255],
			[120, 0, 0, 255],
			[140, 0, 0, 255],
			[160, 0, 0, 255],
		];
		let source = row(&colors);
		let region = Rect::new(0.0, 0.0, 8.0, 1.0);
		let subregion = Rect::new(1.0, 0.0, 6.0, 1.0);
		for (edge_mode, first) in [
			(EdgeMode::None, [0; 4]),
			(EdgeMode::Duplicate, colors[1]),
			(EdgeMode::Wrap, [110, 0, 0, 255]),
			(EdgeMode::Mirror, [70, 0, 0, 255]),
		] {
			let copy = primitive(subregion, FilterKind::Offset {
				input: FilterInput::SourceGraphic,
				dx:    0.0,
				dy:    0.0,
			});
			let convolution = primitive(region, FilterKind::ConvolveMatrix {
				input: FilterInput::Reference(String::new()),
				order_x: 2,
				order_y: 1,
				kernel: vec![0.0, 1.0],
				kernel_unit_length: Some([1.5, 1.0]),
				divisor: 1.0,
				bias: 0.0,
				target_x: 1,
				target_y: 0,
				edge_mode,
				preserve_alpha: false,
			});
			let filters = [filter(region, vec![copy, convolution])];
			let left = compare_filter_crop(&filters, &source, Rect::new(0.0, 0.0, 2.0, 1.0));
			assert_eq!(&left.data()[..4], &first);
			compare_filter_crop(&filters, &source, Rect::new(5.0, 0.0, 2.0, 1.0));
		}
	}

	#[test]
	fn cropped_fanout_resolves_redefined_names_and_feeds_the_next_filter() {
		let mut colors = [[0; 4]; 24];
		colors[15] = [255, 0, 0, 255];
		colors[5] = [0, 255, 0, 255];
		let source = row(&colors);
		let region = Rect::new(0.0, 0.0, 24.0, 1.0);
		let reference = |name: &str| FilterInput::Reference(name.to_owned());
		let shift = |result: &str, input, dx| FilterPrimitive {
			result: result.to_owned(),
			..primitive(region, FilterKind::Offset { input, dx, dy: 0.0 })
		};
		let filters = [
			filter(region, vec![
				shift("tap", FilterInput::SourceGraphic, 0.0),
				shift("remote", reference("tap"), -7.5),
				shift("tap", reference("tap"), 3.0),
				shift("tail", reference("unknown"), 1.0),
				primitive(region, FilterKind::Merge {
					inputs: vec![reference("remote"), reference("tap"), reference("tail")],
				}),
			]),
			filter(region, vec![shift("", FilterInput::SourceGraphic, -4.5)]),
		];
		let cropped = compare_filter_crop(&filters, &source, Rect::new(3.0, 0.0, 3.0, 1.0));
		assert_eq!(&cropped.data()[..4], &[64, 128, 0, 192]);
		assert_eq!(&cropped.data()[4..8], &[0, 255, 0, 255]);
		assert_eq!(&cropped.data()[8..12], &[0, 128, 0, 128]);
	}

	#[test]
	fn cropped_offset_reads_an_intermediate_blur_halo() {
		let mut colors = [[0; 4]; 32];
		colors[15] = [255; 4];
		let source = row(&colors);
		let region = Rect::new(0.0, 0.0, 32.0, 1.0);
		for sigma in [1.0, 2.0] {
			let blur = primitive(region, FilterKind::GaussianBlur {
				input:     FilterInput::SourceGraphic,
				std_dev_x: sigma,
				std_dev_y: 0.0,
			});
			let offset = primitive(region, FilterKind::Offset {
				input: FilterInput::Reference(String::new()),
				dx:    -10.5,
				dy:    0.0,
			});
			let cropped = compare_filter_crop(
				&[filter(region, vec![blur, offset])],
				&source,
				Rect::new(4.0, 0.0, 2.0, 1.0),
			);
			assert!(cropped.data()[3] > 0);
			assert!(cropped.data()[7] > 0);
		}
	}

	#[test]
	fn cropped_tile_preserves_the_original_subregion_period() {
		let colors = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]];
		let source = row(&[[0; 4], colors[0], colors[1], colors[2]]);
		let region = Rect::new(0.0, 0.0, 12.0, 1.0);
		let filters = [filter(region, vec![
			primitive(Rect::new(1.0, 0.0, 3.0, 1.0), FilterKind::Offset {
				input: FilterInput::SourceGraphic,
				dx:    0.0,
				dy:    0.0,
			}),
			primitive(region, FilterKind::Tile { input: FilterInput::Reference(String::new()) }),
		])];
		let cropped = compare_filter_crop(&filters, &source, Rect::new(9.0, 0.0, 2.0, 1.0));
		assert_eq!(cropped.data(), [colors[2], colors[0]].as_flattened());
	}

	#[test]
	fn independent_flood_does_not_render_unreachable_images_or_source() {
		let region = Rect::new(0.0, 0.0, 8.0, 4.0);
		let image = primitive(region, FilterKind::Image {
			aspect:         PreserveAspectRatio::default(),
			rendering_mode: ImageRendering::default(),
			data:           FilterImageKind::Use(Box::default()),
		});
		let flood = primitive(region, FilterKind::Flood {
			color:   Color::Rgb(Rgb8::new(12, 34, 56)),
			opacity: 1.0,
		});
		let filters = [filter(region, vec![image]), filter(region, vec![flood])];
		let plan =
			FilterPlan::new(&filters, Vec2::ONE, Some(region), Bounds::scaled(region, Vec2::ONE))
				.unwrap();
		let (result, _) = plan
			.render(
				|| panic!("the terminal flood never requests SourceGraphic"),
				|_, _| unreachable!(),
				Rgb8::BLACK,
				&|_, _, _, _| panic!("the terminal flood makes the earlier image unreachable"),
			)
			.unwrap();
		assert_eq!(&result.data()[..4], &[12, 34, 56, 255]);
	}

	#[test]
	fn viewport_crop_can_fetch_source_far_outside_the_canvas() {
		let render = |width| {
			svg_pixels(
				&format!(
					r#"<svg width="{width}" height="4">
				<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="320" height="4">
					<feOffset dx="-247.5"/>
				</filter>
				<rect x="250" y="1" width="3" height="2" fill="red" filter="url(#f)"/>
			</svg>"#
				),
				&Options::default(),
			)
		};
		let (full, cropped) = (render(320), render(32));
		assert_eq!(pixel(&cropped, 3, 1), [255, 0, 0, 255]);
		for y in 0..cropped.height {
			for x in 0..cropped.width {
				assert_eq!(pixel(&cropped, x, y), pixel(&full, x, y), "({x}, {y})");
			}
		}
	}

	#[test]
	fn color_interpolation_converts_named_inputs_and_the_final_output() {
		let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
		let mut flood = primitive(rect, FilterKind::Flood {
			color:   Color::Rgb(Rgb8::new(128, 0, 0)),
			opacity: 1.0,
		});
		flood.result = "red".to_owned();
		let mut linear = primitive(rect, FilterKind::ColorMatrix {
			input: FilterInput::Reference("red".to_owned()),
			kind:  ColorMatrixKind::Matrix([
				0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
				0.0, 1.0, 0.0,
			]),
		});
		linear.color_interpolation = LinearRGB;
		let result = apply_filters(
			&[filter(rect, vec![flood, linear])],
			&row(&[[0; 4]]),
			[0; 2],
			Vec2::ONE,
			None,
			Rgb8::BLACK,
			&|_, _, _, _| {},
		)
		.unwrap()
		.0;
		assert_eq!(result.data(), &[93, 0, 0, 255]);
	}

	#[test]
	fn drop_shadow_uses_alpha_opacity_and_stays_behind_the_input() {
		let result =
			execute(&row(&[[128, 0, 0, 128], [0, 128, 0, 128], [0; 4]]), FilterKind::DropShadow {
				input:     FilterInput::SourceGraphic,
				dx:        1.0,
				dy:        0.0,
				std_dev_x: 0.0,
				std_dev_y: 0.0,
				color:     Color::Rgb(Rgb8::new(0, 0, 255)),
				opacity:   0.5,
			});
		assert_eq!(result.data(), &[128, 0, 0, 128, 0, 128, 32, 160, 0, 0, 64, 64]);
	}

	#[test]
	fn composite_in_and_arithmetic_operate_on_premultiplied_channels() {
		let rect = Rect::new(0.0, 0.0, 1.0, 1.0);
		let source = row(&[[128, 0, 0, 128]]);
		let run = |operator| {
			let flood = primitive(rect, FilterKind::Flood {
				color:   Color::Rgb(Rgb8::new(0, 0, 255)),
				opacity: 64.0 / 255.0,
			});
			let composite = primitive(rect, FilterKind::Composite {
				operator,
				input1: FilterInput::SourceGraphic,
				input2: FilterInput::Reference(String::new()),
			});
			apply_filters(
				&[filter(rect, vec![flood, composite])],
				&source,
				[0; 2],
				Vec2::ONE,
				None,
				Rgb8::BLACK,
				&|_, _, _, _| {},
			)
			.unwrap()
			.0
		};
		assert_eq!(run(CompositeOperator::In).data(), &[32, 0, 0, 32]);
		assert_eq!(run(CompositeOperator::Lighter).data(), &[128, 0, 64, 192]);
		assert_eq!(
			run(CompositeOperator::Arithmetic { k1: 0.5, k2: 0.5, k3: 0.5, k4: 16.0 / 255.0 }).data(),
			&[80, 16, 48, 128]
		);
	}

	#[test]
	fn arithmetic_composite_lanes_match_scalar_rounding() {
		let pixels = |offset| {
			let input: [Pixel; 19] = std::array::from_fn(|i| {
				let i = (i + offset) as u8;
				let alpha = i.wrapping_mul(47);
				[alpha.min(i.wrapping_mul(13)), alpha.min(i.wrapping_mul(61)), i / 2, alpha.max(i / 2)]
			});
			row(&input)
		};
		let src = pixels(3);
		let dst = pixels(11);
		let src_bounds = Bounds::with_size([-4, 0], 19, 1);
		let dst_bounds = Bounds::with_size([2, 0], 19, 1);
		let src = View::new(src.as_ref(), src_bounds, src_bounds);
		let dst = View::new(dst.as_ref(), dst_bounds, dst_bounds);
		let target = Bounds::with_size([-7, 0], 30, 1);
		let half = 0.5_f32 / 255.0;
		for [k1, k2, k3, k4] in [
			[0.63, -0.75, 1.18, 0.05],
			[-1.42, 0.23, -0.31, 1.27],
			[0.0, 0.0, 0.0, half],
			[0.0, 0.0, 0.0, f32::from_bits(half.to_bits() - 1)],
			[f32::MAX, f32::MAX, -f32::MAX, -f32::MAX],
			[f32::INFINITY, 0.71, 0.25, 0.0],
		] {
			let result =
				composite(target, src, dst, CompositeOperator::Arithmetic { k1, k2, k3, k4 }).unwrap();
			for (x, pixel) in (target.x0..target.x1).zip(result.data().as_chunks::<4>().0) {
				let s = src.get(x, 0);
				let d = dst.get(x, 0);
				let eval = |i: usize| {
					let s = f32::from(s[i]) / 255.0;
					let d = f32::from(d[i]) / 255.0;
					let v = k1 * s * d + k2 * s + k3 * d + k4;
					(v.clamp(0.0, 1.0) * 255.0).round() as u8
				};
				let alpha = eval(3);
				assert_eq!(
					*pixel,
					[eval(0).min(alpha), eval(1).min(alpha), eval(2).min(alpha), alpha],
					"x={x}, coefficients={:?}",
					[k1, k2, k3, k4]
				);
			}
		}
	}

	#[test]
	fn component_transfer_interpolates_straight_rgb_and_updates_alpha() {
		let result = execute(&row(&[[64, 32, 16, 128]]), FilterKind::ComponentTransfer {
			input:  FilterInput::SourceGraphic,
			func_r: TransferFunction::Table(vec![1.0, 0.0]),
			func_g: TransferFunction::Discrete(vec![0.1, 0.9]),
			func_b: TransferFunction::Linear { slope: 2.0, intercept: 0.0 },
			func_a: TransferFunction::Gamma { amplitude: 0.5, exponent: 1.0, offset: 0.0 },
		});
		assert_eq!(result.data(), &[32, 7, 16, 64]);
	}

	#[test]
	fn morphology_grows_and_shrinks_a_two_axis_neighborhood() {
		let mut source = Pixmap::new(5, 5).unwrap();
		source.data_mut()[48..52].copy_from_slice(&[80, 40, 0, 160]);
		let run = |image, operator| {
			execute(image, FilterKind::Morphology {
				input: FilterInput::SourceGraphic,
				operator,
				radius_x: 1.0,
				radius_y: 1.0,
			})
		};
		let grown = run(&source, MorphologyOperator::Dilate);
		let mut expected = [[0; 4]; 25];
		for start in [6, 11, 16] {
			expected[start..start + 3].fill([80, 40, 0, 160]);
		}
		assert_eq!(grown.data(), expected.as_flattened());
		assert_eq!(run(&grown, MorphologyOperator::Erode).data(), source.data());
	}

	#[test]
	fn morphology_matches_brute_rectangular_extrema_at_transparent_edges() {
		let mut pixels = Pixmap::new(15, 11).unwrap();
		for (i, p) in pixels
			.data_mut()
			.as_chunks_mut::<4>()
			.0
			.iter_mut()
			.enumerate()
		{
			let alpha = if i % 19 == 0 { 0 } else { (i * 71) as u8 };
			*p = [(i * 11) as u8, (i * 43) as u8, (i * 97) as u8, alpha].map(|v| v.min(alpha));
		}
		let bitmap = Bounds::with_size([-5, 2], 15, 11);
		let region = Bounds::with_size([-3, 4], 11, 8);
		let source = View::new(pixels.as_ref(), bitmap, region);
		for target in [Bounds::with_size([-7, 0], 19, 15), Bounds::with_size([1, 5], 5, 4)] {
			for source in [source, source.alpha_only()] {
				for operator in [MorphologyOperator::Erode, MorphologyOperator::Dilate] {
					let erode = operator == MorphologyOperator::Erode;
					for [rx, ry] in [
						[0, 0],
						[1, 0],
						[0, 1],
						[1, 1],
						[2, 0],
						[0, 3],
						[2, 3],
						[5, 4],
						[12, 3],
						[3, 12],
						[u32::MAX, 1],
						[1, u32::MAX],
					] {
						let result =
							morphology(target, source, operator, [f64::from(rx), f64::from(ry)]).unwrap();
						let (rx, ry) = (i64::from(rx), i64::from(ry));
						for y in target.y0..target.y1 {
							for x in target.x0..target.x1 {
								let (x0, x1) = (i64::from(x) - rx, i64::from(x) + rx + 1);
								let (y0, y1) = (i64::from(y) - ry, i64::from(y) + ry + 1);
								let (left, right) =
									(x0.max(i64::from(region.x0)), x1.min(i64::from(region.x1)));
								let (top, bottom) =
									(y0.max(i64::from(region.y0)), y1.min(i64::from(region.y1)));
								let mut expected = [0; 4];
								if !erode || (left == x0 && top == y0 && right == x1 && bottom == y1) {
									expected = [if erode { 255 } else { 0 }; 4];
									for iy in top..bottom {
										for ix in left..right {
											for (dst, src) in
												expected.iter_mut().zip(source.get(ix as i32, iy as i32))
											{
												*dst = if erode {
													(*dst).min(src)
												} else {
													(*dst).max(src)
												};
											}
										}
									}
								}
								let i = pixel_index(target, result.width(), x, y);
								assert_eq!(
									result.data()[i..i + 4],
									expected,
									"({x}, {y}), radius ({rx}, {ry}), erode={erode}"
								);
							}
						}
					}
				}
			}
		}
	}

	#[test]
	fn fractional_morphology_radius_rounds_to_the_nearest_pixel() {
		let clear = [0; 4];
		let red = [255, 0, 0, 255];
		let original = [clear, clear, red, clear, clear];
		let source = row(&original);
		let expanded = [clear, red, red, red, clear];
		for (radius, expected) in [(0.25, original), (0.5, expanded), (1.25, expanded)] {
			let pixels = execute(&source, FilterKind::Morphology {
				input:    FilterInput::SourceGraphic,
				operator: MorphologyOperator::Dilate,
				radius_x: radius,
				radius_y: 0.0,
			});
			assert_eq!(pixels.data(), expected.as_flattened(), "radius {radius}");
		}
	}

	#[test]
	fn zero_or_invalid_morphology_radius_preserves_even_low_intensity_input() {
		for radius in ["0", "", "-2 2", "1 2 3"] {
			let pixels = svg_pixels(
				&format!(
					r##"<svg width="8" height="8">
						<filter id="f"><feMorphology radius="{radius}"/></filter>
						<rect width="8" height="8" fill="#010203" filter="url(#f)"/>
					</svg>"##
				),
				&Options::default(),
			);
			assert_eq!(pixel(&pixels, 4, 4), [1, 2, 3, 255], "{radius}");
		}
	}

	#[test]
	fn flood_and_offsets_do_not_quantize_low_intensity_srgb_via_linear_rgb() {
		let pixels = svg_pixels(
			r##"<svg width="8" height="8">
				<filter id="f" color-interpolation-filters="linearRGB">
					<feFlood flood-color="#010203"/>
					<feOffset dx="1"/>
				</filter>
				<rect width="8" height="8" filter="url(#f)"/>
			</svg>"##,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 4, 4), [1, 2, 3, 255]);
	}

	#[test]
	fn invalid_convolve_result_is_transparent_and_can_feed_later_primitives() {
		let pixels = svg_pixels(
			r#"<svg width="12" height="4">
				<filter id="invalid">
					<feConvolveMatrix order="2" kernelMatrix="1"/>
				</filter>
				<filter id="chain">
					<feConvolveMatrix order="2" kernelMatrix="1" result="invalid"/>
					<feFlood flood-color="lime" result="paint"/>
					<feComposite in="paint" in2="invalid" operator="out"/>
				</filter>
				<rect x="1" y="1" width="3" height="2" fill="red" filter="url(#invalid)"/>
				<rect x="7" y="1" width="3" height="2" fill="red" filter="url(#chain)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 2, 1), [0; 4]);
		assert_eq!(pixel(&pixels, 8, 1), [0, 255, 0, 255]);
	}

	#[test]
	fn convolve_mirrors_pixels_beyond_the_edge_for_large_kernels() {
		let colors = [[100, 0, 0, 255], [0, 150, 0, 255], [0, 0, 200, 255]];
		let pixels = execute(&row(&colors), FilterKind::ConvolveMatrix {
			input:              FilterInput::SourceGraphic,
			order_x:            3,
			order_y:            1,
			kernel:             vec![1.0, 0.0, 0.0],
			kernel_unit_length: None,
			divisor:            1.0,
			bias:               0.0,
			target_x:           0,
			target_y:           0,
			edge_mode:          EdgeMode::Mirror,
			preserve_alpha:     false,
		});
		assert_eq!(pixels.data(), [colors[2], colors[2], colors[1]].as_flattened());
	}

	#[test]
	fn convolve_kernel_unit_length_spaces_and_interpolates_taps_per_axis() {
		let pixels = svg_pixels(
			r#"<svg width="5" height="5">
				<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="5" height="5">
					<feConvolveMatrix order="2 3" kernelMatrix="1 0 0 0 0 0" targetX="0"
						targetY="0" kernelUnitLength="2 1.25" edgeMode="none"/>
				</filter>
				<rect x="3" y="3" width="1" height="1" fill="red" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 1, 0), [128, 0, 0, 128]);
		assert_eq!(pixel(&pixels, 1, 1), [128, 0, 0, 128]);
		assert_eq!(pixel(&pixels, 1, 2), [0; 4]);
		assert_eq!(pixel(&pixels, 2, 1), [0; 4]);
	}

	#[test]
	fn convolve_preserve_alpha_uses_straight_neighborhood_colors() {
		let source = row(&[[32, 0, 0, 64], [0, 128, 0, 128]]);
		let run = |preserve_alpha| {
			execute(&source, FilterKind::ConvolveMatrix {
				input: FilterInput::SourceGraphic,
				order_x: 2,
				order_y: 1,
				kernel: vec![0.0, 1.0],
				kernel_unit_length: None,
				divisor: 1.0,
				bias: 0.0,
				target_x: 1,
				target_y: 0,
				edge_mode: EdgeMode::None,
				preserve_alpha,
			})
		};
		assert_eq!(&run(true).data()[4..8], &[64, 0, 0, 128]);
		assert_eq!(&run(false).data()[4..8], &[32, 0, 0, 64]);
	}

	#[test]
	fn spot_falloff_uses_one_for_a_negative_exponent() {
		let pixels = svg_pixels(
			r#"<svg width="2" height="1">
				<filter id="f" color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="0">
						<feSpotLight z="1" specularExponent="-1"/>
					</feDiffuseLighting>
				</filter>
				<rect width="2" height="1" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		let [r, g, b, a] = pixel(&pixels, 1, 0);
		assert_eq!((r, g, a), (g, b, 255));
		assert!(r.abs_diff(128) <= 1);
	}

	#[test]
	fn missing_light_is_transparent_not_the_unfiltered_source() {
		let pixels = svg_pixels(
			r#"<svg width="2" height="2">
				<filter id="f"><feDiffuseLighting/></filter>
				<rect width="2" height="2" fill="red" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 1, 1), [0; 4]);
	}

	#[test]
	fn zero_specular_exponent_preserves_the_tint_at_full_strength() {
		let pixels = svg_pixels(
			r#"<svg width="3" height="3">
				<filter id="f" color-interpolation-filters="sRGB">
					<feSpecularLighting lighting-color="seagreen" specularConstant="5" specularExponent="0">
						<feDistantLight elevation="-90"/>
					</feSpecularLighting>
				</filter>
				<rect width="3" height="3" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert_eq!(pixel(&pixels, 1, 1), [46, 139, 87, 139]);
	}

	#[test]
	fn lighting_at_scale_two_matches_the_same_scene_in_raster_coordinates() {
		let tree = Tree::from_str(
			r#"<svg width="12" height="10">
				<filter id="f" filterUnits="userSpaceOnUse" x="1" y="1" width="10" height="8"
					color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="3">
						<feSpotLight x="5" y="4" z="6" pointsAtX="7" pointsAtY="6" pointsAtZ="1"/>
					</feDiffuseLighting>
				</filter>
				<rect x="3" y="3" width="6" height="4" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		)
		.unwrap();
		let actual = rasterize(&tree, &RasterOptions {
			target: crate::Target::Scale(2.0),
			..RasterOptions::default()
		})
		.unwrap();
		let expected = svg_pixels(
			r#"<svg width="24" height="20">
				<filter id="f" filterUnits="userSpaceOnUse" x="2" y="2" width="20" height="16"
					color-interpolation-filters="sRGB">
					<feDiffuseLighting surfaceScale="3">
						<feSpotLight x="10" y="8" z="12" pointsAtX="14" pointsAtY="12" pointsAtZ="2"/>
					</feDiffuseLighting>
				</filter>
				<rect x="6" y="6" width="12" height="8" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		assert!(pixel(&expected, 10, 8)[0] > 0);
		assert_eq!(actual.data, expected.data);
	}

	#[test]
	fn specialized_lighting_matches_per_pixel_formulas() {
		fn reference(
			bounds: Bounds,
			region: Bounds,
			source: View<'_>,
			scale: Vec2,
			surface: f32,
			constant: f32,
			exponent: Option<f32>,
			color: [u8; 3],
			light: LightSource,
		) -> Pixmap {
			let alpha = |x, y| f32::from(source.get(x, y)[3]) / 255.0;
			let color = color.map(|v| f32::from(v) / 255.0);
			generate(bounds, |x, y| {
				let sz = scale.x.hypot(scale.y) / std::f32::consts::SQRT_2;
				let position = Vec3::new(x as f32, y as f32, alpha(x, y) * surface);
				let (l, attenuation) = match light {
					LightSource::Distant { azimuth, elevation } => {
						let (sa, ca) = azimuth.to_radians().sin_cos();
						let (se, ce) = elevation.to_radians().sin_cos();
						(Vec3::new(ca * ce, sa * ce, se), 1.0)
					},
					LightSource::Point { x, y, z } => {
						let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
						((origin - position).normalize_or_zero(), 1.0)
					},
					LightSource::Spot {
						x,
						y,
						z,
						points_at_x,
						points_at_y,
						points_at_z,
						specular_exponent,
						limiting_cone_angle,
					} => {
						let origin = Vec3::new(x * scale.x, y * scale.y, z * sz);
						let target =
							Vec3::new(points_at_x * scale.x, points_at_y * scale.y, points_at_z * sz);
						let l = (origin - position).normalize_or_zero();
						let cos = -l.dot((target - origin).normalize_or_zero());
						let cutoff = limiting_cone_angle.map_or(0.0, |a| a.to_radians().cos());
						let attenuation = if cos > 0.0 && cos >= cutoff {
							cos.min(1.0).powf(specular_exponent)
						} else {
							0.0
						};
						(l, attenuation)
					},
				};
				let [r, g, b] = if exponent == Some(0.0) {
					color.map(|v| byte(v * constant.min(1.0) * attenuation))
				} else {
					let left = if x > region.x0 { x - 1 } else { x };
					let right = if x < region.x1 - 1 { x + 1 } else { x };
					let top = if y > region.y0 { y - 1 } else { y };
					let bottom = if y < region.y1 - 1 { y + 1 } else { y };
					let mut gx = 0.0;
					let mut gy = 0.0;
					for row in top..=bottom {
						gx += (if row == y { 2.0 } else { 1.0 }) * (alpha(right, row) - alpha(left, row));
					}
					for col in left..=right {
						gy += (if col == x { 2.0 } else { 1.0 }) * (alpha(col, bottom) - alpha(col, top));
					}
					let dx = 2.0 * gx / ((bottom - top + 2) * (right - left).max(1)) as f32;
					let dy = 2.0 * gy / ((right - left + 2) * (bottom - top).max(1)) as f32;
					let normal = Vec3::new(-surface * dx, -surface * dy, 1.0).normalize_or_zero();
					let factor = if let Some(exponent) = exponent {
						let dot = normal.dot((l + Vec3::Z).normalize_or_zero());
						if dot > 0.0 && l != Vec3::ZERO {
							dot.min(1.0).powf(exponent)
						} else {
							0.0
						}
					} else {
						normal.dot(l).max(0.0)
					};
					color.map(|v| byte(v * factor * constant * attenuation))
				};
				[
					r,
					g,
					b,
					if exponent.is_some() {
						r.max(g).max(b)
					} else {
						255
					},
				]
			})
			.unwrap()
		}

		let lights = [
			LightSource::Distant { azimuth: 125.0, elevation: 25.0 },
			LightSource::Point { x: 0.0, y: 8.0, z: 2.5 },
			LightSource::Spot {
				x:                   -0.5,
				y:                   8.0,
				z:                   4.0,
				points_at_x:         1.0,
				points_at_y:         6.0,
				points_at_z:         0.0,
				specular_exponent:   2.25,
				limiting_cone_angle: Some(36.0),
			},
		];
		let scale = Vec2::new(1.25, 0.75);
		let color = [211, 73, 137];
		for (width, height) in [(7, 6), (2, 5), (5, 1), (1, 1)] {
			let region = Bounds::with_size([-3, 3], width, height);
			let mut pixmap = region.pixmap().unwrap();
			for (i, pixel) in pixmap
				.data_mut()
				.as_chunks_mut::<4>()
				.0
				.iter_mut()
				.enumerate()
			{
				let (x, y) = (i % width as usize, i / width as usize);
				pixel[3] = if (2..=4).contains(&x) && (2..=4).contains(&y) {
					71
				} else {
					(37 * i + 19 * y) as u8
				};
			}
			let clipped = Bounds { x0: region.x0 + 1, y1: region.y1 - 1, ..region };
			for (bounds, source) in [
				(region, View::new(pixmap.as_ref(), region, region)),
				(region, View::new(pixmap.as_ref(), region, clipped).alpha_only()),
				(clipped, View::new(pixmap.as_ref(), region, region)),
			] {
				if bounds.is_empty() {
					continue;
				}
				for light in lights {
					for exponent in [None, Some(0.0), Some(1.0), Some(10.0), Some(256.0)] {
						for surface in [-2.75, 0.0, 3.25] {
							let constant = 5.0;
							let actual = lighting(
								bounds, region, source, scale, surface, constant, exponent, color, light,
							)
							.unwrap();
							let expected = reference(
								bounds, region, source, scale, surface, constant, exponent, color, light,
							);
							assert_eq!(
								actual.data(),
								expected.data(),
								"{width}×{height}, {light:?}, exponent {exponent:?}, surface {surface}",
							);
						}
					}
				}
			}
		}
	}

	#[test]
	fn rotated_diffuse_lighting_covers_the_rect_in_its_local_frame() {
		let pixels = svg_pixels(
			r#"<svg width="36" height="36">
				<filter id="f">
					<feDiffuseLighting><feDistantLight elevation="45"/></feDiffuseLighting>
				</filter>
				<rect x="10" y="12" width="16" height="12"
					transform="rotate(45 18 18)" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		for y in 0..36 {
			for x in 0..36 {
				let (dx, dy) = (x as f32 + 0.5 - 18.0, y as f32 + 0.5 - 18.0);
				let (u, v) = (
					(dx + dy) * std::f32::consts::FRAC_1_SQRT_2,
					(dy - dx) * std::f32::consts::FRAC_1_SQRT_2,
				);
				if u.abs() < 8.0 && v.abs() < 6.0 {
					assert_ne!(pixel(&pixels, x, y)[3], 0, "missing light at ({x}, {y})");
				}
			}
		}
	}

	#[test]
	fn perlin_seed_and_random_sequence_match_svg_reference() {
		for (seed, expected) in [
			(0, 1),
			(1, 1),
			(-1, 2),
			(-20, 21),
			(20, 20),
			(i32::MAX, i32::MAX - 1),
			(i32::MAX - 1, i32::MAX - 1),
			(-i32::MAX, 2),
		] {
			assert_eq!(Noise::setup_seed(seed), expected);
		}
		let mut seed = 1;
		for expected in [16_807, 282_475_249, 1_622_650_073, 984_943_658, 1_144_108_930] {
			seed = Noise::random(seed);
			assert_eq!(seed, expected);
		}
	}

	#[test]
	fn perlin_tables_match_svg_reference() {
		let cases = [
			(0, [190, 142, 200, 122, 63, 159, 188, 173], [240, 190, 142], [
				[0.9959903964832638, -0.08946021525298777],
				[0.18226100971715328, -0.9832501840004322],
				[-0.8298136384319196, -0.5580406127446097],
			]),
			(20, [0, 96, 157, 7, 237, 138, 81, 28], [16, 0, 96], [
				[0.27472112789737807, -0.9615239476408232],
				[0.003921538473484071, 0.9999923107384381],
				[-0.6559562201683535, -0.7547989382759137],
			]),
			(-20, [0, 172, 231, 49, 221, 101, 114, 177], [190, 0, 172], [
				[-0.3608626217264398, 0.932618983422877],
				[-0.7252497186667073, -0.6884859080430493],
				[-0.7884622658209867, -0.6150831288341728],
			]),
		];
		for (seed, head, tail, gradients) in cases {
			let noise = Noise::new(seed);
			assert_eq!(noise.lattice[..8], head);
			assert_eq!([noise.lattice[255], noise.lattice[256], noise.lattice[513]], tail);
			for (actual, expected) in
				[noise.gradients[0][0], noise.gradients[3][255], noise.gradients[1][256]]
					.into_iter()
					.zip(gradients)
			{
				for (a, b) in actual.into_iter().zip(expected) {
					assert!((a - b).abs() < 1e-15, "seed {seed}: {a} != {b}");
				}
			}
		}
	}

	#[test]
	fn perlin_selects_gradients_with_two_lattice_lookups() {
		let mut noise = Noise {
			lattice:   std::array::from_fn(|i| i),
			gradients: vec![[[0.0, 1.0]; TABLE_SIZE]; 4].into_boxed_slice(),
		};
		noise.lattice.swap(1, 3);
		for gradients in &mut noise.gradients {
			gradients[1] = [-1.0, 0.0];
		}
		let x = NoiseAxis::new(0.25, None);
		let y = NoiseAxis::new(0.0, None);
		assert_eq!(noise.at(x, y), [0.1171875; 4]);
	}

	#[test]
	fn turbulence_sums_match_reference_values() {
		let tile = Some([120.0, 120.0]);
		let cases = [
			(0, [75.0, 120.0], [0.05, 0.05], 1, false, None, [
				0.139281561812,
				0.0323145895032,
				0.0172355822885,
				0.105386300493,
			]),
			(0, [130.25, 70.5], [0.05, 0.05], 1, false, None, [
				0.175368852457,
				0.0588252207322,
				0.0357696043706,
				0.0671541387014,
			]),
			(0, [75.0, 120.0], [0.1, 0.1], 1, true, None, [
				-0.0308332875369,
				0.18795011745,
				-0.108484453973,
				0.392661465615,
			]),
			(0, [75.0, 120.0], [0.05, 0.01], 3, false, None, [
				0.297984148813,
				0.276848425672,
				0.332867368351,
				0.365584098324,
			]),
			(20, [75.0, 120.0], [0.05, 0.05], 1, false, None, [
				0.127520780551,
				0.296033333474,
				0.137208637634,
				0.275120267929,
			]),
			(-20, [75.0, 120.0], [0.05, 0.05], 2, true, None, [
				-0.0839579603025,
				0.142476505255,
				-0.028972442287,
				0.276914403214,
			]),
			(0, [75.0, 120.0], [0.03, 0.03], 2, false, tile, [
				0.0154785218173,
				0.017999496937,
				0.195838677605,
				0.309870967251,
			]),
			(0, [159.0, 45.0], [0.03, 0.03], 2, true, tile, [
				0.000762851728914,
				0.218416852003,
				-0.216139409556,
				0.454469699289,
			]),
			(0, [125.0, 155.0], [0.03, 0.03], 1, false, tile, [
				0.0824376261781,
				0.0660270804804,
				0.153674297534,
				0.0408914042614,
			]),
			(0, [41.0, 41.0], [0.03, 0.03], 3, true, tile, [
				-0.0152501486852,
				0.240193416691,
				0.00494548899226,
				0.302056386548,
			]),
			(20, [150.5, 60.25], [0.07, 0.07], 2, false, Some([100.0, 50.0]), [
				0.386990049907,
				0.311080581255,
				0.428641719395,
				0.445261886035,
			]),
			(0, [0.0, 0.0], [0.05, 0.05], 1, false, None, [0.0; 4]),
			(0, [-12.5, 3.75], [0.05, 0.05], 2, true, None, [
				0.0428625035603,
				0.479952172192,
				-0.178538687263,
				-0.278472020199,
			]),
		];
		for (seed, point, frequencies, octaves, fractal, tile, expected) in cases {
			let axes =
				std::array::from_fn(|i| NoiseAxis::new(frequencies[i], tile.map(|size| size[i])));
			let sum = Noise::new(seed).sum(axes, point, octaves, fractal);
			for (a, b) in sum.into_iter().zip(expected) {
				assert!((a - b).abs() < 1e-9, "seed {seed}, point {point:?}: {a} != {b}");
			}
		}
	}

	#[test]
	fn perlin_truncates_negative_cells_and_adjusts_subcell_tiles() {
		assert_eq!(NoiseAxis::new(-4096.25, None).lattice(), (0, 1, -0.25));
		let adjusted = NoiseAxis::new(0.1, Some(8.0));
		assert_eq!((adjusted.value, adjusted.period, adjusted.wrap), (0.125, 1, 4097));

		let mut stitched = NoiseAxis::new(0.03, Some(120.0));
		assert_eq!((stitched.value, stitched.period, stitched.wrap), (1.0 / 30.0, 4, 4100));
		stitched.value = 3.75;
		assert_eq!(stitched.lattice(), (3, 0, 0.75));
		stitched.next_octave();
		assert_eq!((stitched.period, stitched.wrap), (8, 4104));
		assert_eq!(stitched.lattice(), (7, 0, 0.5));
	}

	#[test]
	fn stitch_tile_uses_whole_user_units() {
		let frequency = 0.03_f32;
		let setup = |size| {
			NoiseAxis::for_primitive([frequency; 2], size, true)
				.map(|axis| (axis.value, axis.period, axis.wrap))
		};
		assert_eq!(setup([120.7, 120.2]), setup([120.0, 120.0]));
		assert_eq!(setup([120.7, 0.2]), [(f64::from(frequency), 0, 0); 2]);
	}

	#[test]
	fn stitched_turbulence_repeats_one_tile_later() {
		let noise = Noise::new(0);
		let axes = [NoiseAxis::new(0.03, Some(120.0)); 2];
		assert_eq!(noise.sum(axes, [45.0, 70.0], 3, true), noise.sum(axes, [165.0, 190.0], 3, true));
	}

	#[test]
	fn turbulence_with_no_octaves_or_frequency_returns_the_zero_sum() {
		let bounds = Bounds::with_size([1, 2], 1, 1);
		let rect = Rect::new(1.0, 2.0, 1.0, 1.0);
		for (frequency, octaves) in [([0.25, 0.25], 0), ([0.0, 0.0], 3)] {
			for (kind, expected) in [
				(TurbulenceKind::Turbulence, [0; 4]),
				(TurbulenceKind::FractalNoise, [64, 64, 64, 128]),
			] {
				let pixels =
					turbulence(bounds, rect, Vec2::ONE, frequency, octaves, 0, true, kind).unwrap();
				assert_eq!(pixels.data(), &expected);
			}
		}
	}

	#[test]
	fn turbulence_reads_the_lattice_where_chrome_does() {
		let pixels = svg_pixels(
			r#"<svg width="200" height="200">
				<filter id="f"><feTurbulence baseFrequency="0.05 0.05"/></filter>
				<rect x="50" y="50" width="100" height="100" filter="url(#f)"/>
			</svg>"#,
			&Options::default(),
		);
		// Alpha of Chrome's render of this document: the pixel center, half a
		// user unit on.
		for (x, y, alpha) in
			[(50, 50, 21), (149, 149, 21), (90, 90, 88), (64, 133, 103), (60, 60, 5), (140, 140, 4)]
		{
			assert_eq!(pixel(&pixels, x, y)[3], alpha, "pixel ({x}, {y})");
		}
		for (x, y, color) in
			[(50, 50, [9, 12, 12, 21]), (149, 149, [9, 11, 10, 21]), (100, 100, [5, 5, 5, 18])]
		{
			assert_eq!(pixel(&pixels, x, y), color, "premultiplied pixel ({x}, {y})");
		}
		for (x, y) in [(160, 41), (41, 160)] {
			assert_eq!(pixel(&pixels, x, y), [0; 4], "pixel ({x}, {y})");
		}
	}
}
