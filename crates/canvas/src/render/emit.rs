//! Emits one cached shape into a target space: a world tile (cached
//! layer) or the view (previews), with its level of detail.

use glam::{DAffine2, DVec2, Mat4, Vec3};
use stencil_color::Rgba;
use stencil_gfx as gfx;
use stencil_ui::PaintCx;

use super::{
	entry::{Draw, Entry, Part, Picture, TextBlock, affine, gfx_rect},
	images::{Found, Images},
};
use crate::{doc::Doc, geom::Rect};

/// Ink thinner than this many device px draws its center line.
pub const INK_LOD_PX: f64 = 1.5;
/// Text smaller than this many device px draws greek bars.
pub const GREEK_PX: f64 = 3.0;
/// Greek bars' opacity.
pub const GREEK_ALPHA: f32 = 0.55;
/// Greek bars are at least this many device px thick.
pub const GREEK_MIN_PX: f64 = 2.5;

/// Where a shape is drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct Target {
	/// Shape local → absolute target space (raster space for tiles, view
	/// space for previews).
	pub m:       DAffine2,
	/// Subtracted from absolute target coordinates to get the scene's
	/// (a tile's corner; minus the canvas's offset in the view).
	pub shift:   DVec2,
	/// Target units per page unit.
	pub units:   f64,
	/// Device px per target unit.
	pub density: f32,
	/// The part of the target that shows, scene coordinates.
	pub clip:    gfx::Rect,
}

impl Target {
	/// Shape local → scene coordinates.
	fn scene(&self) -> DAffine2 {
		DAffine2::from_translation(-self.shift) * self.m
	}

	/// Whether the shape is drawn rotated (or otherwise not by a positive
	/// uniform scale): text and pictures then draw in a local layer. A
	/// half-turn has no off-diagonal terms but negative diagonal ones.
	fn rotated(&self) -> bool {
		let m = self.m.matrix2;
		let (a, d) = (m.x_axis.x, m.y_axis.y);
		m.x_axis.y.abs() > 1e-9 || m.y_axis.x.abs() > 1e-9 || a <= 0.0 || (a - d).abs() > 1e-9 * a
	}
}

/// Scratch buffers reused across emissions.
#[derive(Debug, Default)]
pub(super) struct Scratch {
	glyphs: Vec<gfx::GlyphInstance>,
}

/// Draws `entry` into `t` at opacity `alpha` (the shape's, its groups' and
/// any fade or preview factor).
pub(super) fn emit(
	cx: &mut PaintCx<'_>,
	images: &mut Images,
	doc: &Doc,
	scratch: &mut Scratch,
	entry: &mut Entry,
	t: &Target,
	alpha: f32,
) -> bool {
	let alpha = alpha * entry.alpha;
	if alpha <= 0.0 {
		return false;
	}
	let scene_m = t.scene();
	let group = (alpha < 1.0 && !entry.foldable()) || entry.blend != gfx::BlendMode::Normal;
	let paint_alpha = if group {
		let bounds = gfx_rect(&entry.bounds.transform(&scene_m)).intersect(&t.clip);
		if bounds.is_empty() {
			return false;
		}
		cx.scene.push_layer(gfx::Layer {
			opacity: alpha,
			blend: entry.blend,
			raster_scale: Some(t.density),
			..gfx::Layer::new(bounds)
		});
		1.0
	} else {
		alpha
	};
	let dpp = t.units * f64::from(t.density);
	let mut pending = false;
	let thin = entry
		.ink
		.as_ref()
		.is_some_and(|ink| ink.size * dpp < INK_LOD_PX);
	if thin && let Some(ink) = &mut entry.ink {
		let color = ink.color.fade(paint_alpha);
		let width = (ink.size * 0.75).max(1.0 / dpp) as f32;
		if let Some(line) = ink.line(dpp) {
			// Joins this thin are invisible; round ones would add an arc per
			// vertex.
			let stroke = tiny_skia::Stroke {
				width,
				line_cap: tiny_skia::LineCap::Round,
				line_join: tiny_skia::LineJoin::Bevel,
				..tiny_skia::Stroke::default()
			};
			cx.scene
				.stroke_path(line, &stroke, affine(&scene_m), &gfx::Paint::Solid(color));
		}
	} else {
		let m = affine(&scene_m);
		let ink = entry.ink.as_ref().map(|i| &i.ink);
		for Part { path, draw, color, thin: lod } in &mut entry.parts {
			let paint = gfx::Paint::Solid(color.fade(paint_alpha));
			// Dense where it is drawn: a thinned copy.
			let path = lod
				.as_mut()
				.and_then(|lod| lod.at(dpp, ink))
				.unwrap_or(path);
			match draw {
				Draw::Fill => cx
					.scene
					.fill_path(path, tiny_skia::FillRule::Winding, m, &paint),
				Draw::Stroke(s) => cx.scene.stroke_path(path, s, m, &paint),
			}
		}
	}
	if let Some(picture) = entry.picture {
		pending |= picture_draw(cx, images, doc, &picture, t, paint_alpha);
	}
	if let Some(text) = &mut entry.text {
		text_draw(cx, scratch, text, t, paint_alpha);
	}
	if group {
		cx.scene.pop_layer();
	}
	pending
}

