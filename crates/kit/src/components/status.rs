//! Status dots and status bars with composable fact, action and separator
//! segments.

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, EventKind, Handle, IntoChild, NodeId, Tag, Ui};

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
	fn name(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Idle => stencil_i18n::tr!("status.idle"),
			Self::Live => stencil_i18n::tr!("status.live"),
			Self::Done => stencil_i18n::tr!("status.done"),
		}
	}
}

/// `<i class="sdot [live|done]" role="img" aria-label="…" [title]></i>`.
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

/// A status segment's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusSegmentKind {
	/// Read-only status fact.
	Fact,
	/// Clickable status action.
	Action,
	/// Decorative separator.
	Separator,
}

/// Click handler for a status action.
type OnSegment<A> = Rc<dyn Fn(&mut A)>;

/// A status fact, action or separator with optional text and icon.
pub struct StatusSegment<A: 'static> {
	kind:     StatusSegmentKind,
	text:     String,
	icon:     Option<AnyIcon>,
	on_click: Option<OnSegment<A>>,
}

impl<A: 'static> StatusSegment<A> {
	/// Creates a read-only fact.
	pub fn fact() -> Self {
		Self::new(StatusSegmentKind::Fact)
	}

	/// Creates a clickable action.
	pub fn action() -> Self {
		Self::new(StatusSegmentKind::Action)
	}

	/// Creates a decorative separator.
	pub fn separator() -> Self {
		Self::new(StatusSegmentKind::Separator)
	}

	fn new(kind: StatusSegmentKind) -> Self {
		Self { kind, text: String::new(), icon: None, on_click: None }
	}

	/// Sets the visible segment text.
	#[must_use]
	pub fn text(mut self, text: impl Into<String>) -> Self {
		self.text = text.into();
		self
	}

	/// Adds a decorative leading icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Sets the action invoked by a click.
	#[must_use]
	pub fn on_click(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_click = Some(Rc::new(f));
		self
	}
}

impl<A: 'static> Component<A> for StatusSegment<A> {
	type Handle = StatusSegmentHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> StatusSegmentHandle {
		let root = ui.create(match self.kind {
			StatusSegmentKind::Action => Tag::Button,
			StatusSegmentKind::Fact | StatusSegmentKind::Separator => Tag::Span,
		});
		if self.kind == StatusSegmentKind::Separator {
			ui.add_class(root, "sb-sep");
			ui.set_attr(root, "aria-hidden", "true");
		} else {
			ui.add_class(root, "sb-it");
			if let Some(icon) = self.icon {
				super::decorative_icon(ui, icon, root);
			}
			if !self.text.is_empty() {
				ui.append_text(root, &self.text);
			}
			if let Some(callback) = self.on_click {
				ui.on(root, EventKind::Click, move |app: &mut A, _| callback(app));
			}
		}
		ui.append(parent, root);
		StatusSegmentHandle { root }
	}
}

/// A mounted status segment and its content slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusSegmentHandle {
	/// The segment element.
	pub root: NodeId,
}
impl Handle for StatusSegmentHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

/// A status bar with leading, center and trailing slots for facts and actions.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatusBar;

/// The mounted status bar and its three segment slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusBarHandle {
	/// The footer element.
	pub root:   NodeId,
	/// The leading segment group.
	pub lead:   NodeId,
	/// The center segment group.
	pub center: NodeId,
	/// The trailing segment group.
	pub trail:  NodeId,
}

impl Handle for StatusBarHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for StatusBar {
	type Handle = StatusBarHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> StatusBarHandle {
		let root = ui.create(Tag::Footer);
		ui.add_class(root, "kit-statusbar");
		ui.set_attr(root, "aria-label", stencil_i18n::tr!("status.status"));
		let group = |ui: &mut Ui<A>| {
			let node = ui.create(Tag::Div);
			ui.add_class(node, "sb-grp");
			ui.append(root, node);
			node
		};
		let lead = group(ui);
		let spacer = ui.create(Tag::Span);
		ui.add_class(spacer, "sb-sp");
		ui.append(root, spacer);
		let center = group(ui);
		let trail = group(ui);
		ui.append(parent, root);
		StatusBarHandle { root, lead, center, trail }
	}
}
