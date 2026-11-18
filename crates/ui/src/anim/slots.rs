//! Animated value slots: a running animation of only `opacity` or transforms
//! updates the renderer's slot for its layer instead of restyling, laying
//! out and re-emitting the document ([`crate::paint`] keeps the recorded
//! scene, [`gfx::Renderer::set_slot`] composites the new value).
//!
//! A node holds a slot only while it is queued in [`super::AnimState`]'s
//! running list and [`qualifies`]. While it does, the paint order treats it
//! as a stacking context with a layer of its own (a transform slot also has
//! a space), whatever the animated values are, so a tick never changes the
//! order's structure. A tick replaces the node's computed style with the
//! value a restyle would compute ([`crate::style::slot_restyle`]) and marks
//! nothing dirty; the paint stage pushes the values to the renderer.
use std::rc::Rc;

use rustc_hash::FxHashMap;

use super::{Refresh, effect::Kind};
use crate::{
	Dirty, Document, NodeId, a11y,
	css::{self, Property, Value},
	gfx, paint, style,
};

/// Which of a slot's values an animation drives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drives {
	/// `opacity`.
	pub(crate) opacity:   bool,
	/// `transform`, `translate`, `rotate` or `scale`.
	pub(crate) transform: bool,
}

/// One node's slot.
pub struct ValueSlot {
	/// The renderer's slot.
	pub(crate) id:        gfx::SlotId,
	/// What the animations drive.
	pub(crate) drives:    Drives,
	/// The value last given to the renderer.
	pub(crate) pushed:    Option<gfx::SlotValue>,
	/// Where the node's ink may move without a full emit: the ink of its ink
	/// parent at the last full emit ([`paint::slot_contained`]).
	pub(crate) allowance: Option<gfx::Rect>,
}

/// The document's value slots.
#[derive(Default)]
pub struct ValueSlots {
	/// Slot per animated node.
	slots:               FxHashMap<NodeId, ValueSlot>,
	/// Slots released since the last push: the renderer forgets them.
	pub(crate) released: Vec<gfx::SlotId>,
	/// Some slot's value may differ from the renderer's.
	pub(crate) dirty:    bool,
	/// Reference renders: no node qualifies.
	#[cfg(test)]
	pub(crate) off:      bool,
}

impl ValueSlots {
	/// `node`'s slot.
	pub(crate) fn get(&self, node: NodeId) -> Option<&ValueSlot> {
		self.slots.get(&node)
	}

	/// Every slot.
	pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = (NodeId, &mut ValueSlot)> {
		self.slots.iter_mut().map(|(&node, slot)| (node, slot))
	}

	/// The nodes whose slots drive a transform.
	pub(crate) fn transformed(&self) -> impl Iterator<Item = NodeId> + '_ {
		self
			.slots
			.iter()
			.filter(|(_, slot)| slot.drives.transform)
			.map(|(&node, _)| node)
	}

	/// Records where `node`'s ink may move before the next full emit.
	pub(crate) fn allow(&mut self, node: NodeId, allowance: Option<gfx::Rect>) {
		if let Some(slot) = self.slots.get_mut(&node) {
			slot.allowance = allowance;
		}
	}

	/// Whether no node holds a slot.
	pub(crate) fn is_empty(&self) -> bool {
		self.slots.is_empty()
	}

	/// Whether `node` holds a slot: its layer stays whatever its values are.
	pub(crate) fn forces_layer(&self, node: NodeId) -> bool {
		!self.slots.is_empty() && self.slots.contains_key(&node)
	}

	/// Whether `node`'s slot drives its transform: it keeps a space.
	pub(crate) fn forces_space(&self, node: NodeId) -> bool {
		!self.slots.is_empty() && self.slots.get(&node).is_some_and(|s| s.drives.transform)
	}

	/// Gives `node` a slot of its own.
	fn create(&mut self, node: NodeId, drives: Drives) {
		self.slots.insert(node, ValueSlot {
			id: gfx::SlotId::next(),
			drives,
			pushed: None,
			allowance: None,
		});
		self.dirty = true;
	}

	/// Takes `node`'s slot away; the renderer forgets it at the next push.
	pub(crate) fn release(&mut self, node: NodeId) {
		if let Some(slot) = self.slots.remove(&node) {
			self.released.push(slot.id);
		}
	}

	/// [`Self::release`] for a freed node.
	pub(crate) fn forget(&mut self, node: NodeId) {
		self.release(node);
	}

	/// Whether the paint stage has something to push.
	pub(crate) const fn pending(&self) -> bool {
		self.dirty || !self.released.is_empty()
	}
}

