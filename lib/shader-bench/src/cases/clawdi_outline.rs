//! Cases for clawdi's sticker outline filter
//! (`app/tern-clawdi/src/render/outline.wgsl`), registered exactly as
//! `outline.rs` does: pet sprites at their usual radius, and a full-window
//! layer with a large radius.

use std::sync::LazyLock;

use stencil_color::Rgba;
use stencil_gfx::{
	Filter, FilterDesc, FilterKind, Layer, Paint, Radii, Rect, Scene, Size, Vec2, register_filter,
};

use crate::harness::Case;

/// This module's cases.
pub fn cases() -> Vec<Case> {
	vec![
		Case::scene("clawdi_outline.pets", [1600, 1000], |_, _| pets()).scale(2.0),
		Case::scene("clawdi_outline.window", [1280, 800], |_, _| window()).scale(2.0),
	]
}

fn filter() -> FilterKind {
	static KIND: LazyLock<FilterKind> = LazyLock::new(|| {
		register_filter(FilterDesc {
			label: "clawdi outline",
			wgsl: include_str!("../../../../app/tern-clawdi/src/render/outline.wgsl").into(),
			margin,
			passes: 2,
			spatial: None,
		})
	});
	*KIND
}

fn outline(radius: f32, color: Rgba) -> Filter {
	Filter::Custom {
		kind:   filter(),
		params: [[radius, 0.0, 0.0, 0.0], color.clamp().premultiply().0]
			.into_iter()
			.collect(),
		aux:    None,
		shape:  None,
	}
}

fn margin(params: &[[f32; 4]]) -> f32 {
	params.first().map_or(0.0, |p| p[0].max(0.0) + 0.5)
}

/// A pixel-art silhouette: blocky cells in `rect`.
fn sprite(scene: &mut Scene, rect: Rect, cells: u32, seed: u32) {
	let c = rect.w / cells as f32;
	for y in 0..cells {
		for x in 0..cells {
			let h = (x * 7 + y * 13 + seed * 31) % 11;
			let d = Vec2::new(x as f32, y as f32) - cells as f32 / 2.0;
			if d.length_squared() < (cells * cells) as f32 / 5.0 && h != 0 {
				let shade = h as f32 / 11.0;
				scene.fill(
					Rect::from_origin_size(
						rect.origin() + Vec2::new(x as f32, y as f32) * c,
						Size::new(c, c),
					),
					Radii::all(0.0),
					&Paint::Solid(Rgba::new(shade, 0.6, 1.0 - shade, 1.0)),
				);
			}
		}
	}
}

/// A grid of 256 px pets, each a layer outlined by one pose unit (8 px).
fn pets() -> Scene {
	let mut scene = Scene::new(stencil_color::Rgba8::TRANSPARENT);
	for row in 0..3u32 {
		for col in 0..5u32 {
			let rect = Rect::new(col as f32 * 310.0 + 30.0, row as f32 * 320.0 + 30.0, 256.0, 256.0);
			let mut layer = Layer::new(rect);
			layer.filters = vec![outline(8.0, Rgba::new(1.0, 1.0, 1.0, 1.0))];
			scene.push_layer(layer);
			sprite(&mut scene, rect, 32, row * 5 + col);
			scene.pop_layer();
		}
	}
	scene
}

/// One full-window layer with a 40 px outline.
fn window() -> Scene {
	let mut scene = Scene::new(stencil_color::Rgba8::TRANSPARENT);
	let rect = Rect::new(0.0, 0.0, 1280.0, 800.0);
	let mut layer = Layer::new(rect);
	layer.filters = vec![outline(40.0, Rgba::new(0.1, 0.1, 0.1, 1.0))];
	scene.push_layer(layer);
	for i in 0..6u32 {
		sprite(&mut scene, Rect::new(i as f32 * 210.0 + 10.0, 200.0, 200.0, 200.0), 25, i);
	}
	scene.pop_layer();
	scene
}
