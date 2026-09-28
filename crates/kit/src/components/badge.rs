//! Pill badges (`.badge`, `.badge.rv-count`): "new" / "updated" artifact
//! markers and the review count.

use stencil_ui::{Component, Handle, IntoChild, NodeId, Ui, ui};

/// `<span class="badge [rv-count]">text</span>` (index.html L3582, L3624).
#[derive(Clone, Debug, Default)]
pub struct Badge {
	/// The badge text.
	text:   String,
	/// Review-count styling (`.rv-count`).
	review: bool,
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

	/// Toggles the review-count variant (`.rv-count`).
	#[must_use]
	pub const fn review(mut self, review: bool) -> Self {
		self.review = review;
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
		let r =
			ui!(ui, parent => <span class="badge" class:rv-count={self.review}>{self.text}</span>);
		BadgeHandle { root: r.root }
	}
}

impl<A: 'static> IntoChild<A> for Badge {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}
