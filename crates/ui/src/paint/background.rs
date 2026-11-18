//! Backgrounds and masks: `background-color`, gradient and SVG image layers
//! with `background-size` / `-position` / `-repeat` / `-origin` / `-clip`, the
//! gradient-rim mask idiom (painted as a ring), `background-clip: text` paint,
//! and `mask-image` gradients as layer masks.

use std::{cell::Cell, ptr};

use smallvec::SmallVec;

use super::{PaintCx, emit::Emitter, geometry::BoxGeom};
use crate::{
	ComputedStyle, Document, NodeId,
	css::{
		self, BgRepeat, BgSize, ColorStop, Image, Keyword, Length, Position, Property, RepeatStyle,
		Value,
	},
	gfx,
};

/// Gradient geometry for a `w`×`h` box, relative to its top-left.
enum Geometry {
	/// Gradient line with its length (percent base for stop lengths).
	Linear { start: [f32; 2], end: [f32; 2], len: f32, repeating: bool },
	/// Ellipse center and radii (`rx` is the stop-length base).
	Radial { center: [f32; 2], radius: [f32; 2], repeating: bool },
	/// Sweep center and offset 0's direction (radians clockwise from up); stops
	/// are in turns.
	Conic { center: [f32; 2], angle: f32, repeating: bool },
}

/// A gradient's `at <position>` in a `w`×`h` box.
fn center(position: &Position, w: f32, h: f32, style: &ComputedStyle) -> [f32; 2] {
	[position.x.resolve(&style.length_context(w)), position.y.resolve(&style.length_context(h))]
}

/// Geometry and stops of a gradient image.
fn geometry<'a>(
	image: &'a Image,
	w: f32,
	h: f32,
	style: &ComputedStyle,
) -> Option<(Geometry, &'a [ColorStop])> {
	match image {
		Image::Linear(g) => {
			let (dx, dy) = match g.direction {
				css::LinearDirection::Angle(deg) => {
					let a = deg.to_radians();
					(a.sin(), -a.cos())
				},
				css::LinearDirection::Corner { right, bottom } => {
					let sx = if right { 1.0 } else { -1.0 };
					let sy = if bottom { 1.0 } else { -1.0 };
					let (vx, vy) = (sx * h, sy * w);
					let n = vx.hypot(vy).max(1e-6);
					(vx / n, vy / n)
				},
			};
			let len = (w * dx).abs() + (h * dy).abs();
			let (cx, cy) = (w * 0.5, h * 0.5);
			let half = len * 0.5;
			Some((
				Geometry::Linear {
					start: [cx - dx * half, cy - dy * half],
					end: [cx + dx * half, cy + dy * half],
					len,
					repeating: g.repeating,
				},
				&g.stops,
			))
		},
		Image::Radial(g) => {
			let [cx, cy] = center(&g.position, w, h, style);
			let (l, r, t, b) = (cx.abs(), (w - cx).abs(), cy.abs(), (h - cy).abs());
			let circle = g.shape == css::RadialShape::Circle;
			let radius = match &g.size {
				css::RadialSize::ClosestSide => {
					if circle {
						let m = l.min(r).min(t).min(b);
						[m, m]
					} else {
						[l.min(r), t.min(b)]
					}
				},
				css::RadialSize::FarthestSide => {
					if circle {
						let m = l.max(r).max(t).max(b);
						[m, m]
					} else {
						[l.max(r), t.max(b)]
					}
				},
				css::RadialSize::ClosestCorner => {
					let (x, y) = (l.min(r), t.min(b));
					if circle {
						let m = x.hypot(y);
						[m, m]
					} else {
						[x * std::f32::consts::SQRT_2, y * std::f32::consts::SQRT_2]
					}
				},
				css::RadialSize::FarthestCorner => {
					let (x, y) = (l.max(r), t.max(b));
					if circle {
						let m = x.hypot(y);
						[m, m]
					} else {
						[x * std::f32::consts::SQRT_2, y * std::f32::consts::SQRT_2]
					}
				},
				css::RadialSize::Circle(len) => {
					let m = len.resolve(&style.length_context(w));
					[m, m]
				},
				css::RadialSize::Ellipse(a, b) => {
					[a.resolve(&style.length_context(w)), b.resolve(&style.length_context(h))]
				},
			};
			(radius[0] > 0.0 && radius[1] > 0.0).then_some((
				Geometry::Radial { center: [cx, cy], radius, repeating: g.repeating },
				&g.stops[..],
			))
		},
		Image::Conic(g) => Some((
			Geometry::Conic {
				center:    center(&g.position, w, h, style),
				angle:     g.from.to_radians(),
				repeating: g.repeating,
			},
			&g.stops,
		)),
		Image::None | Image::Url(_) | Image::Registered { .. } | Image::Paint { .. } => None,
	}
}

