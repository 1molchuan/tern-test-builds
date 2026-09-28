//! Status dots (`.sdot`, `.sdot.live`, `.sdot.done`).

use stencil_ui::{Component, Handle, IntoChild, NodeId, Ui};

/// What a status dot shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DotState {
	/// Plain grey dot (`.sdot`).
	#[default]
	Idle,
	/// Pinging live dot (`.sdot.live`).
	Live,
	/// Green done dot (`.sdot.done`).
	Done,
}

impl DotState {
	/// The modifier class, if any.
	const fn class(self) -> Option<&'static str> {
		match self {
			Self::Idle => None,
			Self::Live => Some("live"),
			Self::Done => Some("done"),
		}
	}
}

/// `<i class="sdot [live|done]" [title]></i>` (index.html L3610, L3656).
#[derive(Clone, Debug, Default)]
pub struct StatusDot {
	/// The dot state.
	state: DotState,
	/// Tooltip (`title`).
	title: Option<String>,
}

impl StatusDot {
	/// A dot in `state`.
	pub fn new(state: DotState) -> Self {
		Self::default().state(state)
	}

	/// Sets the state.
	#[must_use]
	pub const fn state(mut self, state: DotState) -> Self {
		self.state = state;
		self
	}

	/// Sets the tooltip.
	#[must_use]
	pub fn title(mut self, title: &str) -> Self {
		self.title = Some(title.to_owned());
		self
	}
}

/// A mounted [`StatusDot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusDotHandle {
	/// The `i.sdot`.
	pub root: NodeId,
}

impl StatusDotHandle {
	/// Switches the state classes.
	pub fn set_state<A: 'static>(self, ui: &mut Ui<A>, state: DotState) {
		ui.toggle_class(self.root, "live", state == DotState::Live);
		ui.toggle_class(self.root, "done", state == DotState::Done);
	}
}

impl Handle for StatusDotHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for StatusDot {
	type Handle = StatusDotHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> StatusDotHandle {
		let root = ui.create(stencil_ui::Tag::I);
		ui.add_class(root, "sdot");
		if let Some(class) = self.state.class() {
			ui.add_class(root, class);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		ui.append(parent, root);
		StatusDotHandle { root }
	}
}

impl<A: 'static> IntoChild<A> for StatusDot {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}
