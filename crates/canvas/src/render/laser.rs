//! The laser pointer drawn over everything: each trail a smooth tapered
//! ribbon (a soft red glow, a red body, a hot center blending into it),
//! fading toward its old end, and the dot where the pointer is. Widths
//! are CSS px whatever the zoom.
//!
//! Ribbons are vertex-colored meshes (`gfx::Paint::Mesh`): the opacity
//! changes along the trail without seams, and soft edges are a gradient
//! across the ribbon instead of a blur. Where a mesh's triangles overlap
//! the first one drawn wins, so a trail crossing itself or turning sharply
//! never doubles its alpha.

use std::f64::consts::PI;

use glam::DVec2;
use stencil_color::Rgba;
use stencil_gfx as gfx;

use super::{entry::to_gfx, overlay::Chromes};
use crate::{geom, overlay::Laser};

/// The laser's red.
const RED: Rgba = Rgba::new(1.0, 0.16, 0.2, 1.0);
/// The hot center of the trail and the dot: a light coral on paper (white
/// would read as a gap between two red lines), near white on the dark page.
const HOT_LIGHT: Rgba = Rgba::new(1.0, 0.55, 0.57, 1.0);
const HOT_DARK: Rgba = Rgba::new(1.0, 0.93, 0.93, 1.0);
/// Half-widths at the newest end, CSS px: glow and body (the hot center
/// blends across the body).
const GLOW: f64 = 8.0;
const BODY: f64 = 2.75;
/// The share of the width a trail keeps at its faded end.
const TAPER: f64 = 0.15;
/// The glow's opacity in the light and the dark theme.
const GLOW_LIGHT: f32 = 0.28;
const GLOW_DARK: f32 = 0.55;
/// The dot's radius and its glow's, CSS px.
const DOT: f64 = 4.5;
const DOT_GLOW: f64 = 11.0;
/// Spline samples are about this far apart, CSS px.
const STEP: f64 = 3.0;
/// Turns sharper than this between two spine segments (radians) break the
/// ribbon there and fill the joint with a round join, so the inner side
/// never folds.
const MAX_TURN: f64 = 0.35;
/// Segments in a half circle (caps and joins).
const CAP_STEPS: usize = 8;

/// A point of a trail's spine in view space and what is left of it.
#[derive(Clone, Copy, Debug)]
struct Spine {
	at:   DVec2,
	fade: f32,
}

/// One trail ribbon's look.
#[derive(Clone, Copy, Debug)]
struct Pass {
	/// Half-width at full strength.
	half:  f64,
	/// Color at full strength.
	color: Rgba,
	/// Fades to nothing across to its edges.
	soft:  bool,
}

impl Pass {
	/// Half-width at fade `f` (tapered).
	fn half(self, f: f32) -> f64 {
		self.half * (TAPER + (1.0 - TAPER) * f64::from(f))
	}

	/// Color at fade `f`.
	const fn color(self, f: f32) -> Rgba {
		self.color.fade(f)
	}

	/// The color at its rim.
	const fn rim(self, c: Rgba) -> Rgba {
		if self.soft { c.with_alpha(0.0) } else { c }
	}
}

/// Draws the laser's trails and dot.
pub(super) fn draw(cx: &mut Chromes<'_>, laser: &Laser) {
	let (glow, hot) = if cx.theme.dark {
		(GLOW_DARK, HOT_DARK)
	} else {
		(GLOW_LIGHT, HOT_LIGHT)
	};
	let passes = [
		Pass { half: GLOW, color: RED.fade(glow), soft: true },
		Pass { half: BODY, color: RED, soft: false },
		Pass { half: BODY, color: hot, soft: true },
	];
	let mut spine = Vec::new();
	let mut start = 0;
	for &end in &laser.runs {
		let run = &laser.points[start..end.min(laser.points.len())];
		start = end;
		smooth(cx, run, &mut spine);
		if spine.len() < 2 {
			continue;
		}
		for pass in passes {
			ribbon(cx, &spine, pass);
		}
	}
	if let Some(dot) = laser.dot {
		let at = cx.offset + dot;
		for (pass, r) in passes.into_iter().zip([DOT_GLOW, DOT, DOT * 0.8]) {
			let mut mesh = Mesh::default();
			mesh.fan(at, DVec2::X, r, pass.color, pass.rim(pass.color), 2.0 * PI);
			mesh.fill(cx);
		}
	}
}

/// The run's points in view space, smoothed through a spline sampled
/// every [`STEP`] px, into `out`.
fn smooth(cx: &Chromes<'_>, run: &[crate::overlay::LaserPoint], out: &mut Vec<Spine>) {
	out.clear();
	let points: Vec<DVec2> = run.iter().map(|p| cx.at(p.at)).collect();
	geom::flatten::smooth(&points, STEP, |at, i, t| {
		let (f1, f2) = (run[i].fade, run.get(i + 1).map_or(run[i].fade, |p| p.fade));
		out.push(Spine { at, fade: f1 + (f2 - f1) * t as f32 });
	});
}

/// A triangle mesh being built.
#[derive(Debug, Default)]
struct Mesh {
	vertices:  Vec<gfx::MeshVertex>,
	triangles: Vec<[u32; 3]>,
}

impl Mesh {
	/// Adds a vertex at view point `at`; its index.
	fn vertex(&mut self, at: DVec2, color: Rgba) -> u32 {
		self.vertices.push(vertex(at, color));
		(self.vertices.len() - 1) as u32
	}

