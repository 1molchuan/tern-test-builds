//! Draw traversal, compositing, and the private CPU geometry backend.

use std::sync::Arc;

use bytemuck::cast_slice;
use parking_lot::Mutex;
use stencil_color::{Rgb8, linear_to_srgb, srgb_to_linear};
use stencil_math::{Affine2, Rect, Vec2};
use stencil_path::{FillRule, Path, Seg, StrokeStyle};
use stencil_svg::{
	BaseGradient, BlendMode, ClipPath, ColorInterpolation, Fill, FilterKind, Group, ImageKind,
	ImageNode, ImageRendering, Mask as SvgMask, MaskType, Node, Paint, PathNode, Pattern,
	RasterImage, ShapeRendering, SpreadMethod, Stop, Stroke, Tree,
};
use tiny_skia::{
	BlendMode as SkiaBlendMode, Color as SkiaColor, FillRule as SkiaFillRule, FilterQuality,
	GradientStop, LinearGradient as SkiaLinearGradient, Mask, MaskType as SkiaMaskType,
	Paint as SkiaPaint, Path as SkiaPath, PathBuilder as SkiaPathBuilder, PathStroker,
	Pattern as SkiaPattern, Pixmap, PixmapMut, PixmapPaint, PixmapRef, Point,
	RadialGradient as SkiaRadialGradient, Rect as SkiaRect, Shader, SpreadMode, Transform,
};

#[path = "axis.rs"]
mod axis;

use super::filter::{Bounds, FilterPlan};

// The two most recent styled expansions for this retained outline. Zoom alone
// must not grow the cache; a path cloned into another scene shares these slots.
#[derive(Default)]
struct ExpandedStrokes(Mutex<[Option<ExpandedStroke>; 2]>);

struct ExpandedStroke {
	style:      StrokeStyle,
	scale_bits: u32,
	outline:    Arc<SkiaPath>,
}

impl ExpandedStrokes {
	fn get(&self, path: &SkiaPath, style: &StrokeStyle, scale: f32) -> Option<Arc<SkiaPath>> {
		let mut entries = self.0.lock();
		let scale_bits = scale.to_bits();
		if let Some(index) = entries.iter().position(|entry| {
			entry
				.as_ref()
				.is_some_and(|entry| entry.scale_bits == scale_bits && entry.style.eq_bits(style))
		}) {
			entries.swap(0, index);
			return entries[0].as_ref().map(|entry| Arc::clone(&entry.outline));
		}

		let stroke = style.skia_stroke();
		let dashed;
		let path = if let Some(dash) = &stroke.dash {
			let Some(outline) = path.dash(dash, scale) else {
				tracing::warn!("path dashing failed");
				return None;
			};
			dashed = outline;
			&dashed
		} else {
			path
		};
		let Some(outline) = path.stroke(&stroke, scale) else {
			tracing::warn!("path stroking failed");
			return None;
		};
		let outline = Arc::new(outline);
		entries.rotate_right(1);
		entries[0] =
			Some(ExpandedStroke { style: style.clone(), scale_bits, outline: Arc::clone(&outline) });
		Some(outline)
	}
}

fn can_cache_stroke(width: f32, anti_alias: bool, mut transform: Transform) -> bool {
	if !width.is_finite() || width <= 0.0 {
		return false;
	}
	if !anti_alias {
		return true;
	}

	// A mapped width component exceeding one pixel proves that tiny-skia
	// will expand the stroke. Let it classify all other widths itself.
	transform.tx = 0.0;
	transform.ty = 0.0;
	let mut axes = [Point::from_xy(width, 0.0), Point::from_xy(0.0, width)];
	transform.map_points(&mut axes);
	axes
		.iter()
		.any(|axis| axis.x.abs() > 1.0 || axis.y.abs() > 1.0)
}

pub struct Renderer {
	current_color: Rgb8,
}

impl Renderer {
	pub(super) const fn new(current_color: Rgb8) -> Self {
		Self { current_color }
	}

	fn with_path(path: &Path, draw: impl FnOnce(&SkiaPath)) {
		if let Some(path) = path.slot(|| path.skia_outline()) {
			draw(path);
		}
	}

	/// Draws the entire scene with `transform` mapping document canvas
	/// coordinates to pixels. Existing pixels are used as the backdrop, not
	/// cleared.
	pub(super) fn tree(&self, tree: &Tree, transform: Transform, pixmap: &mut PixmapMut<'_>) {
		let viewport = surface_rect(pixmap.width(), pixmap.height());
		self.render_group(tree.root(), transform, viewport, pixmap);
	}

	/// Draws a node with `transform` mapping its parent coordinates to pixels.
	///
	/// A group applies its own local transform; a leaf is drawn in its local
	/// coordinates. No document-space transform or bounding-box shift is
	/// applied.
	pub(super) fn parent_node(&self, node: &Node, transform: Transform, pixmap: &mut PixmapMut<'_>) {
		let bounds = match node {
			Node::Group(group) => group.layer_bounding_box,
			_ => node.stroke_bounding_box(),
		};
		if !bounds.is_empty() {
			let viewport = surface_rect(pixmap.width(), pixmap.height());
			self.render_local(node, transform, viewport, pixmap);
		}
	}

	/// Draws a node in document canvas coordinates.
	///
	/// `transform` maps the canvas to pixels without changing the canvas origin.
	/// Ancestor transforms are respected, but ancestor opacity, clipping,
	/// masking and filters are not applied.
	pub(super) fn document_node(
		&self,
		node: &Node,
		transform: Transform,
		pixmap: &mut PixmapMut<'_>,
	) {
		let transform = transform.pre_concat(affine_to_skia(node.abs_transform()));
		let viewport = surface_rect(pixmap.width(), pixmap.height());
		match node {
			// The absolute transform already includes the group's local transform.
			Node::Group(group) => self.render_group_at(group, transform, viewport, pixmap),
			Node::Text(text) => self.render_group_at(&text.flattened, transform, viewport, pixmap),
			_ => self.render_local(node, transform, viewport, pixmap),
		}
	}

	fn render_local(
		&self,
		node: &Node,
		transform: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) {
		match node {
			Node::Group(group) => self.render_group(group, transform, viewport, pixmap),
			Node::Path(path) => self.render_path(path, transform, pixmap),
			Node::Image(image) => {
				let _ = self.render_image(image, transform, viewport, pixmap);
			},
			Node::Text(text) => self.render_group(&text.flattened, transform, viewport, pixmap),
		}
	}

	fn render_group(
		&self,
		group: &Group,
		parent: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) {
		let transform = parent.pre_concat(affine_to_skia(group.transform));
		self.render_group_at(group, transform, viewport, pixmap);
	}

	fn render_group_at(
		&self,
		group: &Group,
		transform: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) {
		if group.opacity == 0.0 || !transform.is_finite() {
			return;
		}
		let canvas = surface_rect(pixmap.width(), pixmap.height());
		if group.is_isolated() && !clip_is_redundant(group, transform, canvas) {
			let _ = self.render_isolated(group, transform, viewport, pixmap);
		} else {
			self.render_children(group, transform, viewport, pixmap);
		}
	}

	fn render_children(
		&self,
		group: &Group,
		transform: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) {
		for child in &group.children {
			self.render_local(child, transform, viewport, pixmap);
		}
	}

	fn render_isolated(
		&self,
		group: &Group,
		transform: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) -> Option<()> {
		let filtered = !group.filters.is_empty();
		if !filtered && group.children.is_empty() {
			return None;
		}
		let canvas = surface_rect(pixmap.width(), pixmap.height());
		let (to_layer, to_device, scale) = if filtered {
			filter_frame(transform)?
		} else {
			(transform, Transform::identity(), Vec2::ONE)
		};
		let (canvas, viewport) = if filtered {
			let inverse = to_device.invert()?;
			let frame = mapped_rect(viewport, inverse)?;
			let canvas = if canvas == viewport {
				frame
			} else {
				mapped_rect(canvas, inverse)?
			};
			(canvas, frame)
		} else {
			(canvas, viewport)
		};
		let aligned = pixel_aligned_translation(to_device);
		let region = mapped_rect(group.layer_bounding_box, to_layer)?;
		if !region.intersects(&viewport) {
			return None;
		}
		let visible = if filtered {
			// A transformed composite can read the pixel just outside the canvas.
			let canvas = covering_pixels(canvas);
			let canvas = if aligned { canvas } else { canvas.outset(1.0) };
			filter_output_bounds(group, scale)?.intersect(&canvas)
		} else {
			covering_pixels(region.intersect(&canvas))
		};
		let visible = effect_bounds(group, to_layer, visible, false)?;

		let (mut layer, origin, frame) = if filtered {
			// Preserve the source's path and shader sampling grid, and the
			// recursive blur boundary, independently of filter working memory.
			let x = viewport.w.clamp(64.0, 2048.0);
			let y = viewport.h.clamp(64.0, 2048.0);
			let source_frame = covering_pixels(region.intersect(&Rect::new(
				viewport.x - x,
				viewport.y - y,
				viewport.w + 2.0 * x,
				viewport.h + 2.0 * y,
			)));
			// A transformed composite still needs its neighboring pixels.
			let crop = if aligned {
				visible
			} else {
				visible.outset(1.0)
			};
			let plan = FilterPlan::new(
				&group.filters,
				scale,
				Some(crop),
				Bounds::scaled(source_frame, Vec2::ONE),
			)?;
			let (layer, origin) = plan.render(
				|| children_resource_bounds(group, to_layer, false),
				|origin, pixels| {
					let frame = local_rect(source_frame, origin)
						.union(&surface_rect(pixels.width(), pixels.height()));
					self.render_children(group, at_origin(to_layer, origin), frame, pixels);
				},
				self.current_color,
				&|group, transform, viewport, pixels| {
					self.render_group(group, transform, viewport, pixels);
				},
			)?;
			let frame = surface_rect(layer.width(), layer.height());
			(layer, origin, frame)
		} else {
			let (mut layer, origin) = layer_pixmap(visible)?;
			let frame = local_rect(covering_pixels(region.intersect(&viewport)), origin);
			self.render_children(group, at_origin(to_layer, origin), frame, &mut layer.as_mut());
			(layer, origin, frame)
		};
		let local = at_origin(to_layer, origin);
		if let Some(clip) = &group.clip_path
			&& !apply_scissor(clip, local, &mut layer)
		{
			let mask = self.clip_coverage(clip, local, layer.width(), layer.height())?;
			layer.apply_mask(&mask);
		}
		if let Some(mask) = &group.mask {
			self.apply_masks(mask, local, frame, &mut layer)?;
		}
		let paint = PixmapPaint {
			opacity:    group.opacity,
			blend_mode: to_skia_blend(group.blend_mode),
			quality:    if aligned {
				FilterQuality::Nearest
			} else {
				FilterQuality::Bilinear
			},
		};
		if aligned {
			let x = origin[0].saturating_add(to_device.tx as i32);
			let y = origin[1].saturating_add(to_device.ty as i32);
			pixmap.draw_pixmap(x, y, layer.as_ref(), &paint, Transform::identity(), None);
		} else {
			pixmap.draw_pixmap(origin[0], origin[1], layer.as_ref(), &paint, to_device, None);
		}
		Some(())
	}

