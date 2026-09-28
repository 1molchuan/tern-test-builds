//! The topbar search trigger (`.search-trigger`).

use stencil_icons::Icon;
use stencil_ui::{Component, NodeId, Tag, Ui};

use crate::Kbds;

/// `<button class="search-trigger"><svg class="ico">search</svg><span
/// class="lbl">…</span><span class="kbds">…</span></button>`.
#[derive(Clone, Debug, Default)]
pub struct SearchTrigger {
	/// Placeholder-like label.
	label: String,
	/// Shortcut keycaps.
	keys:  Vec<String>,
}

impl SearchTrigger {
	/// Sets the label.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Sets the shortcut keycaps.
	#[must_use]
	pub fn keys(mut self, keys: &[&str]) -> Self {
		self.keys = keys.iter().map(|&k| k.to_owned()).collect();
		self
	}
}

impl<A: 'static> Component<A> for SearchTrigger {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "search-trigger");
		Component::<A>::mount(Icon::Search, ui, root);
		let lbl = ui.create(Tag::Span);
		ui.add_class(lbl, "lbl");
		ui.append_text(lbl, &self.label);
		ui.append(root, lbl);
		let keys: Vec<&str> = self.keys.iter().map(String::as_str).collect();
		Component::<A>::mount(Kbds::default().keys(&keys), ui, root);
		ui.append(parent, root);
		root
	}
}