/// Resolves stop positions to offsets along a gradient of length `len`
/// (CSS Images 3 §3.4.3: missing ends are 0 / 1, positions never decrease,
/// missing runs spread evenly).
pub fn stops(list: &[ColorStop], len: f32, style: &ComputedStyle, out: &mut Vec<gfx::Stop>) {
	out.clear();
	let cx = style.length_context(len);
	let count = list.len();
	let mut offsets: SmallVec<[Option<f32>; 8]> = list
		.iter()
		.map(|s| {
			s.position
				.as_ref()
				.map(|p: &Length| if len > 0.0 { p.resolve(&cx) / len } else { 0.0 })
		})
		.collect();
	if count == 0 {
		return;
	}
	if offsets[0].is_none() {
		offsets[0] = Some(0.0);
	}
	if offsets[count - 1].is_none() {
		offsets[count - 1] = Some(1.0);
	}
	let mut max = f32::NEG_INFINITY;
	for o in offsets.iter_mut().flatten() {
		max = max.max(*o);
		*o = max;
	}
	let mut i = 0;
	while i < count {
		if offsets[i].is_some() {
			i += 1;
			continue;
		}
		let start = i - 1;
		let mut end = i;
		while offsets[end].is_none() {
			end += 1;
		}
		let (a, b) = (offsets[start].unwrap_or(0.0), offsets[end].unwrap_or(1.0));
		let span = (end - start) as f32;
		for (k, slot) in offsets.iter_mut().enumerate().take(end).skip(i) {
			*slot = Some(a + (b - a) * (k - start) as f32 / span);
		}
		i = end;
	}
	out.extend(
		list
			.iter()
			.zip(&offsets)
			.map(|(s, o)| gfx::Stop { offset: o.unwrap_or(0.0), color: s.color }),
	);
}

/// A gradient image (or a registered image function's paint) as a paint
/// over a `w`×`h` box (geometry relative to its top-left).
pub fn gradient_paint(image: &Image, w: f32, h: f32, style: &ComputedStyle) -> Option<gfx::Paint> {
	if let Image::Registered { id, args } = image {
		return super::functions::image(style, *id, args, [w, h]);
	}
	let (geo, list) = geometry(image, w, h, style)?;
	let mut out = Vec::with_capacity(list.len());
	Some(match geo {
		Geometry::Linear { start, end, len, repeating } => {
			stops(list, len, style, &mut out);
			gfx::Paint::Linear(gfx::LinearGradient { start, end, stops: out, repeating, tile: None })
		},
		Geometry::Radial { center, radius, repeating } => {
			stops(list, radius[0], style, &mut out);
			gfx::Paint::Radial(gfx::RadialGradient {
				center,
				radius,
				stops: out,
				repeating,
				tile: None,
			})
		},
		Geometry::Conic { center, angle, repeating } => {
			stops(list, 1.0, style, &mut out);
			gfx::Paint::Conic(gfx::ConicGradient { center, angle, stops: out, repeating, tile: None })
		},
	})
}

/// A background layer's gradient paint as built last ([`layer_paint`]).
#[derive(Clone, Debug)]
pub(super) struct Gradient {
	/// The layer's index in `background-image`.
	layer: usize,
	/// The tile size it was built for.
	size:  [f32; 2],
	/// [`gradient_paint`] for that size (`None`: the layer paints nothing).
	paint: Option<gfx::Paint>,
}

/// A node's retained [`Gradient`]s, one per gradient layer painted.
pub(super) type Gradients = SmallVec<[Gradient; 1]>;

