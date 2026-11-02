//! Animated value slots: a layer naming one composites with the value the
//! renderer holds for it, so a producer animates an unchanged recording without
//! recording it again.
use std::{
	borrow::Cow,
	sync::atomic::{AtomicU64, Ordering},
};

use rustc_hash::FxHashMap;

use crate::{Layer, damage::hash_of};

/// Identity of a value slot ([`Layer::slot`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SlotId(u64);

impl SlotId {
	/// A process-unique id.
	pub fn next() -> Self {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		Self(NEXT.fetch_add(1, Ordering::Relaxed))
	}
}

/// What a slot overrides in the layers naming it; `None` keeps the layer's own
/// value.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct SlotValue {
	/// Group opacity.
	pub opacity:   Option<f32>,
	/// Local px to parent px.
	pub transform: Option<glam::Mat4>,
}

/// The renderer's slot values ([`crate::Renderer::set_slot`]).
#[derive(Debug, Default)]
pub(crate) struct Slots(FxHashMap<SlotId, SlotValue>);

impl Slots {
	pub(crate) fn set(&mut self, id: SlotId, v: SlotValue) {
		self.0.insert(id, v);
	}

	pub(crate) fn remove(&mut self, id: SlotId) {
		self.0.remove(&id);
	}

	/// `layer` with its slot's values applied (borrowed when it has none).
	pub(crate) fn resolve<'a>(&self, layer: &'a Layer) -> Cow<'a, Layer> {
		let Some(v) = layer.slot.and_then(|id| self.0.get(&id)) else {
			return Cow::Borrowed(layer);
		};
		let mut l = layer.clone();
		if let Some(o) = v.opacity {
			l.opacity = o;
		}
		if let Some(m) = v.transform {
			l.transform = m;
		}
		Cow::Owned(l)
	}

	/// Hash of slot `id`'s value (0 without one).
	pub(crate) fn hash(&self, id: SlotId) -> u64 {
		self
			.0
			.get(&id)
			.map_or(0, |v| hash_of(&(v.opacity, v.transform)))
	}
}
