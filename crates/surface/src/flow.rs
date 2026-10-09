//! Visible-first windows for large vertical protocol containers inside a
//! transcript.
//!
//! A column holding many children, or children tall enough together, mounts
//! only those near the viewport between two spacers. Its children's extents
//! are an [`Extents`] by child id: laid out whenever a child is mounted
//! ([`measure`], every fit pass), else estimated from its content rows
//! ([`Wraps`]), and kept while the column itself is unmounted
//! ([`Retained::Flow`]), so the column is as tall, and its children where
//! they were, however often a window mounted it.

use std::{ops::Range, sync::Arc};

use rustc_hash::FxHashSet;
use stencil_term::{Kind, Node};
use stencil_ui::{Extents, HasUi, InlineStyle, NodeId, Tag, Ui, css::Property};

use crate::{
	props::Props,
	view::{self, Cx, FitWhen, Mounted, Retained, State, Viewport, Wraps},
};

/// A column's window: its children's extents and the rows it has shown.
#[derive(Default)]
struct Flow {
	/// Each child's extent by id (see the module docs).
	extents:     Extents<Arc<str>>,
	/// The children's content as their estimates count it.
	wraps:       Wraps,
	/// The column's `version` and `subtree` the extents were taken at.
	taken:       Option<(u64, u64)>,
	pads:        Option<[NodeId; 2]>,
	seen:        FxHashSet<Arc<str>>,
	active:      bool,
	first_paint: Option<u64>,
	/// The children mounted, by index.
	mounted:     Range<usize>,
}

/// Whether a column has omitted content represented by spacers.
pub fn active(m: &Mounted) -> bool {
	m.get::<Flow>().is_some_and(|flow| flow.active)
}

/// Releases the spacers and keeps the children's extents of column `id`
/// (still in the document) for its next mount.
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: Option<&str>, m: &mut Mounted) {
	let Some(flow) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<Flow>())
	else {
		return;
	};
	for pad in flow.pads.into_iter().flatten() {
		if ui.contains(pad) {
			ui.remove(pad);
		}
	}
	if let Some(id) = id
		&& !flow.extents.is_empty()
	{
		let extents = std::mem::take(&mut flow.extents);
		st.retained.insert(id.to_owned(), Retained::Flow(extents));
	}
}

/// Creates flow spacers with the same style as transcript spacers.
fn pads<A: HasUi>(cx: &mut Cx<'_, A>, flow: &mut Flow) -> [NodeId; 2] {
	*flow.pads.get_or_insert_with(|| {
		std::array::from_fn(|_| {
			let el = cx.ui.create(Tag::Div);
			cx.ui.add_class(el, "sf-pad");
			cx.ui.set_attr(el, "aria-hidden", "true");
			el
		})
	})
}

/// Brings the children's extents up to the column `node` as `width` px
/// wide: kept by id, an unmeasured child estimated from its content rows
/// (a hidden one takes no room).
fn take<A: HasUi>(cx: &Cx<'_, A>, flow: &mut Flow, node: &Node, width: f32) {
	let doc = cx.doc();
	let line = cx.st.line;
	let cols = cx.cols(width);
	let wraps = &mut flow.wraps;
	let mut estimate = |id: &Arc<str>| {
		doc.get(id).map_or(0.0, |child| {
			if Props(child.props()).flag("hidden") {
				0.0
			} else {
				cx.st
					.laid_out(&*cx.ui, id)
					.unwrap_or_else(|| wraps.rows(doc, id, cols).max(1.0) * line)
			}
		})
	};
	let rewrapped = flow.extents.constrain(width, line);
	let stamps = (node.version(), node.subtree());
	let retaken = flow.taken != Some(stamps);
	if retaken {
		flow.taken = Some(stamps);
		flow.extents.sync(
			node
				.children()
				.iter()
				.map(|id| (Arc::clone(id), doc.get(id).map_or(0, Node::subtree))),
			|_, id| estimate(id),
		);
	}
	if rewrapped {
		for (index, id) in node.children().iter().enumerate() {
			if !flow.extents.measured(index) {
				flow.extents.set_estimate_at(index, estimate(id));
			}
		}
	}
	if retaken {
		let extents = &flow.extents;
		flow.wraps.retain(|id| extents.index(id).is_some());
	}
}

