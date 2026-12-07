//! SVG paint, filter and compositing helpers for retained drawings and live
//! painters.

use std::sync::{Arc, LazyLock};

use stencil_color::{Rgb8, Rgba};
use stencil_gfx::{
	BlendMode, Edges, FillRule, Filter, Gradient, Layer, Paint, Path, PathBuilder, PreparedStroke,
	Radii, Scene, Spread, Stop,
};
use stencil_math::{Affine2, Rect, Vec2};
use stencil_svg::{
	self as svg, Color, ColorMatrixKind, FilterKind, ShapeRendering, SpreadMethod, TransferFunction,
	eval::{Blend, GradientKind, rect_transform},
};

use super::rgba;

static UNIT_RECT: LazyLock<Path> =
	LazyLock::new(|| PathBuilder::from_rect(Rect::new(0.0, 0.0, 1.0, 1.0)).expect("unit rectangle"));

/// Selects edge sampling for an SVG shape rendering hint.
pub const fn edges(mode: ShapeRendering) -> Edges {
	match mode {
		ShapeRendering::CrispEdges | ShapeRendering::OptimizeSpeed => Edges::Crisp,
		ShapeRendering::GeometricPrecision => Edges::Smooth,
	}
}

/// Converts the way SVG extends a gradient beyond its stops.
pub const fn spread(method: SpreadMethod) -> Spread {
	match method {
		SpreadMethod::Pad => Spread::Pad,
		SpreadMethod::Repeat => Spread::Repeat,
		SpreadMethod::Reflect => Spread::Reflect,
	}
}

/// Converts an SVG blend mode if the scene supports it.
pub const fn blend_mode(mode: svg::BlendMode) -> Option<BlendMode> {
	match mode {
		svg::BlendMode::Normal => Some(BlendMode::Normal),
		svg::BlendMode::PlusLighter => Some(BlendMode::Plus),
		svg::BlendMode::Multiply => Some(BlendMode::Multiply),
		svg::BlendMode::Screen => Some(BlendMode::Screen),
		_ => None,
	}
}

/// Converts an evaluator blend, falling back to normal for unsupported modes.
pub const fn eval_blend(blend: Blend) -> BlendMode {
	match blend {
		Blend::Standard(mode) => match blend_mode(mode) {
			Some(mode) => mode,
			None => BlendMode::Normal,
		},
		Blend::PlusLighter => BlendMode::Plus,
	}
}

/// Builds a scene gradient from resolved geometry and stops.
pub fn gradient_paint(
	transform: Affine2,
	kind: GradientKind,
	spread: Spread,
	stops: Arc<[Stop]>,
) -> Paint {
	let gradient = match kind {
		GradientKind::Linear(start, end) => Gradient::linear(transform, start, end, spread, stops),
		GradientKind::Radial { center, radius, focus, fr } => {
			Gradient::radial(transform, center, radius, focus, fr, spread, stops)
		},
	};
	Paint::Gradient(Arc::new(gradient))
}

/// Converts an SVG color matrix or a predefined channel transformation.
pub fn color_matrix(kind: &ColorMatrixKind) -> Filter {
	match kind {
		ColorMatrixKind::Matrix(m) => {
			let (rows, _) = m.as_chunks::<5>();
			Filter::ColorMatrix(rows.try_into().unwrap())
		},
		ColorMatrixKind::Saturate(s) => Filter::Saturate(*s),
		ColorMatrixKind::LuminanceToAlpha => Filter::LuminanceToAlpha,
		ColorMatrixKind::HueRotate(degrees) => {
			let (s, c) = degrees.to_radians().sin_cos();
			Filter::ColorMatrix([
				[
					0.213 + 0.787 * c - 0.213 * s,
					0.715 - 0.715 * c - 0.715 * s,
					0.072 - 0.072 * c + 0.928 * s,
					0.0,
					0.0,
				],
				[
					0.213 - 0.213 * c + 0.143 * s,
					0.715 + 0.285 * c + 0.140 * s,
					0.072 - 0.072 * c - 0.283 * s,
					0.0,
					0.0,
				],
				[
					0.213 - 0.213 * c - 0.787 * s,
					0.715 - 0.715 * c + 0.715 * s,
					0.072 + 0.928 * c + 0.072 * s,
					0.0,
					0.0,
				],
				[0.0, 0.0, 0.0, 1.0, 0.0],
			])
		},
	}
}

/// Builds a color matrix for a non-identity transfer with only linear or
/// identity channels.
pub fn linear_transfer_filter(
	r: &TransferFunction,
	g: &TransferFunction,
	b: &TransferFunction,
	a: &TransferFunction,
) -> Option<Filter> {
	let mut matrix = [[0.0; 5]; 4];
	let mut changed = false;
	for (i, function) in [r, g, b, a].into_iter().enumerate() {
		let (slope, intercept) = match *function {
			TransferFunction::Identity => (1.0, 0.0),
			TransferFunction::Linear { slope, intercept } => (slope, intercept),
			_ => return None,
		};
		matrix[i][i] = slope;
		matrix[i][4] = intercept;
		changed |= slope != 1.0 || intercept != 0.0;
	}
	changed.then_some(Filter::ColorMatrix(matrix))
}

