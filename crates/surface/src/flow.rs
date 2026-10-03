//! Visible-first windows for large vertical protocol containers inside a transcript.

use std::sync::Arc;

use rustc_hash::FxHashSet;
use stencil_term::{Kind, Node};
use stencil_ui::{HasUi, InlineStyle, NodeId, Tag, css::Property};

use crate::{
	props::Props,
	view::{self, Cx, FitWhen, Mounted, Viewport},
	virtualize::Window,
};

/// A column's retained estimates and the rows it has already shown.
#[derive(Default)]
struct Flow {
	window: Window,
	ids: Vec<Arc<str>>,
	stamps: Vec<u64>,
	width: f32,
	line: f32,
	pads: Option<[NodeId; 2]>,
	seen: FxHashSet<Arc<str>>,
	active: bool,
	first_paint: Option<u64>,
}

/// Whether a column has omitted content represented by spacers.
pub(crate) fn active(m: &Mounted) -> bool {
	m.get::<Flow>().is_some_and(|flow| flow.active)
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

/// Reconciles only a large column's visible children; false leaves ordinary flow alone.
pub(crate) fn reconcile<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	slot: NodeId,
) -> bool {
	if node.kind() != Kind::Col || node.id() == "main" {
		return false;
	}
	let props = Props(node.props());
	let bounds = cx.visible_part(m.el).filter(|_| {
		cx.env.viewport != Viewport::All && !props.flag("wrap") && props.str("justify").is_none()
	});
	let Some(bounds) = bounds else {
		if let Some(flow) = m.get::<Flow>() {
			if let Some(pads) = flow.pads {
				for pad in pads {
					cx.ui.detach(pad);
				}
			}
		}
		if let Some(flow) = m.state.as_mut().and_then(|state| state.downcast_mut::<Flow>()) {
			flow.active = false;
		}
		m.fit = None;
		return false;
	};
	let mut flow = m.state.take()
		.and_then(|state| state.downcast::<Flow>().ok())
		.unwrap_or_default();
	let ids = node.children();
	let width = cx.ui.box_size(slot)[0];
	let width = if width > 0.0 { width } else { cx.ui.viewport[0] };
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "positive columns")]
	let cols = (width / cx.env.cell.0.max(1.0)).floor().max(20.0) as usize;
	let reset = flow.ids.as_slice() != ids || flow.width != width || flow.line != cx.st.line;
	if flow.ids.as_slice() != ids {
		flow.ids.clear();
		flow.ids.extend(ids.iter().cloned());
		flow.stamps.clear();
		flow.stamps.resize(ids.len(), 0);
		flow.window.resize(ids.len());
	}
	flow.width = width;
	flow.line = cx.st.line;
	let gap = cx.ui.node(slot).style.computed.px(Property::RowGap, 0.0);
	flow.window.gap(gap);
	for (index, id) in ids.iter().enumerate() {
		let Some(child) = cx.doc().get(id) else { continue };
		if reset || flow.stamps[index] != child.subtree() {
			let height = if Props(child.props()).flag("hidden") {
				0.0
			} else {
				view::content_rows(cx.doc(), child, cols).max(1.0) * cx.st.line
			};
			flow.window.set(index, height);
			flow.stamps[index] = child.subtree();
		}
	}
	let total = flow.window.total();
	let height = (bounds.1 - bounds.0).max(cx.st.line);
	flow.active = ids.len() > 64 || total > (height * 3.0).max(cx.st.line * 64.0);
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
	let over = if prefetch { height.max(cx.st.line * 20.0) } else { 0.0 };
	let selected = flow.window.slice(bounds, over);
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
		cx.ui.set_style(above, InlineStyle::new().with(Property::Height, cx.st.css(selected.above)));
		order.push(above);
	}
	let base = cx.origin.unwrap_or_else(|| {
		let main = cx.st.regions[0];
		cx.ui.offset_in(m.el, main)[1]
	});
	for (offset, id) in chosen.iter().enumerate() {
		let origin = std::mem::replace(
			&mut cx.origin,
			Some(base + flow.window.top(selected.range.start + offset)),
		);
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
		cx.ui.set_style(below, InlineStyle::new().with(Property::Height, cx.st.css(selected.below)));
		order.push(below);
	}
	view::place(cx.ui, slot, &order);
	let pending = !prefetch && flow.first_paint.is_some();
	let when = FitWhen { resize: true, scroll: true, always: pending };
	m.fit = Some(when);
	cx.st.fitter(node.id(), when);
	m.state = Some(flow);
	true
}

/// Measures mounted children together and repicks the column's bounded window.
pub(crate) fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let Some(flow) = m.state.as_mut().and_then(|state| state.downcast_mut::<Flow>()) else {
		return;
	};
	if !flow.active {
		return;
	}
	for id in &m.kids {
		let Some(index) = flow.ids.iter().position(|candidate| **candidate == *id) else { continue };
		if let Some(child) = cx.st.nodes.get(id) {
			flow.window.set(index, view::block_height(cx.ui, child.el, 0.0));
		}
	}
	let pending = flow.first_paint.is_some_and(|first| cx.ui.painted_frames() <= first);
	let slot = m.slot.unwrap_or(m.el);
	reconcile(cx, node, m, slot);
	if pending {
		cx.st.dirty = true;
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
}
