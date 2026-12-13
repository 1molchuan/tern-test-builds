//! In-window drag and reorder. A press only arms; past the threshold the
//! source follows the pointer (`--drag-x`/`--drag-y` on `.dragging`), the drop
//! zone under it shows its slot (`.drop-over`, `.drop-before`, `.drop-end`),
//! the scroller under it autoscrolls near its edges, and the release reports
//! the payload, slot index and the key it lands before.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use serde::{Deserialize, Serialize};
use stencil_kit::drag::{Arm, edge_speed};
use stencil_ui::{Document, EventKind, Key, NodeId, PointerButton, ScrollBehavior, gfx::Vec2};

use super::{Events, Listener, UiEvent};

/// Axes a press must travel along before it becomes a drag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
	/// Distance in any direction; slots stack vertically.
	#[default]
	Both,
	/// Horizontal travel; slots run left to right.
	X,
	/// Vertical travel; slots stack vertically.
	Y,
}

/// A draggable node's payload and activation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dragging {
	/// Text delivered with the drop.
	pub payload:   String,
	/// CSS px of travel before the press becomes a drag (a click below it).
	pub threshold: u8,
	/// Activation axis and slot direction.
	pub axis:      Axis,
}

/// Drop zones of one instance: key, node and whether its `drop` binding is
/// live.
pub(super) type Zones = Rc<RefCell<Vec<(String, NodeId, Rc<Cell<bool>>)>>>;

/// Where a release would land.
#[derive(Clone, Debug, PartialEq)]
struct Slot {
	zone:   NodeId,
	key:    String,
	index:  usize,
	/// The sibling marked `.drop-before`, or none for the end.
	before: Option<(NodeId, String)>,
}

struct Press {
	arm:    Arm,
	start:  Vec2,
	at:     Vec2,
	active: bool,
	slot:   Option<Slot>,
	speed:  Option<(NodeId, f32)>,
	tick:   bool,
}

pub(super) struct Source {
	spec:  Rc<RefCell<Dragging>>,
	press: Rc<RefCell<Option<Press>>>,
}

/// Slot of `p` among `zone`'s keyed element children other than `skip`:
/// the first child whose middle lies past the pointer along the axis. In a
/// virtual list, the index is the item's dataset index.
fn slot_in(
	doc: &Document,
	zone: NodeId,
	skip: Option<NodeId>,
	p: Vec2,
	axis: Axis,
) -> (usize, Option<(NodeId, String)>) {
	let mut index = 0;
	for &child in doc.children(zone) {
		if Some(child) == skip || doc.node(child).tag().is_none() {
			continue;
		}
		let Some(key) = super::primitives::authored(doc, child) else {
			continue;
		};
		let r = doc.rect_now(child).raw();
		let past = match axis {
			Axis::X => p.x < r.x + r.w * 0.5,
			Axis::Both | Axis::Y => p.y < r.y + r.h * 0.5,
		};
		let at = doc.item_index(zone, child).unwrap_or(index);
		if past {
			return (at, Some((child, key)));
		}
		index = at + 1;
	}
	(index, None)
}

/// The innermost drop zone under `p`, never the source or inside it.
fn zone_at(doc: &Document, zones: &Zones, source: NodeId, p: Vec2) -> Option<(NodeId, String)> {
	let mut zones = zones.borrow_mut();
	zones.retain(|(_, n, _)| doc.contains(*n));
	zones
		.iter()
		.filter(|(_, n, live)| live.get() && doc.is_attached(*n))
		.filter(|(_, n, _)| !doc.inclusive_ancestors(*n).any(|a| a == source))
		.filter(|(_, n, _)| {
			let r = doc.rect_now(*n).raw();
			p.x >= r.x && p.x < r.x + r.w && p.y >= r.y && p.y < r.y + r.h
		})
		.max_by_key(|(_, n, _)| doc.inclusive_ancestors(*n).count())
		.map(|(k, n, _)| (*n, k.clone()))
}