	fn clip_coverage(
		&self,
		clip: &ClipPath,
		transform: Transform,
		width: u32,
		height: u32,
	) -> Option<Mask> {
		let mut coverage = Mask::new(width, height)?;
		let to_clip = transform.pre_concat(affine_to_skia(clip.transform));
		self.draw_clip_group(&clip.root, to_clip, &mut coverage)?;
		self.intersect_clips(&mut coverage, clip.clip_path.as_deref(), transform)?;
		Some(coverage)
	}

	fn draw_clip_group(&self, group: &Group, parent: Transform, coverage: &mut Mask) -> Option<()> {
		let transform = parent.pre_concat(affine_to_skia(group.transform));
		if let Some(clip) = &group.clip_path {
			let viewport = surface_rect(coverage.width(), coverage.height());
			if clip_bounds(clip, transform, viewport).is_none() {
				return Some(());
			}
			let branch = self.clip_coverage(clip, transform, coverage.width(), coverage.height())?;
			let mut geometry = Mask::new(coverage.width(), coverage.height())?;
			self.draw_clip_children(group, transform, &mut geometry)?;
			let pixels = coverage
				.data_mut()
				.iter_mut()
				.zip(geometry.data())
				.zip(branch.data());
			for ((dst, shape), clip) in pixels {
				let covered = multiply_coverage(*shape, *clip);
				*dst += multiply_coverage(255 - *dst, covered);
			}
		} else {
			self.draw_clip_children(group, transform, coverage)?;
		}
		Some(())
	}

	fn draw_clip_children(
		&self,
		group: &Group,
		transform: Transform,
		coverage: &mut Mask,
	) -> Option<()> {
		for child in &group.children {
			match child {
				Node::Path(path) if path.visible => {
					let rule = path
						.fill
						.as_ref()
						.map_or(FillRule::NonZero, |fill| fill.rule);
					Self::with_path(&path.data, |data| {
						coverage.fill_path(data, skia_fill_rule(rule), antialias(path), transform);
					});
				},
				Node::Group(group) => self.draw_clip_group(group, transform, coverage)?,
				Node::Text(text) => self.draw_clip_group(&text.flattened, transform, coverage)?,
				_ => {},
			}
		}
		Some(())
	}

	fn intersect_clips(
		&self,
		coverage: &mut Mask,
		mut clip: Option<&ClipPath>,
		transform: Transform,
	) -> Option<()> {
		while let Some(current) = clip {
			let mut other = Mask::new(coverage.width(), coverage.height())?;
			let to_clip = transform.pre_concat(affine_to_skia(current.transform));
			self.draw_clip_group(&current.root, to_clip, &mut other)?;
			for (a, b) in coverage.data_mut().iter_mut().zip(other.data()) {
				*a = multiply_coverage(*a, *b);
			}
			clip = current.clip_path.as_deref();
		}
		Some(())
	}

	fn apply_masks(
		&self,
		mut mask: &SvgMask,
		transform: Transform,
		frame: Rect,
		layer: &mut Pixmap,
	) -> Option<()> {
		let viewport = surface_rect(layer.width(), layer.height());
		loop {
			if !mapped_rect(mask.rect, transform)?.intersects(&viewport) {
				return None;
			}
			let mut pixels = Pixmap::new(layer.width(), layer.height())?;
			self.render_group(&mask.root, transform, frame, &mut pixels.as_mut());
			clip_to_rect(&mut pixels, mask.rect, transform)?;
			// `from_pixmap` computes luminance times source alpha for luminance
			// masks.
			let kind = match mask.kind {
				MaskType::Alpha => SkiaMaskType::Alpha,
				MaskType::Luminance => SkiaMaskType::Luminance,
			};
			layer.apply_mask(&Mask::from_pixmap(pixels.as_ref(), kind));
			let Some(next) = mask.mask.as_deref() else {
				return Some(());
			};
			mask = next;
		}
	}

	fn render_path(&self, path: &PathNode, transform: Transform, pixmap: &mut PixmapMut<'_>) {
		if !path.visible {
			return;
		}
		let aa = antialias(path);
		if path.paint_order.stroke_first() {
			if let Some(stroke) = &path.stroke {
				self.stroke_path(path, stroke, aa, transform, pixmap);
			}
			if let Some(fill) = &path.fill {
				self.fill_path(path, fill, aa, transform, pixmap);
			}
		} else {
			if let Some(fill) = &path.fill {
				self.fill_path(path, fill, aa, transform, pixmap);
			}
			if let Some(stroke) = &path.stroke {
				self.stroke_path(path, stroke, aa, transform, pixmap);
			}
		}
	}

	fn fill_path(
		&self,
		path: &PathNode,
		fill: &Fill,
		aa: bool,
		transform: Transform,
		pixmap: &mut PixmapMut<'_>,
	) {
		if let Some(geometry) = path
			.axis_raster
			.and_then(|candidate| candidate.geometry(&path.data))
			&& let Paint::Color(color) = fill.paint
			&& let Some(color) = skia_color(color.resolve(self.current_color), fill.opacity)
			&& axis::fill(pixmap, geometry, transform, aa, color).is_some()
		{
			return;
		}
		let _ = self.with_paint(&fill.paint, fill.opacity, aa, transform, |paint| {
			Self::with_path(&path.data, |data| {
				pixmap.fill_path(data, paint, skia_fill_rule(fill.rule), transform, None);
			});
		});
	}

	fn stroke_path(
		&self,
		path: &PathNode,
		stroke: &Stroke,
		aa: bool,
		transform: Transform,
		pixmap: &mut PixmapMut<'_>,
	) {
		if let Some(geometry) = path
			.axis_raster
			.and_then(|candidate| candidate.geometry(&path.data))
			&& let Paint::Color(color) = stroke.paint
			&& stencil_svg::AxisRaster::solid_stroke(stroke)
			&& let Some(color) = skia_color(color.resolve(self.current_color), stroke.opacity)
			&& axis::stroke(pixmap, &path.data, geometry, transform, aa, color, &stroke.style)
				.is_some()
		{
			return;
		}
		let _ = self.with_paint(&stroke.paint, stroke.opacity, aa, transform, |paint| {
			Self::with_path(&path.data, |data| {
				let style = &stroke.style;
				if !can_cache_stroke(style.width, paint.anti_alias, transform) {
					pixmap.stroke_path(data, paint, &style.skia_stroke(), transform, None);
					return;
				}

				let scale = PathStroker::compute_resolution_scale(&transform);
				let cache = path.data.slot(ExpandedStrokes::default);
				if let Some(outline) = cache.get(data, style, scale) {
					pixmap.fill_path(&outline, paint, SkiaFillRule::Winding, transform, None);
				}
			});
		});
	}

