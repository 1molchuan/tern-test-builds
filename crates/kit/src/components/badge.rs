//! Pill badges (`.badge`): "new" / "updated" artifact markers.

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, EventKind, Handle, IntoChild, NodeId, Tag, Ui, ui};

/// `<span class="badge">text</span>`.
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

	/// Builds a badge in an existing element.
	pub fn mount_into<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) -> BadgeHandle {
		ui.set_text(root, &self.text);
		BadgeHandle { root }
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

/// Semantic color of a chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChipTone {
	/// Ordinary metadata.
	#[default]
	Neutral,
	/// Accent or selection.
	Accent,
	/// Successful state.
	Success,
	/// Warning state.
	Warning,
	/// Error state.
	Danger,
}

/// A dismiss button's accessible label and action.
type Dismiss<A> = (String, Rc<dyn Fn(&mut A)>);

/// An inline label with optional icon and dismiss action.
pub struct Chip<A: 'static> {
	text:       String,
	icon:       Option<AnyIcon>,
	tone:       ChipTone,
	class:      String,
	title:      Option<String>,
	dismiss:    Option<Dismiss<A>>,
	label_slot: bool,
}

impl<A: 'static> Default for Chip<A> {
	fn default() -> Self {
		Self {
			text:       String::new(),
			icon:       None,
			tone:       ChipTone::Neutral,
			class:      String::new(),
			title:      None,
			dismiss:    None,
			label_slot: false,
		}
	}
}

impl<A: 'static> Chip<A> {
	/// Sets the chip label.
	pub fn label(mut self, text: impl Into<String>) -> Self {
		self.text = text.into();
		self
	}

	/// Sets the decorative leading icon.
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Selects the semantic tone.
	pub const fn tone(mut self, tone: ChipTone) -> Self {
		self.tone = tone;
		self
	}

	/// Adds a skin class.
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = class.into();
		self
	}

	/// Sets the tooltip.
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// Uses an element for the label so callers can mount styled children into
	/// it.
	pub const fn label_slot(mut self) -> Self {
		self.label_slot = true;
		self
	}

	/// Adds a named dismiss button and its callback.
	pub fn on_dismiss(mut self, label: impl Into<String>, f: impl Fn(&mut A) + 'static) -> Self {
		self.dismiss = Some((label.into(), Rc::new(f)));
		self
	}

	/// Builds the chip inside an existing, independently skinned element.
	pub fn mount_into(self, ui: &mut Ui<A>, root: NodeId) -> ChipHandle {
		self.build(ui, root)
	}
}

/// A mounted chip whose label and tone can change without replacing its
/// children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipHandle {
	/// The chip container.
	pub root:  NodeId,
	/// The label text node.
	pub label: NodeId,
}

impl Handle for ChipHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl ChipHandle {
	/// Replaces the label without disturbing the icon or dismiss button.
	pub fn set_label<A: 'static>(self, ui: &mut Ui<A>, label: &str) {
		ui.set_text(self.label, label);
	}

	/// Changes the chip's semantic tone.
	pub fn set_tone<A: 'static>(self, ui: &mut Ui<A>, tone: ChipTone) {
		let (name, class) = match tone {
			ChipTone::Neutral => ("neutral", "kit-chip-neutral"),
			ChipTone::Accent => ("accent", "kit-chip-accent"),
			ChipTone::Success => ("success", "kit-chip-success"),
			ChipTone::Warning => ("warning", "kit-chip-warning"),
			ChipTone::Danger => ("danger", "kit-chip-danger"),
		};
		for tone_class in [
			"kit-chip-neutral",
			"kit-chip-accent",
			"kit-chip-success",
			"kit-chip-warning",
			"kit-chip-danger",
		] {
			ui.toggle_class(self.root, tone_class, tone_class == class);
		}
		ui.set_attr(self.root, "data-tone", name);
	}
}

impl<A: 'static> Chip<A> {
	fn build(self, ui: &mut Ui<A>, root: NodeId) -> ChipHandle {
		ui.add_class(root, "kit-chip");
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		if let Some(icon) = self.icon {
			super::decorative_icon(ui, icon, root);
		}
		let label = if self.label_slot {
			let label = ui.create(Tag::Span);
			ui.append_text(label, &self.text);
			ui.append(root, label);
			label
		} else {
			ui.append_text(root, &self.text)
		};
		let handle = ChipHandle { root, label };
		handle.set_tone(ui, self.tone);
		if let Some((label, callback)) = self.dismiss {
			let button = ui.create(Tag::Button);
			ui.add_class(button, "kit-chip-dismiss");
			ui.set_attr(button, "aria-label", label.clone());
			ui.set_attr(button, "title", label);
			ui.append_text(button, "×");
			ui.on(button, EventKind::Click, move |app: &mut A, ev| {
				ev.stop();
				callback(app);
			});
			ui.append(root, button);
		}
		handle
	}
}

impl<A: 'static> Component<A> for Chip<A> {
	type Handle = ChipHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ChipHandle {
		let root = ui.create(Tag::Span);
		let handle = self.build(ui, root);
		ui.append(parent, root);
		handle
	}
}