/// The nearest scroller around `node` that can move along `axis`.
fn scroller(doc: &Document, node: NodeId, vertical: bool) -> Option<NodeId> {
	doc.inclusive_ancestors(node)
		.find(|&a| doc.user_scrollable(a)[usize::from(vertical)])
}

fn mark(doc: &mut Document, old: Option<&Slot>, new: Option<&Slot>) {
	if old == new {
		return;
	}
	if let Some(s) = old {
		doc.remove_class(s.zone, "drop-over");
		doc.remove_class(s.zone, "drop-end");
		if let Some((n, _)) = &s.before {
			doc.remove_class(*n, "drop-before");
		}
	}
	if let Some(s) = new {
		doc.add_class(s.zone, "drop-over");
		match &s.before {
			Some((n, _)) => doc.add_class(*n, "drop-before"),
			None => doc.add_class(s.zone, "drop-end"),
		}
	}
}

/// Re-target after a move or an autoscroll step.
fn track(doc: &mut Document, source: NodeId, press: &mut Press, spec: &Dragging, zones: &Zones) {
	let p = press.at;
	let zoom = doc.current_zoom(source).max(0.01);
	let d = (p - press.start) / zoom;
	doc.style(source)
		.var("--drag-x", format!("{}px", d.x).as_str());
	doc.style(source)
		.var("--drag-y", format!("{}px", d.y).as_str());
	let slot = zone_at(doc, zones, source, p).map(|(zone, key)| {
		let (index, before) = slot_in(doc, zone, Some(source), p, spec.axis);
		Slot { zone, key, index, before }
	});
	mark(doc, press.slot.as_ref(), slot.as_ref());
	press.slot = slot;
	let vertical = spec.axis != Axis::X;
	let under = press.slot.as_ref().map_or(source, |s| s.zone);
	press.speed = scroller(doc, under, vertical).and_then(|s| {
		let r = doc.rect_now(s).raw();
		let speed = if vertical {
			edge_speed(p.y, r.y, r.h, zoom, 32.0, 18.0)
		} else {
			edge_speed(p.x, r.x, r.w, zoom, 32.0, 18.0)
		};
		(speed != 0.0).then_some((s, speed))
	});
}

/// One autoscroll step per frame while the pointer rests in an edge band.
fn schedule(
	doc: &mut Document,
	source: NodeId,
	state: Rc<RefCell<Option<Press>>>,
	spec: Rc<RefCell<Dragging>>,
	zones: Zones,
) {
	doc.debounce(source, 16.0, move |doc| {
		let mut guard = state.borrow_mut();
		let Some(press) = guard.as_mut().filter(|p| p.active) else {
			return;
		};
		press.tick = false;
		let Some((scroller, speed)) = press.speed else {
			return;
		};
		let s = doc.node(scroller).scroll;
		let vertical = spec.borrow().axis != Axis::X;
		let (x, y) = if vertical {
			(s.x, s.y + speed)
		} else {
			(s.x + speed, s.y)
		};
		doc.scroll_to(scroller, x, y, ScrollBehavior::Auto);
		if doc.node(scroller).scroll == s {
			return;
		}
		track(doc, source, press, &spec.borrow(), &zones);
		if press.speed.is_some() {
			press.tick = true;
			drop(guard);
			schedule(doc, source, state, spec, zones);
		}
	});
}

fn end(doc: &mut Document, source: NodeId, press: &Press) {
	mark(doc, press.slot.as_ref(), None);
	doc.remove_class(source, "dragging");
	doc.style(source).clear_var("--drag-x");
	doc.style(source).clear_var("--drag-y");
}