/// [`gradient_paint`] of `node`'s background layer `i` (`image`, of its
/// computed style `style`) over a `size` tile.
///
/// A CSS gradient's paint follows from the style and the tile size alone,
/// so it is retained per layer in the node's [`super::NodePaint`] and built
/// again only for another tile size. The entries belong to the style the
/// node's look was derived from, and [`super::look::refresh`] drops them
/// with it: they serve only while `style` is that one. Registered image
/// functions may read anything and are asked every time.
fn layer_paint(
	doc: &Document,
	node: NodeId,
	style: &ComputedStyle,
	i: usize,
	image: &Image,
	size: [f32; 2],
) -> Option<gfx::Paint> {
	let paint = &doc.node(node).paint;
	let retained = matches!(image, Image::Linear(_) | Image::Radial(_) | Image::Conic(_))
		&& paint
			.style
			.as_deref()
			.is_some_and(|held| ptr::eq(held, style));
	if !retained {
		return gradient_paint(image, size[0], size[1], style);
	}
	let mut gradients = paint.gradients.get_or_init(Box::default).borrow_mut();
	if let Some(built) = gradients.iter().find(|g| g.layer == i && g.size == size) {
		return built.paint.clone();
	}
	let built = gradient_paint(image, size[0], size[1], style);
	gradients.retain(|g| g.layer != i);
	gradients.push(Gradient { layer: i, size, paint: built.clone() });
	built
}

/// A gradient `mask-image` over a `w`×`h` box as a layer mask.
fn gradient_mask(image: &Image, w: f32, h: f32, style: &ComputedStyle) -> Option<gfx::Mask> {
	let (geo, list) = geometry(image, w, h, style)?;
	let mut out = Vec::with_capacity(list.len());
	let alpha = |out: &[gfx::Stop]| out.iter().map(|s| (s.offset, s.color.a())).collect();
	Some(match geo {
		Geometry::Linear { start, end, len, repeating } => {
			stops(list, len, style, &mut out);
			gfx::Mask::Linear { start, end, stops: alpha(&out), repeating }
		},
		Geometry::Radial { center, radius, repeating } => {
			stops(list, radius[0], style, &mut out);
			gfx::Mask::Radial { center, radius, stops: alpha(&out), repeating }
		},
		Geometry::Conic { center, angle, repeating } => {
			stops(list, 1.0, style, &mut out);
			gfx::Mask::Conic { center, angle, stops: alpha(&out), repeating }
		},
	})
}

/// Layer `i` of a comma-separated keyword list property.
fn keyword_at(style: &ComputedStyle, p: Property, i: usize, default: Keyword) -> Keyword {
	match style.get(p) {
		Value::Keywords(list) if !list.is_empty() => list[i % list.len()],
		Value::Keyword(k) => *k,
		_ => default,
	}
}

/// The image layers of `p`.
fn images(style: &ComputedStyle, p: Property) -> &[Image] {
	match style.get(p) {
		Value::Images(list) => list,
		_ => &[],
	}
}

/// Layer `i` of `background-size`.
fn size_at(style: &ComputedStyle, i: usize) -> BgSize {
	match style.get(Property::BackgroundSize) {
		Value::Sizes(list) if !list.is_empty() => list[i % list.len()].clone(),
		_ => BgSize::Explicit(None, None),
	}
}

/// Layer `i` of `background-position`.
fn position_at(style: &ComputedStyle, i: usize) -> Position {
	match style.get(Property::BackgroundPosition) {
		Value::Positions(list) if !list.is_empty() => list[i % list.len()].clone(),
		Value::Position(p) => p.clone(),
		_ => Position { x: Length::Percent(0.0), y: Length::Percent(0.0) },
	}
}

/// Layer `i` of `background-repeat`.
fn repeat_at(style: &ComputedStyle, i: usize) -> BgRepeat {
	match style.get(Property::BackgroundRepeat) {
		Value::Repeats(list) if !list.is_empty() => list[i % list.len()],
		_ => BgRepeat { x: RepeatStyle::Repeat, y: RepeatStyle::Repeat },
	}
}

/// Tile size of a layer in positioning area `area`; `intrinsic` for images.
fn tile_size(
	size: &BgSize,
	area: &gfx::Rect,
	intrinsic: Option<[f32; 2]>,
	style: &ComputedStyle,
) -> [f32; 2] {
	let [w, h] = raw_tile_size(size, area, intrinsic, style);
	[layout_unit(w), layout_unit(h)]
}

