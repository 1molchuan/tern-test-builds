//! Uniform virtual rows and cached row renderers.
//!
//! Strides passed to the engine are window pixels: sheet row height times zoom.
//! A cached row's CSS height is converted back to local pixels using the
//! scroller's zoom.

use std::ops::Range;

use stencil_ui::{HasUi, InlineStyle, Items, NodeId, ScrollBlock, Tag, Ui, css::Property};

/// Appends a virtual container using the sheet's `rows` class.
pub fn container<A: 'static>(ui: &mut Ui<A>, scroller: NodeId, len: usize, stride: f32) -> NodeId {
	let rows = ui.create(Tag::Div);
	ui.add_class(rows, "rows");
	ui.set_style(rows, "position:relative;flex:none;width:100%");
	ui.append(scroller, rows);
	ui.set_uniform_items(rows, len, stride);
	rows
}

/// Creates a detached row with the caller's class for an engine mount callback.
pub fn row<A>(ui: &mut Ui<A>, class: &str) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, class);
	node
}

/// Returns the last laid out range intersecting the scroller viewport.
pub fn visible<A>(ui: &Ui<A>, rows: NodeId, scroller: NodeId) -> Range<usize> {
	let top = ui.node(scroller).scroll[1] - ui.offset_in(rows, scroller)[1];
	let bottom = top + ui.client_size(scroller).h;
	match (ui.item_at(rows, top), ui.item_at(rows, (bottom - 0.5).max(top))) {
		(Some(first), Some(last)) => first..last + 1,
		_ => 0..0,
	}
}

/// Finds a cached row list in its host application.
pub type Get<A, S> = fn(&mut A) -> &mut Rows<S>;
/// Creates the children and cache of a row.
pub type Create<A, S> = fn(&mut Ui<A>, NodeId) -> S;
/// Updates a cached row to show an item.
pub type Fill<A, S> = fn(&mut A, NodeId, &mut S, usize);

/// A virtualized list of uniform rows with app-owned rendering caches.
pub struct Rows<S> {
	/// The virtual container.
	pub el: NodeId,
	stride: f32,
	slots:  Vec<(NodeId, S)>,
}

impl<S: 'static> Rows<S> {
	/// Appends a cached list; `stride` is in window pixels, including zoom.
	pub fn mount<A: HasUi>(
		ui: &mut Ui<A>,
		scroller: NodeId,
		stride: f32,
		class: &str,
		row_class: &str,
		get: Get<A, S>,
		create: impl Fn(&mut Ui<A>, NodeId) -> S + 'static,
		fill: Fill<A, S>,
	) -> Self {
		let el = ui.create(Tag::Div);
		ui.add_class(el, class);
		ui.set_style(el, "position:relative;flex:none;width:100%");
		ui.append(scroller, el);
		let height = ui.zoom_of(scroller).at_least(f32::EPSILON).local(stride);
		let row_class = row_class.to_owned();
		ui.set_uniform_items(el, 0, stride);
		ui.set_items(el, Items {
			mount:   Box::new(move |app: &mut A, i| {
				let node = row(app.ui(), &row_class);
				app.ui()
					.set_style(node, InlineStyle::from("flex:none").with(Property::Height, height));
				let mut slot = create(app.ui(), node);
				fill(app, node, &mut slot, i);
				get(app).slots.push((node, slot));
				node
			}),
			unmount: Box::new(move |app: &mut A, _, node| {
				get(app).slots.retain(|(n, _)| *n != node);
				app.ui().remove(node);
			}),
		});
		Self { el, stride, slots: Vec::new() }
	}

	/// Updates the item count for the next settle.
	pub fn set_len<A: 'static>(&self, ui: &mut Ui<A>, len: usize) {
		ui.set_uniform_items(self.el, len, self.stride);
	}

	/// Returns the index containing a mounted node.
	pub fn row_at<A>(&self, ui: &Ui<A>, node: NodeId) -> Option<usize> {
		ui.item_index(self.el, node)
	}

	/// Returns the mounted node for an item, if any.
	pub fn node<A>(&self, ui: &Ui<A>, i: usize) -> Option<NodeId> {
		ui.item_element(self.el, i)
	}

	/// Reveals an item in the nearest scroller.
	pub fn reveal<A: 'static>(&self, ui: &mut Ui<A>, i: usize, block: ScrollBlock) {
		ui.reveal_item(self.el, i, block);
	}

	/// Keeps an item mounted outside the viewport.
	pub fn pin<A: 'static>(&self, ui: &mut Ui<A>, i: Option<usize>) {
		ui.pin_item(self.el, i);
	}

	/// Returns the number of rows that fit in the viewport.
	pub fn page<A>(&self, ui: &Ui<A>, scroller: NodeId) -> usize {
		(ui.client_size(scroller).h / self.stride).ceil() as usize
	}

	/// Refills each mounted row after the app's data changes.
	pub fn refill<A: HasUi>(app: &mut A, get: Get<A, S>, fill: Fill<A, S>) {
		let list = get(app);
		let el = list.el;
		let mut slots = std::mem::take(&mut list.slots);
		for (node, slot) in &mut slots {
			if let Some(i) = app.ui().item_index(el, *node) {
				fill(app, *node, slot, i);
			}
		}
		get(app).slots = slots;
	}
}