impl Source {
	/// Arm `node` as a drag source; later specs replace the payload in place.
	pub(super) fn install(
		doc: &mut Document,
		node: NodeId,
		spec: Dragging,
		zones: Zones,
		events: Events,
		listener: Option<Listener>,
	) -> Self {
		// The gesture arena gives the drag the pointer over a scroller's pan and
		// cancels the pressed control's tap once it wins.
		doc.set_attr(node, "data-gesture-drag", gesture(spec.axis));
		let spec = Rc::new(RefCell::new(spec));
		let press: Rc<RefCell<Option<Press>>> = Rc::default();
		let (s, p) = (spec.clone(), press.clone());
		doc.on_event(node, EventKind::PointerDown, move |doc, ev| {
			if ev.button != PointerButton::Primary {
				return;
			}
			let at = Vec2::new(ev.x, ev.y);
			let spec = s.borrow();
			let axis = match spec.axis {
				Axis::Both => stencil_kit::drag::Axis::Both,
				Axis::X => stencil_kit::drag::Axis::Horizontal,
				Axis::Y => stencil_kit::drag::Axis::Vertical,
			};
			let zoom = doc.current_zoom(node);
			*p.borrow_mut() = Some(Press {
				arm: Arm::new(at, f32::from(spec.threshold) * zoom, axis),
				start: at,
				at,
				active: false,
				slot: None,
				speed: None,
				tick: false,
			});
		});
		let (s, p, z) = (spec.clone(), press.clone(), zones.clone());
		doc.on_event(node, EventKind::PointerMove, move |doc, ev| {
			let mut guard = p.borrow_mut();
			let Some(press) = guard.as_mut() else { return };
			press.at = Vec2::new(ev.x, ev.y);
			if !press.arm.advance(press.at) {
				return;
			}
			if !press.active {
				press.active = true;
				doc.set_pointer_capture(node);
				doc.deny_click();
				doc.add_class(node, "dragging");
			}
			ev.stop();
			track(doc, node, press, &s.borrow(), &z);
			if press.speed.is_some() && !press.tick {
				press.tick = true;
				drop(guard);
				schedule(doc, node, p.clone(), s.clone(), z.clone());
			}
		});
		let (s, p) = (spec.clone(), press.clone());
		doc.on_event(node, EventKind::PointerUp, move |doc, _| {
			let Some(press) = p.borrow_mut().take() else {
				return;
			};
			if !press.active {
				return;
			}
			end(doc, node, &press);
			if let Some(slot) = press.slot {
				let before = slot.before.map(|(_, k)| k).unwrap_or_default();
				let value = format!("{}\t{}\t{before}", s.borrow().payload, slot.index);
				super::emit(doc, &events, &listener, &UiEvent::named(&slot.key, "drop", &value));
			}
		});
		for kind in [EventKind::PointerCancel, EventKind::LostPointerCapture] {
			let p = press.clone();
			doc.on_event(node, kind, move |doc, _| {
				if let Some(press) = p.borrow_mut().take()
					&& press.active
				{
					end(doc, node, &press);
				}
			});
		}
		let p = press.clone();
		doc.on_event(node, EventKind::KeyDown, move |doc, ev| {
			if ev.key == Some(Key::Escape)
				&& let Some(press) = p.borrow_mut().take_if(|p| p.active)
			{
				ev.prevent();
				end(doc, node, &press);
				doc.release_pointer_capture();
			}
		});
		Self { spec, press }
	}

	/// Replace the payload and activation of an installed source.
	pub(super) fn update(&self, doc: &mut Document, node: NodeId, spec: &Dragging) {
		if *self.spec.borrow() != *spec && self.press.borrow().as_ref().is_none_or(|p| !p.active) {
			doc.set_attr(node, "data-gesture-drag", gesture(spec.axis));
			self.spec.borrow_mut().clone_from(spec);
		}
	}
}

const fn gesture(axis: Axis) -> &'static str {
	match axis {
		Axis::Both => "both",
		Axis::X => "x",
		Axis::Y => "y",
	}
}

/// External drops (another app's text, a system drag) land in the same slot
/// format, so a zone handles both alike.
pub(super) fn external_value(doc: &Document, zone: NodeId, p: Vec2, text: &str) -> String {
	let (index, before) = slot_in(doc, zone, None, p, Axis::Y);
	format!("{text}\t{index}\t{}", before.map(|(_, k)| k).unwrap_or_default())
}
