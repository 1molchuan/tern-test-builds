//! Reusable components mirroring the page's DOM and CSS classes. The contract
//! (DOM, props, handles) is `plan/kit-contract.md`.
//!
//! Components carry their accessibility semantics as WAI-ARIA attributes
//! (`role`, `aria-*`) that `stencil-ui`'s accessibility tree reads: icons next
//! to text are `aria-hidden`, icon-only controls are named, and stateful
//! controls keep their `aria-checked` / `aria-current` / `aria-expanded` in
//! sync with the visual state.

mod avatar;
mod badge;
pub mod browser;
mod button;
mod checkbox;
mod color;
mod diagram;
mod dialog;
mod dock;
mod field;
pub mod form;
pub mod grid;
mod kbd;
pub mod markdown;
mod menu;
mod nav;
mod navigator;
pub mod prefs;
mod search;
mod segmented;
mod select;
mod selection;
mod slider;
mod split;
mod status;
mod statusbar;
mod toast;
mod tooltip;
mod tree;

use stencil_icons::Icon;
use stencil_ui::{
	Component, NodeId, Ui,
	css::{Keyword, Property as P},
};

pub use self::{
	avatar::*,
	badge::*,
	button::*,
	checkbox::*,
	color::*,
	diagram::*,
	dialog::*,
	dock::*,
	field::*,
	grid::{Grid, GridEvent, GridHost, GridModel},
	kbd::*,
	markdown::{MarkdownHandle, MarkdownView},
	menu::*,
	nav::*,
	navigator::*,
	search::*,
	segmented::*,
	select::*,
	selection::*,
	slider::*,
	split::*,
	status::*,
	statusbar::*,
	toast::*,
	tooltip::*,
	tree::*,
};

/// Mounts `icon` under `parent` as decoration (`aria-hidden="true"`, as the
/// page's `<svg aria-hidden="true">`): the surrounding element carries the
/// accessible name. Returns the `<svg>`.
fn decorative_icon<A: 'static>(ui: &mut Ui<A>, icon: Icon, parent: NodeId) -> NodeId {
	let svg = Component::<A>::mount(icon, ui, parent).root;
	ui.set_attr(svg, "aria-hidden", "true");
	svg
}

/// Makes `el` a `content-visibility: auto` box standing in by `height` px
/// until it is first laid out: while far from view its contents skip
/// style, layout and paint (long Markdown documents, search results).
fn lazy_box<A: 'static>(ui: &mut Ui<A>, el: NodeId, height: f32) {
	ui.style(el)
		.set(P::ContentVisibility, Keyword::Auto)
		.text(P::ContainIntrinsicHeight, &format!("auto {height}px"));
}
