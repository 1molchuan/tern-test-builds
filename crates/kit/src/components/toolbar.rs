//! Pane toolbars with slots for location, actions and overflow controls.

use stencil_ui::{Component, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui};

/// A toolbar shell whose children supply its location, actions and menu.
#[derive(Default)]
pub struct Toolbar {
	class: String,
	label: String,
}

impl Toolbar {
	/// Sets the toolbar's styling class.
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = class.into();
		self
	}

	/// Names the toolbar for assistive technology.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Adds toolbar semantics and keyboard navigation to an existing slot
	/// container.
	pub fn attach<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
		ui.set_attr(root, "role", "toolbar");
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let ui = app.ui();
			let mut controls = Vec::new();
			let mut stack: Vec<_> = ui.children(root).iter().rev().copied().collect();
			while let Some(node) = stack.pop() {
				if ui.attr(node, "hidden").is_some() || ui.attr(node, "inert").is_some() {
					continue;
				}
				if matches!(ui.node(node).tag(), Some(Tag::Input | Tag::Textarea | Tag::Button))
					&& ui.attr(node, "disabled").is_none()
				{
					let rect = ui.rect(node);
					if rect.w > 0.0 || rect.h > 0.0 {
						controls.push(node);
					}
				} else {
					stack.extend(ui.children(node).iter().rev().copied());
				}
			}
			let Some(at) = ui
				.focused()
				.and_then(|n| controls.iter().position(|&v| v == n))
			else {
				return;
			};
			// Text controls retain their editing keys.
			if matches!(ui.node(controls[at]).tag(), Some(Tag::Input | Tag::Textarea)) {
				return;
			}
			let next = match ev.key.as_ref() {
				Some(Key::Left) => at.checked_sub(1),
				Some(Key::Right) => (at + 1 < controls.len()).then_some(at + 1),
				Some(Key::Home) => Some(0),
				Some(Key::End) => controls.len().checked_sub(1),
				_ => None,
			};
			if let Some(next) = next {
				ev.prevent();
				ev.stop();
				for (index, &node) in controls.iter().enumerate() {
					ui.set_attr(node, "tabindex", if index == next { "0" } else { "-1" });
				}
				crate::focus::focus(ui, controls[next]);
			}
		});
	}
}

/// A mounted toolbar. Mount leading decoration, title/location, controls and
/// overflow menu under the corresponding slots, then call `refresh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarHandle {
	/// The toolbar element.
	pub root:    NodeId,
	/// Leading icon or decoration.
	pub lead:    NodeId,
	/// Title or location content.
	pub title:   NodeId,
	/// Action controls.
	pub actions: NodeId,
	/// Overflow menu control.
	pub menu:    NodeId,
}

impl Handle for ToolbarHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl ToolbarHandle {
	/// Makes the first visible control the toolbar's Tab stop after layout.
	pub fn refresh<A: 'static>(self, ui: &mut Ui<A>) {
		let controls = crate::focus::focusables(ui, self.root);
		for (index, node) in controls.into_iter().enumerate() {
			ui.set_attr(node, "tabindex", if index == 0 { "0" } else { "-1" });
		}
	}
}

impl<A: HasUi> Component<A> for Toolbar {
	type Handle = ToolbarHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ToolbarHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "kit-toolbar");
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		if !self.label.is_empty() {
			ui.set_attr(root, "aria-label", self.label);
		}
		ui.append(parent, root);
		Self::attach(ui, root);
		let slot = |ui: &mut Ui<A>, class| {
			let node = ui.create(Tag::Span);
			ui.add_class(node, class);
			ui.append(root, node);
			node
		};
		let lead = slot(ui, "kit-toolbar-lead");
		let title = slot(ui, "kit-toolbar-title");
		let actions = slot(ui, "kit-toolbar-actions");
		let menu = slot(ui, "kit-toolbar-menu");
		ToolbarHandle { root, lead, title, actions, menu }
	}
}
