//! Positions menus and the palette family in [`Layout::Dock`]. The renderer
//! joins their ink to the dock's capsule through `-stencil-bridge` in
//! `dock.css`.

use stencil_ui::{
	NodeId,
	css::{Length, Property as P},
	gfx::Rect,
};

use super::{Tern, palette, picker, tabbar, theme_picker};
use crate::settings::Layout;

/// The narrowest the palette's card stands (px at the default font size).
const SHEET_MIN: f32 = 600.0;

/// Measured positions last passed to the dock layout's palette layers.
#[derive(Default)]
pub struct Dock {
	told: Option<(Rect, f32)>,
}

/// How wide the palette's and the pickers' cards stand on `dock` (window
/// px; `zoom`: the frame's): as wide as the dock, their sides running
/// straight into its ends, unless that leaves a list too little room. Then
/// [`SHEET_MIN`], which a dock that narrow ends at least its own height
/// inside of on either side: room for the card's corner and a fillet.
fn sheet_width(dock: Rect, zoom: f32) -> f32 {
	let min = SHEET_MIN * zoom;
	if dock.w + 2.0 * dock.h >= min {
		dock.w
	} else {
		min
	}
}

/// The dock's capsule (window px) under the dock layout, laid out.
pub fn rect(app: &mut Tern) -> Option<Rect> {
	if super::shell::layout(app) != Some(Layout::Dock) {
		return None;
	}
	let strip = tabbar::strip(app);
	Some(app.ui.rect(strip)).filter(|r| r.w > 0.0 && r.h > 0.0)
}

/// Seats menu `root` on the dock when the dock opened it: one of its
/// controls (`invoker`), or a press on it at viewport (`x`, `y`). The menu
/// stands on the dock's top edge (`.pop.docked`), its left edge at the
/// control's or the press's, kept over the dock's flat top or on one of its
/// ends (never part-way round the capsule's corner); one taller than the
/// room above the dock stays where it opened.
pub fn seat(app: &mut Tern, root: NodeId, invoker: Option<NodeId>, x: f32, y: f32) {
	let Some(dock) = rect(app) else {
		return;
	};
	let (from, at) = match invoker {
		Some(invoker) => (app.ui.closest(invoker, "#tabbar").is_some(), app.ui.rect(invoker).x),
		None => {
			let on = x >= dock.x && x < dock.x + dock.w && y >= dock.y && y < dock.y + dock.h;
			(on, x)
		},
	};
	app.ui.rect(root);
	let size = app.ui.box_size(root);
	if !from || size.h > dock.y - 8.0 {
		return;
	}
	// The room a fillet takes beside the capsule's corner.
	let clear = dock.h;
	let (first, last) = (dock.x, dock.x + dock.w - size.w);
	let left = if last < first {
		f32::midpoint(first, last)
	} else if at < first + clear {
		first
	} else if at > last - clear {
		last
	} else {
		at
	};
	let zoom = app.ui.current_zoom(root);
	app.ui.add_class(root, "docked");
	app.ui
		.style(root)
		.set(P::Left, left / zoom)
		.set(P::Top, (dock.y - size.h) / zoom);
}

/// After layout, updates the palette card geometry and the capsule's chrome.
pub fn fit(app: &mut Tern) {
	let strip = tabbar::strip(app);
	let bar = tabbar::bar(app);
	let dock = app.ui.rect_now(strip);
	let active = super::shell::layout(app) == Some(Layout::Dock) && !dock.is_empty();
	let query = active
		&& (palette::is_open(app)
			|| theme_picker::is_open(app)
			|| (picker::is_open(app) && !app.ui.has_class(picker::root(app), "anchored")));
	let joined = active && stencil_effects::bridge::is_joined(&app.ui, strip);
	app.ui.toggle_class(bar, "tn-joined", joined);
	app.ui.toggle_class(bar, "tn-query", query);
	if !active {
		return;
	}
	let field = app.ui.rect_now(tabbar::command_field(app));
	let width = sheet_width(dock, super::zoom::factor(app));
	if app.dock.told == Some((field, width)) {
		return;
	}
	let Some(palette) = palette::root(app) else {
		return;
	};
	app.dock.told = Some((field, width));
	for layer in [palette, picker::root(app), theme_picker::root(app)] {
		app.ui
			.style(layer)
			.var("--dock-cmd-x", Length::Px(field.x))
			.var("--dock-cmd-y", Length::Px(field.y))
			.var("--dock-cmd-w", Length::Px(field.w))
			.var("--dock-cmd-h", Length::Px(field.h))
			.var("--dock-sheet-w", Length::Px(width));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A card is as wide as the dock, or the least a list wants with the
	/// dock's ends its own height inside it: never a card a few px wider
	/// than the dock, whose corners would have no room for a fillet.
	#[test]
	fn a_card_is_the_docks_width_or_shoulders_wider() {
		let on = |w: f32| sheet_width(Rect::new(0.0, 0.0, w, 44.0), 1.0);
		assert_eq!(on(700.0), 700.0);
		assert_eq!(on(512.0), 512.0, "88px short of the least: the dock's width");
		assert_eq!(on(511.0), 600.0, "44px shoulders and more");
		assert_eq!(sheet_width(Rect::new(0.0, 0.0, 400.0, 66.0), 1.5), 900.0, "at the zoom");
	}
}