/// Starts a layer whose local units are the shape's local units × the
/// target's units, placed by the shape's (rotated) transform, over the
/// local rect `local`: content inside draws unrotated and rasterizes at the
/// target's density.
fn push_local_layer(cx: &mut PaintCx<'_>, t: &Target, local: &Rect) {
	let k = t.units;
	let m = t.scene() * DAffine2::from_scale(DVec2::splat(1.0 / k));
	let a = affine(&m);
	let transform = Mat4::from_cols(
		a.matrix2.x_axis.extend(0.0).extend(0.0),
		a.matrix2.y_axis.extend(0.0).extend(0.0),
		Vec3::Z.extend(0.0),
		a.translation.extend(0.0).extend(1.0),
	);
	let bounds = gfx_rect(&Rect::new(local.x * k, local.y * k, local.w * k, local.h * k));
	cx.scene.push_layer(gfx::Layer {
		transform,
		raster_scale: Some(t.density),
		..gfx::Layer::new(bounds)
	});
}

/// Draws a picture; true while it waits for its decode.
fn picture_draw(
	cx: &mut PaintCx<'_>,
	images: &mut Images,
	doc: &Doc,
	picture: &Picture,
	t: &Target,
	alpha: f32,
) -> bool {
	let local = Rect::new(0.0, 0.0, picture.size.x, picture.size.y);
	let found = images.get(cx, doc, picture.asset);
	let rotated = t.rotated();
	let (space, k) = if rotated {
		push_local_layer(cx, t, &local);
		(DAffine2::from_scale(DVec2::splat(t.units)), t.units)
	} else {
		(t.scene(), t.units)
	};
	let rect = local.transform(&space);
	let r = gfx_rect(&rect);
	match found {
		Found::Ready(image) => {
			let natural = doc.asset(picture.asset).map_or_else(
				|| DVec2::new(local.w, local.h),
				|a| DVec2::new(f64::from(a.width), f64::from(a.height)),
			);
			match picture.crop {
				Some(crop) if crop.w > 0.0 && crop.h > 0.0 => {
					let s = DVec2::new(rect.w / crop.w, rect.h / crop.h);
					let full = Rect::new(
						rect.x - crop.x * s.x,
						rect.y - crop.y * s.y,
						natural.x * s.x,
						natural.y * s.y,
					);
					cx.scene.push_clip(r, gfx::Radii::ZERO);
					cx.scene.image(
						gfx_rect(&full),
						gfx::Radii::ZERO,
						image,
						alpha,
						gfx::Sampling::Linear,
					);
					cx.scene.pop_clip();
				},
				_ => cx
					.scene
					.image(r, gfx::Radii::ZERO, image, alpha, gfx::Sampling::Linear),
			}
		},
		Found::Pending | Found::Missing => {
			let tint = Rgba::new(0.5, 0.5, 0.55, 0.16 * alpha);
			cx.scene
				.fill(r, gfx::Radii::all((4.0 * k) as f32), &gfx::Paint::Solid(tint));
		},
	}
	if rotated {
		cx.scene.pop_layer();
	}
	found == Found::Pending
}

