//! Drawn content views: mermaid diagrams ([`DiagramView`]) laid out by
//! `stencil-diagram`, and SVG figures ([`figure`]) rasterized from the SVG
//! documents of markdown fences. Both prepare their drawings on worker
//! threads; [`install`] registers [`settle_diagrams`] and
//! [`figure::settle_figures`] so offscreen captures wait for them.

mod diagram;
pub mod figure;

use std::sync::Once;

use stencil_ui::settle::{self, Phase};

pub use self::diagram::*;

/// Registers [`settle_diagrams`] then [`figure::settle_figures`]
/// ([`Phase::Scene`]) with offscreen capture; later calls do nothing.
pub fn install() {
	static ONCE: Once = Once::new();
	ONCE.call_once(|| {
		settle::register(Phase::Scene, settle_diagrams);
		settle::register(Phase::Scene, figure::settle_figures);
	});
}
