//! Every case, one module per shader agent (`smoke` checks the harness).

mod clawdi_outline;
mod fx_blur;
mod fx_dissolve;
mod fx_field;
mod fx_flux;
mod fx_lens;
mod fx_perimeter;
mod fx_ripple;
mod fx_warp;
mod gfx_common;
mod gfx_composite;
mod gfx_filter;
mod gfx_filter_spatial;
mod gfx_prim;
mod gfx_shape;
mod gfx_turbulence;
mod model_background;
mod model_model;
mod research_canvas;
mod research_reel;
mod research_slate;
mod smoke;
mod tern_monochrome;
mod tern_power_off;
mod ui_shader;

use crate::harness::Case;

/// Every case, in module order.
pub fn all() -> Vec<Case> {
	[
		clawdi_outline::cases(),
		fx_blur::cases(),
		fx_dissolve::cases(),
		fx_field::cases(),
		fx_flux::cases(),
		fx_lens::cases(),
		fx_perimeter::cases(),
		fx_ripple::cases(),
		fx_warp::cases(),
		gfx_common::cases(),
		gfx_composite::cases(),
		gfx_filter::cases(),
		gfx_filter_spatial::cases(),
		gfx_prim::cases(),
		gfx_shape::cases(),
		gfx_turbulence::cases(),
		model_background::cases(),
		model_model::cases(),
		research_canvas::cases(),
		research_reel::cases(),
		research_slate::cases(),
		smoke::cases(),
		tern_monochrome::cases(),
		tern_power_off::cases(),
		ui_shader::cases(),
	]
	.into_iter()
	.flatten()
	.collect()
}
