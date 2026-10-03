//! Typed CSS bindings for analytic geometry, procedural backgrounds and
//! filters.
//!
//! Coordinates resolve in the border box (backgrounds use their image tile).
//! The CSS clock is seconds, with no implicit animation loop. Variable-blur
//! images are real GPU masks, owned by the node and retained by recorded
//! scenes; changing a declaration or removing a node releases obsolete
//! resources. URL masks accept image `data:` URLs and native local/file URLs
//! (SVG or a supported raster codec). Missing or undecodable resources have no
//! coverage. `mask-mode: alpha` / `match-source` reads image alpha; `luminance`
//! reads premultiplied sRGB luminance, matching the renderer's SVG-mask
//! convention.

use std::rc::Rc;

use stencil_color::Rgba;

use super::{background, convert, emit::Emitter};
use crate::{
	ComputedStyle, NodeId,
	css::{self, Image, Keyword, Property, Value},
	gfx,
};

/// Retained native resources of one node. Empty ordinary styles allocate
/// nothing.
#[derive(Clone, Debug, Default)]
pub(crate) struct NativeCache {
	shape: Option<(Rc<ComputedStyle>, [f32; 2], gfx::ShapeSet)>,
	masks: Vec<CachedMask>,
}

#[derive(Clone, Debug)]
struct CachedMask {
	property:  Property,
	index:     usize,
	image:     Image,
	context:   [css::LengthContext; 2],
	bounds:    gfx::Rect,
	scale:     f32,
	time:      f32,
	luminance: bool,
	lease:     gfx::ImageLease,
}

impl NativeCache {
	/// Retire resources as soon as a class/style stops selecting them.
	pub(crate) fn refresh(&mut self, style: &ComputedStyle) {
		if self.shape.is_some()
			&& !has_shape(style)
			&& ![Property::Filter, Property::BackdropFilter]
				.into_iter()
				.any(|p| {
					convert::filter_list(style, p)
						.iter()
						.any(|f| matches!(f, css::FilterFn::AnalyticLens { .. }))
				}) {
			self.shape = None;
		}
		self.masks.retain(|mask| {
			matches!(
				convert::filter_list(style, mask.property).get(mask.index),
				Some(css::FilterFn::VariableBlur { mask: image, sigma })
					if **image == mask.image && !sigma.is_zero()
			)
		});
	}
}

/// Authored CSS clock, in seconds; static styles stay at zero.
pub(crate) fn time(style: &ComputedStyle) -> f32 {
	match style.get(Property::StencilTime) {
		Value::Time(t) => *t,
		_ => 0.0,
	}
}

/// Whether this style selects an analytic content/backdrop mask.
pub(crate) fn has_shape(style: &ComputedStyle) -> bool {
	matches!(style.get(Property::StencilShape), Value::ShapeUnion(Some(_)))
}

/// Spatial CSS effects require border-box coordinates even without a transform.
pub(crate) fn local_space(style: &ComputedStyle) -> bool {
	has_shape(style)
		|| [Property::Filter, Property::BackdropFilter]
			.into_iter()
			.any(|p| {
				convert::filter_list(style, p).iter().any(|f| match f {
					css::FilterFn::AnalyticLens { strength, pre_blur, .. } => {
						strength.iter().any(|s| !s.is_zero()) || !pre_blur.is_zero()
					},
					css::FilterFn::Ripple { amplitude, frequency, speed, .. } => {
						!amplitude.is_zero() && *frequency > 0.0 && *speed > 0.0 && time(style) > 0.0
					},
					css::FilterFn::VariableBlur { sigma, .. } => !sigma.is_zero(),
					css::FilterFn::SnapshotWarp { progress, .. }
					| css::FilterFn::Dissolve { progress, .. } => *progress > 0.0,
					_ => false,
				})
			})
}

fn rect(style: &ComputedStyle, lengths: &[css::Length; 4], w: f32, h: f32) -> gfx::Rect {
	let x = style.length_context(w);
	let y = style.length_context(h);
	gfx::Rect::new(
		lengths[0].resolve(&x),
		lengths[1].resolve(&y),
		lengths[2].resolve(&x).max(0.0),
		lengths[3].resolve(&y).max(0.0),
	)
}

