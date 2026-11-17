//! Tern's melt screen transition (`crates/tern/src/view/melt.wgsl`): the
//! filter registered as `melt.rs` does, composed as
//! `stencil_effects::screen` composes a filter transition (a knockout layer
//! and the captured frame's layer, both through the filter) over the whole
//! window at scale 2, at several points of the timeline.

use std::sync::LazyLock;

use stencil_color::Rgba;
use stencil_gfx::{
	BlendMode, Filter, FilterDesc, FilterKind, Layer, Paint, Radii, Rect, Scene, register_filter,
};

use crate::harness::Case;

/// Window size in device px (1280x800 logical at scale 2).
const SIZE: [u32; 2] = [2560, 1600];
const SCALE: f32 = 2.0;

/// `melt::STRIP`.
const STRIP: f32 = 5.0;

/// The melt's filter, registered as `melt::filter` does.
fn melt() -> FilterKind {
	static KIND: LazyLock<FilterKind> = LazyLock::new(|| {
		register_filter(FilterDesc {
			label:   "tern melt",
			wgsl:    include_str!("../../../tern/src/view/melt.wgsl").into(),
			margin:  |_| 0.0,
			passes:  1,
			spatial: None,
		})
	});
	*KIND
}

/// This module's cases.
pub fn cases() -> Vec<Case> {
	[("early", 0.15, 1), ("stagger", 0.3, 2), ("mid", 0.55, 3), ("late", 0.85, 0xdead_beef)]
		.into_iter()
		.map(|(name, progress, seed)| {
			Case::scene(&format!("tern_melt.{name}"), SIZE, move |_, _| scene(progress, seed))
				.scale(SCALE)
		})
		.collect()
}

/// `melt::filter_params`.
fn params(progress: f32, seed: u32) -> Filter {
	let v = vec![[progress, STRIP, (seed & 0xffff) as f32, (seed >> 16) as f32]];
	Filter::Custom { kind: melt(), params: v.into(), aux: None, shape: None }
}

/// What the window shows next, the knockout of the captured frame and the
/// frame itself, as `screen::compose` draws them.
fn scene(progress: f32, seed: u32) -> Scene {
	let (w, h) = (SIZE[0] as f32 / SCALE, SIZE[1] as f32 / SCALE);
	let bounds = Rect::new(0.0, 0.0, w, h);
	let filters = vec![params(progress, seed)];
	let mut scene = Scene::new();
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::new(0.15, 0.2, 0.3, 1.0)));
	let mut knockout = Layer::new(bounds);
	knockout.filters.clone_from(&filters);
	knockout.blend = BlendMode::DestinationOut;
	scene.push_layer(knockout);
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::BLACK));
	scene.pop_layer();
	let mut frame = Layer::new(bounds);
	frame.filters = filters;
	frame.blend = BlendMode::Plus;
	scene.push_layer(frame);
	scene.fill(bounds, Radii::ZERO, &Paint::Solid(Rgba::new(0.9, 0.9, 0.85, 1.0)));
	for row in 0..20u8 {
		for col in 0..32u8 {
			let rect = Rect::new(f32::from(col) * 40.0 + 4.0, f32::from(row) * 40.0 + 4.0, 32.0, 32.0);
			let shade = f32::from(row) / 20.0;
			let hue = f32::from(col) / 32.0;
			scene.fill(rect, Radii::all(6.0), &Paint::Solid(Rgba::new(hue, shade, 1.0 - hue, 1.0)));
		}
	}
	scene.pop_layer();
	scene
}