/// Lowers a supported SVG operation and reports whether its shadow uses
/// `currentColor`.
///
/// Callers handle input selection, color space and clipping. An identity
/// component transfer needs no filter.
pub fn filter_primitive(kind: &FilterKind) -> Option<(Filter, bool)> {
	Some(match kind {
		FilterKind::GaussianBlur { std_dev_x, std_dev_y, .. }
			if *std_dev_x >= 0.0 && (std_dev_x - std_dev_y).abs() < 1e-3 =>
		{
			(Filter::Blur(*std_dev_x), false)
		},
		FilterKind::DropShadow { dx, dy, std_dev_x, std_dev_y, color, opacity, .. }
			if (std_dev_x - std_dev_y).abs() < 1e-3 =>
		{
			(
				Filter::DropShadow {
					offset: Vec2::new(*dx, *dy),
					sigma:  *std_dev_x,
					color:  rgba(color.resolve(Rgb8::BLACK), *opacity),
				},
				matches!(color, Color::Current),
			)
		},
		FilterKind::ColorMatrix { kind, .. } => (color_matrix(kind), false),
		FilterKind::ComponentTransfer { func_r, func_g, func_b, func_a, .. } => {
			(linear_transfer_filter(func_r, func_g, func_b, func_a)?, false)
		},
		_ => return None,
	})
}

/// Lowers an evaluator CSS filter primitive, skipping inactive shorthand
/// effects.
pub fn css_filter(kind: &FilterKind) -> Option<Filter> {
	let active = match kind {
		FilterKind::GaussianBlur { std_dev_x, .. } => *std_dev_x > 0.0,
		FilterKind::DropShadow { opacity, .. } => *opacity > 0.0,
		FilterKind::ColorMatrix { kind: ColorMatrixKind::Saturate(amount), .. } => *amount != 1.0,
		FilterKind::ColorMatrix { kind: ColorMatrixKind::HueRotate(degrees), .. } => {
			let degrees = degrees % 360.0;
			return (degrees != 0.0).then(|| color_matrix(&ColorMatrixKind::HueRotate(degrees)));
		},
		_ => true,
	};
	if !active {
		return None;
	}
	filter_primitive(kind).map(|(filter, _)| filter)
}

/// Scales spatial filter radii and maps shadow offsets into layer coordinates.
pub fn scale_filter(filter: &Filter, scale: f32, map_offset: impl FnOnce(Vec2) -> Vec2) -> Filter {
	match *filter {
		Filter::Blur(sigma) => Filter::Blur(sigma * scale),
		Filter::DropShadow { offset, sigma, color } => {
			Filter::DropShadow { offset: map_offset(offset), sigma: sigma * scale, color }
		},
		_ => filter.clone(),
	}
}

/// Draws a prepared stroke or, if absent, fills the path with the given rule.
pub fn draw_outlined(
	scene: &mut Scene,
	path: &Path,
	rule: FillRule,
	stroke: Option<&PreparedStroke>,
	transform: Affine2,
	paint: &Paint,
	edges: Edges,
) {
	if let Some(stroke) = stroke {
		scene.stroke_prepared_edges(path, stroke, transform, paint, edges);
	} else {
		scene.fill_path_edges(path, rule, transform, paint, edges);
	}
}

/// Begins a destination-in mask over the full source bounds, optionally
/// converting luminance to alpha.
///
/// Close it with [`Scene::pop_layer`] after drawing the mask and any nested
/// parents.
pub fn push_mask(scene: &mut Scene, bounds: Rect, luminance: bool) {
	let mut layer = Layer::new(bounds);
	layer.blend = BlendMode::DestinationIn;
	if luminance {
		layer.filters.push(Filter::LuminanceToAlpha);
	}
	scene.push_layer(layer);
}

/// Draws a mask or clip silhouette, including nested masks, over the full
/// source bounds so transparent pixels also erase.
pub fn with_mask(scene: &mut Scene, bounds: Rect, luminance: bool, draw: impl FnOnce(&mut Scene)) {
	push_mask(scene, bounds, luminance);
	draw(scene);
	scene.pop_layer();
}

/// Pushes the mask region's retained outline or a transformed unit square until
/// [`Scene::pop_clip`].
pub fn push_region(scene: &mut Scene, path: Option<&Path>, transform: Affine2) {
	scene.push_path_clip(path.unwrap_or_else(|| &UNIT_RECT), FillRule::NonZero, transform);
}

/// Limits drawing to a mask region until its callback returns.
pub fn with_region(
	scene: &mut Scene,
	path: Option<&Path>,
	transform: Affine2,
	draw: impl FnOnce(&mut Scene),
) {
	push_region(scene, path, transform);
	draw(scene);
	scene.pop_clip();
}