fn shape(style: &ComputedStyle, w: f32, h: f32) -> Option<gfx::ShapeSet> {
	let Value::ShapeUnion(Some(union)) = style.get(Property::StencilShape) else {
		return None;
	};
	let cx = style.length_context(w.min(h));
	let shapes: Vec<_> = union
		.shapes
		.iter()
		.map(|s| {
			let rect = rect(style, &s.rect, w, h);
			gfx::Shape {
				rect,
				radii: gfx::Radii::all(s.radius.resolve(&cx)).clamped(&rect),
				exponent: s.exponent,
			}
		})
		.collect();
	Some(gfx::ShapeSet::new(shapes, union.smoothness.resolve(&cx)))
}

/// The retained common shape; clones only its Arc on unchanged frames.
pub(crate) fn layer_shape(
	e: &Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	w: f32,
	h: f32,
) -> Option<gfx::ShapeSet> {
	if !has_shape(style) {
		return None;
	}
	Some(cached_shape(e, node, style, w, h))
}

fn cached_shape(
	e: &Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	w: f32,
	h: f32,
) -> gfx::ShapeSet {
	let n = e.doc.node(node);
	let mut cache = n.paint.native.borrow_mut();
	if let Some((old, size, shape)) = &cache.shape
		&& *size == [w, h]
		&& (Rc::ptr_eq(old, &n.style.computed)
			|| (old.get(Property::StencilShape) == style.get(Property::StencilShape)
				&& old.length_context(w) == style.length_context(w)
				&& (has_shape(style) || convert::radii(old, w, h) == convert::radii(style, w, h))))
	{
		return shape.clone();
	}
	let shape = shape(style, w, h).unwrap_or_else(|| {
		gfx::ShapeSet::new(
			vec![gfx::Shape {
				rect:     gfx::Rect::new(0.0, 0.0, w, h),
				radii:    convert::radii(style, w, h),
				exponent: 2.0,
			}],
			0.0,
		)
	});
	cache.shape = Some((Rc::clone(&n.style.computed), [w, h], shape.clone()));
	shape
}

/// Shape extent including smooth-union bulge, without allocating geometry.
pub(crate) fn source_bounds(style: &ComputedStyle, w: f32, h: f32) -> Option<gfx::Rect> {
	let Value::ShapeUnion(Some(union)) = style.get(Property::StencilShape) else {
		return None;
	};
	let mut bounds: Option<gfx::Rect> = None;
	let mut count = 0usize;
	for s in &union.shapes {
		let r = rect(style, &s.rect, w, h);
		if !r.is_empty() && [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite()) {
			bounds = Some(bounds.map_or(r, |b| b.union(&r)));
			count += 1;
		}
	}
	let smoothness = union
		.smoothness
		.resolve(&style.length_context(w.min(h)))
		.max(0.0);
	bounds.map(|b| b.outset(count.saturating_sub(1) as f32 * smoothness * 0.25))
}

/// Foreground output extent; warps include their external destination
/// rectangle.
pub(crate) fn filter_bounds(
	style: &ComputedStyle,
	w: f32,
	h: f32,
	mut bounds: gfx::Rect,
) -> gfx::Rect {
	let filters = convert::filter_list(style, Property::Filter);
	if filters.is_empty() {
		return bounds;
	}
	let cx = style.length_context(w.min(h));
	for f in filters {
		let margin = match f {
			css::FilterFn::Blur(r) => r.resolve(&cx).max(0.0) * 3.0,
			css::FilterFn::DropShadow(s) => {
				let s = convert::shadow(style, s);
				s.blur * 3.0 + s.offset[0].abs().max(s.offset[1].abs())
			},
			css::FilterFn::AnalyticLens { strength, pre_blur, .. } => {
				strength
					.iter()
					.map(|s| s.resolve(&cx).abs())
					.fold(0.0, f32::max)
					+ pre_blur.resolve(&cx).max(0.0) * 3.0
			},
			css::FilterFn::Ripple { amplitude, frequency, speed, .. }
				if time(style) > 0.0 && *frequency > 0.0 && *speed > 0.0 =>
			{
				amplitude.resolve(&cx).abs()
			},
			css::FilterFn::VariableBlur { sigma, .. } => sigma.resolve(&cx).max(0.0) * 3.0,
			css::FilterFn::SnapshotWarp { target, progress, .. } if *progress > 0.0 => {
				bounds = bounds.union(&rect(style, target, w, h));
				0.0
			},
			_ => 0.0,
		};
		if margin > 0.0 {
			bounds = bounds.outset(margin);
		}
	}
	bounds
}

