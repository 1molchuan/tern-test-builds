//! Buttons: text buttons (`.btn`) and icon buttons (`.icon-btn`).

use stencil_icons::Icon;
use stencil_ui::{Component, Handle, NodeId, Tag, Ui};

/// A text button: `<button class="btn [sm] [quiet] [accent]
/// [on]">[icon]label</button>`.
#[derive(Clone, Debug, Default)]
pub struct Button {
	/// Label text.
	label:  String,
	/// Leading icon.
	icon:   Option<Icon>,
	/// Small variant.
	sm:     bool,
	/// Quiet variant.
	quiet:  bool,
	/// Accent variant.
	accent: bool,
	/// Pressed state.
	on:     bool,
	/// Tooltip.
	title:  Option<String>,
}

impl Button {
	/// Sets the label.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Sets the leading icon.
	#[must_use]
	pub const fn icon(mut self, icon: Option<Icon>) -> Self {
		self.icon = icon;
		self
	}

	/// Small variant (`.sm`).
	#[must_use]
	pub const fn sm(mut self, sm: bool) -> Self {
		self.sm = sm;
		self
	}

	/// Quiet variant (`.quiet`).
	#[must_use]
	pub const fn quiet(mut self, quiet: bool) -> Self {
		self.quiet = quiet;
		self
	}

	/// Accent variant (`.accent`).
	#[must_use]
	pub const fn accent(mut self, accent: bool) -> Self {
		self.accent = accent;
		self
	}

	/// Pressed state (`.on`).
	#[must_use]
	pub const fn on(mut self, on: bool) -> Self {
		self.on = on;
		self
	}

	/// Sets the tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}
}

/// A mounted [`Button`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonHandle {
	/// The `<button>`.
	pub root:  NodeId,
	/// The label text node.
	pub label: NodeId,
}

impl Handle for ButtonHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl ButtonHandle {
	/// Replaces the label text.
	pub fn set_label<A: 'static>(self, ui: &mut Ui<A>, label: &str) {
		ui.set_text(self.label, label);
	}
}

impl<A: 'static> Component<A> for Button {
	type Handle = ButtonHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ButtonHandle {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "btn");
		for (on, class) in
			[(self.sm, "sm"), (self.quiet, "quiet"), (self.accent, "accent"), (self.on, "on")]
		{
			if on {
				ui.add_class(root, class);
			}
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		if let Some(icon) = self.icon {
			Component::<A>::mount(icon, ui, root);
		}
		let label = ui.append_text(root, &self.label);
		ui.append(parent, root);
		ButtonHandle { root, label }
	}
}

/// An icon-only button: `<button class="icon-btn" aria-label="…" title="…"><svg
/// class="ico">…</svg></button>`.
#[derive(Clone, Debug, Default)]
pub struct IconButton {
	/// The icon.
	icon:  Icon,
	/// Accessible name (`aria-label`).
	label: Option<String>,
	/// Tooltip.
	title: Option<String>,
}

impl IconButton {
	/// Sets the icon.
	#[must_use]
	pub const fn icon(mut self, icon: Icon) -> Self {
		self.icon = icon;
		self
	}

	/// Sets the accessible name.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = Some(label.into());
		self
	}

	/// Sets the tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}
}

impl<A: 'static> Component<A> for IconButton {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "icon-btn");
		if let Some(label) = self.label {
			ui.set_attr(root, "aria-label", label);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		Component::<A>::mount(self.icon, ui, root);
		ui.append(parent, root);
		root
	}
}