/// Truncates to Blink's `LayoutUnit` (1/64 px, toward zero), which background
/// geometry (tile size, position offsets) is computed in: `11.42px` tiles are
/// `11.40625px` wide, and the drift adds up over a canvas of dots.
fn layout_unit(v: f32) -> f32 {
	(v * 64.0).trunc() / 64.0
}

/// [`tile_size`] before `LayoutUnit` quantization.
fn raw_tile_size(
	size: &BgSize,
	area: &gfx::Rect,
	intrinsic: Option<[f32; 2]>,
	style: &ComputedStyle,
) -> [f32; 2] {
	match (size, intrinsic) {
		(BgSize::Cover | BgSize::Contain, Some([iw, ih])) if iw > 0.0 && ih > 0.0 => {
			let (sx, sy) = (area.w / iw, area.h / ih);
			let s = if matches!(size, BgSize::Cover) {
				sx.max(sy)
			} else {
				sx.min(sy)
			};
			[iw * s, ih * s]
		},
		(BgSize::Cover | BgSize::Contain, _) => [area.w, area.h],
		(BgSize::Explicit(w, h), _) => {
			let w = w.as_ref().map(|l| l.resolve(&style.length_context(area.w)));
			let h = h.as_ref().map(|l| l.resolve(&style.length_context(area.h)));
			match (w, h, intrinsic) {
				(Some(w), Some(h), _) => [w, h],
				(Some(w), None, Some([iw, ih])) if iw > 0.0 => [w, w * ih / iw],
				(None, Some(h), Some([iw, ih])) if ih > 0.0 => [h * iw / ih, h],
				(None, None, Some(i)) => i,
				(w, h, _) => [w.unwrap_or(area.w), h.unwrap_or(area.h)],
			}
		},
	}
}

/// Tile top-left for `background-position` in `area`.
fn tile_origin(
	pos: &Position,
	area: &gfx::Rect,
	[tw, th]: [f32; 2],
	style: &ComputedStyle,
) -> [f32; 2] {
	[
		area.x + layout_unit(pos.x.resolve(&style.length_context(area.w - tw))),
		area.y + layout_unit(pos.y.resolve(&style.length_context(area.h - th))),
	]
}

/// Resolves image size, position and per-axis repeat (including round/space)
/// once for both box fills and background-clipped glyphs.
fn tile_layout(
	style: &ComputedStyle,
	i: usize,
	area: &gfx::Rect,
	intrinsic: Option<[f32; 2]>,
) -> Option<gfx::Tile> {
	let mut size = tile_size(&size_at(style, i), area, intrinsic, style);
	if size.iter().any(|v| !v.is_finite() || *v <= 0.0) {
		return None;
	}
	let modes = repeat_at(style, i);
	let modes = [modes.x, modes.y];
	let extent = [area.w, area.h];
	for axis in 0..2 {
		if modes[axis] == RepeatStyle::Round && extent[axis] > 0.0 {
			size[axis] = extent[axis] / (extent[axis] / size[axis]).round().max(1.0);
		}
	}
	let mut origin = tile_origin(&position_at(style, i), area, size, style);
	let mut repeat = modes.map(|mode| mode != RepeatStyle::NoRepeat);
	let mut spacing = [0.0; 2];
	for axis in 0..2 {
		if modes[axis] == RepeatStyle::Space {
			let count = (extent[axis] / size[axis]).floor();
			if count >= 2.0 {
				spacing[axis] = (extent[axis] - count * size[axis]) / (count - 1.0);
				origin[axis] = [area.x, area.y][axis];
			} else {
				repeat[axis] = false;
			}
		}
	}
	Some(gfx::Tile { origin, size, repeat, spacing })
}

/// Paints `background-color` and every image layer not clipped to text of
/// `node` (styled `style`).
pub fn paint_background(e: &mut Emitter<'_>, node: NodeId, style: &ComputedStyle, g: &BoxGeom) {
	paint_color(e, style, g, 1.0);
	let list = images(style, Property::BackgroundImage);
	for (i, image) in list.iter().enumerate().rev() {
		let clip = keyword_at(style, Property::BackgroundClip, i, Keyword::BorderBox);
		if clip == Keyword::Text || *image == Image::None {
			continue;
		}
		paint_layer(e, node, style, g, i, image, clip);
	}
}

