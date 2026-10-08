//! The pet's painted layers: the cat frame with its whole-body effects
//! (port of `CatLayerTree`'s monolithic fallback placement) and the shape
//! chrome drawn around it (port of `PetView`'s heat steam, purr hearts,
//! sleep z's, jump sparkles and reaction badge).
//!
//! Each tick the pet computes a [`PaintFrame`]; the painters read it, and the
//! pet marks their nodes for repaint only when it changed.

use std::{cell::RefCell, f32::consts::PI, rc::Rc};

use glam::{Affine2, Mat4, Vec3};
use stencil_color::Rgba;
use stencil_ui::{
	ImageKey, PaintCx, Painter,
	gfx::{self, Layer, Paint, Radii, Sampling},
};
use tiny_skia::{FillRule, LineCap, LineJoin, PathBuilder, Stroke};

use crate::{render::Outline, state::ReactionBadge};

/// Chrome animates at this rate (Swift's `animatedChromeFramesPerSecond`).
pub const CHROME_FPS: f64 = 24.0;

/// What the painters draw this frame, in view points (top-left, y down).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaintFrame {
	/// The cat image, when one is uploaded.
	pub cat:     Option<CatDraw>,
	/// Particles over the cat.
	pub effects: Effects,
	/// The reaction badge, when one shows.
	pub badge:   Option<BadgeDraw>,
}

/// The cat frame's placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CatDraw {
	/// The uploaded frame.
	pub image:   ImageKey,
	/// Where it is drawn, `[x, y, w, h]`.
	pub rect:    [f32; 4],
	/// Head tilt in radians (positive clockwise on screen), about `pivot`.
	pub tilt:    f32,
	/// The feet: the bottom center of the shaken and jumped body.
	pub pivot:   [f32; 2],
	/// The frame's sticker outline, drawn around it on the GPU.
	pub outline: Outline,
}

/// Particle chrome around the resting cat square.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effects {
	/// The resting cat square, `[x, y, w, h]`.
	pub cat:        [f32; 4],
	/// Chrome time, seconds, stepped at [`CHROME_FPS`] (0 while nothing
	/// animates).
	pub time:       f32,
	/// Heat steam opacity 0…1.
	pub steam:      f32,
	/// Purr hearts.
	pub hearts:     bool,
	/// Sleep z's.
	pub zs:         bool,
	/// Jump progress 0…1 (sparkles; 0 when none).
	pub jump_phase: f32,
	/// The jump's offset of the head, points (y down).
	pub jump_lift:  f32,
}

/// The reaction badge's state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeDraw {
	/// Which glyph.
	pub kind:  ReactionBadge,
	/// 0…1 over its life.
	pub phase: f32,
	/// The resting cat square, `[x, y, w, h]`.
	pub cat:   [f32; 4],
}

/// The paint state the painters share with the pet.
pub type PaintCell = Rc<RefCell<PaintFrame>>;

/// Draws the cat frame and the particles over it.
pub fn cat_painter(cell: PaintCell) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let frame = cell.borrow();
		let origin = [cx.content.x, cx.content.y];
		if let Some(cat) = frame.cat {
			draw_cat(cx, cat, origin);
		}
		let fx = frame.effects;
		if fx.steam > 0.0 {
			draw_steam(cx.scene, &fx, origin);
		}
		if fx.hearts {
			draw_hearts(cx.scene, &fx, origin);
		}
		if fx.zs {
			draw_zs(cx.scene, &fx, origin);
		}
		if fx.jump_phase > 0.0 {
			draw_sparkles(cx.scene, &fx, origin);
		}
	})
}

/// Draws the reaction badge (above the speech bubble).
pub fn badge_painter(cell: PaintCell) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		if let Some(badge) = cell.borrow().badge {
			draw_badge(cx.scene, badge, [cx.content.x, cx.content.y]);
		}
	})
}

/// The frame with nearest sampling at its rect in a layer drawing its
/// sticker outline (the GPU dilates the frame's alpha every frame), rotated
/// about the feet while the head tilts.
fn draw_cat(cx: &mut PaintCx<'_>, cat: CatDraw, origin: [f32; 2]) {
	let Some(image) = cx.image(cat.image) else {
		return;
	};
	let [x, y, w, h] = cat.rect;
	let rect = gfx::Rect::new(origin[0] + x, origin[1] + y, w, h);
	let mut layer = Layer::new(rect);
	layer.filters = vec![cat.outline.filter(w)];
	if cat.tilt != 0.0 {
		let pivot = Vec3::new(origin[0] + cat.pivot[0], origin[1] + cat.pivot[1], 0.0);
		layer.transform = Mat4::from_translation(pivot)
			* Mat4::from_rotation_z(cat.tilt)
			* Mat4::from_translation(-pivot);
	}
	cx.scene.push_layer(layer);
	cx.scene
		.image(rect, Radii::ZERO, image, 1.0, Sampling::Nearest);
	cx.scene.pop_layer();
}

