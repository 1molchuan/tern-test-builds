//! Status dots (`.sdot`, `.sdot.live`, `.sdot.done`).

use stencil_ui::{Component, Handle, IntoChild, NodeId, Ui};

/// What a status dot shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DotState {
	/// Plain gray dot (`.sdot`).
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

	/// The accessible name of an untitled dot.
	const fn name(self) -> &'static str {
		match self {
			Self::Idle => "Idle",
			Self::Live => "Live",
			Self::Done => "Done",
		}
	}
}

/// `<i class="sdot [live|done]" role="img" aria-label="…" [title]></i>`
/// (index.html L3610, L3656).
///
/// The dot shows its state by color alone, so it is an image named by its
/// title, else its state (`Idle`, `Live`, `Done`).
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
	/// Switches the state classes (and the name of an untitled dot).
	pub fn set_state<A: 'static>(self, ui: &mut Ui<A>, state: DotState) {
		ui.toggle_class(self.root, "live", state == DotState::Live);
		ui.toggle_class(self.root, "done", state == DotState::Done);
		if ui.attr(self.root, "title").is_none() {
			ui.set_attr(self.root, "aria-label", state.name());
		}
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
		ui.set_attr(root, "role", "img");
		match self.title {
			Some(title) => {
				ui.set_attr(root, "aria-label", title.clone());
				ui.set_attr(root, "title", title);
			},
			None => ui.set_attr(root, "aria-label", self.state.name()),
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