/// Paints the background color of `style` over `g`, clipped like the
/// bottom image layer, its alpha multiplied by `opacity` (an opacity folded
/// into it, see [`super::order::folds`]).
pub fn paint_color(e: &mut Emitter<'_>, style: &ComputedStyle, g: &BoxGeom, opacity: f32) {
	let bottom = images(style, Property::BackgroundImage).len().max(1) - 1;
	let color = style.color(Property::BackgroundColor).fade(opacity);
	let color_clip = keyword_at(style, Property::BackgroundClip, bottom, Keyword::BorderBox);
	if color.a() > 0.0 && color_clip != Keyword::Text {
		let (r, radii) = g.area(color_clip);
		e.scene.fill(r, radii, &gfx::Paint::Solid(color));
	}
}

/// Paints one background image layer.
fn paint_layer(
	e: &mut Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	g: &BoxGeom,
	i: usize,
	image: &Image,
	clip_kw: Keyword,
) {
	let (clip, clip_radii) = g.area(clip_kw);
	if clip.is_empty() {
		return;
	}
	let (area, _) = g.area(keyword_at(style, Property::BackgroundOrigin, i, Keyword::PaddingBox));
	if let Image::Url(url) = image {
		let Some(image) = e.urls.get(url, node, e.fonts, e.gpu, e.renderer, e.frame) else {
			return;
		};
		let Some(tile) = tile_layout(style, i, &area, Some(image.size())) else {
			return;
		};
		if tile.size[0] < 0.5 || tile.size[1] < 0.5 {
			return;
		}
		paint_image_tiles(e, &image, &clip, &clip_radii, tile, super::image_sampling(style));
		return;
	}
	let Some(mut tile) = tile_layout(style, i, &area, None) else {
		return;
	};
	let at = tile.origin;
	let tile_rect = gfx::Rect::new(at[0], at[1], tile.size[0], tile.size[1]);
	if let Image::Paint { source, args } = image {
		if let Some(paint) = super::functions::paint_source(*source) {
			e.scene.push_clip(clip, clip_radii);
			paint_source(e, node, style, g, tile_rect, paint, args);
			e.scene.pop_clip();
		}
		return;
	}
	let Some(mut paint) = layer_paint(e.doc, node, style, i, image, tile.size) else {
		return;
	};
	if matches!(paint, gfx::Paint::SvgGradient(_)) {
		// An SVG gradient a registered image function makes lies relative
		// to what it fills: one tile, clipped. Registered paint kinds tile
		// and move like gradients below.
		e.scene.push_clip(clip, clip_radii);
		e.scene.fill(tile_rect, gfx::Radii::ZERO, &paint);
		e.scene.pop_clip();
		return;
	}
	let covers = tile_rect.x <= clip.x + 0.01
		&& tile_rect.y <= clip.y + 0.01
		&& tile_rect.right() >= clip.right() - 0.01
		&& tile_rect.bottom() >= clip.bottom() - 0.01;
	if covers {
		paint.translate(at[0] - clip.x, at[1] - clip.y);
		e.scene.fill(clip, clip_radii, &paint);
		return;
	}
	let mut rect = clip;
	if !tile.repeat[0] {
		rect.x = tile_rect.x;
		rect.w = tile_rect.w;
	}
	if !tile.repeat[1] {
		rect.y = tile_rect.y;
		rect.h = tile_rect.h;
	}
	let rect = rect.intersect(&clip);
	if rect.is_empty() {
		return;
	}
	tile.origin = [at[0] - rect.x, at[1] - rect.y];
	paint.set_tile(tile);
	if rect == clip {
		e.scene.fill(rect, clip_radii, &paint);
	} else if clip_radii.is_zero() {
		e.scene.fill(rect, gfx::Radii::ZERO, &paint);
	} else {
		e.scene.push_clip(clip, clip_radii);
		e.scene.fill(rect, gfx::Radii::ZERO, &paint);
		e.scene.pop_clip();
	}
}