/// Phase 0…1 of a looping particle with `delay` and `period` at `time`.
fn loop_phase(time: f32, delay: f32, period: f32) -> f32 {
	(time - delay).rem_euclid(period) / period
}

/// Round-capped stroke style of `width`.
fn round_stroke(width: f32) -> Stroke {
	Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

/// Five staggered red steam wisps over a hot cat.
fn draw_steam(scene: &mut gfx::Scene, fx: &Effects, origin: [f32; 2]) {
	const LEFTS: [f32; 5] = [32.0, 47.0, 62.0, 39.0, 55.0];
	const DELAYS: [f32; 5] = [0.0, 0.4, 0.8, 1.2, 1.6];
	let [cx, cy, cw, _] = fx.cat;
	let t = fx.time;
	let scale = cw / 50.0;
	let stroke = round_stroke((scale * 0.9).max(1.5));
	let red = Rgba::new(1.0, 69.0 / 255.0, 56.0 / 255.0, 1.0);
	for i in 0..5 {
		let p = loop_phase(t, DELAYS[i], 2.0);
		// Fade near the top of each rise so the loop reset never pops.
		let fade = if p < 0.85 {
			1.0
		} else {
			(1.0 - (p - 0.85) / 0.15).max(0.0)
		};
		let alpha = fx.steam * fade;
		if alpha <= 0.01 {
			continue;
		}
		let x = origin[0] + cx + LEFTS[i] / 100.0 * cw + (t * 3.0 + i as f32).sin() * scale;
		let base = origin[1] + cy + 14.0 * scale;
		let rise = p * 18.0 * scale;
		let mut b = PathBuilder::new();
		b.move_to(x, base - rise);
		b.cubic_to(
			x - 3.0 * scale,
			base - 2.0 * scale - rise,
			x + 4.0 * scale,
			base - 4.0 * scale - rise,
			x + 1.5 * scale,
			base - 6.0 * scale - rise,
		);
		stroke_path(scene, b, &stroke, red.with_alpha(alpha));
	}
}

/// Four pink hearts floating up while the cat purrs.
fn draw_hearts(scene: &mut gfx::Scene, fx: &Effects, origin: [f32; 2]) {
	const DELAYS: [f32; 4] = [0.0, 0.6, 1.0, 1.35];
	const LEFTS: [f32; 4] = [-0.28, -0.06, 0.16, 0.34];
	const SIZES: [f32; 4] = [7.0, 9.0, 6.5, 8.0];
	let [cx, cy, cw, _] = fx.cat;
	let t = fx.time;
	let scale = cw / 50.0;
	let pink = Rgba::new(1.0, 45.0 / 255.0, 85.0 / 255.0, 1.0);
	for i in 0..4 {
		let p = loop_phase(t, DELAYS[i], 1.7);
		let fade_in = (p / 0.18).min(1.0);
		let fade_out = if p > 0.7 {
			(1.0 - (p - 0.7) / 0.3).max(0.0)
		} else {
			1.0
		};
		let alpha = 0.85 * fade_in * fade_out;
		if alpha <= 0.01 {
			continue;
		}
		let size = SIZES[i] * scale * (0.8 + 0.35 * p);
		let x =
			origin[0] + cx + cw / 2.0 + LEFTS[i] * cw + (t * 2.1 + i as f32 * 1.7).sin() * 2.4 * scale;
		let y = origin[1] + cy + 14.0 * scale - p * 11.0 * scale;
		let pt = |px: f32, py: f32| (x + px * size, y + py * size);
		let mut b = PathBuilder::new();
		let (mx, my) = pt(0.0, 0.38);
		b.move_to(mx, my);
		curve(&mut b, pt(-0.3, 0.18), pt(-0.5, 0.08), pt(-0.5, -0.1));
		curve(&mut b, pt(-0.5, -0.42), pt(-0.06, -0.42), pt(0.0, -0.12));
		curve(&mut b, pt(0.06, -0.42), pt(0.5, -0.42), pt(0.5, -0.1));
		curve(&mut b, pt(0.5, 0.08), pt(0.3, 0.18), pt(0.0, 0.38));
		b.close();
		fill_path(scene, b, pink.with_alpha(alpha));
	}
}

/// Three stroked z's drifting up from the head while the cat sleeps.
fn draw_zs(scene: &mut gfx::Scene, fx: &Effects, origin: [f32; 2]) {
	const DELAYS: [f32; 3] = [0.0, 1.0, 2.0];
	let [cx, cy, cw, _] = fx.cat;
	let t = fx.time;
	let scale = cw / 50.0;
	let ink = Rgba::new(0.30, 0.34, 0.46, 1.0);
	for (i, delay) in DELAYS.into_iter().enumerate() {
		let p = loop_phase(t, delay, 3.0);
		let fade_in = (p / 0.15).min(1.0);
		let fade_out = if p > 0.65 {
			(1.0 - (p - 0.65) / 0.35).max(0.0)
		} else {
			1.0
		};
		let alpha = 0.8 * fade_in * fade_out;
		if alpha <= 0.01 {
			continue;
		}
		let size = (3.2 + 3.4 * p) * scale;
		let x = origin[0]
			+ cx
			+ cw / 2.0
			+ cw * 0.27
			+ (t * 1.3 + i as f32 * 2.1).sin() * 1.8 * scale
			+ p * 4.0 * scale;
		let y = origin[1] + cy + 13.0 * scale - p * 11.0 * scale;
		let half = size / 2.0;
		let mut b = PathBuilder::new();
		b.move_to(x - half, y - half);
		b.line_to(x + half, y - half);
		b.line_to(x - half, y + half);
		b.line_to(x + half, y + half);
		stroke_path(scene, b, &round_stroke((0.16 * size).max(1.2)), ink.with_alpha(alpha));
	}
}

/// Gold plus-shaped sparkle bursts at the apex of each completion hop.
fn draw_sparkles(scene: &mut gfx::Scene, fx: &Effects, origin: [f32; 2]) {
	const BURSTS: [f32; 2] = [0.225, 0.648];
	let [cx, cy, cw, _] = fx.cat;
	let scale = cw / 50.0;
	let width = (0.9 * scale).max(1.2);
	for (burst, start) in BURSTS.into_iter().enumerate() {
		let local = (fx.jump_phase - start) / 0.18;
		if local <= 0.0 || local >= 1.0 {
			continue;
		}
		let gold = Rgba::new(0.98, 0.78, 0.22, (1.0 - local) * 0.95);
		let paint = Paint::Solid(gold);
		for i in 0..6 {
			let angle = i as f32 / 6.0 * 2.0 * PI + if burst == 1 { 0.45 } else { 0.0 };
			let dist = (13.0 + local * 15.0) * scale;
			let x = origin[0] + cx + cw / 2.0 + angle.cos() * dist;
			let y = origin[1] + cy + 14.0 * scale + angle.sin() * dist * 0.7 - fx.jump_lift;
			let r = (2.6 - local * 1.2) * scale;
			scene.stroke(&[[x - r, y], [x + r, y]], width, &paint, None, true);
			scene.stroke(&[[x, y - r], [x, y + r]], width, &paint, None, true);
		}
	}
}

/// Overshooting ease-out (`easeOutBack`).
pub fn ease_out_back(t: f32) -> f32 {
	let x = t - 1.0;
	1.0 + 2.70158 * x * x * x + 1.70158 * x * x
}

/// The white pill with the ask, plan or error glyph, popping in on the
/// head's upper right, bobbing and fading out.
fn draw_badge(scene: &mut gfx::Scene, badge: BadgeDraw, origin: [f32; 2]) {
	let p = badge.phase.clamp(0.0, 1.0);
	if p <= 0.0 || p >= 1.0 || badge.kind == ReactionBadge::None {
		return;
	}
	let [cx, cy, cw, ch] = badge.cat;
	let scale = 0.6 + 0.4 * ease_out_back((p / 0.16).min(1.0));
	let alpha = if p > 0.75 {
		(1.0 - (p - 0.75) / 0.25).max(0.0)
	} else {
		1.0
	};
	let bob = -10.0 * (p * PI).sin();
	let gh = 26.0 * scale;
	let gw = gh
		* if badge.kind == ReactionBadge::Plan {
			0.78
		} else {
			0.62
		};
	let pad = 8.0;
	let w = gw + pad * 2.0;
	let h = gh + pad;
	let x = origin[0] + cx + cw / 2.0 + cw * 0.34 - w / 2.0;
	let y = origin[1] + cy + ch * 0.38 + bob;
	scene.fill(
		gfx::Rect::new(x, y, w, h),
		Radii::all(h / 2.0),
		&Paint::Solid(Rgba::WHITE.with_alpha(0.92 * alpha)),
	);
	draw_glyph(scene, badge.kind, [x + w / 2.0, y + h / 2.0], gh, alpha);
}

/// Stroke-drawn badge glyphs: an amber question hook, a red exclamation, a
/// slate clipboard.
fn draw_glyph(scene: &mut gfx::Scene, kind: ReactionBadge, center: [f32; 2], h: f32, alpha: f32) {
	let pt = |x: f32, y: f32| (center[0] + x * h, center[1] + y * h);
	let line = round_stroke((h * 0.13).max(1.6));
	match kind {
		ReactionBadge::Ask => {
			let orange = Rgba::new(1.0, 149.0 / 255.0, 0.0, alpha);
			let mut b = PathBuilder::new();
			let (x, y) = pt(-0.17, -0.16);
			b.move_to(x, y);
			curve(&mut b, pt(-0.17, -0.44), pt(0.17, -0.44), pt(0.17, -0.16));
			curve(&mut b, pt(0.17, 0.0), pt(0.0, -0.04), pt(0.0, 0.06));
			let (x, y) = pt(0.0, 0.14);
			b.line_to(x, y);
			stroke_path(scene, b, &line, orange);
			dot(scene, pt(0.0, 0.36), h * 0.075, orange);
		},
		ReactionBadge::Error => {
			let red = Rgba::new(1.0, 59.0 / 255.0, 48.0 / 255.0, alpha);
			let mut b = PathBuilder::new();
			let (x, y) = pt(0.0, -0.38);
			b.move_to(x, y);
			let (x, y) = pt(0.0, 0.1);
			b.line_to(x, y);
			stroke_path(scene, b, &round_stroke((h * 0.16).max(2.0)), red);
			dot(scene, pt(0.0, 0.36), h * 0.085, red);
		},
		ReactionBadge::Plan => {
			let slate = Rgba::new(0.36, 0.44, 0.66, alpha);
			let board = (center[0] - 0.26 * h, center[1] - 0.3 * h, 0.52 * h, 0.7 * h);
			if let Some(rect) = tiny_skia::Rect::from_xywh(board.0, board.1, board.2, board.3) {
				let mut b = PathBuilder::new();
				push_round_rect(&mut b, rect, 0.07 * h);
				stroke_path(scene, b, &line, slate);
			}
			scene.fill(
				gfx::Rect::new(center[0] - 0.11 * h, center[1] - 0.38 * h, 0.22 * h, 0.13 * h),
				Radii::all(0.04 * h),
				&Paint::Solid(slate),
			);
			let rule = round_stroke((h * 0.09).max(1.4));
			for y in [-0.05, 0.16] {
				let mut b = PathBuilder::new();
				let (x0, y0) = pt(-0.13, y);
				let (x1, y1) = pt(0.13, y);
				b.move_to(x0, y0);
				b.line_to(x1, y1);
				stroke_path(scene, b, &rule, slate);
			}
		},
		ReactionBadge::None => {},
	}
}

/// A cubic segment to `to` through `c1`, `c2`.
fn curve(b: &mut PathBuilder, c1: (f32, f32), c2: (f32, f32), to: (f32, f32)) {
	b.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
}

/// A rounded rectangle contour.
fn push_round_rect(b: &mut PathBuilder, r: tiny_skia::Rect, radius: f32) {
	// Cubic quarter circles (kappa).
	let k = radius * 0.552_284_8;
	let (l, t, rt, bm) = (r.left(), r.top(), r.right(), r.bottom());
	b.move_to(l + radius, t);
	b.line_to(rt - radius, t);
	b.cubic_to(rt - radius + k, t, rt, t + radius - k, rt, t + radius);
	b.line_to(rt, bm - radius);
	b.cubic_to(rt, bm - radius + k, rt - radius + k, bm, rt - radius, bm);
	b.line_to(l + radius, bm);
	b.cubic_to(l + radius - k, bm, l, bm - radius + k, l, bm - radius);
	b.line_to(l, t + radius);
	b.cubic_to(l, t + radius - k, l + radius - k, t, l + radius, t);
	b.close();
}

/// A filled circle.
fn dot(scene: &mut gfx::Scene, (x, y): (f32, f32), radius: f32, color: Rgba) {
	let mut b = PathBuilder::new();
	b.push_circle(x, y, radius);
	fill_path(scene, b, color);
}

/// Fills `b`'s path.
fn fill_path(scene: &mut gfx::Scene, b: PathBuilder, color: Rgba) {
	if let Some(path) = b.finish() {
		scene.fill_path(
			&gfx::Path::new(path),
			FillRule::Winding,
			Affine2::IDENTITY,
			&Paint::Solid(color),
		);
	}
}

/// Strokes `b`'s path.
fn stroke_path(scene: &mut gfx::Scene, b: PathBuilder, stroke: &Stroke, color: Rgba) {
	if let Some(path) = b.finish() {
		scene.stroke_path(&gfx::Path::new(path), stroke, Affine2::IDENTITY, &Paint::Solid(color));
	}
}