/// Converts every filter in declaration order, preserving intermediate clamps.
#[expect(clippy::too_many_arguments, reason = "node-local CSS filter conversion")]
pub(crate) fn filters(
	e: &mut Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	property: Property,
	w: f32,
	h: f32,
	bounds: gfx::Rect,
	out: &mut Vec<gfx::Filter>,
) {
	let filters = convert::filter_list(style, property);
	if filters.is_empty() {
		return;
	}
	let cx = style.length_context(w.min(h));
	for (index, f) in filters.iter().enumerate() {
		let filter = match f {
			css::FilterFn::AnalyticLens { band, strength, pre_blur } => {
				let strength = strength.each_ref().map(|v| v.resolve(&cx));
				let pre_blur = pre_blur.resolve(&cx).max(0.0);
				if strength == [0.0; 3] && pre_blur == 0.0 {
					continue;
				}
				let shape = cached_shape(e, node, style, w, h);
				Some(gfx::Filter::AnalyticLens(gfx::AnalyticLens {
					shape,
					strength,
					band: band.resolve(&cx),
					pre_blur,
				}))
			},
			css::FilterFn::Ripple { center, amplitude, frequency, decay, speed } => {
				let time = time(style);
				let amplitude = amplitude.resolve(&cx);
				(time > 0.0
					&& amplitude != 0.0
					&& *speed > 0.0
					&& *frequency > 0.0
					&& !e.doc.reduced_motion)
					.then(|| gfx::Filter::Ripple {
						center: [
							center[0].resolve(&style.length_context(w)),
							center[1].resolve(&style.length_context(h)),
						],
						time,
						amplitude,
						frequency: *frequency,
						decay: *decay,
						speed: *speed,
					})
			},
			css::FilterFn::ColorMatrix(m) => {
				(!identity_matrix(m)).then_some(gfx::Filter::ColorMatrix(*m))
			},
			css::FilterFn::VariableBlur { sigma, mask } => {
				let sigma = sigma.resolve(&cx).max(0.0);
				if sigma <= 0.0 {
					continue;
				}
				variable_mask(e, node, style, property, index, mask, w, h, bounds)
					.map(|mask| gfx::Filter::VariableBlur { mask, sigma })
			},
			css::FilterFn::SnapshotWarp { progress, target, curvature } => {
				let progress = progress.clamp(0.0, 1.0);
				if e.doc.reduced_motion {
					(progress > 0.0).then_some(gfx::Filter::Opacity(1.0 - progress))
				} else {
					(progress > 0.0).then(|| gfx::Filter::SnapshotWarp {
						progress,
						target: rect(style, target, w, h),
						curvature: *curvature,
					})
				}
			},
			css::FilterFn::Dissolve { progress, seed } => {
				let progress = progress.clamp(0.0, 1.0);
				(progress > 0.0).then_some(if e.doc.reduced_motion {
					gfx::Filter::Opacity(1.0 - progress)
				} else {
					gfx::Filter::Dissolve { progress, seed: *seed }
				})
			},
			_ => convert::filter(style, f, &|id| super::lens_filter(e.doc, id)),
		};
		out.extend(filter);
	}
}

pub(super) fn identity_matrix(m: &[[f32; 5]; 4]) -> bool {
	*m == [[1.0, 0.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0, 0.0], [
		0.0, 0.0, 0.0, 1.0, 0.0,
	]]
}

