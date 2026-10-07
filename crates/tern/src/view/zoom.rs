//! The font size beyond the grid, and pinching it.
//!
//! The whole window follows the font size: the frame (tab bar, tab column,
//! status line; the traffic lights are re-centered in the zoomed bar,
//! `tabbar::titlebar_height`), every block's views and bars (SQLite's own
//! point sizes too: they are sizes at the default font), the settings
//! sheet, and what pops up over them (the palette and pickers, menus, find,
//! completions, quick look, peek labels, toasts, tooltips). The sheets give
//! those roots `zoom:var(--tn-zoom)`, the font size over [`DEFAULT_FONT`]
//! ([`sync`]), so a sheet's px read as drawn at the default size. Surfaces
//! (`stencil_surface::View`) zoom their regions by the same ratio (their
//! sheets are drawn for the same default), so equal px read equal in a
//! surface and in a block beside it. Browser blocks' pages take the same
//! ratio as a page zoom (`browser::sync`). A notebook's cells follow the
//! notebook's text size instead (`--nb-zoom`: the font size until ⌘+ ⌘−
//! change it in that block). Dims and backdrops, dragged widths (the
//! Files pane, the settings sheet) and live thumbnails stay window px.
//!
//! Under a zoom, measured lengths (rects, box sizes, scroll offsets) are
//! window px, while a px length written into a zoomed element's style is
//! multiplied by its zoom: writers divide window px by it
//! (`Ui::current_zoom`, or [`factor`] where a root is known to carry
//! `--tn-zoom`), and a sheet's px constant mirrored in code is multiplied
//! by it. A frame length the stage must clear is a window-px variable
//! (`--tn-bar`, layouts.css) rather than a mirror in code.
//!
//! Two fingers on a touch screen (a trackpad pinch too) scale the grid's font
//! from its size when the pinch began, in whole pixels within `FONT_RANGE`,
//! saved as the setting. Phaseless steps (Ctrl+wheel) are left to the page.

use stencil_ui::{Event, EventKind, ScrollPhase};

use super::Tern;
use crate::settings::DEFAULT_FONT;

// Surfaces zoom by `font / DESIGN_FONT` as the pane sheets do by
// `--tn-zoom`: one design size, or a surface outsizes the block beside it.
const _: () = assert!(stencil_surface::view::DESIGN_FONT == DEFAULT_FONT as f32);

/// A pinch in progress: the font it started from and the scale so far.
#[derive(Clone, Copy, Debug, Default)]
pub struct Zoom {
	/// `(font px at the start, cumulative scale)` while fingers pinch.
	pinch: Option<(u16, f32)>,
}

/// `--tn-zoom`: the font size over [`DEFAULT_FONT`].
pub fn factor(app: &Tern) -> f32 {
	f32::from(app.session.settings.font_size) / f32::from(DEFAULT_FONT)
}

/// Sets `--tn-zoom` on `<html>` (unchanged values restyle nothing).
pub fn sync(app: &mut Tern) {
	let zoom = factor(app);
	let html = app.ui.root();
	app.ui.style(html).var("--tn-zoom", zoom);
}

/// Listens for pinches anywhere in the window.
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.on(body, EventKind::Magnify, magnify);
}

/// One pinch step: the font follows the pinch's total scale.
fn magnify(app: &mut Tern, ev: &mut Event) {
	// A pinch over a picture in picture resizes it instead.
	if ev.is_prevented() {
		return;
	}
	let (font, scale) = match ev.phase {
		ScrollPhase::Began => (app.session.settings.font_size, ev.scale),
		ScrollPhase::Changed => match app.zoom.pinch {
			Some((font, scale)) => (font, scale * ev.scale),
			None => return,
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			app.zoom.pinch = None;
			return;
		},
		ScrollPhase::None => return,
	};
	ev.prevent();
	app.zoom.pinch = Some((font, scale));
	let px = sized(font, scale);
	if px != app.session.settings.font_size {
		app.session.set_font(px);
		app.render();
	}
}

/// The font `font` scaled by `scale`, in whole pixels within the grid's
/// range.
fn sized(font: u16, scale: f32) -> u16 {
	let (min, max) = stencil_termview::FONT_RANGE;
	let px = (f32::from(font) * scale)
		.round()
		.clamp(f32::from(min), f32::from(max));
	px as u16
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_font_follows_the_pinch_within_its_range() {
		let (min, max) = stencil_termview::FONT_RANGE;
		assert_eq!(sized(14, 1.0), 14);
		assert_eq!(sized(14, 1.5), 21.min(max));
		assert_eq!(sized(14, 1.02), 14);
		assert_eq!(sized(14, 0.01), min);
		assert_eq!(sized(14, 100.0), max);
	}
}
