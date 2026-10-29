//! Buttons: text buttons (`.btn`) and icon buttons (`.icon-btn`).

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, Handle, NodeId, Tag, Ui};

/// A text button: `<button class="btn [sm] [quiet] [accent] [on]"
/// [aria-pressed]>[icon]label</button>`.
///
/// The leading icon is `aria-hidden`; a button without label text is named by
/// its title (`aria-label`, the action without its keys, see [`title_name`]).
/// Setting [`Button::on`] makes it a toggle button (`aria-pressed`).
#[derive(Clone, Debug, Default)]
pub struct Button {
	/// Label text.
	label:  String,
	/// Leading icon.
	icon:   Option<AnyIcon>,
	/// Small variant.
	sm:     bool,
	/// Quiet variant.
	quiet:  bool,
	/// Accent variant.
	accent: bool,
	/// Pressed state; `Some` for toggle buttons.
	on:     Option<bool>,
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
	pub fn icon(mut self, icon: Option<impl IconSet>) -> Self {
		self.icon = icon.map(IconSet::any);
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

	/// Pressed state (`.on`, `aria-pressed`): makes this a toggle button.
	#[must_use]
	pub const fn on(mut self, on: bool) -> Self {
		self.on = Some(on);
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
		let pressed = self.on.unwrap_or(false);
		for (on, class) in
			[(self.sm, "sm"), (self.quiet, "quiet"), (self.accent, "accent"), (pressed, "on")]
		{
			if on {
				ui.add_class(root, class);
			}
		}
		if let Some(on) = self.on {
			ui.set_attr(root, "aria-pressed", if on { "true" } else { "false" });
		}
		if let Some(title) = self.title {
			if self.label.is_empty() {
				ui.set_attr(root, "aria-label", title_name(&title).to_owned());
			}
			ui.set_attr(root, "title", title);
		}
		if let Some(icon) = self.icon {
			super::decorative_icon(ui, icon, root);
		}
		let label = ui.append_text(root, &self.label);
		ui.append(parent, root);
		ButtonHandle { root, label }
	}
}

/// The accessible name a tooltip `title` in the house form `"Action  ⌘K"`
/// gives: the action, without the keys after the two-space gap.
pub fn title_name(title: &str) -> &str {
	title
		.split_once("  ")
		.map_or(title, |(name, _)| name)
		.trim()
}

/// An icon-only button: `<button class="icon-btn" aria-label="…" title="…"><svg
/// class="ico" aria-hidden="true">…</svg></button>`.
///
/// Both are always set, each derived from the other when only one is given:
/// the accessible name is the label, else the title's action
/// ([`title_name`]); the tooltip is the title, else the label. Debug builds
/// panic when neither is set.
#[derive(Clone, Debug, Default)]
pub struct IconButton {
	/// The icon.
	icon:  AnyIcon,
	/// Accessible name (`aria-label`).
	label: Option<String>,
	/// Tooltip.
	title: Option<String>,
}

impl IconButton {
	/// Sets the icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = icon.any();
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
		let label = self
			.label
			.clone()
			.or_else(|| self.title.as_deref().map(|t| title_name(t).to_owned()));
		debug_assert!(
			label.as_deref().is_some_and(|l| !l.is_empty()),
			"an IconButton needs a label or a title"
		);
		if let Some(title) = self.title.or(self.label) {
			ui.set_attr(root, "title", title);
		}
		if let Some(label) = label {
			ui.set_attr(root, "aria-label", label);
		}
		super::decorative_icon(ui, self.icon, root);
		ui.append(parent, root);
		root
	}
}