/// Runs paint source `paint` with `args` for `node`'s layer whose tile is
/// `tile` (one tile; the caller clips), noting the frames it asks for as a
/// painter's are.
fn paint_source(
	e: &mut Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	g: &BoxGeom,
	tile: gfx::Rect,
	paint: super::functions::PaintSource,
	args: &[Value],
) {
	let animate = Cell::new(false);
	let wake = Cell::new(None);
	let list = super::ListPaint::default();
	let mut cx = PaintCx {
		scene: &mut *e.scene,
		node,
		origin: [g.border.x, g.border.y],
		content: tile,
		style,
		scale: e.scale,
		now: e.now,
		doc: e.doc,
		fonts: &mut *e.fonts,
		gpu: e.gpu,
		renderer: &mut *e.renderer,
		masks: &mut *e.masks,
		retained: &mut *e.retained,
		frame: e.frame,
		animate: &animate,
		wake: &wake,
		view: None,
		list: Some(&list),
		snap: e.snap,
	};
	paint(&mut cx, args);
	if list.image.get() {
		e.block_list();
	}
	let wake = wake.get();
	if animate.get() || wake.is_some_and(|at| at <= e.now) {
		e.timed.push(node);
		e.animating = true;
	} else if let Some(at) = wake {
		e.wakes.retain(|&(n, _)| n != node);
		e.wakes.push((node, at));
	}
}

/// Tiles a retained vector drawing or uploaded image over `clip`.
fn paint_image_tiles(
	e: &mut Emitter<'_>,
	image: &super::svg_image::UrlImage,
	clip: &gfx::Rect,
	radii: &gfx::Radii,
	tile: gfx::Tile,
	sampling: gfx::Sampling,
) {
	const MAX_TILES: usize = 4096;
	let gfx::Tile { origin: at, size: [tw, th], repeat: rep, spacing } = tile;
	let step = [tw + spacing[0], th + spacing[1]];
	let first = |start: f32, lo: f32, step: f32, repeat: bool| {
		if repeat {
			start - ((start - lo) / step).ceil() * step
		} else {
			start
		}
	};
	let x0 = first(at[0], clip.x, step[0], rep[0]);
	let y0 = first(at[1], clip.y, step[1], rep[1]);
	let x_end = if rep[0] { clip.right() } else { x0 + tw };
	let y_end = if rep[1] { clip.bottom() } else { y0 + th };
	e.scene.push_clip(*clip, *radii);
	let mut count = 0;
	let mut y = y0;
	while y < y_end && count < MAX_TILES {
		let mut x = x0;
		while x < x_end && count < MAX_TILES {
			let r = gfx::Rect::new(x, y, tw, th);
			if r.intersects(clip) {
				image.draw(e.scene, r, sampling);
				count += 1;
			}
			x += step[0];
		}
		y += step[1];
	}
	e.scene.pop_clip();
}

/// Whether a gradient paints fully opaque black-or-any color everywhere
/// (`linear-gradient(#000 0 0)`).
fn solid(image: &Image) -> bool {
	matches!(image, Image::Linear(g) if !g.stops.is_empty() && g.stops.iter().all(|s| s.color.a() >= 1.0))
}

/// The gradient-rim idiom: `mask: linear-gradient(#000 0 0) content-box
/// exclude, linear-gradient(#000 0 0)` keeps only the padding ring.
pub fn is_ring_mask(style: &ComputedStyle) -> bool {
	let [a, b] = images(style, Property::MaskImage) else {
		return false;
	};
	solid(a)
		&& solid(b)
		&& matches!(
			keyword_at(style, Property::MaskComposite, 0, Keyword::Add),
			Keyword::Exclude | Keyword::Subtract
		)
		&& (keyword_at(style, Property::MaskClip, 0, Keyword::BorderBox) == Keyword::ContentBox
			|| keyword_at(style, Property::MaskOrigin, 0, Keyword::BorderBox) == Keyword::ContentBox)
}

/// Paints the ring of the gradient-rim idiom: the first background layer (or
/// color) in the border-box rim as wide as border + padding.
pub fn paint_ring(e: &mut Emitter<'_>, style: &ComputedStyle, g: &BoxGeom) {
	let width = g.widths[0] + g.padding[0];
	if width <= 0.0 {
		return;
	}
	let paint = images(style, Property::BackgroundImage)
		.iter()
		.find_map(|image| gradient_paint(image, g.border.w, g.border.h, style))
		.unwrap_or_else(|| gfx::Paint::Solid(style.color(Property::BackgroundColor)));
	if let gfx::Paint::Solid(c) = &paint
		&& c.a() <= 0.0
	{
		return;
	}
	e.scene.ring(g.border, g.radii, width, &paint);
}

