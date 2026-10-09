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
pub struct NativeCache {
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
pub fn time(style: &ComputedStyle) -> f32 {
	match style.get(Property::StencilTime) {
		Value::Time(t) => *t,
		_ => 0.0,
	}
}

/// Whether this style selects an analytic content/backdrop mask.
pub fn has_shape(style: &ComputedStyle) -> bool {
	matches!(style.get(Property::StencilShape), Value::ShapeUnion(Some(_)))
}

/// Spatial CSS effects require border-box coordinates even without a transform.
pub fn local_space(style: &ComputedStyle) -> bool {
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
pub fn layer_shape(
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
pub fn source_bounds(style: &ComputedStyle, w: f32, h: f32) -> Option<gfx::Rect> {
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
pub fn filter_bounds(style: &ComputedStyle, w: f32, h: f32, mut bounds: gfx::Rect) -> gfx::Rect {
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
pub fn filters(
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
				let area = (!luminance(style, index))
					.then(|| blur_area(mask, w, h, style, bounds))
					.flatten();
				variable_mask(e, node, style, property, index, mask, w, h, bounds)
					.map(|mask| gfx::Filter::VariableBlur { mask, sigma, area })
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

/// Where a variable blur's mask `image` over a `w` × `h` border box can be
/// above zero, across `bounds` (local px): for a linear gradient down or up
/// the box, the rows from the last transparent stop before the first one
/// with any alpha to the first transparent stop after the last such one.
/// `None` (anywhere) for any other mask.
fn blur_area(
	image: &Image,
	w: f32,
	h: f32,
	style: &ComputedStyle,
	bounds: gfx::Rect,
) -> Option<gfx::Rect> {
	if linear_axis(image) != Some(1) {
		return None;
	}
	let gfx::Paint::Linear(g) = background::gradient_paint(image, w, h, style)? else {
		return None;
	};
	let dy = g.end[1] - g.start[1];
	if g.repeating || g.tile.is_some() || dy == 0.0 {
		return None;
	}
	let lit = |s: &gfx::Stop| s.color.0[3] > 0.0;
	let Some(first) = g.stops.iter().position(lit) else {
		return Some(gfx::Rect::new(bounds.x, bounds.y, bounds.w, 0.0));
	};
	let last = g.stops.iter().rposition(lit).unwrap_or(first);
	// Gradient offsets as y; unbounded past the stops that end the dark.
	let y = |t: Option<f32>, past: f32| t.map_or(past, |t| t.mul_add(dy, g.start[1]));
	let before = first.checked_sub(1).map(|i| g.stops[i].offset);
	let after = g.stops.get(last + 1).map(|s| s.offset);
	let (from, to) = if dy > 0.0 {
		(y(before, f32::NEG_INFINITY), y(after, f32::INFINITY))
	} else {
		(y(after, f32::NEG_INFINITY), y(before, f32::INFINITY))
	};
	let top = from.max(bounds.y);
	let bottom = to.min(bounds.bottom()).max(top);
	Some(gfx::Rect::new(bounds.x, top, bounds.w, bottom - top))
}

/// The axis (0: x, 1: y) a linear gradient varies along when it is the
/// same all across the other (`to bottom`, `90deg`, …).
fn linear_axis(image: &Image) -> Option<usize> {
	let Image::Linear(gradient) = image else {
		return None;
	};
	let css::LinearDirection::Angle(deg) = gradient.direction else {
		return None;
	};
	let turn = deg.rem_euclid(180.0);
	if turn == 0.0 {
		Some(1)
	} else if turn == 90.0 {
		Some(0)
	} else {
		None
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
	// A linear gradient along one axis is the same all across the other: a
	// strip one texel across holds it, and the filter stretches the mask
	// over its bounds anyway.
	let axis = linear_axis(image);
	let mut scene = gfx::Scene::new();
	if luminance {
		let mut layer = gfx::Layer::new(gfx::Rect::new(0.0, 0.0, bounds.w, bounds.h));
		layer.filters.push(gfx::Filter::LuminanceToAlpha);
		scene.push_layer(layer);
	}
	if let Image::Url(url) = image {
		let Some(image) = e.urls.get(url, e.gpu, e.renderer, e.frame) else {
			tracing::warn!(
				url,
				"cannot load CSS variable-blur mask; supported URLs are data:, file:// and local paths"
			);
			return None;
		};
		image.draw(&mut scene, gfx::Rect::new(-bounds.x, -bounds.y, w, h), gfx::Sampling::Linear);
	} else {
		let paint = background::gradient_paint(image, w, h, style)?;
		// The strip along the varying axis lies at the texture's edge.
		let rect = match axis {
			Some(0) => gfx::Rect::new(-bounds.x, 0.0, w, bounds.h),
			Some(_) => gfx::Rect::new(0.0, -bounds.y, bounds.w, h),
			None => gfx::Rect::new(-bounds.x, -bounds.y, w, h),
		};
		scene.fill(rect, gfx::Radii::ZERO, &paint);
	}
	if luminance {
		scene.pop_layer();
	}
	let texels = |len: f32| (len * scale).ceil().max(1.0) as u32;
	let width = if axis == Some(1) { 1 } else { texels(bounds.w) };
	let height = if axis == Some(0) { 1 } else { texels(bounds.h) };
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