	/// A circular fan around `center` of radius `r` sweeping `sweep`
	/// radians (signed) from unit direction `from`: `color` at the center,
	/// `rim` around.
	fn fan(&mut self, center: DVec2, from: DVec2, r: f64, color: Rgba, rim: Rgba, sweep: f64) {
		let steps = ((sweep.abs() / PI) * CAP_STEPS as f64).ceil().max(1.0) as usize;
		let c = self.vertex(center, color);
		let mut previous = None;
		for s in 0..=steps {
			let a = sweep * s as f64 / steps as f64;
			let v = self.vertex(center + from.rotate(DVec2::from_angle(a)) * r, rim);
			if let Some(p) = previous {
				self.triangles.push([c, p, v]);
			}
			previous = Some(v);
		}
	}

	/// A quad from spine point `a` to `b` (each: point, side normal scaled
	/// for the miter, fade), soft ones split along the middle.
	fn quad(&mut self, pass: Pass, a: (DVec2, DVec2, f32), b: (DVec2, DVec2, f32)) {
		let ((pa, na, fa), (pb, nb, fb)) = (a, b);
		let side = |m: &mut Self, p: DVec2, n: DVec2, f: f32| -> Vec<u32> {
			let (h, c) = (pass.half(f), pass.color(f));
			if pass.soft {
				vec![m.vertex(p + n * h, pass.rim(c)), m.vertex(p, c), m.vertex(p - n * h, pass.rim(c))]
			} else {
				vec![m.vertex(p + n * h, c), m.vertex(p - n * h, c)]
			}
		};
		let (ra, rb) = (side(self, pa, na, fa), side(self, pb, nb, fb));
		for r in 0..ra.len() - 1 {
			self.triangles.push([ra[r], ra[r + 1], rb[r]]);
			self.triangles.push([ra[r + 1], rb[r + 1], rb[r]]);
		}
	}

	/// Paints the mesh.
	fn fill(self, cx: &mut Chromes<'_>) {
		fill(cx, self.vertices, self.triangles);
	}
}

/// A ribbon along `spine` in `pass`'s look, round at both ends. Newest
/// first, so where the trail crosses itself the bright end wins; sharp
/// turns break it into pieces joined by round fans.
fn ribbon(cx: &mut Chromes<'_>, spine: &[Spine], pass: Pass) {
	let n = spine.len();
	let dir = |i: usize| -> DVec2 {
		(spine[i + 1].at - spine[i].at)
			.try_normalize()
			.unwrap_or(DVec2::X)
	};
	let mut mesh = Mesh::default();
	let head = spine[n - 1];
	let last = dir(n - 2);
	let c = pass.color(head.fade);
	// From one side round the front to the other.
	mesh.fan(head.at, -last.perp(), pass.half(head.fade), c, pass.rim(c), PI);
	// The side normal each segment uses at its two ends: shared (mitered)
	// across gentle turns, its own across sharp ones.
	let joint = |i: usize| -> Option<DVec2> {
		let (a, b) = (dir(i - 1), dir(i));
		let turn = a.angle_to(b);
		let miter = (a.perp() + b.perp()).normalize_or(a.perp());
		(turn.abs() <= MAX_TURN).then(|| miter / (turn * 0.5).cos())
	};
	for i in (0..n - 1).rev() {
		let own = dir(i).perp();
		let start = if i == 0 { own } else { joint(i).unwrap_or(own) };
		let end = if i + 2 == n {
			own
		} else {
			joint(i + 1).unwrap_or(own)
		};
		let (a, b) = (spine[i], spine[i + 1]);
		mesh.quad(pass, (a.at, start, a.fade), (b.at, end, b.fade));
		if i > 0 && joint(i).is_none() {
			// The outer side of the turn: a fan from this segment's side
			// round to the previous one's.
			let (before, after) = (dir(i - 1), dir(i));
			let turn = before.angle_to(after);
			let from = if turn > 0.0 {
				-before.perp()
			} else {
				before.perp()
			};
			let c = pass.color(a.fade);
			mesh.fan(a.at, from, pass.half(a.fade), c, pass.rim(c), turn);
		}
	}
	// Round at the oldest end too, from the other side round the back.
	let tail = spine[0];
	let c = pass.color(tail.fade);
	mesh.fan(tail.at, dir(0).perp(), pass.half(tail.fade), c, pass.rim(c), PI);
	mesh.fill(cx);
}

/// A mesh vertex at view point `at`.
pub(super) const fn vertex(at: DVec2, color: Rgba) -> gfx::MeshVertex {
	gfx::MeshVertex { position: [at.x as f32, at.y as f32], color }
}

/// Paints a mesh over its bounds.
pub(super) fn fill(cx: &mut Chromes<'_>, vertices: Vec<gfx::MeshVertex>, triangles: Vec<[u32; 3]>) {
	let Some(bounds) = geom::Rect::from_points(
		vertices
			.iter()
			.map(|v| DVec2::new(f64::from(v.position[0]), f64::from(v.position[1]))),
	) else {
		return;
	};
	let Some(path) = to_gfx(&geom::Path::polyline(&bounds.inflate(1.0).corners(), true)) else {
		return;
	};
	let mesh =
		gfx::Mesh { vertices: vertices.into(), triangles: triangles.into(), tile: None };
	cx.scene.fill_path(
		&path,
		tiny_skia::FillRule::Winding,
		glam::Affine2::IDENTITY,
		&gfx::Paint::Mesh(mesh),
	);
}