	fn with_paint(
		&self,
		paint: &Paint,
		opacity: f32,
		anti_alias: bool,
		transform: Transform,
		draw: impl FnOnce(&SkiaPaint<'_>),
	) -> Option<()> {
		if opacity == 0.0 {
			return None;
		}
		let tile;
		let shader = match paint {
			Paint::Color(color) => {
				Shader::SolidColor(skia_color(color.resolve(self.current_color), opacity)?)
			},
			Paint::LinearGradient(gradient) => {
				let start = Point::from_xy(gradient.x1, gradient.y1);
				let end = Point::from_xy(gradient.x2, gradient.y2);
				if start == end || gradient.stops.len() == 1 {
					self.stop_color(*gradient.stops.last()?, opacity)?
				} else {
					SkiaLinearGradient::new(
						start,
						end,
						self.gradient_stops(gradient, opacity)?,
						skia_spread(gradient.spread_method),
						affine_to_skia(gradient.transform),
					)?
				}
			},
			Paint::RadialGradient(gradient) => {
				if gradient.r <= 0.0 || gradient.stops.len() == 1 {
					self.stop_color(*gradient.stops.last()?, opacity)?
				} else {
					SkiaRadialGradient::new(
						Point::from_xy(gradient.fx, gradient.fy),
						gradient.fr,
						Point::from_xy(gradient.cx, gradient.cy),
						gradient.r,
						self.gradient_stops(gradient, opacity)?,
						skia_spread(gradient.spread_method),
						affine_to_skia(gradient.transform),
					)?
				}
			},
			Paint::Pattern(pattern) => {
				let (pixels, placement) = self.pattern_tile(pattern, transform)?;
				tile = pixels;
				let quality = pattern_quality(transform.pre_concat(placement));
				SkiaPattern::new(tile.as_ref(), SpreadMode::Repeat, quality, opacity, placement)
			},
		};
		draw(&SkiaPaint { shader, anti_alias, ..SkiaPaint::default() });
		Some(())
	}

	fn stop_color(&self, stop: Stop, opacity: f32) -> Option<Shader<'static>> {
		Some(Shader::SolidColor(skia_color(
			stop.color.resolve(self.current_color),
			stop.opacity * opacity,
		)?))
	}

	fn gradient_stops(&self, gradient: &BaseGradient, opacity: f32) -> Option<Vec<GradientStop>> {
		if gradient.color_interpolation == ColorInterpolation::LinearRGB {
			let mut stops = gradient.stops.iter().map(|stop| {
				skia_color(stop.color.resolve(self.current_color), opacity * stop.opacity)
					.map(|color| LinearStop::new(stop.offset, color))
			});
			let mut from = stops.next()??;
			let mut out = Vec::with_capacity(gradient.stops.len());
			out.push(GradientStop::new(from.offset, from.color));
			for to in stops {
				let to = to?;
				from.append_segment(to, &mut out)?;
				from = to;
			}
			return Some(out);
		}
		gradient
			.stops
			.iter()
			.map(|stop| {
				let color = skia_color(stop.color.resolve(self.current_color), opacity * stop.opacity)?;
				Some(GradientStop::new(stop.offset, color))
			})
			.collect()
	}

	fn pattern_tile(&self, pattern: &Pattern, transform: Transform) -> Option<(Pixmap, Transform)> {
		const MAX_TILE_SIDE: f32 = 2048.0;
		let rect = pattern.rect;
		if rect.is_empty() {
			return None;
		}
		let to_shape = affine_to_skia(pattern.transform);
		let to_device = transform.pre_concat(to_shape);
		let scale = pixel_scale(to_device);
		if !scale.is_finite() || scale.x == 0.0 || scale.y == 0.0 {
			return None;
		}
		let width = (rect.w * scale.x).ceil().clamp(1.0, MAX_TILE_SIDE) as u32;
		let height = (rect.h * scale.y).ceil().clamp(1.0, MAX_TILE_SIDE) as u32;
		let mut tile = Pixmap::new(width, height)?;
		let to_tile = Transform::from_scale(width as f32 / rect.w, height as f32 / rect.h);
		// Rasterize one rounded-up tile, then undo its scale in the shader.
		// Keeping the device scale instead would snap the repeat period to
		// whole pixels, shifting every subsequent fractional tile.
		self.render_group(&pattern.root, to_tile, surface_rect(width, height), &mut tile.as_mut());
		let origin = to_shape.pre_translate(rect.x, rect.y);
		let placement =
			pixel_aligned_pattern_placement(rect, [width, height], origin, transform, to_device)
				.unwrap_or_else(|| origin.pre_scale(rect.w / width as f32, rect.h / height as f32));
		Some((tile, placement))
	}

	fn render_image(
		&self,
		image: &ImageNode,
		transform: Transform,
		viewport: Rect,
		pixmap: &mut PixmapMut<'_>,
	) -> Option<()> {
		if !image.visible || image.size.is_empty() {
			return None;
		}
		match &image.kind {
			ImageKind::Raster(raster) => {
				let (bitmap, crop) = raster.pixels_with_crop()?;
				let (transform, size) = crop.map_or((transform, image.size), |crop| {
					(transform.pre_translate(crop.x, crop.y), crop.size())
				});
				let transform =
					transform.pre_scale(size.w / bitmap.width as f32, size.h / bitmap.height as f32);
				let (pixels, transform, quality) =
					sample_raster(raster, image.rendering_mode, transform)?;
				if transform.has_skew() && (transform.sx != 0.0 || transform.sy != 0.0) {
					// draw_pixmap disables edge antialiasing. Draw the same
					// pattern as a filled rectangle for a slanted outline.
					let rect =
						SkiaRect::from_xywh(0.0, 0.0, pixels.width() as f32, pixels.height() as f32)?;
					let shader =
						SkiaPattern::new(pixels, SpreadMode::Pad, quality, 1.0, Transform::identity());
					let paint = SkiaPaint { shader, ..SkiaPaint::default() };
					pixmap.fill_rect(rect, &paint, transform, None);
				} else {
					let paint = PixmapPaint { quality, ..PixmapPaint::default() };
					pixmap.draw_pixmap(0, 0, pixels, &paint, transform, None);
				}
			},
			ImageKind::Svg(tree) => {
				let rect = Rect::from_origin_size(Vec2::ZERO, image.size);
				let canvas = surface_rect(pixmap.width(), pixmap.height());
				let region = mapped_rect(rect, transform)?;
				let (mut layer, [x, y]) = layer_pixmap(region.intersect(&canvas))?;
				let frame = local_rect(covering_pixels(region.intersect(&viewport)), [x, y]);
				let local = at_origin(transform, [x, y]);
				let size = tree.size();
				let to_image = local.pre_scale(image.size.w / size.w, image.size.h / size.h);
				self.render_group(tree.root(), to_image, frame, &mut layer.as_mut());
				clip_to_rect(&mut layer, rect, local)?;
				pixmap.draw_pixmap(
					x,
					y,
					layer.as_ref(),
					&PixmapPaint::default(),
					Transform::identity(),
					None,
				);
			},
		}
		Some(())
	}
}

#[derive(Clone, Copy)]
struct LinearStop {
	offset: f32,
	color:  SkiaColor,
	linear: [f32; 3],
}

impl LinearStop {
	fn new(offset: f32, color: SkiaColor) -> Self {
		Self { offset, color, linear: rgb(color).map(srgb_to_linear) }
	}

	// tiny-skia's paint color space also changes blending with the
	// destination. Subdivide only the stop ramp instead, keeping coverage
	// and compositing unchanged. Stop when the encoded chord differs by
	// less than a quarter of an 8-bit channel value at the midpoint.
	fn append_segment(self, to: Self, out: &mut Vec<GradientStop>) -> Option<()> {
		let offset = f32::midpoint(self.offset, to.offset);
		if self.offset < offset && offset < to.offset {
			let linear = std::array::from_fn(|i| f32::midpoint(self.linear[i], to.linear[i]));
			let encoded = linear.map(linear_to_srgb);
			let a = rgb(self.color);
			let b = rgb(to.color);
			if (0..3).any(|i| (encoded[i] - f32::midpoint(a[i], b[i])).abs() > 0.25 / 255.0) {
				let [r, g, b] = encoded;
				let alpha = f32::midpoint(self.color.alpha(), to.color.alpha());
				let color = SkiaColor::from_rgba(r, g, b, alpha)?;
				let mid = Self { offset, color, linear };
				self.append_segment(mid, out)?;
				mid.append_segment(to, out)?;
				return Some(());
			}
		}
		out.push(GradientStop::new(to.offset, to.color));
		Some(())
	}
}

fn rgb(color: SkiaColor) -> [f32; 3] {
	[color.red(), color.green(), color.blue()]
}

pub fn affine_to_skia(transform: Affine2) -> Transform {
	let [sx, ky, kx, sy, tx, ty] = transform.to_cols_array();
	Transform::from_row(sx, ky, kx, sy, tx, ty)
}

const fn skia_to_affine(transform: Transform) -> Affine2 {
	Affine2::from_cols_array(&[
		transform.sx,
		transform.ky,
		transform.kx,
		transform.sy,
		transform.tx,
		transform.ty,
	])
}

fn effect_bounds(
	group: &Group,
	transform: Transform,
	mut bounds: Rect,
	clip_only: bool,
) -> Option<Rect> {
	if bounds.is_empty() {
		return None;
	}
	if let Some(clip) = &group.clip_path {
		bounds = clip_bounds(clip, transform, bounds)?;
	}
	if !clip_only {
		let mut mask = group.mask.as_deref();
		while let Some(current) = mask {
			bounds = bounds.intersect(&covering_pixels(mapped_rect(current.rect, transform)?));
			if bounds.is_empty() {
				return None;
			}
			bounds = bounds.intersect(&resource_bounds(&current.root, transform, false)?);
			if bounds.is_empty() {
				return None;
			}
			mask = current.mask.as_deref();
		}
	}
	Some(bounds)
}

fn clip_bounds(mut clip: &ClipPath, transform: Transform, mut bounds: Rect) -> Option<Rect> {
	loop {
		let to_clip = transform.pre_concat(affine_to_skia(clip.transform));
		bounds = bounds.intersect(&resource_bounds(&clip.root, to_clip, true)?);
		if bounds.is_empty() {
			return None;
		}
		let Some(next) = clip.clip_path.as_deref() else {
			return Some(bounds);
		};
		clip = next;
	}
}