/// Configurable GPU backgrounds; image geometry is relative to its CSS tile.
pub(super) fn paint(image: &Image, w: f32, h: f32, style: &ComputedStyle) -> Option<gfx::Paint> {
	let cx = style.length_context(w);
	let cy = style.length_context(h);
	let radius = style.length_context(w.min(h));
	Some(match image {
		Image::ColorField(field) => gfx::Paint::ColorField(gfx::ColorField {
			anchors: field
				.anchors
				.iter()
				.map(|a| gfx::ColorAnchor {
					position:  [a.position[0].resolve(&cx), a.position[1].resolve(&cy)],
					radius:    a.radius.resolve(&radius),
					color:     a.color,
					amplitude: [a.amplitude[0].resolve(&cx), a.amplitude[1].resolve(&cy)],
					frequency: a.frequency,
					phase:     a.phase,
				})
				.collect::<Vec<_>>()
				.into(),
			time:    time(style),
			tile:    None,
		}),
		Image::Mesh(mesh) => gfx::Paint::Mesh(gfx::Mesh {
			vertices:  mesh
				.vertices
				.iter()
				.map(|v| gfx::MeshVertex {
					position: [v.position[0].resolve(&cx), v.position[1].resolve(&cy)],
					color:    v.color,
				})
				.collect::<Vec<_>>()
				.into(),
			triangles: mesh.triangles.clone().into(),
			tile:      None,
		}),
		Image::Perimeter(perimeter) => {
			let rect = gfx::Rect::new(0.0, 0.0, w, h);
			let r = perimeter
				.radius
				.resolve(&radius)
				.max(0.0)
				.min(w.min(h) * 0.5);
			let len = 2.0 * (w + h - 4.0 * r) + std::f32::consts::TAU * r;
			let mut stops = Vec::with_capacity(perimeter.stops.len());
			background::stops(&perimeter.stops, len, style, &mut stops);
			gfx::Paint::Perimeter(gfx::Perimeter {
				rect,
				radii: gfx::Radii::all(r),
				stops,
				phase: perimeter.phase,
				tile: None,
			})
		},
		_ => return None,
	})
}

fn luminance(style: &ComputedStyle, index: usize) -> bool {
	match style.get(Property::MaskMode) {
		Value::Keywords(list) if !list.is_empty() => list[index % list.len()] == Keyword::Luminance,
		Value::Keyword(k) => *k == Keyword::Luminance,
		_ => false,
	}
}