/// Pushes a transformed viewport clip, using a path only when the rectangle is
/// not axis aligned.
pub fn push_rect_clip(scene: &mut Scene, rect: Rect, transform: Affine2) {
	if transform == Affine2::IDENTITY {
		scene.push_clip(rect, Radii::ZERO);
	} else if transform.matrix2.x_axis.y.abs() < 1e-6 && transform.matrix2.y_axis.x.abs() < 1e-6 {
		scene.push_clip(rect.transform(&transform), Radii::ZERO);
	} else {
		push_region(scene, None, transform * rect_transform(rect));
	}
}

/// The geometry and opacity of a pattern fill or stroke, before repeating its
/// tile.
pub struct Pattern<'a> {
	/// Bounds of the visible coverage in scene coordinates, which limit the
	/// output layer.
	pub bounds:    Rect,
	/// Bounds of the visible coverage in pattern coordinates, which limit the
	/// tile count.
	pub coverage:  Rect,
	/// The first tile's rectangle in pattern coordinates, defining the
	/// repetition origin and step.
	pub tile:      Rect,
	/// Maps pattern coordinates into the scene.
	pub transform: Affine2,
	/// Opacity applied to the tiled result after coverage masking.
	pub opacity:   f32,
	/// Optional retained origin-relative clip, reused for every tile instead of
	/// rebuilding its outline.
	pub tile_clip: Option<&'a Path>,
}

impl<'a> Pattern<'a> {
	/// Opens a tiled pattern layer, allowing callers that own the scene in their
	/// own state to emit tiles between scene borrows.
	pub fn begin(self, scene: &mut Scene) -> Option<Tiles<'a>> {
		if self.coverage.is_empty() || self.tile.is_empty() {
			return None;
		}
		let x0 = ((self.coverage.x - self.tile.x) / self.tile.w).floor() as i64;
		let y0 = ((self.coverage.y - self.tile.y) / self.tile.h).floor() as i64;
		let x1 = ((self.coverage.right() - self.tile.x) / self.tile.w).ceil() as i64;
		let y1 = ((self.coverage.bottom() - self.tile.y) / self.tile.h).ceil() as i64;
		let mut layer = Layer::new(self.bounds);
		layer.opacity = self.opacity;
		scene.push_layer(layer);
		Some(Tiles { pattern: self, indices: [x0, y0, x1, y1] })
	}
}

/// An open pattern layer, with its visible tile placements and final coverage
/// mask.
#[must_use = "finish the tiles to close the pattern layer"]
pub struct Tiles<'a> {
	pattern: Pattern<'a>,
	indices: [i64; 4],
}

impl Tiles<'_> {
	/// Returns the affine placements of visible tiles in row-major paint order.
	pub fn placements(&self) -> impl Iterator<Item = Affine2> + '_ {
		let [x0, y0, x1, y1] = self.indices;
		let step = Vec2::from(self.pattern.tile.size());
		let origin = self.pattern.tile.origin();
		let transform = self.pattern.transform;
		(y0..y1).flat_map(move |y| {
			(x0..x1).map(move |x| {
				let offset = origin + step * Vec2::new(x as f32, y as f32);
				transform * Affine2::from_translation(offset)
			})
		})
	}

	/// Pushes a tile's clip and returns its origin-relative rectangle for
	/// content culling.
	pub fn push_clip(&self, scene: &mut Scene, placement: Affine2) -> Rect {
		let clip = Rect::from_origin_size(Vec2::ZERO, self.pattern.tile.size());
		if let Some(path) = self.pattern.tile_clip {
			scene.push_path_clip(path, FillRule::NonZero, placement);
		} else {
			push_rect_clip(scene, clip, placement);
		}
		clip
	}

	/// Masks the repeated tiles to an opaque fill or stroke silhouette and
	/// closes the pattern layer.
	pub fn finish(self, scene: &mut Scene, draw_coverage: impl FnOnce(&mut Scene, &Paint)) {
		with_mask(scene, self.pattern.bounds, false, |scene| {
			draw_coverage(scene, &Paint::Solid(Rgba::WHITE));
		});
		scene.pop_layer();
	}
}

/// Emits clipped pattern tiles through a content callback, then masks them to
/// the caller's fill or stroke coverage.
pub fn draw_pattern(
	scene: &mut Scene,
	pattern: Pattern<'_>,
	mut draw_tile: impl FnMut(&mut Scene, Affine2, Rect),
	draw_coverage: impl FnOnce(&mut Scene, &Paint),
) {
	let Some(tiles) = pattern.begin(scene) else {
		return;
	};
	for placement in tiles.placements() {
		let clip = tiles.push_clip(scene, placement);
		draw_tile(scene, placement, clip);
		scene.pop_clip();
	}
	tiles.finish(scene, draw_coverage);
}