/// The properties a slot animates, by what they drive.
const OPACITY: [Property; 1] = [Property::Opacity];
/// The transform longhands.
const TRANSFORMS: [Property; 4] =
	[Property::Transform, Property::Translate, Property::Rotate, Property::Scale];

/// Which values a slot of `node` would drive, when it may hold one.
pub fn qualifies(doc: &Document, node: NodeId) -> Option<Drives> {
	#[cfg(test)]
	{
		if doc.anim.value_slots.off {
			return None;
		}
	}
	let n = doc.nodes.get(node)?;
	if n.tag().is_none()
		|| !n.layout.has_box
		|| n.tracked != 0
		|| node == doc.root()
		|| node == doc.body()
		|| doc.is_svg_content(node)
	{
		return None;
	}
	let style = &n.style.computed;
	if crate::extension::Extensions::painting(style) != 0
		|| crate::extension::Extensions::transforming(style) != 0
	{
		return None;
	}
	let mut drives = Drives::default();
	for effect in &n.anim.effects {
		for track in &effect.tracks {
			if OPACITY.contains(&track.property) {
				drives.opacity = true;
			} else if TRANSFORMS.contains(&track.property) {
				drives.transform = true;
			} else {
				return None;
			}
		}
		// A transition names its property even before it has a track.
		if let Kind::Transition { property, .. } = &effect.kind
			&& !OPACITY.contains(property)
			&& !TRANSFORMS.contains(property)
		{
			return None;
		}
	}
	if drives == Drives::default() {
		return None;
	}
	if drives.transform && !transform_slot_ok(doc, node) {
		return None;
	}
	Some(drives)
}

/// Whether a transform animation of `node` may run in a slot: no perspective
/// above it and no value that magnifies (its layer would raster again at
/// every scale). The containment check on each tick also guards any
/// enclosing recording window ([`crate::paint::slot_contained`]).
fn transform_slot_ok(doc: &Document, node: NodeId) -> bool {
	let n = &doc.nodes[node];
	if let Some(parent) = crate::layout::layout_parent(doc, node) {
		let p = &doc.nodes[parent];
		if paint::geometry::perspective(&p.style.computed, p.layout.width, p.layout.height).is_some()
		{
			return false;
		}
	}
	// The root's own slot would put it in a layer and replace its window
	// with a recording of the whole box. Descendant slots keep the window.
	if doc.paint.windowed(node) {
		return false;
	}
	let (w, h) = (n.layout.width, n.layout.height);
	let base = &n.style.base;
	let cx = base.length_context(0.0);
	let rect = gfx::Rect::new(0.0, 0.0, w, h);
	let fine = |value: &Value| match value {
		Value::Transforms(list) if !list.is_empty() => {
			let m = gfx::glam::Mat4::from_cols_array(&css::transform_matrix(list, &cx, w, h));
			gfx::transform_scale(&m, &rect) <= 1.0 + 1e-3
		},
		_ => true,
	};
	TRANSFORMS.iter().all(|&p| {
		fine(base.get(p))
			&& n
				.anim
				.effects
				.iter()
				.flat_map(|e| &e.tracks)
				.filter(|t| t.property == p)
				.all(|t| t.frames.iter().all(|f| f.value.as_ref().is_none_or(fine)))
	})
}

/// Applies the result of refreshing a running `node`: a slot tick, a slot
/// change, or the restyle path of [`Document::mark_animated`].
pub(super) fn refreshed(doc: &mut Document, node: NodeId, result: Refresh) {
	let held = doc.anim.value_slots.get(node).map(|s| s.drives);
	let want = if result.running {
		qualifies(doc, node)
	} else {
		None
	};
	match (held, want) {
		(None, None) => {
			if result.changed {
				doc.mark_animated(node);
			}
		},
		(Some(held), Some(want)) if held == want => {
			if result.changed {
				slot_tick(doc, node, want);
			}
		},
		(held, Some(want)) => {
			if held.is_some() {
				doc.anim.value_slots.release(node);
			}
			doc.anim.value_slots.create(node, want);
			reorder(doc, node);
			slot_tick(doc, node, want);
		},
		(Some(_), None) => {
			doc.anim.value_slots.release(node);
			reorder(doc, node);
			doc.mark_animated(node);
		},
	}
}