/// Draws a text block: its pill, then glyphs (or greek bars when tiny),
/// underlines and the clip around them.
fn text_draw(
	cx: &mut PaintCx<'_>,
	scratch: &mut Scratch,
	text: &mut TextBlock,
	t: &Target,
	alpha: f32,
) {
	let rotated = t.rotated();
	let k = t.units;
	if rotated {
		let mut area = text.rect;
		if let Some((pill, _)) = text.pill {
			area = area.union(&pill);
		}
		if let Some(clip) = text.clip {
			area = clip;
		}
		push_local_layer(cx, t, &area);
	}
	// Local → the space drawn in (scene coordinates, or the local layer).
	let space = if rotated {
		DAffine2::from_scale(DVec2::splat(k))
	} else {
		t.scene()
	};
	if let Some((pill, color)) = text.pill {
		let r = gfx_rect(&pill.transform(&space));
		let radius = (super::entry::ARROW_LABEL_RADIUS * k) as f32;
		cx.scene
			.fill(r, gfx::Radii::all(radius), &gfx::Paint::Solid(color.fade(alpha)));
	}
	if let Some(clip) = text.clip {
		cx.scene
			.push_clip(gfx_rect(&clip.transform(&space)), gfx::Radii::ZERO);
	}
	let dpp = k * f64::from(t.density);
	let origin = space.transform_point2(text.rect.min());
	let bar = |r: Rect| Rect::new(origin.x + r.x * k, origin.y + r.y * k, r.w * k, r.h * k);
	if f64::from(text.layout.size) * dpp < GREEK_PX {
		let paint = gfx::Paint::Solid(text.color.fade(alpha * GREEK_ALPHA));
		for r in text.layout.greek(text.rect.w, GREEK_MIN_PX / dpp) {
			cx.scene.fill(gfx_rect(&bar(r)), gfx::Radii::ZERO, &paint);
		}
	} else {
		// Glyphs are placed in absolute target space (stable while panning)
		// and moved by whole device pixels into this target.
		let shift = if rotated { DVec2::ZERO } else { t.shift };
		text.place(cx.fonts, origin + shift, k, t.density);
		let offset = text.placed.anchor - shift;
		let (dx, dy) = (offset.x as f32, offset.y as f32);
		scratch.glyphs.clear();
		scratch
			.glyphs
			.extend(text.placed.glyphs.iter().map(|g| gfx::GlyphInstance {
				key: g.key,
				x:   g.x + dx,
				y:   g.y + dy,
			}));
		let paint = gfx::Paint::Solid(text.color.fade(alpha));
		cx.scene.glyphs(&scratch.glyphs, &paint);
		for r in text.layout.underlines(text.rect.w) {
			cx.scene.fill(gfx_rect(&bar(r)), gfx::Radii::ZERO, &paint);
		}
	}
	if text.clip.is_some() {
		cx.scene.pop_clip();
	}
	if rotated {
		cx.scene.pop_layer();
	}
}

#[cfg(test)]
mod tests {
	use std::f64::consts::{FRAC_PI_2, PI};

	use super::*;

	fn target(m: DAffine2) -> Target {
		Target {
			m,
			shift: DVec2::ZERO,
			units: 2.0,
			density: 2.0,
			clip: gfx::Rect::new(0.0, 0.0, 100.0, 100.0),
		}
	}

	#[test]
	fn only_positive_uniform_scales_draw_text_and_pictures_in_place() {
		let at = |angle: f64| {
			let m = DAffine2::from_scale(DVec2::splat(2.0))
				* DAffine2::from_angle_translation(angle, DVec2::new(5.0, 7.0));
			target(m).rotated()
		};
		assert!(!at(0.0));
		assert!(at(FRAC_PI_2) && at(-FRAC_PI_2));
		assert!(at(PI) && at(-PI), "a half-turn is rotated");
		assert!(target(DAffine2::from_scale(DVec2::new(2.0, -2.0))).rotated(), "a flip");
	}
}
