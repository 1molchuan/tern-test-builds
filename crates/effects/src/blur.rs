//! `variable-blur(<sigma>, <image>)` (`filter`, `backdrop-filter`): a Gaussian
//! blur up to `sigma` whose strength at each point is the mask image's
//! coverage.
//!
//! The mask is stretched over the border box. The mask
//! is a real GPU texture, kept for the element while its geometry holds:
//! gradients (and registered images such as `color-field()`), or `url()`s
//! (`data:`, `file://`, local paths; SVG or a supported raster codec). A
//! missing or undecodable resource has no coverage. `mask-mode: alpha` /
//! `match-source` reads the mask's alpha; `luminance` its premultiplied sRGB
//! luminance, as SVG masks do. The arguments serialize space-separated
//! (`variable-blur(12px linear-gradient(…))`), which the grammar reads too.

use std::{rc::Rc, sync::LazyLock};

use stencil_ui::{
	ComputedStyle, FilterCx, FilterFnDesc, FilterFnId, Texture,
	css::{
		Image, Keyword, Length, LengthContext, LinearDirection, PResult, Parser, Property, Value,
		grammar as css_grammar, invalid,
	},
	gfx,
};

use crate::{field, grammar, props};

/// `variable-blur()`.
static ID: LazyLock<FilterFnId> = LazyLock::new(|| {
	stencil_ui::register_filter_fn(FilterFnDesc {
		name: "variable-blur",
		parse,
		to_gfx,
		active: Some(active),
		spatial: true,
		reach: Some(reach),
		escapes: false,
	})
});

/// Registers `variable-blur()`.
pub(crate) fn register() {
	LazyLock::force(&ID);
}

/// Parses the sigma and mask: `[Value::Length, Value::Images([mask])]`.
fn parse(i: &mut Parser<'_>) -> PResult<Vec<Value>> {
	let sigma = grammar::positive_length(i, false)?;
	grammar::comma(i);
	let mask = css_grammar::image(i)?;
	if matches!(mask, Image::None) {
		return invalid("variable-blur requires a gradient or URL mask");
	}
	Ok(vec![Value::Length(sigma), Value::Images(Rc::from([mask]))])
}

/// The sigma and mask `args` hold.
fn blur(args: &[Value]) -> Option<(&Length, &Image)> {
	match args {
		[Value::Length(sigma), Value::Images(mask)] => Some((sigma, mask.first()?)),
		_ => None,
	}
}

/// Whether the blur's sigma is not zero.
fn active(_: &ComputedStyle, args: &[Value]) -> bool {
	blur(args).is_some_and(|(sigma, _)| !sigma.is_zero())
}

/// `bounds` grown by three sigmas.
fn reach(style: &ComputedStyle, args: &[Value], [w, h]: [f32; 2], bounds: gfx::Rect) -> gfx::Rect {
	let Some((sigma, _)) = blur(args) else {
		return bounds;
	};
	let margin = sigma.resolve(&style.length_context(w.min(h))).max(0.0) * 3.0;
	if margin > 0.0 {
		bounds.outset(margin)
	} else {
		bounds
	}
}

/// The blur over its mask's texture.
fn to_gfx(cx: &mut FilterCx<'_>, args: &[Value], out: &mut Vec<gfx::Filter>) {
	let Some((sigma, mask)) = blur(args) else {
		return;
	};
	let [w, h] = cx.size;
	let sigma = sigma.resolve(&cx.style.length_context(w.min(h))).max(0.0);
	if sigma <= 0.0 {
		return;
	}
	let area = if luminance(cx.style, cx.index) {
		None
	} else {
		blur_area(cx, mask, w, h, cx.bounds)
	};
	if let Some(mask) = variable_mask(cx, mask, w, h) {
		out.push(crate::gpu::variable_blur(mask, sigma, area));
	}
}

/// Whether mask layer `index` of `style` reads luminance.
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
	cx: &FilterCx<'_>,
	image: &Image,
	w: f32,
	h: f32,
	bounds: gfx::Rect,
) -> Option<gfx::Rect> {
	if linear_axis(image) != Some(1) {
		return None;
	}
	let gfx::Paint::Linear(g) = cx.image_paint(image, [w, h])? else {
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
	let LinearDirection::Angle(deg) = gradient.direction else {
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

/// What a mask texture was rendered for.
#[derive(PartialEq)]
struct MaskKey {
	/// The mask image.
	image:     Image,
	/// The border box's horizontal and vertical length contexts.
	context:   [LengthContext; 2],
	/// The filter's input bounds.
	bounds:    gfx::Rect,
	/// Texels per px.
	scale:     f32,
	/// The clock a `color-field()` mask moves with.
	time:      f32,
	/// Whether it reads luminance.
	luminance: bool,
}

/// The texture of mask `image` over a `w` × `h` border box across the
/// filter's bounds, kept while its key holds.
fn variable_mask(cx: &mut FilterCx<'_>, image: &Image, w: f32, h: f32) -> Option<gfx::ImageId> {
	let bounds = cx.bounds;
	if w <= 0.0
		|| h <= 0.0
		|| bounds.is_empty()
		|| ![w, h, bounds.x, bounds.y, bounds.w, bounds.h]
			.iter()
			.all(|v| v.is_finite())
	{
		return None;
	}
	let style = cx.style;
	let context = [style.length_context(w), style.length_context(h)];
	let scale = cx.scale.max(0.01).min(2048.0 / bounds.w.max(bounds.h));
	let time = if field::is_field(image) {
		props::seconds(style)
	} else {
		0.0
	};
	let luminance = luminance(style, cx.index);
	let key = MaskKey { image: image.clone(), context, bounds, scale, time, luminance };
	cx.texture(key, |cx| {
		// A linear gradient along one axis is the same all across the other:
		// a strip one texel across holds it, and the filter stretches the
		// mask over its bounds anyway.
		let axis = linear_axis(image);
		let mut scene = gfx::Scene::new();
		if luminance {
			let mut layer = gfx::Layer::new(gfx::Rect::new(0.0, 0.0, bounds.w, bounds.h));
			layer.filters.push(gfx::Filter::LuminanceToAlpha);
			scene.push_layer(layer);
		}
		if let Image::Url(url) = image {
			let rect = gfx::Rect::new(-bounds.x, -bounds.y, w, h);
			if !cx.draw_url(url, &mut scene, rect, gfx::Sampling::Linear) {
				tracing::warn!(
					url,
					"cannot load CSS variable-blur mask; supported URLs are data:, file:// and local \
					 paths"
				);
				return None;
			}
		} else {
			let paint = cx.image_paint(image, [w, h])?;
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
		Some(Texture { scene, size: [width, height], scale })
	})
}