fn resource_bounds(group: &Group, parent: Transform, clip_only: bool) -> Option<Rect> {
	let transform = parent.pre_concat(affine_to_skia(group.transform));
	if !transform.is_finite() || (!clip_only && group.opacity == 0.0) {
		return None;
	}
	if !clip_only && !group.filters.is_empty() {
		let (to_layer, to_device, scale) = filter_frame(transform)?;
		let bounds = effect_bounds(group, to_layer, filter_output_bounds(group, scale)?, false)?;
		let bounds = if pixel_aligned_translation(to_device) {
			bounds
		} else {
			bounds.outset(1.0)
		};
		return mapped_rect(bounds, to_device).map(covering_pixels);
	}
	effect_bounds(
		group,
		transform,
		children_resource_bounds(group, transform, clip_only)?,
		clip_only,
	)
}

fn children_resource_bounds(group: &Group, transform: Transform, clip_only: bool) -> Option<Rect> {
	let mut bounds: Option<Rect> = None;
	for child in &group.children {
		let child = match child {
			Node::Group(group) => resource_bounds(group, transform, clip_only),
			Node::Text(text) => resource_bounds(&text.flattened, transform, clip_only),
			Node::Path(path) if path.visible => {
				let fill = if clip_only || path.fill.as_ref().is_some_and(|fill| fill.opacity > 0.0) {
					mapped_rect(path.data.bounds(), transform)
				} else {
					None
				};
				let stroke = if !clip_only
					&& path
						.stroke
						.as_ref()
						.is_some_and(|stroke| stroke.opacity > 0.0)
				{
					// Subpixel strokes may be rasterized as wider hairlines,
					// even when the transform collapses an axis.
					let rect = path
						.stroke_bounding_box
						.transform(&skia_to_affine(transform))
						.outset(1.0);
					finite_bounds(rect)
				} else {
					None
				};
				match (fill, stroke) {
					(Some(fill), Some(stroke)) => Some(fill.union(&stroke)),
					(fill, stroke) => fill.or(stroke),
				}
				.map(covering_pixels)
			},
			Node::Image(image) if !clip_only && image.visible => {
				mapped_rect(Rect::from_origin_size(Vec2::ZERO, image.size), transform)
					.map(covering_pixels)
			},
			_ => None,
		};
		if let Some(child) = child {
			bounds = Some(bounds.map_or(child, |bounds| bounds.union(&child)));
		}
	}
	bounds
}

fn filter_frame(transform: Transform) -> Option<(Transform, Transform, Vec2)> {
	// Primitive regions and kernel axes use a scaled local grid. Translation,
	// skew and rotation are deferred to the composite.
	let scale = pixel_scale(transform);
	if !(scale.is_finite() && scale.x > 0.0 && scale.y > 0.0) {
		return None;
	}
	let to_layer = Transform::from_scale(scale.x, scale.y);
	let to_device = Transform::from_row(
		transform.sx / scale.x,
		transform.ky / scale.x,
		transform.kx / scale.y,
		transform.sy / scale.y,
		transform.tx,
		transform.ty,
	);
	Some((to_layer, to_device, scale))
}

fn filter_output_bounds(group: &Group, scale: Vec2) -> Option<Rect> {
	// Only the last filter/primitive determines whether the final output is
	// empty: a later primitive (e.g. feFlood) can paint over a transparent
	// input.
	let filter = group.filters.last()?;
	let primitive = filter.primitives.last()?;
	// Unresolvable feImage links are represented by a transparent flood.
	if matches!(primitive.kind, FilterKind::Flood { opacity, .. } if opacity == 0.0) {
		return None;
	}
	let bounds = filter_pixel_bounds(filter.rect, scale)?
		.intersect(&filter_pixel_bounds(primitive.rect, scale)?);
	(!bounds.is_empty()).then_some(bounds)
}

fn filter_pixel_bounds(rect: Rect, scale: Vec2) -> Option<Rect> {
	if rect.is_empty()
		|| ![rect.x, rect.y, rect.w, rect.h]
			.into_iter()
			.all(f32::is_finite)
	{
		return None;
	}
	// Match the filter engine's f64 scale and outward integer rounding.
	let axis = |start: f32, length: f32, scale: f32| {
		let (start, length, scale) = (f64::from(start), f64::from(length), f64::from(scale));
		((start * scale).floor() as i32, ((start + length) * scale).ceil() as i32)
	};
	let (x0, x1) = axis(rect.x, rect.w, scale.x);
	let (y0, y1) = axis(rect.y, rect.h, scale.y);
	if x0 >= x1 || y0 >= y1 {
		return None;
	}
	let lower = |i: i32| {
		let f = i as f32;
		if f64::from(f) > f64::from(i) {
			f.next_down()
		} else {
			f
		}
	};
	let upper = |i: i32| {
		let f = i as f32;
		if f64::from(f) < f64::from(i) {
			f.next_up()
		} else {
			f
		}
	};
	let (x, y) = (lower(x0), lower(y0));
	Some(Rect::new(x, y, upper(x1) - x, upper(y1) - y))
}

fn covering_pixels(rect: Rect) -> Rect {
	if rect.is_empty() {
		return rect;
	}
	let min = rect.origin().floor();
	let max = rect.max().ceil();
	Rect::from_origin_size(min, (max - min).into())
}

fn local_rect(rect: Rect, [x, y]: [i32; 2]) -> Rect {
	rect.translate(-(x as f32), -(y as f32))
}

fn pixel_aligned_translation(transform: Transform) -> bool {
	transform.kx == 0.0
		&& transform.ky == 0.0
		&& transform.sx == 1.0
		&& transform.sy == 1.0
		&& transform.tx.fract() == 0.0
		&& transform.ty.fract() == 0.0
}

/// Whether `group` is isolated only by a rectangle clip that contains every
/// pixel it can draw, so its children draw straight onto the parent. A nested
/// `svg` or a `symbol` instance whose viewport holds its content is one.
fn clip_is_redundant(group: &Group, transform: Transform, canvas: Rect) -> bool {
	let Some(clip) = &group.clip_path else {
		return false;
	};
	if group.opacity < 1.0
		|| group.blend_mode != BlendMode::Normal
		|| group.mask.is_some()
		|| !group.filters.is_empty()
		|| blends_with_backdrop(group)
	{
		return false;
	}
	let Some((a, c, _)) = rectangle_clip(clip, transform) else {
		return false;
	};
	let Some(region) = content_bounds(group).and_then(|bounds| mapped_rect(bounds, transform))
	else {
		return false;
	};
	let drawn = covering_pixels(region.intersect(&canvas));
	!drawn.is_empty()
		&& a.x.min(c.x) <= drawn.x
		&& a.y.min(c.y) <= drawn.y
		&& a.x.max(c.x) >= drawn.right()
		&& a.y.max(c.y) >= drawn.bottom()
}

/// The union of what `group`'s children draw, in its coordinates, before its
/// own clip narrows it; `None` when a child's box is not in those coordinates.
fn content_bounds(group: &Group) -> Option<Rect> {
	let mut bounds: Option<Rect> = None;
	for child in &group.children {
		let child = match child {
			Node::Group(child) => child.layer_bounding_box.transform(&child.transform),
			child if child.abs_transform() == group.abs_transform => child.stroke_bounding_box(),
			_ => return None,
		};
		if !child.is_empty() {
			bounds = Some(bounds.map_or(child, |bounds| bounds.union(&child)));
		}
	}
	bounds
}

/// Whether a descendant blends with what lies behind `group`, which a layer
/// for the group would hide from it.
fn blends_with_backdrop(group: &Group) -> bool {
	group.children.iter().any(|child| match child {
		Node::Group(child) => {
			child.blend_mode != BlendMode::Normal
				|| (!child.is_isolated() && blends_with_backdrop(child))
		},
		_ => false,
	})
}

fn rectangle_clip(clip: &ClipPath, transform: Transform) -> Option<(Point, Point, bool)> {
	if clip.clip_path.is_some() {
		return None;
	}
	let mut transform = transform.pre_concat(affine_to_skia(clip.transform));
	let mut group = &clip.root;
	loop {
		if group.clip_path.is_some() {
			return None;
		}
		transform = transform.pre_concat(affine_to_skia(group.transform));
		match group.children.as_slice() {
			[Node::Group(child)] => group = child,
			[Node::Path(path)] if path.visible => {
				if !transform.is_finite() || transform.kx != 0.0 || transform.ky != 0.0 {
					return None;
				}
				let [Seg::Move(a), Seg::Line(b), Seg::Line(c), Seg::Line(d), Seg::Close] =
					path.data.segs()
				else {
					return None;
				};
				let axis_aligned = (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y)
					|| (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x);
				if !axis_aligned {
					return None;
				}
				let mut a = Point::from_xy(a.x, a.y);
				let mut c = Point::from_xy(c.x, c.y);
				transform.map_point(&mut a);
				transform.map_point(&mut c);
				return Some((a, c, antialias(path)));
			},
			_ => return None,
		}
	}
}

