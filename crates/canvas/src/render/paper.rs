//! The paper under the shapes: dots, a grid or ruled lines, one tiled
//! gradient fill per pattern.
//!
//! The paper is drawn inside each world tile, over the page color, so tile
//! rasters are opaque: `gfx`'s multiply blend (the highlighter) is exact
//! only over an opaque backdrop, and a transparent tile turned highlighter
//! ink over bare page gray.

use glam::DVec2;
use stencil_color::Rgba;
use stencil_gfx as gfx;

use crate::model::Paper;

/// Paper spacing in page units.
pub const SPACING: f64 = 64.0;
/// The pattern is fully shown at this spacing (CSS px) and above.
pub const FADE_FULL: f64 = 24.0;
/// The pattern is hidden at this spacing (CSS px) and below.
pub const FADE_GONE: f64 = 8.0;
/// Dot radius (CSS px).
const DOT: f32 = 1.25;
/// Line width (CSS px).
const LINE: f32 = 1.0;

/// The pattern's opacity at `spacing` CSS px between lines.
#[must_use]
pub fn fade(spacing: f64) -> f32 {
	let t = ((spacing - FADE_GONE) / (FADE_FULL - FADE_GONE)).clamp(0.0, 1.0);
	(t * t * (3.0 - 2.0 * t)) as f32
}

/// Draws `paper` over `rect` in `ink`, at `zoom` CSS px per page unit (one
/// target unit per CSS px), with `corner` the page point at the rect's
/// top-left times the zoom.
pub(super) fn draw(
	scene: &mut gfx::Scene,
	rect: gfx::Rect,
	zoom: f64,
	corner: DVec2,
	paper: Paper,
	ink: Rgba,
) {
	let spacing = SPACING * zoom;
	let alpha = fade(spacing);
	if paper == Paper::None || alpha <= 0.0 {
		return;
	}
	let ink = ink.fade(alpha);
	let clear = ink.with_alpha(0.0);
	let s = spacing as f32;
	// Where page multiples of the spacing land, relative to the rect.
	let phase = (-corner).rem_euclid(DVec2::splat(spacing));
	let [px, py] = [phase.x as f32, phase.y as f32];
	let tile = |origin: [f32; 2]| gfx::Tile {
		origin,
		size: [s, s],
		repeat: [true, true],
		spacing: [0.0; 2],
	};
	match paper {
		Paper::Dots => {
			let r = DOT + 0.5;
			let paint = gfx::Paint::Radial(gfx::RadialGradient {
				center:    [s * 0.5, s * 0.5],
				radius:    [r, r],
				stops:     vec![
					gfx::Stop { offset: 0.0, color: ink },
					gfx::Stop { offset: (DOT - 0.5) / r, color: ink },
					gfx::Stop { offset: 1.0, color: clear },
				],
				repeating: false,
				tile:      Some(tile([px - s * 0.5, py - s * 0.5])),
			});
			scene.fill(rect, gfx::Radii::ZERO, &paint);
		},
		Paper::Grid | Paper::Lines => {
			let band = |start: [f32; 2], end: [f32; 2], origin: [f32; 2]| {
				let edge = LINE / s;
				gfx::Paint::Linear(gfx::LinearGradient {
					start,
					end,
					stops: vec![
						gfx::Stop { offset: 0.0, color: ink },
						gfx::Stop { offset: edge, color: ink },
						gfx::Stop { offset: edge, color: clear },
						gfx::Stop { offset: 1.0, color: clear },
					],
					repeating: false,
					tile: Some(tile(origin)),
				})
			};
			let half = LINE * 0.5;
			let rows = band([0.0, 0.0], [0.0, s], [px, py - half]);
			scene.fill(rect, gfx::Radii::ZERO, &rows);
			if paper == Paper::Grid {
				let cols = band([0.0, 0.0], [s, 0.0], [px - half, py]);
				scene.fill(rect, gfx::Radii::ZERO, &cols);
			}
		},
		Paper::None => {},
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_pattern_fades_between_the_spacings() {
		assert_eq!(fade(FADE_FULL), 1.0);
		assert_eq!(fade(200.0), 1.0);
		assert_eq!(fade(FADE_GONE), 0.0);
		assert_eq!(fade(2.0), 0.0);
		let mid = fade(f64::midpoint(FADE_FULL, FADE_GONE));
		assert!((mid - 0.5).abs() < 1e-6);
		assert!(fade(12.0) < fade(20.0));
	}
}