#[expect(
	clippy::too_many_arguments,
	reason = "cache key includes filter slot and resolved CSS geometry"
)]
fn variable_mask(
	e: &mut Emitter<'_>,
	node: NodeId,
	style: &ComputedStyle,
	property: Property,
	index: usize,
	image: &Image,
	w: f32,
	h: f32,
	bounds: gfx::Rect,
) -> Option<gfx::ImageId> {
	if w <= 0.0
		|| h <= 0.0
		|| bounds.is_empty()
		|| ![w, h, bounds.x, bounds.y, bounds.w, bounds.h]
			.iter()
			.all(|v| v.is_finite())
	{
		return None;
	}
	let context = [style.length_context(w), style.length_context(h)];
	let scale = e.scale.max(0.01).min(2048.0 / bounds.w.max(bounds.h));
	let time = if matches!(image, Image::ColorField(_)) {
		time(style)
	} else {
		0.0
	};
	let luminance = luminance(style, index);
	let mut cache = e.doc.node(node).paint.native.borrow_mut();
	let old = cache
		.masks
		.iter()
		.position(|m| m.property == property && m.index == index);
	if let Some(old) = old {
		let m = &cache.masks[old];
		if m.image == *image
			&& m.context == context
			&& m.bounds == bounds
			&& m.scale == scale
			&& m.time == time
			&& m.luminance == luminance
		{
			e.scene.retain_image(&m.lease);
			return Some(m.lease.id());
		}
		cache.masks.swap_remove(old);
	}
	let mut scene = gfx::Scene::new();
	if let Image::Url(url) = image {
		let Some(mut data) = url_mask(url, scale) else {
			tracing::warn!(
				url,
				"cannot load CSS variable-blur mask; supported URLs are data:, file:// and local paths"
			);
			return None;
		};
		if luminance {
			for pixel in data.bytes.chunks_exact_mut(4) {
				let a = (0.2126 * f32::from(pixel[0])
					+ 0.7152 * f32::from(pixel[1])
					+ 0.0722 * f32::from(pixel[2]))
				.round() as u8;
				pixel.copy_from_slice(&[0, 0, 0, a]);
			}
		}
		let id = e.renderer.upload_image(e.gpu, &data);
		let source = e.renderer.retire_image_on_drop(id);
		scene.retain_image(&source);
		scene.image(
			gfx::Rect::new(-bounds.x, -bounds.y, w, h),
			gfx::Radii::ZERO,
			id,
			1.0,
			gfx::Sampling::Linear,
		);
	} else {
		let mut paint = background::gradient_paint(image, w, h, style)?;
		if luminance {
			luminance_paint(&mut paint);
		}
		scene.fill(gfx::Rect::new(-bounds.x, -bounds.y, w, h), gfx::Radii::ZERO, &paint);
	}
	let width = (bounds.w * scale).ceil().max(1.0) as u32;
	let height = (bounds.h * scale).ceil().max(1.0) as u32;
	let id = e.renderer.render_to_texture(
		e.gpu,
		&scene,
		&mut crate::frame::GlyphSource { fonts: e.fonts },
		width,
		height,
		scale,
		Rgba::TRANSPARENT,
	);
	let lease = e.renderer.retire_image_on_drop(id);
	let id = lease.id();
	e.scene.retain_image(&lease);
	cache.masks.push(CachedMask {
		property,
		index,
		image: image.clone(),
		context,
		bounds,
		scale,
		time,
		luminance,
		lease,
	});
	Some(id)
}

fn luminance_paint(paint: &mut gfx::Paint) {
	let color = |c: &mut Rgba| {
		*c = Rgba::new(0.0, 0.0, 0.0, (0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()) * c.a());
	};
	match paint {
		gfx::Paint::Solid(c) => color(c),
		gfx::Paint::Linear(g) => g.stops.iter_mut().for_each(|s| color(&mut s.color)),
		gfx::Paint::Radial(g) => g.stops.iter_mut().for_each(|s| color(&mut s.color)),
		gfx::Paint::ColorField(g) => std::sync::Arc::make_mut(&mut g.anchors)
			.iter_mut()
			.for_each(|a| color(&mut a.color)),
		gfx::Paint::Mesh(g) => std::sync::Arc::make_mut(&mut g.vertices)
			.iter_mut()
			.for_each(|v| color(&mut v.color)),
		gfx::Paint::Perimeter(g) => g.stops.iter_mut().for_each(|s| color(&mut s.color)),
	}
}

fn url_mask(url: &str, scale: f32) -> Option<gfx::ImageData> {
	let bytes = if url.starts_with("data:") {
		super::svg_image::decode_image_url(url)?
	} else {
		#[cfg(not(target_arch = "wasm32"))]
		{
			std::fs::read(url.strip_prefix("file://").unwrap_or(url)).ok()?
		}
		#[cfg(target_arch = "wasm32")]
		{
			return None;
		}
	};
	if let Some(format) = stencil_image::Format::sniff(&bytes) {
		let bitmap = stencil_image::decode(format, &bytes, stencil_image::Limits {
			side:   4096,
			pixels: 16_777_216,
		})
		.ok()?
		.premultiply();
		Some(gfx::ImageData {
			width:  bitmap.width,
			height: bitmap.height,
			format: gfx::ImageFormat::Rgba8Premul,
			bytes:  bytemuck::cast_vec(bitmap.pixels),
		})
	} else {
		super::svg_image::rasterize_limited(&bytes, scale, stencil_image::Limits {
			side:   4096,
			pixels: 16_777_216,
		})
		.map(|(data, _)| data)
	}
}
