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

/// The page fonts, from the first document with registered faces.
static PAGE_FONTS: OnceLock<FontRegistrations> = OnceLock::new();

/// Takes the faces registered with `fonts` as the page fonts every diagram
/// and figure of the process lays out and draws text in, unless a document
/// gave them already or `fonts` has none registered. Views call it as they
/// attach (with their document's fonts); hosts that draw without a view
/// ([`diagram_raster`], [`figure::raster`]) call it first. Copies the
/// registration list once.
pub fn adopt_fonts(fonts: &FontSystem) {
	if PAGE_FONTS.get().is_some() {
		return;
	}
	let registrations = fonts.registrations();
	if registrations.faces().next().is_some() {
		PAGE_FONTS.get_or_init(|| registrations);
	}
}

/// The page fonts' files in registration order; none before
/// [`adopt_fonts`].
pub(crate) fn page_fonts() -> impl Iterator<Item = FaceData> {
	PAGE_FONTS
		.get()
		.into_iter()
		.flat_map(|fonts| fonts.faces().cloned())
}
