//! The pet's painted layers: the cat frame with its whole-body effects
//! (port of `CatLayerTree`'s monolithic fallback placement) and the shape
//! chrome drawn around it (port of `PetView`'s heat steam, purr hearts,
//! sleep z's, jump sparkles and reaction badge).
//!
//! Each tick the pet computes a [`CatPaint`] and a [`BadgePaint`], the
//! painted contents of their nodes, and repaints a node only when its
//! content changed.

use std::{f32::consts::PI, sync::Arc};

use stencil_color::Rgba;
use stencil_math::{Affine2, Mat4, Vec2};
use stencil_ui::{
	PaintCx, Painted,
	gfx::{self, FillRule, LineCap, LineJoin, Paint, PathBuilder, Radii, StrokeStyle},
};

use crate::{render::Frame, state::ReactionBadge};

/// Chrome animates at this rate (Swift's `animatedChromeFramesPerSecond`).
pub const CHROME_FPS: f64 = 24.0;

/// The cat canvas's content: the cat frame and the particles over it, in
/// view points (top-left, y down).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatPaint {
	/// The cat frame, once one is recorded.
	pub cat:     Option<CatDraw>,
	/// Particles over the cat.
	pub effects: Effects,
}

/// The badge canvas's content: the reaction badge (above the speech
/// bubble), when one shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BadgePaint(pub Option<BadgeDraw>);

/// The cat frame's placement.
#[derive(Clone, Debug, PartialEq)]
pub struct CatDraw {
	/// The recorded frame.
	pub frame: Arc<Frame>,
	/// Where it is drawn.
	pub rect:  gfx::Rect,
	/// Head tilt in radians (positive clockwise on screen), about `pivot`.
	pub tilt:  f32,
	/// The feet: the bottom center of the shaken and jumped body.
	pub pivot: Vec2,
}

/// Particle chrome around the resting cat square.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effects {
	/// The resting cat square.
	pub cat:        gfx::Rect,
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
	/// The resting cat square.
	pub cat:   gfx::Rect,
}

impl Painted for CatPaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let origin = cx.content.origin();
		if let Some(cat) = &self.cat {
			draw_cat(cx.scene, cat, origin);
		}
		let fx = self.effects;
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
	}

	/// Never culled: the tilted cat and its particles may reach past the
	/// box.
	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

impl Painted for BadgePaint {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		if let Some(badge) = self.0 {
			draw_badge(cx.scene, badge, cx.content.origin());
		}
	}

	/// Never culled: the badge pops in past the head, maybe past the box.
	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

/// The frame at its rect with its sticker outline, rotated about the feet
/// while the head tilts.
fn draw_cat(scene: &mut gfx::Scene, cat: &CatDraw, origin: Vec2) {
	let rect = cat.rect + origin;
	let tilt = if cat.tilt == 0.0 {
		Mat4::IDENTITY
	} else {
		let pivot = (origin + cat.pivot).extend(0.0);
		Mat4::from_translation(pivot)
			* Mat4::from_rotation_z(cat.tilt)
			* Mat4::from_translation(-pivot)
	};
	cat.frame.draw(scene, rect, tilt);
}

/// Phase 0…1 of a looping particle with `delay` and `period` at `time`.
fn loop_phase(time: f32, delay: f32, period: f32) -> f32 {
	(time - delay).rem_euclid(period) / period
}

/// Round-capped stroke style of `width`.
fn round_stroke(width: f32) -> StrokeStyle {
	StrokeStyle { width, cap: LineCap::Round, join: LineJoin::Round, ..StrokeStyle::default() }
}