fn apply_scissor(clip: &ClipPath, transform: Transform, layer: &mut Pixmap) -> bool {
	let Some((a, c, aa)) = rectangle_clip(clip, transform) else {
		return false;
	};
	let (w, h) = (layer.width(), layer.height());
	let Some(samples @ axis::Samples { x0, y0, x1, y1, scale }) = axis::Samples::new(a, c, w, h, aa)
	else {
		return false;
	};
	if x0 == 0 && x1 == w as usize * scale && y0 == 0 && y1 == h as usize * scale {
		return true;
	}
	if x0 == x1 || y0 == y1 {
		layer.data_mut().fill(0);
		return true;
	}
	let left = x0 / scale;
	let right = x1.div_ceil(scale);
	for (y, row) in layer
		.data_mut()
		.chunks_exact_mut(w as usize * 4)
		.enumerate()
	{
		let bottom = (y + 1) * scale;
		let end = y1.min(bottom);
		let dy = end.saturating_sub(y0.max(y * scale));
		if dy == 0 {
			row.fill(0);
			continue;
		}
		let (before, row) = row.split_at_mut(left * 4);
		let (inside, after) = row.split_at_mut((right - left) * 4);
		before.fill(0);
		after.fill(0);
		if aa {
			let shade = |x: usize, pixel: &mut [u8]| {
				let alpha = samples.alpha(x, y);
				if alpha != 255 {
					for channel in pixel {
						*channel = multiply_coverage(*channel, alpha);
					}
				}
			};
			if dy == 4 {
				shade(left, &mut inside[..4]);
				if right > left + 1 {
					shade(right - 1, &mut inside[(right - left - 1) * 4..]);
				}
			} else {
				for (x, pixel) in inside.as_chunks_mut::<4>().0.iter_mut().enumerate() {
					shade(left + x, pixel);
				}
			}
		}
	}
	true
}

/// Pixel view and placement shared by ordinary images and filter inputs.
pub fn sample_raster(
	raster: &RasterImage,
	rendering: ImageRendering,
	transform: Transform,
) -> Option<(PixmapRef<'_>, Transform, FilterQuality)> {
	use stencil_color::sampling::Sampling;

	let sampling = rendering.sampling();
	let original = raster.pixels()?;
	let footprint = if sampling == Sampling::HighQuality {
		transform
			.invert()
			.map_or(1.0, |inv| inv.sx.hypot(inv.ky).max(inv.kx.hypot(inv.sy)))
	} else {
		1.0
	};
	let level = raster.sampled_pixels(sampling, footprint)?;
	let pixels = PixmapRef::from_bytes(cast_slice(&level.data), level.width, level.height)?;
	let transform = if std::ptr::eq(original, level) {
		transform
	} else {
		transform.pre_scale(
			original.width as f32 / level.width as f32,
			original.height as f32 / level.height as f32,
		)
	};
	let quality = match sampling {
		Sampling::Nearest => FilterQuality::Nearest,
		Sampling::Linear | Sampling::HighQuality => FilterQuality::Bilinear,
	};
	Some((pixels, transform, quality))
}

fn layer_pixmap(rect: Rect) -> Option<(Pixmap, [i32; 2])> {
	if rect.is_empty() {
		return None;
	}
	let x = rect.x.floor() as i32;
	let y = rect.y.floor() as i32;
	let w = (rect.right().ceil() as i32).checked_sub(x)? as u32;
	let h = (rect.bottom().ceil() as i32).checked_sub(y)? as u32;
	Some((Pixmap::new(w, h)?, [x, y]))
}

const fn surface_rect(width: u32, height: u32) -> Rect {
	Rect::new(0.0, 0.0, width as f32, height as f32)
}

fn mapped_rect(rect: Rect, transform: Transform) -> Option<Rect> {
	if rect.is_empty() || !transform.is_finite() {
		return None;
	}
	finite_bounds(rect.transform(&skia_to_affine(transform)))
}

fn finite_bounds(rect: Rect) -> Option<Rect> {
	(rect.origin().is_finite() && rect.max().is_finite() && !rect.is_empty()).then_some(rect)
}

fn at_origin(transform: Transform, [x, y]: [i32; 2]) -> Transform {
	transform.post_translate(-(x as f32), -(y as f32))
}

fn pixel_aligned_pattern_placement(
	rect: Rect,
	[width, height]: [u32; 2],
	origin: Transform,
	transform: Transform,
	device: Transform,
) -> Option<Transform> {
	// Keep the original operation order for placements that need resampling.
	// Only divide the transformed edges last when their device extents are
	// exactly the raster dimensions, not merely rounded to them in f32.
	let sx = f64::from(device.sx);
	let sy = f64::from(device.sy);
	if origin.has_skew()
		|| transform.has_skew()
		|| f64::from(transform.sx) * f64::from(origin.sx) != sx
		|| f64::from(transform.sy) * f64::from(origin.sy) != sy
		|| sx * f64::from(rect.w) != f64::from(width)
		|| sy * f64::from(rect.h) != f64::from(height)
	{
		return None;
	}
	let placement = Transform::from_row(
		(f64::from(origin.sx) * f64::from(rect.w) / f64::from(width)) as f32,
		0.0,
		0.0,
		(f64::from(origin.sy) * f64::from(rect.h) / f64::from(height)) as f32,
		origin.tx,
		origin.ty,
	);
	matches!(pattern_quality(transform.pre_concat(placement)), FilterQuality::Nearest)
		.then_some(placement)
}

fn pattern_quality(device: Transform) -> FilterQuality {
	if device.has_skew() {
		FilterQuality::Bicubic
	} else if device.sx == 1.0
		&& device.sy == 1.0
		&& device.tx.is_finite()
		&& device.ty.is_finite()
		&& device.tx == device.tx.trunc()
		&& device.ty == device.ty.trunc()
	{
		FilterQuality::Nearest
	} else {
		FilterQuality::Bilinear
	}
}

fn pixel_scale(transform: Transform) -> Vec2 {
	Vec2::new(transform.sx.hypot(transform.ky), transform.kx.hypot(transform.sy))
}

