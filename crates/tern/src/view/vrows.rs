//! Uniform virtual row lists (Files, the task manager, the profiler's
//! sheet).
//!
//! Each is a `div.rows` virtual container inside the scroller whose items
//! the engine mounts as `div.tree-row` elements through the list's
//! [`stencil_ui::Items`] (kit `.tree-row`: 24px tall).
//!
//! ```text
//! div.<scroller>
//!   div.rows                 padding stands in for unmounted rows
//!     div.tree-row × mounted
//! ```

use std::ops::Range;

use stencil_ui::{NodeId, Tag, Ui};

/// Appends an empty `div.rows` container to `scroller` with `len` rows
/// `stride` px apart; the caller adds its [`stencil_ui::Items`].
///
/// `stride` is window px, as `stencil_ui::Document::set_uniform_items`
/// takes it: the sheet's row height times the zoom.
pub fn container<A: 'static>(ui: &mut Ui<A>, scroller: NodeId, len: usize, stride: f32) -> NodeId {
	let rows = ui.create(Tag::Div);
	ui.add_class(rows, "rows");
	ui.set_style(rows, "position:relative;flex:none;width:100%");
	ui.append(scroller, rows);
	ui.set_uniform_items(rows, len, stride);
	rows
}

/// A detached `div.tree-row` for a container's mount closure.
pub fn row<A>(ui: &mut Ui<A>) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "tree-row");
	node
}

/// The rows of `rows` (a container in `scroller`) intersecting
/// `scroller`'s viewport, as last laid out.
pub fn visible<A>(ui: &Ui<A>, rows: NodeId, scroller: NodeId) -> Range<usize> {
	let top = ui.node(scroller).scroll[1] - ui.offset_in(rows, scroller)[1];
	let bottom = top + ui.client_size(scroller)[1];
	match (ui.item_at(rows, top), ui.item_at(rows, (bottom - 0.5).max(top))) {
		(Some(first), Some(last)) => first..last + 1,
		_ => 0..0,
	}
}