/// Five staggered red steam wisps over a hot cat.
fn draw_steam(scene: &mut gfx::Scene, fx: &Effects, origin: Vec2) {
	const LEFTS: [f32; 5] = [32.0, 47.0, 62.0, 39.0, 55.0];
	const DELAYS: [f32; 5] = [0.0, 0.4, 0.8, 1.2, 1.6];
	let cat = fx.cat;
	let (cx, cy, cw) = (cat.x, cat.y, cat.w);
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
		let x = origin.x + cx + LEFTS[i] / 100.0 * cw + (t * 3.0 + i as f32).sin() * scale;
		let base = origin.y + cy + 14.0 * scale;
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
fn draw_hearts(scene: &mut gfx::Scene, fx: &Effects, origin: Vec2) {
	const DELAYS: [f32; 4] = [0.0, 0.6, 1.0, 1.35];
	const LEFTS: [f32; 4] = [-0.28, -0.06, 0.16, 0.34];
	const SIZES: [f32; 4] = [7.0, 9.0, 6.5, 8.0];
	let cat = fx.cat;
	let (cx, cy, cw) = (cat.x, cat.y, cat.w);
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
			origin.x + cx + cw / 2.0 + LEFTS[i] * cw + (t * 2.1 + i as f32 * 1.7).sin() * 2.4 * scale;
		let y = origin.y + cy + 14.0 * scale - p * 11.0 * scale;
		let base = Vec2::new(x, y);
		let pt = |px: f32, py: f32| base + Vec2::new(px, py) * size;
		let mut b = PathBuilder::new();
		let m = pt(0.0, 0.38);
		b.move_to(m.x, m.y);
		curve(&mut b, pt(-0.3, 0.18), pt(-0.5, 0.08), pt(-0.5, -0.1));
		curve(&mut b, pt(-0.5, -0.42), pt(-0.06, -0.42), pt(0.0, -0.12));
		curve(&mut b, pt(0.06, -0.42), pt(0.5, -0.42), pt(0.5, -0.1));
		curve(&mut b, pt(0.5, 0.08), pt(0.3, 0.18), pt(0.0, 0.38));
		b.close();
		fill_path(scene, b, pink.with_alpha(alpha));
	}
}

