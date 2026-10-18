//! The laser pointer drawn over everything: each trail a smooth stroke (a
//! blurred red glow, a red body, a softened hot center), and the dot where
//! the pointer is. Widths are CSS px whatever the zoom.
//!
//! A session's trail fades as one ([`crate::editor::tools::laser`]), so
//! every trail is one width and one color: plain anti-aliased polylines
//! with round joins and caps (no seams or slivers at sharp corners), the
//! glow and the hot center softened by a blurred layer.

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
/// Stroke widths at full strength, CSS px: glow (before its blur), body
/// and hot center (before its softening).
const GLOW: f64 = 10.0;
const BODY: f64 = 5.5;
const HOT: f64 = 2.6;
/// Blur sigmas of the glow and of the hot center, CSS px.
const GLOW_BLUR: f32 = 4.0;
const HOT_BLUR: f32 = 0.9;
/// The share of the width a trail keeps when it has all but faded.
const TAPER: f64 = 0.15;
/// The glow's opacity in the light and the dark theme.
const GLOW_LIGHT: f32 = 0.45;
const GLOW_DARK: f32 = 0.8;
/// The dot's radius and its glow's, CSS px.
const DOT: f64 = 4.5;
const DOT_GLOW: f64 = 11.0;
/// Spline samples are about this far apart, CSS px.
const STEP: f64 = 3.0;
/// Segments in a full circle (the dot).
const DISC_STEPS: usize = 32;

/// Draws the laser's trails and dot.
pub(super) fn draw(cx: &mut Chromes<'_>, laser: &Laser) {
	let (glow, hot) = if cx.theme.dark {
		(GLOW_DARK, HOT_DARK)
	} else {
		(GLOW_LIGHT, HOT_LIGHT)
	};
	let mut spine: Vec<[f32; 2]> = Vec::new();
	let mut start = 0;
	for &end in &laser.runs {
		let run = &laser.points[start..end.min(laser.points.len())];
		start = end;
		let Some(fade) = run.last().map(|p| p.fade) else {
			continue;
		};
		let points: Vec<DVec2> = run.iter().map(|p| cx.at(p.at)).collect();
		spine.clear();
		geom::flatten::smooth(&points, STEP, |p, _, _| spine.push([p.x as f32, p.y as f32]));
		if spine.len() < 2 {
			continue;
		}
		let width = |w: f64| (w * (TAPER + (1.0 - TAPER) * f64::from(fade))) as f32;
		blurred(cx, &spine, width(GLOW), RED.fade(glow * fade), GLOW_BLUR);
		cx.scene
			.stroke(&spine, width(BODY), &gfx::Paint::Solid(RED.fade(fade)), None, true);
		blurred(cx, &spine, width(HOT), hot.fade(fade), HOT_BLUR);
	}
	if let Some(dot) = laser.dot {
		let at = cx.offset + dot;
		disc(cx, at, DOT_GLOW, RED.fade(glow), RED.with_alpha(0.0));
		disc(cx, at, DOT, RED, RED);
		disc(cx, at, DOT * 0.8, hot, hot.with_alpha(0.0));
	}
}

/// A stroke along `spine` in a layer blurred by `sigma`.
fn blurred(cx: &mut Chromes<'_>, spine: &[[f32; 2]], width: f32, color: Rgba, sigma: f32) {
	let (lo, hi) = spine
		.iter()
		.fold(([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]), |(lo, hi), p| {
			([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
		});
	let reach = width * 0.5 + sigma * 3.0 + 1.0;
	let bounds = gfx::Rect::new(
		lo[0] - reach,
		lo[1] - reach,
		hi[0] - lo[0] + 2.0 * reach,
		hi[1] - lo[1] + 2.0 * reach,
	);
	cx.scene.push_layer(gfx::Layer {
		filters: vec![gfx::Filter::Blur(sigma)],
		..gfx::Layer::new(bounds)
	});
	cx.scene
		.stroke(spine, width, &gfx::Paint::Solid(color), None, true);
	cx.scene.pop_layer();
}

/// A disc of radius `r` at view point `center`: `color` at the center,
/// `rim` at its edge.
fn disc(cx: &mut Chromes<'_>, center: DVec2, r: f64, color: Rgba, rim: Rgba) {
	let mut vertices = Vec::with_capacity(DISC_STEPS + 1);
	vertices.push(vertex(center, color));
	vertices.extend((0..DISC_STEPS).map(|s| {
		let a = 2.0 * PI * s as f64 / DISC_STEPS as f64;
		vertex(center + DVec2::from_angle(a) * r, rim)
	}));
	let n = DISC_STEPS as u32;
	let triangles = (0..n).map(|s| [0, 1 + s, 1 + (s + 1) % n]).collect();
	fill(cx, vertices, triangles);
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
