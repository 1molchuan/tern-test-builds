//! Keycaps (`.kbd`, `.kbds`).

use stencil_ui::{Component, NodeId, Tag, Ui};

/// One keycap: `<span class="kbd">⌘</span>`.
#[derive(Clone, Debug, Default)]
pub struct Kbd {
	/// The key's glyph.
	key: String,
}

impl Kbd {
	/// Sets the key glyph.
	#[must_use]
	pub fn key(mut self, key: impl Into<String>) -> Self {
		self.key = key.into();
		self
	}
}

impl<A: 'static> Component<A> for Kbd {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Span);
		ui.add_class(root, "kbd");
		ui.append_text(root, &self.key);
		ui.append(parent, root);
		root
	}
}

/// A key chord: `<span class="kbds"><span class="kbd">⌘</span>…</span>`,
/// or a sequence of them, [`Kbds::THEN`] between chords
/// (`<span class="kbd-then">›</span>`).
#[derive(Clone, Debug, Default)]
pub struct Kbds {
	/// The keys in order.
	keys: Vec<String>,
}

impl Kbds {
	/// Stands between the chords of a sequence (⌃B, then %) among the keys.
	pub const THEN: &str = "›";

	/// Sets the keys in order.
	#[must_use]
	pub fn keys(mut self, keys: &[&str]) -> Self {
		self.keys = keys.iter().map(|&k| k.to_owned()).collect();
		self
	}
}

impl<A: 'static> Component<A> for Kbds {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Span);
		ui.add_class(root, "kbds");
		for key in self.keys {
			if key == Self::THEN {
				let then = ui.create(Tag::Span);
				ui.add_class(then, "kbd-then");
				ui.append_text(then, Self::THEN);
				ui.append(root, then);
			} else {
				Component::<A>::mount(Kbd { key }, ui, root);
			}
		}
		ui.append(parent, root);
		root
	}
}