/// Three stroked z's drifting up from the head while the cat sleeps.
fn draw_zs(scene: &mut gfx::Scene, fx: &Effects, origin: Vec2) {
	const DELAYS: [f32; 3] = [0.0, 1.0, 2.0];
	let cat = fx.cat;
	let (cx, cy, cw) = (cat.x, cat.y, cat.w);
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
		let x = origin.x
			+ cx
			+ cw / 2.0
			+ cw * 0.27
			+ (t * 1.3 + i as f32 * 2.1).sin() * 1.8 * scale
			+ p * 4.0 * scale;
		let y = origin.y + cy + 13.0 * scale - p * 11.0 * scale;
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
fn draw_sparkles(scene: &mut gfx::Scene, fx: &Effects, origin: Vec2) {
	const BURSTS: [f32; 2] = [0.225, 0.648];
	let cat = fx.cat;
	let (cx, cy, cw) = (cat.x, cat.y, cat.w);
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
			let x = origin.x + cx + cw / 2.0 + angle.cos() * dist;
			let y = origin.y + cy + 14.0 * scale + angle.sin() * dist * 0.7 - fx.jump_lift;
			let r = (2.6 - local * 1.2) * scale;
			scene.stroke(
				&[gfx::Vec2::new(x - r, y), gfx::Vec2::new(x + r, y)],
				width,
				&paint,
				None,
				true,
			);
			scene.stroke(
				&[gfx::Vec2::new(x, y - r), gfx::Vec2::new(x, y + r)],
				width,
				&paint,
				None,
				true,
			);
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
fn draw_badge(scene: &mut gfx::Scene, badge: BadgeDraw, origin: Vec2) {
	let p = badge.phase.clamp(0.0, 1.0);
	if p <= 0.0 || p >= 1.0 || badge.kind == ReactionBadge::None {
		return;
	}
	let cat = badge.cat;
	let (cx, cy, cw, ch) = (cat.x, cat.y, cat.w, cat.h);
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
	let x = origin.x + cx + cw / 2.0 + cw * 0.34 - w / 2.0;
	let y = origin.y + cy + ch * 0.38 + bob;
	scene.fill(
		gfx::Rect::new(x, y, w, h),
		Radii::all(h / 2.0),
		&Paint::Solid(Rgba::WHITE.with_alpha(0.92 * alpha)),
	);
	draw_glyph(scene, badge.kind, gfx::Rect::new(x, y, w, h).center(), gh, alpha);
}

/// Stroke-drawn badge glyphs: an amber question hook, a red exclamation, a
/// slate clipboard.
fn draw_glyph(scene: &mut gfx::Scene, kind: ReactionBadge, center: Vec2, h: f32, alpha: f32) {
	let pt = |x: f32, y: f32| center + Vec2::new(x, y) * h;
	let line = round_stroke((h * 0.13).max(1.6));
	match kind {
		ReactionBadge::Ask => {
			let orange = Rgba::new(1.0, 149.0 / 255.0, 0.0, alpha);
			let mut b = PathBuilder::new();
			let p = pt(-0.17, -0.16);
			b.move_to(p.x, p.y);
			curve(&mut b, pt(-0.17, -0.44), pt(0.17, -0.44), pt(0.17, -0.16));
			curve(&mut b, pt(0.17, 0.0), pt(0.0, -0.04), pt(0.0, 0.06));
			let p = pt(0.0, 0.14);
			b.line_to(p.x, p.y);
			stroke_path(scene, b, &line, orange);
			dot(scene, pt(0.0, 0.36), h * 0.075, orange);
		},
		ReactionBadge::Error => {
			let red = Rgba::new(1.0, 59.0 / 255.0, 48.0 / 255.0, alpha);
			let mut b = PathBuilder::new();
			let p = pt(0.0, -0.38);
			b.move_to(p.x, p.y);
			let p = pt(0.0, 0.1);
			b.line_to(p.x, p.y);
			stroke_path(scene, b, &round_stroke((h * 0.16).max(2.0)), red);
			dot(scene, pt(0.0, 0.36), h * 0.085, red);
		},
		ReactionBadge::Plan => {
			let slate = Rgba::new(0.36, 0.44, 0.66, alpha);
			let board = gfx::Rect::from_origin_size(
				center - Vec2::new(0.26 * h, 0.3 * h),
				gfx::Size::new(0.52 * h, 0.7 * h),
			);
			let mut b = PathBuilder::new();
			push_round_rect(&mut b, board, 0.07 * h);
			stroke_path(scene, b, &line, slate);
			scene.fill(
				gfx::Rect::from_origin_size(
					center - Vec2::new(0.11 * h, 0.38 * h),
					gfx::Size::new(0.22 * h, 0.13 * h),
				),
				Radii::all(0.04 * h),
				&Paint::Solid(slate),
			);
			let rule = round_stroke((h * 0.09).max(1.4));
			for y in [-0.05, 0.16] {
				let mut b = PathBuilder::new();
				let p0 = pt(-0.13, y);
				let p1 = pt(0.13, y);
				b.move_to(p0.x, p0.y);
				b.line_to(p1.x, p1.y);
				stroke_path(scene, b, &rule, slate);
			}
		},
		ReactionBadge::None => {},
	}
}

/// A cubic segment to `to` through `c1`, `c2`.
fn curve(b: &mut PathBuilder, c1: Vec2, c2: Vec2, to: Vec2) {
	b.cubic_to(c1.x, c1.y, c2.x, c2.y, to.x, to.y);
}

/// A rounded rectangle contour.
fn push_round_rect(b: &mut PathBuilder, r: gfx::Rect, radius: f32) {
	// Cubic quarter circles (kappa).
	let k = radius * 0.552_284_8;
	let (l, t, rt, bm) = (r.x, r.y, r.right(), r.bottom());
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
fn dot(scene: &mut gfx::Scene, at: Vec2, radius: f32, color: Rgba) {
	let mut b = PathBuilder::new();
	b.push_circle(at.x, at.y, radius);
	fill_path(scene, b, color);
}

/// Fills `b`'s path.
fn fill_path(scene: &mut gfx::Scene, b: PathBuilder, color: Rgba) {
	if let Some(path) = b.finish() {
		scene.fill_path(&path, FillRule::NonZero, Affine2::IDENTITY, &Paint::Solid(color));
	}
}

/// Strokes `b`'s path.
fn stroke_path(scene: &mut gfx::Scene, b: PathBuilder, stroke: &StrokeStyle, color: Rgba) {
	if let Some(path) = b.finish() {
		scene.stroke_path(&path, stroke, Affine2::IDENTITY, &Paint::Solid(color));
	}
}
