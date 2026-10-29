//! Pill badges (`.badge`): "new" / "updated" artifact markers.

use stencil_ui::{Component, Handle, IntoChild, NodeId, Ui, ui};

/// `<span class="badge">text</span>` (index.html L3582).
#[derive(Clone, Debug, Default)]
pub struct Badge {
	/// The badge text.
	text: String,
}

impl Badge {
	/// A plain badge reading `text`.
	pub fn new(text: &str) -> Self {
		Self::default().text(text)
	}

	/// Sets the text.
	#[must_use]
	pub fn text(mut self, text: &str) -> Self {
		text.clone_into(&mut self.text);
		self
	}
}

/// A mounted [`Badge`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadgeHandle {
	/// The `span.badge`.
	pub root: NodeId,
}

impl BadgeHandle {
	/// Replaces the text.
	pub fn set_text<A: 'static>(self, ui: &mut Ui<A>, text: &str) {
		ui.set_text(self.root, text);
	}
}

impl Handle for BadgeHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for Badge {
	type Handle = BadgeHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> BadgeHandle {
		let r = ui!(ui, parent => <span class="badge">{self.text}</span>);
		BadgeHandle { root: r.root }
	}
}

impl<A: 'static> IntoChild<A> for Badge {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}
