//! GPU paint and filter passes behind the native effects.
//!
//! Paint kinds include color fields, flux and perimeter gradients; spatial filters
//! include analytic lens, ripple, variable blur, snapshot warp, and dissolve.
//! They use gfx's registries ([`gfx::register_paint`],
//! [`gfx::register_filter`]).
//!
//! Geometry is in
//! logical px; paints are relative to the filled primitive's rect top-left
//! (like gfx gradients) and position and tile like them
//! ([`gfx::Paint::translate`], [`gfx::Paint::set_tile`]).

mod field;
mod filters;
mod flux;
mod perimeter;

pub use field::{ColorAnchor, ColorField, MAX_FIELD_ANCHORS, color_field};
pub use flux::{FluxPaint, flux};
pub use filters::{
	AnalyticLens, Ripple, analytic_lens, dissolve, ripple, snapshot_warp, variable_blur,
};
pub use perimeter::{Perimeter, perimeter};
use stencil_ui::gfx;

/// Registers every paint kind and filter pass with gfx; renderers build
/// their pipelines at their next frame.
pub fn register() {
	field::register();
	flux::register();
	perimeter::register();
	filters::register();
}

/// 1 for true, 0 for false.
const fn flag(b: bool) -> f32 {
	if b { 1.0 } else { 0.0 }
}

/// `r` as a row: `[x, y, w, h]`.
const fn r4(r: &gfx::Rect) -> [f32; 4] {
	[r.x, r.y, r.w, r.h]
}

/// The rect of row `r`.
const fn rect(r: &[f32; 4]) -> gfx::Rect {
	gfx::Rect::new(r[0], r[1], r[2], r[3])
}