fn multiply_coverage(a: u8, b: u8) -> u8 {
	((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

fn clip_to_rect(pixmap: &mut Pixmap, rect: Rect, transform: Transform) -> Option<()> {
	let viewport = surface_rect(pixmap.width(), pixmap.height());
	if transform.kx == 0.0
		&& transform.ky == 0.0
		&& mapped_rect(rect, transform)?.contains_rect(&viewport)
	{
		return Some(());
	}
	let rect = SkiaRect::from_xywh(rect.x, rect.y, rect.w, rect.h)?;
	let mut mask = Mask::new(pixmap.width(), pixmap.height())?;
	mask.fill_path(&SkiaPathBuilder::from_rect(rect), SkiaFillRule::Winding, true, transform);
	pixmap.apply_mask(&mask);
	Some(())
}

const fn antialias(path: &PathNode) -> bool {
	!matches!(path.rendering_mode, ShapeRendering::CrispEdges | ShapeRendering::OptimizeSpeed)
}

const fn skia_fill_rule(rule: FillRule) -> SkiaFillRule {
	match rule {
		FillRule::NonZero => SkiaFillRule::Winding,
		FillRule::EvenOdd => SkiaFillRule::EvenOdd,
	}
}

fn skia_color(Rgb8([r, g, b]): Rgb8, opacity: f32) -> Option<SkiaColor> {
	SkiaColor::from_rgba(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, opacity)
}

const fn skia_spread(method: SpreadMethod) -> SpreadMode {
	match method {
		SpreadMethod::Pad => SpreadMode::Pad,
		SpreadMethod::Reflect => SpreadMode::Reflect,
		SpreadMethod::Repeat => SpreadMode::Repeat,
	}
}

/// Converts an SVG blend function into its tiny-skia counterpart.
pub const fn to_skia_blend(mode: BlendMode) -> SkiaBlendMode {
	match mode {
		BlendMode::Normal => SkiaBlendMode::SourceOver,
		BlendMode::Multiply => SkiaBlendMode::Multiply,
		BlendMode::Screen => SkiaBlendMode::Screen,
		BlendMode::Overlay => SkiaBlendMode::Overlay,
		BlendMode::Darken => SkiaBlendMode::Darken,
		BlendMode::Lighten => SkiaBlendMode::Lighten,
		BlendMode::ColorDodge => SkiaBlendMode::ColorDodge,
		BlendMode::ColorBurn => SkiaBlendMode::ColorBurn,
		BlendMode::HardLight => SkiaBlendMode::HardLight,
		BlendMode::SoftLight => SkiaBlendMode::SoftLight,
		BlendMode::Difference => SkiaBlendMode::Difference,
		BlendMode::Exclusion => SkiaBlendMode::Exclusion,
		BlendMode::Hue => SkiaBlendMode::Hue,
		BlendMode::Saturation => SkiaBlendMode::Saturation,
		BlendMode::Color => SkiaBlendMode::Color,
		BlendMode::Luminosity => SkiaBlendMode::Luminosity,
		BlendMode::PlusLighter => SkiaBlendMode::Plus,
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	};

	use stencil_color::PremulRgba8;
	use stencil_math::Size;
	use stencil_path::PathBuilder;
	use stencil_svg::{
		Color, ColorGlyph, Filter, FilterKind, FilterPrimitive, Font, LinearGradient, Options,
		PaintOrder, Pixels, RadialGradient, RasterImage, TextFlow, TypesetGlyph, TypesetMetrics,
		TypesetSpan, Typesetter, WriteOptions,
	};
	use stencil_xml as xml;
	use tiny_skia::PathSegment;

	use super::*;
	use crate::{Canvas, RasterOptions, Space, Target, draw_node, rasterize};

	#[test]
	fn backend_path_conversion_preserves_contours_and_curves() {
		let mut path = PathBuilder::default();
		path.parse("M1 2L3 4Q5 6 7 8C9 10 11 12 13 14ZM15 16L17 18");
		let path = path.finish().unwrap();
		let skia = path.skia_outline().unwrap();
		let point = |p: Point| Vec2::new(p.x, p.y);
		let recovered = skia.segments().map(|segment| match segment {
			PathSegment::MoveTo(p) => Seg::Move(point(p)),
			PathSegment::LineTo(p) => Seg::Line(point(p)),
			PathSegment::QuadTo(c, p) => Seg::Quad(point(c), point(p)),
			PathSegment::CubicTo(c1, c2, p) => Seg::Cubic(point(c1), point(c2), point(p)),
			PathSegment::Close => Seg::Close,
		});
		assert!(recovered.eq(path.segs().iter().copied()));
	}

	#[test]
	fn shared_geometry_strokes_match_uncached_strokes_across_styles_and_scales() {
		let black = Paint::Color(Color::Rgb(Rgb8::BLACK));
		let Node::Path(mut path) = shape(rect(0.0, 0.0, 24.0, 26.0), black.clone()) else {
			unreachable!();
		};
		let mut contour = PathBuilder::default();
		contour.parse("M2 25Q8 2 17 20L19 4L23 24");
		path.data = contour.finish().unwrap();

		let miter = StrokeStyle { width: 3.0, miter_limit: 10.0, ..Default::default() };
		let short_miter = StrokeStyle { miter_limit: 1.0, ..miter.clone() };
		let dash = StrokeStyle { dash: Some((Arc::from([5.0, 3.0]), 1.25)), ..miter };
		let shifted_dash = StrokeStyle { dash: Some((Arc::from([5.0, 3.0]), 2.5)), ..miter };
		let identity = Transform::identity();
		let large = Transform::from_scale(1.5, 1.5);
		let small = Transform::from_scale(0.125, 0.125);
		let renderer = Renderer::new(Rgb8::BLACK);
		let outline = path.data.skia_outline().unwrap();
		let mut actual = Pixmap::new(48, 48).unwrap();
		let mut expected = Pixmap::new(48, 48).unwrap();
		for (style, transform) in [
			(&miter, identity),
			(&short_miter, identity),
			(&miter, identity),
			(&dash, identity),
			(&shifted_dash, identity),
			(&dash, large),
			(&dash, small),
			(&dash, large),
			(&dash, identity),
		] {
			actual.data_mut().fill(0);
			expected.data_mut().fill(0);
			let stroke = Stroke { paint: black.clone(), opacity: 1.0, style: style.clone() };
			renderer.stroke_path(&path, &stroke, true, transform, &mut actual.as_mut());
			expected.stroke_path(
				&outline,
				&SkiaPaint::default(),
				&style.skia_stroke(),
				transform,
				None,
			);
			assert_eq!(actual.data(), expected.data(), "{style:?} at {transform:?}");
		}
	}

	fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
		Rect::new(x, y, w, h)
	}

	fn shape(bounds: Rect, paint: Paint) -> Node {
		let mut data = PathBuilder::default();
		data.rect(bounds.x, bounds.y, bounds.w, bounds.h, 0.0, 0.0);
		let data = data.finish().unwrap();
		let fill = Fill { paint, opacity: 1.0, rule: FillRule::NonZero };
		let axis_raster = stencil_svg::AxisRaster::classify(&data, Some(&fill), None);
		Node::Path(Box::new(PathNode {
			axis_raster,
			id: String::new(),
			visible: true,
			fill: Some(fill),
			stroke: None,
			paint_order: Default::default(),
			rendering_mode: ShapeRendering::CrispEdges,
			data,
			abs_transform: Affine2::IDENTITY,
			bounding_box: bounds,
			stroke_bounding_box: bounds,
		}))
	}

	fn solid(bounds: Rect, rgb: [u8; 3]) -> Node {
		shape(bounds, Paint::Color(Color::Rgb(Rgb8(rgb))))
	}

	fn group(children: impl Into<Vec<Node>>) -> Group {
		Group { children: children.into(), ..Group::default() }
	}

	fn pixels(mut root: Group, width: u32, height: u32) -> Pixels {
		root.recompute_bounds();
		let tree = Tree { size: Size::new(width as f32, height as f32), root };
		rasterize(&tree, &RasterOptions {
			target: Target::Size { width, height },
			..Default::default()
		})
		.unwrap()
	}

	fn pixel(pixels: &Pixels, x: u32, y: u32) -> [u8; 4] {
		pixels.data[(y * pixels.width + x) as usize].0
	}

	/// An 8×8 image whose columns are white where `white` says so, drawn
	/// `side` pixels wide and tall.
	fn striped(white: fn(u32) -> bool, side: u32, rendering_mode: ImageRendering) -> Pixels {
		let raster = RasterImage::from_pixels(Pixels {
			width:  8,
			height: 8,
			data:   (0..64)
				.map(|i| {
					let v = if white(i % 8) { 255 } else { 0 };
					PremulRgba8([v, v, v, 255])
				})
				.collect(),
		});
		let size = Size::splat(side as f32);
		let image = ImageNode {
			id: String::new(),
			visible: true,
			size,
			rendering_mode,
			kind: ImageKind::Raster(Arc::new(raster)),
			abs_transform: Affine2::IDENTITY,
			bounding_box: rect(0.0, 0.0, size.w, size.h),
		};
		pixels(group(vec![Node::Image(Box::new(image))]), side, side)
	}

	#[test]
	fn mild_minification_samples_the_original_image() {
		// One-texel stripes are flat gray in the half-size level. Below 2x
		// minification they still show.
		let drawn = striped(|x| x % 2 == 1, 5, ImageRendering::HighQuality);
		let row = [0, 1, 2, 3, 4].map(|x| pixel(&drawn, x, 2)[0]);
		let contrast = row.iter().max().unwrap() - row.iter().min().unwrap();
		assert!(contrast > 100, "{row:?}");
	}

	#[test]
	fn minification_integrates_svg_image_pixels_without_changing_nearest() {
		let smooth = striped(|x| x % 4 == 0, 2, ImageRendering::HighQuality);
		let nearest = striped(|x| x % 4 == 0, 2, ImageRendering::Pixelated);
		for y in 0..2 {
			for x in 0..2 {
				assert_eq!(pixel(&smooth, x, y), [64, 64, 64, 255]);
				assert_eq!(pixel(&nearest, x, y), [0, 0, 0, 255]);
			}
		}
	}

	#[test]
	fn raster_images_antialias_slanted_but_not_axis_aligned_edges() {
		let image = ImageNode {
			id:             String::new(),
			visible:        true,
			size:           Size::new(4.0, 4.0),
			rendering_mode: ImageRendering::Pixelated,
			kind:           ImageKind::Raster(Arc::new(RasterImage::from_pixels(Pixels {
				width:  1,
				height: 1,
				data:   vec![PremulRgba8([255, 0, 0, 255])],
			}))),
			abs_transform:  Affine2::IDENTITY,
			bounding_box:   rect(0.0, 0.0, 4.0, 4.0),
		};
		let draw = |transform| {
			let mut pixmap = Pixmap::new(8, 8).unwrap();
			Renderer::new(Rgb8::BLACK)
				.render_image(&image, transform, rect(0.0, 0.0, 8.0, 8.0), &mut pixmap.as_mut())
				.unwrap();
			pixmap
		};

		let slanted = draw(Transform::from_row(1.0, 0.0, 0.5, 1.0, 1.0, 1.0));
		assert_eq!(slanted.pixel(0, 2).unwrap().alpha(), 0);
		assert!((1..255).contains(&slanted.pixel(1, 2).unwrap().alpha()));
		assert_eq!(slanted.pixel(2, 2).unwrap().alpha(), 255);

		let aligned = draw(Transform::from_translate(1.5, 1.0));
		assert_eq!(aligned.pixel(0, 2).unwrap().alpha(), 0);
		assert_eq!(aligned.pixel(2, 2).unwrap().alpha(), 255);
		assert!(
			aligned
				.pixels()
				.iter()
				.all(|pixel| matches!(pixel.alpha(), 0 | 255))
		);
	}

	struct BitmapTypesetter(Arc<AtomicUsize>);

	impl Typesetter for BitmapTypesetter {
		fn typeset(&self, _: &str, _: &[TypesetSpan<'_>], _: TextFlow, out: &mut Vec<TypesetGlyph>) {
			out.push(TypesetGlyph {
				span:    0,
				cluster: 0,
				face:    1,
				glyph:   2,
				x:       0.0,
				y:       0.0,
				advance: 8.0,
				upright: false,
			});
		}

		fn metrics(&self, _: Option<u32>, _: &Font, _: f32) -> TypesetMetrics {
			TypesetMetrics { ascent: 8.0, descent: 2.0, ..Default::default() }
		}

		fn has_color(&self, _: u32) -> bool {
			true
		}

		fn color_glyph(&self, _: u32, _: u16, _: f32) -> Option<ColorGlyph> {
			let decodes = Arc::clone(&self.0);
			let image = RasterImage::from_glyph(
				[8, 8],
				move || {
					decodes.fetch_add(1, Ordering::Relaxed);
					let pixels =
						Pixels { width: 1, height: 1, data: vec![PremulRgba8([0, 255, 0, 255])] };
					Some((pixels, rect(2.0, 3.0, 2.0, 2.0)))
				},
				|pixels| {
					PixmapRef::from_bytes(cast_slice(&pixels.data), pixels.width, pixels.height)
						.unwrap()
						.encode_png()
						.unwrap()
				},
			);
			Some(ColorGlyph::Image {
				image:  ImageKind::Raster(Arc::new(image)),
				bounds: rect(1.0, -8.0, 8.0, 8.0),
			})
		}

		fn outline(&self, _: u32, _: u16, _: f32, _: Affine2, _: &mut dyn stencil_path::PathSink) {}
	}

	#[test]
	fn bitmap_glyph_decodes_once_when_drawn_without_changing_tree_bounds() {
		let decodes = Arc::new(AtomicUsize::new(0));
		let tree = Tree::from_str(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><text id="glyph" x="10" y="16">📷</text></svg>"#,
			&Options {
				typesetter: Some(Arc::new(BitmapTypesetter(Arc::clone(&decodes)))),
				..Options::default()
			},
		)
		.unwrap();
		let text = tree.node_by_id("glyph").unwrap();
		let bounds = text.abs_layer_bounding_box();
		assert_eq!(bounds, Some(rect(11.0, 8.0, 8.0, 8.0)));
		assert_eq!(decodes.load(Ordering::Relaxed), 0);
		for _ in 0..2 {
			let pixels = rasterize(&tree, &RasterOptions::default()).unwrap();
			assert_eq!(pixel(&pixels, 13, 11), [0, 255, 0, 255]);
			assert_eq!(pixel(&pixels, 12, 11), [0; 4]);
			assert_eq!(text.abs_layer_bounding_box(), bounds);
			assert_eq!(decodes.load(Ordering::Relaxed), 1);
		}
		let svg = tree.to_svg_string(&WriteOptions::default());
		let doc = xml::Document::parse(&svg).unwrap();
		let image = doc
			.descendants()
			.find(|node| node.has_tag_name("image"))
			.unwrap();
		assert_eq!(image.attribute("x"), Some("2"));
		assert_eq!(image.attribute("y"), Some("3"));
		assert_eq!(image.attribute("width"), Some("2"));
		assert!(
			image
				.attribute((xml::XLINK_NS, "href"))
				.unwrap()
				.starts_with("data:image/png;base64,")
		);
		assert_eq!(decodes.load(Ordering::Relaxed), 1);
	}

	#[test]
	fn direct_and_canvas_nodes_use_different_origins() {
		let mut node = solid(rect(1.0, 0.0, 1.0, 1.0), [255, 0, 0]);
		let Node::Path(path) = &mut node else {
			unreachable!()
		};
		path.abs_transform = Affine2::from_translation(Vec2::new(3.0, 0.0));
		let mut pm = Pixels { width: 6, height: 1, data: vec![PremulRgba8([0; 4]); 6] };
		let draw_in = |space, pm: &mut Pixels| {
			draw_node(&node, space, Affine2::IDENTITY, Rgb8::BLACK, &mut Canvas {
				width:  pm.width,
				height: pm.height,
				pixels: &mut pm.data,
			});
		};
		draw_in(Space::Parent, &mut pm);
		assert_eq!(pixel(&pm, 1, 0), [255, 0, 0, 255]);
		assert_eq!(pixel(&pm, 4, 0), [0; 4]);
		draw_in(Space::Document, &mut pm);
		assert_eq!(pixel(&pm, 4, 0), [255, 0, 0, 255]);
		let root = Group {
			transform: Affine2::from_translation(Vec2::new(3.0, 0.0)),
			abs_transform: Affine2::from_translation(Vec2::new(3.0, 0.0)),
			..group([node])
		};
		let pm = pixels(root, 6, 1);
		assert_eq!(pixel(&pm, 1, 0), [0; 4]);
		assert_eq!(pixel(&pm, 4, 0), [255, 0, 0, 255]);
	}

	#[test]
	fn paint_order_controls_the_fill_stroke_overlap() {
		for (paint_order, overlap) in [
			(PaintOrder::FillAndStroke, [0, 0, 255, 255]),
			(PaintOrder::StrokeAndFill, [255, 0, 0, 255]),
		] {
			let mut node = solid(rect(1.0, 1.0, 2.0, 2.0), [255, 0, 0]);
			let Node::Path(path) = &mut node else {
				unreachable!()
			};
			path.stroke = Some(Stroke {
				paint:   Paint::Color(Color::Rgb(Rgb8([0, 0, 255]))),
				opacity: 1.0,
				style:   StrokeStyle { width: 2.0, ..Default::default() },
			});
			path.stroke_bounding_box = rect(0.0, 0.0, 4.0, 4.0);
			path.paint_order = paint_order;
			let pm = pixels(group([node]), 4, 4);
			assert_eq!(pixel(&pm, 1, 2), overlap);
			assert_eq!(pixel(&pm, 0, 2), [0, 0, 255, 255]);
		}
	}

	#[test]
	fn opacity_is_applied_once_after_overlap() {
		let mut layer = group([
			solid(rect(1.0, 0.0, 2.0, 1.0), [255, 0, 0]),
			solid(rect(2.0, 0.0, 2.0, 1.0), [255, 0, 0]),
		]);
		layer.opacity = 0.5;
		let pm = pixels(group([Node::Group(Box::new(layer))]), 5, 1);
		assert_eq!(pixel(&pm, 0, 0), [0; 4]);
		for x in 1..4 {
			assert_eq!(pixel(&pm, x, 0), [128, 0, 0, 128]);
		}
	}

	#[test]
	fn blend_uses_the_backdrop_not_transparent_black() {
		let mut layer = group([solid(rect(1.0, 0.0, 2.0, 1.0), [255, 0, 0])]);
		layer.blend_mode = BlendMode::Multiply;
		let pm = pixels(
			group([solid(rect(0.0, 0.0, 2.0, 1.0), [0, 255, 0]), Node::Group(Box::new(layer))]),
			3,
			1,
		);
		assert_eq!(pixel(&pm, 0, 0), [0, 255, 0, 255]);
		assert_eq!(pixel(&pm, 1, 0), [0, 0, 0, 255]);
		assert_eq!(pixel(&pm, 2, 0), [255, 0, 0, 255]);
	}

	fn gradient() -> BaseGradient {
		BaseGradient {
			id:                  String::new(),
			transform:           Affine2::IDENTITY,
			spread_method:       SpreadMethod::Pad,
			color_interpolation: ColorInterpolation::SRGB,
			stops:               vec![
				Stop { offset: 0.0, color: Color::Rgb(Rgb8([255, 0, 0])), opacity: 1.0 },
				Stop { offset: 1.0, color: Color::Rgb(Rgb8([0, 0, 255])), opacity: 1.0 },
			],
		}
	}

	#[test]
	fn gradients_use_the_focal_radius_and_the_degenerate_endpoint() {
		let linear = LinearGradient { base: gradient(), x1: 2.5, y1: 0.0, x2: 2.5, y2: 0.0 };
		let radial = RadialGradient {
			base: gradient(),
			cx:   2.5,
			cy:   1.5,
			r:    2.5,
			fx:   2.5,
			fy:   1.5,
			fr:   1.5,
		};
		let pm = pixels(
			group([
				shape(rect(0.0, 0.0, 6.0, 1.0), Paint::LinearGradient(Arc::new(linear))),
				shape(rect(0.0, 1.0, 6.0, 1.0), Paint::RadialGradient(Arc::new(radial))),
			]),
			6,
			2,
		);
		assert_eq!(pixel(&pm, 2, 0), [0, 0, 255, 255]);
		assert_eq!(pixel(&pm, 3, 1), [255, 0, 0, 255]);
		assert_eq!(pixel(&pm, 5, 1), [0, 0, 255, 255]);
	}

	#[test]
	fn inherited_gradient_space_changes_color_but_not_straight_alpha() {
		let tree = Tree::from_str(
			r##"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="2">
				<defs>
					<linearGradient id="gamma">
						<stop stop-color="red" stop-opacity="0"/>
						<stop offset="1" stop-color="blue"/>
					</linearGradient>
					<g style="color-interpolation:linearRGB">
						<linearGradient id="linear" href="#gamma"/>
					</g>
				</defs>
				<rect width="9" height="1" fill="url(#gamma)"/>
				<rect y="1" width="9" height="1" fill="url(#linear)"/>
			</svg>"##,
			&Options::default(),
		)
		.unwrap();
		let image = rasterize(&tree, &RasterOptions::default()).unwrap();
		for (y, channel) in [(0, 64u8), (1, 94u8)] {
			for (actual, expected) in pixel(&image, 4, y)
				.into_iter()
				.zip([channel, 0, channel, 128])
			{
				assert!(actual.abs_diff(expected) <= 1, "{y}: {actual} vs {expected}");
			}
		}
	}

	fn clip(bounds: Rect, transform: Affine2, clip_path: Option<Arc<ClipPath>>) -> Arc<ClipPath> {
		let mut root = group([solid(bounds, [0; 3])]);
		root.recompute_bounds();
		Arc::new(ClipPath { id: String::new(), transform, clip_path, root })
	}

	#[test]
	fn rectangle_clip_holding_the_content_needs_no_layer() {
		let canvas = rect(0.0, 0.0, 6.0, 2.0);
		let clipped = |bounds| {
			let mut root = group([solid(rect(1.0, 0.0, 3.0, 1.0), [255; 3])]);
			root.clip_path = Some(clip(bounds, Affine2::IDENTITY, None));
			root.recompute_bounds();
			root
		};
		let redundant = |root: &Group| clip_is_redundant(root, Transform::identity(), canvas);
		assert!(redundant(&clipped(rect(0.0, 0.0, 6.0, 2.0))));
		assert!(redundant(&clipped(rect(1.0, 0.0, 3.0, 1.0))));
		// Cutting a column of the content, or part of one, takes the layer.
		assert!(!redundant(&clipped(rect(2.0, 0.0, 4.0, 2.0))));
		assert!(!redundant(&clipped(rect(1.5, 0.0, 4.0, 2.0))));

		// A child that blends with the backdrop needs the group's layer.
		let mut blending = clipped(rect(0.0, 0.0, 6.0, 2.0));
		let mut child = group([solid(rect(1.0, 0.0, 1.0, 1.0), [255; 3])]);
		child.blend_mode = BlendMode::Multiply;
		blending.children.push(Node::Group(Box::new(child)));
		blending.recompute_bounds();
		assert!(!redundant(&blending));

		// With or without the layer, a clip draws the same pixels.
		let cut = pixels(clipped(rect(2.0, 0.0, 4.0, 2.0)), 6, 2);
		assert_eq!(pixel(&cut, 1, 0), [0; 4]);
		assert_eq!(pixel(&cut, 2, 0), [255; 4]);
		let whole = pixels(clipped(rect(0.0, 0.0, 6.0, 2.0)), 6, 2);
		assert_eq!(pixel(&whole, 1, 0), [255; 4]);
		assert_eq!(pixel(&whole, 4, 0), [0; 4]);
	}

	#[test]
	fn clip_chain_intersects_geometry_in_its_own_space() {
		let mut root = group([solid(rect(0.0, 0.0, 6.0, 1.0), [255; 3])]);
		root.clip_path = Some(clip(
			rect(0.0, 0.0, 3.0, 1.0),
			Affine2::from_translation(Vec2::new(2.0, 0.0)),
			Some(clip(rect(1.0, 0.0, 2.0, 1.0), Affine2::IDENTITY, None)),
		));
		let pm = pixels(root, 6, 1);
		assert_eq!(pixel(&pm, 1, 0), [0; 4]);
		assert_eq!(pixel(&pm, 2, 0), [255; 4]);
		assert_eq!(pixel(&pm, 3, 0), [0; 4]);
	}

	#[test]
	fn masks_distinguish_black_alpha_from_luminance_and_clip_to_region() {
		for (kind, black) in [(MaskType::Alpha, [255; 4]), (MaskType::Luminance, [0; 4])] {
			let mut root = group([solid(rect(0.0, 0.0, 4.0, 1.0), [255; 3])]);
			root.mask = Some(Arc::new(SvgMask {
				id: String::new(),
				rect: rect(1.0, 0.0, 2.0, 1.0),
				kind,
				mask: None,
				root: group([
					solid(rect(0.0, 0.0, 4.0, 1.0), [255; 3]),
					solid(rect(1.0, 0.0, 1.0, 1.0), [0; 3]),
				]),
			}));
			let pm = pixels(root, 4, 1);
			assert_eq!(pixel(&pm, 0, 0), [0; 4]);
			assert_eq!(pixel(&pm, 1, 0), black);
			assert_eq!(pixel(&pm, 2, 0), [255; 4]);
			assert_eq!(pixel(&pm, 3, 0), [0; 4]);
		}
	}

	#[test]
	fn filter_subregions_stay_in_group_space_after_translation() {
		let mut layer = group([]);
		layer.transform = Affine2::from_translation(Vec2::new(4.0, 0.0));
		layer.abs_transform = layer.transform;
		layer.filters.push(Arc::new(Filter {
			id:         String::new(),
			rect:       rect(1.0, 0.0, 3.0, 1.0),
			primitives: vec![FilterPrimitive {
				rect:                rect(2.0, 0.0, 1.0, 1.0),
				color_interpolation: Default::default(),
				result:              String::new(),
				kind:                FilterKind::Flood {
					color:   Color::Rgb(Rgb8([0, 255, 0])),
					opacity: 1.0,
				},
			}],
		}));
		let pm = pixels(group([Node::Group(Box::new(layer))]), 8, 1);
		assert_eq!(pixel(&pm, 2, 0), [0; 4]);
		assert_eq!(pixel(&pm, 5, 0), [0; 4]);
		assert_eq!(pixel(&pm, 6, 0), [0, 255, 0, 255]);
		assert_eq!(pixel(&pm, 7, 0), [0; 4]);
	}

	fn fractional_pattern() -> Pattern {
		let mut square = solid(rect(0.0, 0.0, 1.25, 1.25), [255, 0, 0]);
		let Node::Path(path) = &mut square else {
			unreachable!()
		};
		path.rendering_mode = ShapeRendering::GeometricPrecision;
		Pattern {
			id:        String::new(),
			transform: Affine2::IDENTITY,
			rect:      rect(0.0, 0.0, 2.5, 2.5),
			root:      group([square]),
		}
	}

	#[test]
	fn fractional_pattern_tile_rounds_up_in_device_space() {
		let (tile, _) = Renderer::new(Rgb8::BLACK)
			.pattern_tile(&fractional_pattern(), Transform::from_scale(1.0, 1.5))
			.unwrap();
		assert_eq!((tile.width(), tile.height()), (3, 4));
	}

	#[test]
	fn fractional_pattern_keeps_its_period_and_coverage() {
		let paint = Paint::Pattern(Arc::new(fractional_pattern()));
		let pm = pixels(group([shape(rect(0.0, 0.0, 10.0, 5.0), paint)]), 10, 5);
		// Two 2.5px periods are five whole pixels: the pattern repeats there
		// exactly, which it would not if the period were snapped to 2 or 3.
		for y in 0..5 {
			for x in 0..5 {
				assert_eq!(pixel(&pm, x, y), pixel(&pm, x + 5, y), "({x}, {y})");
			}
		}
		assert_ne!(pixel(&pm, 0, 0), pixel(&pm, 3, 0));
		assert_ne!(pixel(&pm, 0, 0), pixel(&pm, 2, 0));
		// The square covers a quarter of each tile, however it is resampled.
		let coverage: u32 = (0..5)
			.flat_map(|y| (0..10).map(move |x| (x, y)))
			.map(|(x, y)| u32::from(pixel(&pm, x, y)[3]))
			.sum();
		let quarter = 10 * 5 * 255 / 4;
		assert!(coverage.abs_diff(quarter) < quarter / 10, "{coverage} vs {quarter}");
	}

	#[test]
	fn matching_pattern_resolution_keeps_identity_placement() {
		let mut pattern = Pattern {
			id:        String::new(),
			transform: Affine2::from_scale(Vec2::new(41.0, 1.0)),
			rect:      rect(0.0, 0.0, 1.0, 1.0),
			root:      group([solid(rect(0.0, 0.0, 0.5, 1.0), [0, 255, 0])]),
		};
		let (_, placement) = Renderer::new(Rgb8::BLACK)
			.pattern_tile(&pattern, Transform::identity())
			.unwrap();
		assert_eq!(placement, Transform::identity());
		assert!(matches!(pattern_quality(placement), FilterQuality::Nearest));

		// The same integral period needs the original placement once its
		// phase shifts off the device grid.
		pattern.rect.x = 0.125;
		let (_, placement) = Renderer::new(Rgb8::BLACK)
			.pattern_tile(&pattern, Transform::identity())
			.unwrap();
		assert_eq!(placement.tx, 5.125);
		assert_eq!(placement.sx, 41.0 * (1.0 / 41.0));
	}

	#[test]
	fn pattern_sampling_uses_device_offsets_and_axes() {
		let placement = Transform::from_row(0.5, 0.0, 0.0, 1.0, 0.25, 0.0);
		let device = Transform::from_scale(2.0, 1.0).pre_concat(placement);
		assert!(matches!(pattern_quality(device), FilterQuality::Bilinear));
		let device = Transform::from_row(2.0, 0.0, 0.0, 1.0, 0.5, 0.0).pre_concat(placement);
		assert!(matches!(pattern_quality(device), FilterQuality::Nearest));
		let device = Transform::from_row(2.0, 0.0, 0.25, 1.0, 0.5, 0.0).pre_concat(placement);
		assert!(matches!(pattern_quality(device), FilterQuality::Bicubic));
	}

	#[test]
	fn pattern_repeats_a_translated_nonzero_tile_origin() {
		let pattern = Pattern {
			id:        String::new(),
			transform: Affine2::from_translation(Vec2::new(1.0, 0.0)),
			rect:      rect(1.0, 0.0, 4.0, 1.0),
			root:      group([solid(rect(0.0, 0.0, 2.0, 1.0), [0, 255, 0])]),
		};
		let pm =
			pixels(group([shape(rect(0.0, 0.0, 8.0, 1.0), Paint::Pattern(Arc::new(pattern)))]), 8, 1);
		for x in 0..8 {
			let expected = if x % 4 >= 2 { [0, 255, 0, 255] } else { [0; 4] };
			assert_eq!(pixel(&pm, x, 0), expected);
		}
	}
}