/// Reconciles only a large column's visible children; false leaves ordinary
/// flow alone.
pub fn reconcile<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, slot: NodeId) -> bool {
	if node.kind() != Kind::Col || node.id() == "main" {
		return false;
	}
	let props = Props(node.props());
	let bounds = cx.visible_part(m.el).filter(|_| {
		cx.env.viewport != Viewport::All && !props.flag("wrap") && props.str("justify").is_none()
	});
	let Some(bounds) = bounds else {
		if let Some(flow) = m
			.state
			.as_mut()
			.and_then(|state| state.downcast_mut::<Flow>())
		{
			if let Some(pads) = flow.pads {
				for pad in pads {
					cx.ui.detach(pad);
				}
			}
			flow.active = false;
		}
		m.fit = None;
		return false;
	};
	let mut flow = m
		.state
		.take()
		.and_then(|state| state.downcast::<Flow>().ok())
		.unwrap_or_else(|| {
			// Mounted again: from what the column measured before.
			let extents = match cx.st.retained.remove(node.id()) {
				Some(Retained::Flow(extents)) => extents,
				_ => Extents::default(),
			};
			Box::new(Flow { extents, ..Flow::default() })
		});
	let ids = node.children();
	let width = cx.ui.box_size(slot)[0];
	take(cx, &mut flow, node, width);
	let gap = cx.ui.node(slot).style.computed.px(Property::RowGap, 0.0);
	flow.extents.set_gap(gap);
	let total = flow.extents.total();
	let height = (bounds.1 - bounds.0).max(cx.st.line);
	// By the viewport, not the part of the column in it: that changes at
	// every scroll step, and a column switching between windowed and whole
	// settles to new heights each time, moving what the viewport shows.
	let viewport = cx.viewport_height().max(cx.st.line);
	flow.active = ids.len() > 64 || total > (viewport * 3.0).max(cx.st.line * 64.0);
	if !flow.active {
		if let Some(pads) = flow.pads {
			for pad in pads {
				cx.ui.detach(pad);
			}
		}
		m.fit = None;
		m.state = Some(flow);
		return false;
	}
	let frames = cx.ui.painted_frames();
	let prefetch = flow.first_paint.is_some_and(|first| frames > first);
	let over = if prefetch {
		height.max(cx.st.line * 20.0)
	} else {
		0.0
	};
	let bounds = cx
		.st
		.hit
		.as_ref()
		.and_then(|found| {
			let mut at = cx.doc().get(found.node());
			while let Some(child) = at {
				if child.parent() == Some(node.id()) {
					let top = flow.extents.top(flow.extents.index(child.id())?);
					return Some((top, top + height));
				}
				at = child.parent().and_then(|parent| cx.doc().get(parent));
			}
			None
		})
		.unwrap_or(bounds);
	let selected = flow
		.extents
		.slice_holding(bounds, over, flow.mounted.clone());
	flow.mounted = selected.range.clone();
	if !selected.range.is_empty() && flow.first_paint.is_none() {
		flow.first_paint = Some(frames);
	}
	let chosen = &ids[selected.range.clone()];
	for old in std::mem::take(&mut m.kids) {
		if !chosen.iter().any(|id| **id == old) {
			view::release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
		}
	}
	let [above, below] = pads(cx, &mut flow);
	let mut order = Vec::with_capacity(chosen.len() + 2);
	if selected.above > 0.0 {
		cx.ui
			.set_style(above, InlineStyle::new().with(Property::Height, cx.st.css(selected.above)));
		order.push(above);
	}
	let base = cx.origin.unwrap_or_else(|| {
		let main = cx.st.regions[0];
		cx.ui.scrolled_offset_in(m.el, main)[1] + cx.ui.node(main).scroll[1]
	});
	for (offset, id) in chosen.iter().enumerate() {
		let top = base + flow.extents.top(selected.range.start + offset);
		let origin = cx.origin.replace(top);
		let back = !cx.st.nodes.contains_key(&**id) && flow.seen.contains(id);
		if let Some(el) = cx.child(id) {
			flow.seen.insert(Arc::clone(id));
			if back {
				cx.ui.add_class(el, "sf-back");
			}
			m.kids.push(id.to_string());
			order.push(el);
		}
		cx.origin = origin;
	}
	if selected.below > 0.0 {
		cx.ui
			.set_style(below, InlineStyle::new().with(Property::Height, cx.st.css(selected.below)));
		order.push(below);
	}
	view::place(cx.ui, slot, &order);
	let pending = !prefetch && flow.first_paint.is_some();
	let when = FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() };
	m.fit = Some(when);
	cx.st.fitter(node.id(), when);
	m.state = Some(flow);
	true
}

/// Records the mounted children of a windowed column as laid out; true
/// when an extent moved.
pub fn measure<A: HasUi>(cx: &Cx<'_, A>, m: &mut Mounted) -> bool {
	let Some(flow) = m
		.state
		.as_mut()
		.and_then(|state| state.downcast_mut::<Flow>())
		.filter(|flow| flow.active)
	else {
		return false;
	};
	let mut moved = false;
	for id in &m.kids {
		if let Some(child) = cx.st.nodes.get(id) {
			let px = view::block_height(cx.ui, child.el, 0.0);
			moved |= flow.extents.record(id.as_str(), px, 0.0);
		}
	}
	moved
}

/// Measures mounted children and repicks the column's bounded window.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if !active(m) {
		return;
	}
	measure(cx, m);
	let pending = m
		.get::<Flow>()
		.and_then(|flow| flow.first_paint)
		.is_some_and(|first| cx.ui.painted_frames() <= first);
	let slot = m.slot.unwrap_or(m.el);
	reconcile(cx, node, m, slot);
	if pending {
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}
