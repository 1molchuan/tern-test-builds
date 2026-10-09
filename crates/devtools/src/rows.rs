//! The panels' virtualized lists: an engine virtual container
//! (`div.dt-rows`, uniform items) appended to a scroller, whose `.tree-row`
//! elements the engine mounts and releases as the scroller moves.
//!
//! A panel supplies plain functions: `create` builds a row's children once
//! and returns its cache, `fill` shows item `i` in a row, writing only what
//! differs from the cache. [`Rows::refill`] re-runs `fill` on every mounted
//! row after the panel's content changed.

use stencil_ui::{InlineStyle, Items, NodeId, ScrollBlock, Tag, Ui, css::Property};

use crate::view::Devtools;

/// The panel's [`Rows`], from the window.
pub type Get<S> = fn(&mut Devtools) -> &mut Rows<S>;

/// Builds a new row's children (`node`: the `div.tree-row`); returns its cache.
pub type Create<S> = fn(&mut Ui<Devtools>, NodeId) -> S;

/// Shows item `i` in row `node`, writing only what differs from the cache.
pub type Fill<S> = fn(&mut Devtools, NodeId, &mut S, usize);

/// A virtualized list of uniform rows.
pub struct Rows<S> {
	/// The virtual container (the mounted rows' parent).
	pub el: NodeId,
	/// Row pitch in CSS px.
	stride: f32,
	/// The mounted rows and their caches.
	slots:  Vec<(NodeId, S)>,
}

impl<S: 'static> Rows<S> {
	/// Appends the container to `scroller`; rows are built by `create` and
	/// `fill`, `get` finding this list again in the window.
	pub fn mount(
		ui: &mut Ui<Devtools>,
		scroller: NodeId,
		stride: f32,
		get: Get<S>,
		create: Create<S>,
		fill: Fill<S>,
	) -> Self {
		let el = ui.create(Tag::Div);
		ui.add_class(el, "dt-rows");
		ui.set_style(el, "position:relative;flex:none;width:100%");
		ui.append(scroller, el);
		ui.set_uniform_items(el, 0, stride);
		ui.set_items(el, Items {
			mount:   Box::new(move |dt: &mut Devtools, i| {
				let node = dt.ui.create(Tag::Div);
				dt.ui.add_class(node, "tree-row");
				dt.ui
					.set_style(node, InlineStyle::from("flex:none").with(Property::Height, stride));
				let mut slot = create(&mut dt.ui, node);
				fill(dt, node, &mut slot, i);
				get(dt).slots.push((node, slot));
				node
			}),
			unmount: Box::new(move |dt: &mut Devtools, _, node| {
				get(dt).slots.retain(|(n, _)| *n != node);
				dt.ui.remove(node);
			}),
		});
		Self { el, stride, slots: Vec::new() }
	}

	/// Sets the item count (rows follow at the next settle).
	pub fn set_len(&self, ui: &mut Ui<Devtools>, len: usize) {
		ui.set_uniform_items(self.el, len, self.stride);
	}

	/// The item `node` (a row or inside one) shows.
	pub fn row_at(&self, ui: &Ui<Devtools>, node: NodeId) -> Option<usize> {
		ui.item_index(self.el, node)
	}

	/// Item `i`'s row while mounted.
	pub fn node(&self, ui: &Ui<Devtools>, i: usize) -> Option<NodeId> {
		ui.item_element(self.el, i)
	}

	/// Scrolls the nearest scroller so item `i` shows (`center`: centered,
	/// else as little as needed).
	pub fn reveal(&self, ui: &mut Ui<Devtools>, i: usize, center: bool) {
		let block = if center {
			ScrollBlock::Center
		} else {
			ScrollBlock::Nearest
		};
		ui.reveal_item(self.el, i, block);
	}

	/// Keeps item `i` mounted wherever the window is.
	pub fn pin(&self, ui: &mut Ui<Devtools>, i: Option<usize>) {
		ui.pin_item(self.el, i);
	}

	/// Rows `scroller` shows at once.
	pub fn page(&self, ui: &Ui<Devtools>, scroller: NodeId) -> usize {
		(ui.client_size(scroller)[1] / self.stride).ceil() as usize
	}

	/// Re-runs `fill` on every mounted row.
	pub fn refill(dt: &mut Devtools, get: Get<S>, fill: Fill<S>) {
		let list = get(dt);
		let el = list.el;
		let mut slots = std::mem::take(&mut list.slots);
		for (node, slot) in &mut slots {
			if let Some(i) = dt.ui.item_index(el, *node) {
				fill(dt, *node, slot, i);
			}
		}
		get(dt).slots = slots;
	}
}
