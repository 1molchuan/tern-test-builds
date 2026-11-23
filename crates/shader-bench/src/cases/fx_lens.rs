//! Analytic lens backdrops (lens.wgsl) over a busy striped background at
//! scale 2: 400x300 glass panels, full-width bars and smooth unions of pills,
//! several band widths, with and without pre-blur, dispersive and uniform
//! strengths. Each glass backdrop chains several lens passes so the lens
//! dominates the frame.

use stencil_color::Rgba;
use stencil_effects::gpu;
use stencil_gfx::{Filter, Layer, Paint, Radii, Rect, Scene, Shape, ShapeSet};
use stencil_math::Vec3;

use crate::harness::Case;

const SIZE: [u32; 2] = [1280, 800];
/// Lens passes chained in each glass's backdrop.
const CHAIN: usize = 12;

#[derive(Clone, Copy)]
enum Glass {
	/// Six 400x300 rounded panels.
	Panels,
	/// Six full-width 80 px bars.
	Bars,
	/// Four rows of three pills merged by a smooth union.
	Pills,
}

/// This module's cases.
pub fn cases() -> Vec<Case> {
	let disp = Vec3::new(6.0, 10.0, 14.0);
	let even = Vec3::splat(10.0);
	let mut out = Vec::new();
	for (name, glass, strength, band, blur) in [
		("panels_b16", Glass::Panels, disp, 16.0, 0.0),
		("panels_b48", Glass::Panels, disp, 48.0, 0.0),
		("panels_b150", Glass::Panels, disp, 150.0, 0.0),
		("panels_even_b48", Glass::Panels, even, 48.0, 0.0),
		("panels_b48_blur8", Glass::Panels, disp, 48.0, 8.0),
		("bars_b12", Glass::Bars, disp, 12.0, 0.0),
		("bars_b40_blur6", Glass::Bars, disp, 40.0, 6.0),
		("bars_even_b40", Glass::Bars, even, 40.0, 0.0),
		("pills_b24", Glass::Pills, disp, 24.0, 0.0),
	] {
		out.push(
			Case::scene(&format!("fx_lens.{name}"), SIZE, move |_, _| {
				scene(glass, strength, band, blur)
			})
			.scale(2.0),
		);
	}
	out
}

fn scene(glass: Glass, strength: Vec3, band: f32, pre_blur: f32) -> Scene {
	let mut scene = Scene::new();
	scene.fill(
		Rect::new(0.0, 0.0, 1280.0, 800.0),
		Radii::ZERO,
		&Paint::Solid(Rgba::new(0.1, 0.1, 0.15, 1.0)),
	);
	for i in 0..160u16 {
		let x = f32::from(i) * 8.0;
		let t = f32::from(i) / 160.0;
		scene.fill(
			Rect::new(x, 0.0, 4.0, 800.0),
			Radii::ZERO,
			&Paint::Solid(Rgba::new(t, 0.6, 1.0 - t, 1.0)),
		);
	}
	for j in 0..50u16 {
		scene.fill(
			Rect::new(0.0, f32::from(j) * 16.0, 1280.0, 3.0),
			Radii::ZERO,
			&Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 0.5)),
		);
	}
	let sets: Vec<(Rect, Vec<Shape>, f32)> = match glass {
		Glass::Panels => {
			[(20.0, 40.0), (440.0, 40.0), (860.0, 40.0), (20.0, 400.0), (440.0, 400.0), (860.0, 400.0)]
				.into_iter()
				.map(|(x, y)| {
					let rect = Rect::new(x, y, 400.0, 300.0);
					(rect, vec![Shape { rect, radii: Radii::all(32.0), exponent: 2.0 }], 0.0)
				})
				.collect()
		},
		Glass::Bars => (0..6u16)
			.map(|k| {
				let rect = Rect::new(0.0, 20.0 + f32::from(k) * 130.0, 1280.0, 80.0);
				(rect, vec![Shape { rect, radii: Radii::all(40.0), exponent: 2.0 }], 0.0)
			})
			.collect(),
		Glass::Pills => (0..4u16)
			.map(|k| {
				let y = 40.0 + f32::from(k) * 190.0;
				let pills = [(40.0, 360.0), (390.0, 500.0), (880.0, 360.0)]
					.into_iter()
					.map(|(x, w)| Shape {
						rect:     Rect::new(x, y, w, 140.0),
						radii:    Radii::all(70.0),
						exponent: 2.0,
					})
					.collect();
				(Rect::new(40.0, y, 1200.0, 140.0), pills, 16.0)
			})
			.collect(),
	};
	for (rect, shapes, smoothness) in sets {
		let set = ShapeSet::new(shapes, smoothness);
		let mut out = Vec::new();
		// Each pre-blurred pass also blurs: fewer keep those cases lens-bound.
		for _ in 0..if pre_blur > 0.0 { CHAIN / 4 } else { CHAIN } {
			gpu::analytic_lens(
				gpu::AnalyticLens { shape: set.clone(), strength, band, pre_blur },
				&mut out,
			);
		}
		let mut layer = Layer::new(rect);
		layer.shape = Some(set);
		layer.backdrop = out.into_iter().collect::<Vec<Filter>>();
		scene.push_layer(layer);
		scene.fill(rect, Radii::all(32.0), &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 0.08)));
		scene.pop_layer();
	}
	scene
}