/// Makes the paint order and the recordings holding `node` see that it gained
/// or lost its slot (the same flags [`Document::set_recording`] raises).
fn reorder(doc: &mut Document, node: NodeId) {
	doc.changed(node);
	doc.flag_paint(node, Dirty::PAINT | Dirty::CONTENT);
	doc.input.moved(node);
}

/// A tick of `node`'s slot: its computed style takes the new animated values
/// and nothing is restyled, laid out or flagged for painting (unless the
/// transformed ink escapes what the last emit measured).
fn slot_tick(doc: &mut Document, node: NodeId, drives: Drives) {
	let old = style::slot_restyle(doc, node);
	if drives.transform {
		paint::slot_moved(doc, node);
		doc.input.moved(node);
		let new = Rc::clone(&doc.nodes[node].style.computed);
		if a11y::reads_style(&old, &new) {
			doc.changed(node);
		}
		if !paint::slot_contained(doc, node) {
			doc.flag_paint(node, Dirty::PAINT | Dirty::CONTENT);
		}
	}
	doc.anim.value_slots.dirty = true;
}

/// Releases the slots of nodes that no longer run (hidden, disconnected or
/// paused ones never reach [`refreshed`] again), re-listing them for the
/// order.
pub(super) fn sweep(doc: &mut Document) {
	if doc.anim.value_slots.is_empty() {
		return;
	}
	let gone: Vec<NodeId> = doc
		.anim
		.value_slots
		.slots
		.keys()
		.copied()
		.filter(|&node| doc.nodes.get(node).is_none_or(|n| !n.anim.queued))
		.collect();
	for node in gone {
		doc.anim.value_slots.release(node);
		if doc.nodes.get(node).is_some() {
			reorder(doc, node);
			doc.mark_animated(node);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::rc::Rc;

	use crate::{
		Document, NodeId, Tag,
		anim::{KeyframeSpec, timing::Timing},
		css::Property as P,
	};

	/// A bordered box pulsing its opacity, with a text child.
	const SHEET: &str = "body{margin:0}
		.box{position:absolute;left:10px;top:10px;width:40px;height:40px;border:2px solid #013;
			background:#03f;animation:p 1000ms linear infinite}
		@keyframes p{from{opacity:.2}to{opacity:.9}}";

	/// A document of `sheet` holding one `.box` with the text "x" below
	/// `body`, laid out.
	fn page(sheet: &str) -> (Document, NodeId) {
		let mut doc = Document::new();
		let errors = doc.add_sheet("t.css", sheet);
		assert!(errors.is_empty(), "{errors:?}");
		doc.set_viewport(300.0, 200.0, 1.0);
		let node = doc.create(Tag::Div);
		doc.add_class(node, "box");
		doc.append_text(node, "x");
		let body = doc.body();
		doc.append(body, node);
		(doc, node)
	}

	/// The node's computed opacity.
	fn opacity(doc: &Document, node: NodeId) -> f32 {
		doc.node(node)
			.style
			.computed
			.number(P::Opacity)
			.unwrap_or(1.0)
	}

	/// Whether `node` holds a slot.
	fn slotted(doc: &Document, node: NodeId) -> bool {
		doc.anim.value_slots.get(node).is_some()
	}

	/// A running opacity animation updates the computed style of its node
	/// and the text below it without a restyle or layout.
	#[test]
	fn opacity_ticks_skip_the_style_stage() {
		let (mut doc, node) = page(SHEET);
		doc.update(0.0);
		doc.update(16.0);
		assert!(slotted(&doc, node), "the pulse runs in a slot");
		doc.take_flush_times();
		for t in [32.0, 48.0, 400.0] {
			doc.update(t);
			assert_eq!(doc.take_flush_times().flushes, 0, "t={t}");
			assert!(!doc.styles.dirty);
			let want = 0.2 + 0.7 * (t as f32) / 1000.0;
			assert!((opacity(&doc, node) - want).abs() < 0.02, "t={t}: {}", opacity(&doc, node));
			assert!(doc.needs_paint(), "t={t}");
			let text = doc.children(node)[0];
			assert!(
				Rc::ptr_eq(&doc.node(text).style.computed, &doc.node(node).style.computed),
				"the text shares the element's style"
			);
		}
	}

	/// An animation of another property keeps restyling its node.
	#[test]
	fn effects_on_other_properties_restyle() {
		let (mut doc, node) = page(
			"body{margin:0}
			.box{position:absolute;left:10px;top:10px;width:40px;height:40px;
				animation:p 1000ms linear infinite}
			@keyframes p{from{opacity:.2;background-color:#f00}to{opacity:.9;background-color:#00f}}",
		);
		doc.update(0.0);
		doc.update(16.0);
		assert!(!slotted(&doc, node));
		doc.take_flush_times();
		for t in [32.0, 48.0] {
			doc.update(t);
			assert_eq!(doc.take_flush_times().flushes, 1, "t={t}");
		}
	}

	/// A transition's slot ends with it, leaving the final value.
	#[test]
	fn slots_end_with_their_effect() {
		let (mut doc, node) = page(
			"body{margin:0}
			.box{position:absolute;left:10px;top:10px;width:40px;height:40px;background:#03f;
				transition:opacity 100ms linear}
			.dim{opacity:.1}",
		);
		doc.update(0.0);
		doc.add_class(node, "dim");
		doc.update(10.0);
		doc.update(50.0);
		assert!(slotted(&doc, node), "a running transition has a slot");
		assert!(doc.anim.value_slots.forces_layer(node));
		doc.update(300.0);
		assert!(!slotted(&doc, node));
		assert_eq!(doc.anim.value_slots.released.len(), 1);
		assert!((opacity(&doc, node) - 0.1).abs() < 1e-3);
		assert!(!doc.anim.value_slots.forces_layer(node));
	}

	/// A paused animation holds its value and gives its slot back.
	#[test]
	fn paused_effects_release_their_slot() {
		let (mut doc, node) = page("body{margin:0}.box{width:40px;height:40px;background:#03f}");
		doc.update(0.0);
		let frames = |value: &str| KeyframeSpec {
			offset: None,
			easing: None,
			props:  vec![(P::Opacity, value.to_owned())],
		};
		let id = doc.animate(node, vec![frames("0"), frames("1")], Timing {
			duration: 1000.0,
			..Timing::default()
		});
		doc.update(16.0);
		doc.update(32.0);
		assert!(slotted(&doc, node));
		doc.anim_pause(id);
		doc.update(48.0);
		assert!(!slotted(&doc, node));
	}

	/// A removed node frees its slot.
	#[test]
	fn removing_a_node_frees_its_slot() {
		let (mut doc, node) = page(SHEET);
		doc.update(0.0);
		doc.update(16.0);
		doc.update(32.0);
		assert!(slotted(&doc, node));
		doc.remove(node);
		assert!(!slotted(&doc, node));
		assert_eq!(doc.anim.value_slots.released.len(), 1);
		doc.update(48.0);
	}

	/// A running transform moves hit testing with it, without a restyle.
	#[test]
	fn hit_tests_follow_slotted_transforms() {
		let (mut doc, node) = page(
			"body{margin:0}
			.box{position:absolute;left:0;top:0;width:20px;height:20px;background:#f00;
				animation:s 1000ms linear infinite}
			@keyframes s{to{transform:translateX(200px)}}",
		);
		doc.update(0.0);
		doc.update(16.0);
		doc.update(500.0);
		assert!(slotted(&doc, node));
		doc.take_flush_times();
		doc.update(500.0);
		doc.update(516.0);
		assert_eq!(doc.take_flush_times().flushes, 0);
		let x = 100.0 + 200.0 * 16.0 / 1000.0;
		assert_eq!(doc.hit_test(x + 10.0, 10.0), Some(node));
		assert_ne!(doc.hit_test(5.0, 10.0), Some(node));
	}

	/// Magnifying transforms and transforms under a perspective restyle.
	#[test]
	fn magnifying_or_perspective_transforms_restyle() {
		let (mut doc, node) = page(
			"body{margin:0}
			.box{position:absolute;left:0;top:0;width:20px;height:20px;background:#f00;
				animation:s 1000ms linear infinite}
			@keyframes s{from{transform:scale(1)}to{transform:scale(1.5)}}",
		);
		doc.update(0.0);
		doc.update(16.0);
		doc.update(32.0);
		assert!(!slotted(&doc, node), "scale(1.5) magnifies");
		let (mut doc, node) = page(
			"body{margin:0}
			.holder{position:relative;perspective:100px}
			.box{position:absolute;left:0;top:0;width:20px;height:20px;background:#f00;
				animation:s 1000ms linear infinite}
			@keyframes s{to{transform:rotate(90deg)}}",
		);
		let holder = doc.create(Tag::Div);
		doc.add_class(holder, "holder");
		let body = doc.body();
		doc.append(body, holder);
		doc.append(holder, node);
		doc.update(0.0);
		doc.update(16.0);
		doc.update(32.0);
		assert!(!slotted(&doc, node), "a perspective parent");
	}
}
