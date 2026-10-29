//! Typed per-node state: what a stateful component keeps between events.
//!
//! A component that remembers more than its DOM shows (a chooser's options,
//! its open menu, a slider's drag) stores it on its root node with
//! [`Document::set_state`] when it mounts; its handlers and its handle's
//! methods read it back by node and type ([`Document::state`],
//! [`Document::state_mut`]). The state goes when the node is removed, so a
//! handle is a `Copy` of node ids and nothing is shared through
//! `Rc<RefCell<…>>`.
//!
//! Lookups are a hash probe by node plus a short scan by type, made per event
//! by the component that owns the state; style, layout and paint never read
//! it.

use std::any::{Any, TypeId};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{Document, NodeId};

/// The states of one node, by type.
type Slots = SmallVec<[(TypeId, Box<dyn Any>); 1]>;

/// Every node's typed state ([`Document::set_state`]).
#[derive(Default)]
pub(crate) struct NodeStates {
	/// The nodes holding any, with each type's value.
	map: FxHashMap<NodeId, Slots>,
}

impl NodeStates {
	/// Node `node` is freed: its states go.
	pub(crate) fn freed(&mut self, node: NodeId) {
		if !self.map.is_empty() {
			self.map.remove(&node);
		}
	}
}

impl Document {
	/// Node `node`'s state of type `T`, when it holds one.
	pub fn state<T: 'static>(&self, node: NodeId) -> Option<&T> {
		let id = TypeId::of::<T>();
		self
			.states
			.map
			.get(&node)?
			.iter()
			.find(|(t, _)| *t == id)
			.and_then(|(_, v)| v.downcast_ref())
	}

	/// Node `node`'s state of type `T`, mutably, when it holds one.
	pub fn state_mut<T: 'static>(&mut self, node: NodeId) -> Option<&mut T> {
		let id = TypeId::of::<T>();
		self
			.states
			.map
			.get_mut(&node)?
			.iter_mut()
			.find(|(t, _)| *t == id)
			.and_then(|(_, v)| v.downcast_mut())
	}

	/// Gives node `node` the state `value`, replacing its state of that type.
	/// No-op for a removed node: what it would hold goes at once.
	pub fn set_state<T: 'static>(&mut self, node: NodeId, value: T) {
		if !self.contains(node) {
			return;
		}
		let id = TypeId::of::<T>();
		let slots = self.states.map.entry(node).or_default();
		match slots.iter_mut().find(|(t, _)| *t == id) {
			Some((_, slot)) => *slot = Box::new(value),
			None => slots.push((id, Box::new(value))),
		}
	}

	/// Takes node `node`'s state of type `T` off it.
	pub fn take_state<T: 'static>(&mut self, node: NodeId) -> Option<T> {
		let id = TypeId::of::<T>();
		let slots = self.states.map.get_mut(&node)?;
		let i = slots.iter().position(|(t, _)| *t == id)?;
		let (_, value) = slots.swap_remove(i);
		if slots.is_empty() {
			self.states.map.remove(&node);
		}
		value.downcast().ok().map(|v| *v)
	}
}

#[cfg(test)]
mod tests {
	use crate::{Document, Tag, Ui};

	/// A component's state.
	#[derive(Debug, PartialEq)]
	struct Count(u32);

	#[test]
	fn state_is_typed_per_node_and_mutable() {
		let mut doc = Document::new();
		let body = doc.body();
		let a = doc.create(Tag::Div);
		let b = doc.create(Tag::Div);
		doc.append(body, a);
		doc.append(body, b);
		assert_eq!(doc.state::<Count>(a), None);
		doc.set_state(a, Count(1));
		doc.set_state(a, String::from("label"));
		assert_eq!(doc.state::<Count>(a), Some(&Count(1)));
		assert_eq!(doc.state::<String>(a).map(String::as_str), Some("label"));
		assert_eq!(doc.state::<Count>(b), None, "another node holds none");
		doc.state_mut::<Count>(a).unwrap().0 += 1;
		assert_eq!(doc.state::<Count>(a), Some(&Count(2)));
		doc.set_state(a, Count(7));
		assert_eq!(doc.state::<Count>(a), Some(&Count(7)), "setting again replaces");
		assert_eq!(doc.take_state::<Count>(a), Some(Count(7)));
		assert_eq!(doc.state::<Count>(a), None);
		assert_eq!(doc.state::<String>(a).map(String::as_str), Some("label"));
	}

	#[test]
	fn state_goes_with_its_node() {
		let mut ui = Ui::<()>::new();
		let body = ui.body();
		let list = ui.create(Tag::Ul);
		let item = ui.create(Tag::Li);
		ui.append(body, list);
		ui.append(list, item);
		ui.set_state(list, Count(1));
		ui.set_state(item, Count(2));
		ui.remove(list);
		assert_eq!(ui.state::<Count>(list), None);
		assert_eq!(ui.state::<Count>(item), None, "a removed subtree's state goes too");
		assert!(ui.document().states.map.is_empty());
		ui.set_state(list, Count(3));
		assert_eq!(ui.state::<Count>(list), None, "a removed node takes none");
		assert!(ui.document().states.map.is_empty());
	}
}