/// The layer mask for the first gradient `mask-image` over a `w`×`h` border
/// box.
pub fn layer_mask(style: &ComputedStyle, w: f32, h: f32) -> Option<gfx::Mask> {
	if is_ring_mask(style) {
		return None;
	}
	images(style, Property::MaskImage)
		.iter()
		.find_map(|image| gradient_mask(image, w, h, style))
}

/// Whether any background layer of `style` clips to text (the only case
/// [`text_paint`] returns a paint).
pub fn clips_to_text(style: &ComputedStyle) -> bool {
	match style.get(Property::BackgroundClip) {
		Value::Keywords(list) => list.contains(&Keyword::Text),
		Value::Keyword(k) => *k == Keyword::Text,
		_ => false,
	}
}

/// The paint for glyphs of a box with `background-clip: text`, in the
/// current coordinate space; `None` when no layer clips to text.
pub fn text_paint(style: &ComputedStyle, g: &BoxGeom) -> Option<gfx::Paint> {
	let list = images(style, Property::BackgroundImage);
	for (i, image) in list.iter().enumerate() {
		if keyword_at(style, Property::BackgroundClip, i, Keyword::BorderBox) != Keyword::Text {
			continue;
		}
		let (area, _) = g.area(keyword_at(style, Property::BackgroundOrigin, i, Keyword::PaddingBox));
		let Some(tile) = tile_layout(style, i, &area, None) else {
			continue;
		};
		let Some(mut paint) = gradient_paint(image, tile.size[0], tile.size[1], style) else {
			continue;
		};
		paint.set_tile(tile);
		return Some(paint);
	}
	let bottom = list.len().max(1) - 1;
	(keyword_at(style, Property::BackgroundClip, bottom, Keyword::BorderBox) == Keyword::Text)
		.then(|| gfx::Paint::Solid(style.color(Property::BackgroundColor)))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(src: &str) -> Image {
		let (decls, errors) = css::parse_inline(&format!("background-image:{src}"));
		assert!(errors.is_empty(), "{errors:?}");
		match &decls[0].value {
			css::DeclValue::Value(Value::Images(list)) => list[0].clone(),
			other => panic!("{other:?}"),
		}
	}

	#[test]
	fn dot_grid_radial_stops_resolve_against_the_tile_ray() {
		let style = ComputedStyle::initial();
		let image = parse("radial-gradient(circle,#000 0 1px,transparent 1.4px)");
		let Some(gfx::Paint::Radial(g)) = gradient_paint(&image, 16.0, 16.0, &style) else {
			panic!("expected radial");
		};
		let r = 8.0f32.hypot(8.0);
		assert_eq!(g.center, [8.0, 8.0]);
		assert!((g.radius[0] - r).abs() < 1e-4);
		let offsets: Vec<f32> = g.stops.iter().map(|s| s.offset).collect();
		assert!(
			(offsets[1] - 1.0 / r).abs() < 1e-4 && (offsets[2] - 1.4 / r).abs() < 1e-4,
			"{offsets:?}"
		);
	}

	#[test]
	fn tile_geometry_truncates_to_layout_units_like_blink() {
		let style = ComputedStyle::initial();
		let area = gfx::Rect::new(0.0, 0.0, 1400.0, 900.0);
		let size = BgSize::Explicit(Some(Length::Px(11.42)), Some(Length::Px(11.42)));
		let tile = tile_size(&size, &area, None, &style);
		assert_eq!(tile, [11.406_25, 11.406_25]);
		let pos = Position { x: Length::Px(-418.1), y: Length::Px(7.99) };
		assert_eq!(tile_origin(&pos, &area, tile, &style), [-418.093_75, 7.984_375]);
	}

	#[test]
	fn linear_angle_line_spans_the_box_corners() {
		let style = ComputedStyle::initial();
		let image = parse("linear-gradient(90deg,red,blue 25%,lime)");
		let Some(gfx::Paint::Linear(g)) = gradient_paint(&image, 200.0, 50.0, &style) else {
			panic!("expected linear");
		};
		assert!((g.start[0]).abs() < 1e-3 && (g.end[0] - 200.0).abs() < 1e-3);
		let offsets: Vec<f32> = g.stops.iter().map(|s| s.offset).collect();
		assert_eq!(offsets, vec![0.0, 0.25, 1.0]);
	}
}
