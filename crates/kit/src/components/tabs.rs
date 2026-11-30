//! Tab lists switch panels; use `Segmented` instead for a radio choice.

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

/// Handles selection or closure of a tab by value.
type OnTab<A> = Rc<dyn Fn(&mut A, &str)>;

/// A tab's text and optional associated panel identifier.
#[derive(Clone)]
pub struct Tab {
	/// The stable selection value.
	pub value:    String,
	/// Its visible label.
	pub label:    String,
	/// The associated panel's DOM id.
	pub controls: Option<String>,
	/// Optional decorative leading icon.
	pub icon:     Option<AnyIcon>,
	/// Optional trailing badge text.
	pub badge:    Option<String>,
	/// Whether this tab exposes a close button.
	pub close:    bool,
}
impl Tab {
	/// Creates a labeled tab with a stable value.
	pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
		Self {
			value:    value.into(),
			label:    label.into(),
			controls: None,
			icon:     None,
			badge:    None,
			close:    false,
		}
	}

	/// Connects the tab to its panel.
	#[must_use]
	pub fn controls(mut self, id: impl Into<String>) -> Self {
		self.controls = Some(id.into());
		self
	}

	/// Adds a decorative leading icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Adds badge text after the label.
	#[must_use]
	pub fn badge(mut self, badge: impl Into<String>) -> Self {
		self.badge = Some(badge.into());
		self
	}

	/// Enables a separate close button.
	#[must_use]
	pub const fn closable(mut self) -> Self {
		self.close = true;
		self
	}
}

/// A tab list with a selection callback and customizable CSS classes.
pub struct Tabs<A: 'static> {
	items:     Vec<Tab>,
	selected:  String,
	label:     String,
	class:     String,
	tab_class: String,
	on_select: Option<OnTab<A>>,
	on_close:  Option<OnTab<A>>,
}
impl<A: 'static> Default for Tabs<A> {
	fn default() -> Self {
		Self {
			items:     Vec::new(),
			selected:  String::new(),
			label:     String::new(),
			class:     String::new(),
			tab_class: String::new(),
			on_select: None,
			on_close:  None,
		}
	}
}
impl<A: 'static> Tabs<A> {
	/// Sets the tabs in display order.
	#[must_use]
	pub fn tabs(mut self, tabs: Vec<Tab>) -> Self {
		self.items = tabs;
		self
	}

	/// Sets the selected value.
	#[must_use]
	pub fn selected(mut self, value: impl Into<String>) -> Self {
		self.selected = value.into();
		self
	}

	/// Names the tab list.
	#[must_use]
	pub fn label(mut self, value: impl Into<String>) -> Self {
		self.label = value.into();
		self
	}

	/// Adds an application-specific strip class.
	#[must_use]
	pub fn class(mut self, value: impl Into<String>) -> Self {
		self.class = value.into();
		self
	}

	/// Adds an application-specific tab class.
	#[must_use]
	pub fn tab_class(mut self, value: impl Into<String>) -> Self {
		self.tab_class = value.into();
		self
	}

	/// Receives the value of a chosen tab.
	#[must_use]
	pub fn on_select(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_select = Some(Rc::new(f));
		self
	}

	/// Receives the value of a tab whose close button was activated.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}
}

impl<A: HasUi> Tabs<A> {
	/// Turns an existing container into a tab list whose children are supplied
	/// by the host.
	pub fn attach(ui: &mut Ui<A>, root: NodeId, label: &str) {
		ui.add_class(root, "kit-tabs");
		ui.set_attr(root, "role", "tablist");
		if !label.is_empty() {
			ui.set_attr(root, "aria-label", label.to_owned());
		}
		crate::focus::roving(ui, root, crate::focus::Axis::Row);
	}

	/// Turns a host-built strip into a tab list with caller-controlled
	/// activation.
	pub fn attach_manual(ui: &mut Ui<A>, root: NodeId, label: &str) {
		ui.add_class(root, "kit-tabs");
		ui.set_attr(root, "role", "tablist");
		if !label.is_empty() {
			ui.set_attr(root, "aria-label", label.to_owned());
		}
		crate::focus::roving_manual(ui, root, crate::focus::Axis::Row);
	}

	/// Registers a host-built tab slot and its selection callback.
	///
	/// The host retains ownership of the slot's children and other event
	/// handlers.
	pub fn attach_tab(
		ui: &mut Ui<A>,
		root: NodeId,
		tab: NodeId,
		selected: bool,
		on_select: impl Fn(&mut A) + 'static,
	) {
		ui.add_class(tab, "kit-tab");
		ui.set_attr(tab, "role", "tab");
		ui.set_attr(tab, "aria-selected", if selected { "true" } else { "false" });
		ui.toggle_class(tab, "on", selected);
		ui.on(tab, EventKind::Click, move |app: &mut A, _| {
			select(app.ui(), root, tab);
			on_select(app);
		});
	}
}

/// A tab list and its buttons, in the order supplied.
pub struct TabsHandle {
	/// The tab list element.
	pub root: NodeId,
	/// The tab buttons, which also serve as label and badge slots.
	pub tabs: Vec<NodeId>,
}
impl Handle for TabsHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl TabsHandle {
	/// Selects a tab by its index, synchronizing its visual state and tab stop.
	pub fn set_selected<A: 'static>(&self, ui: &mut Ui<A>, index: usize) {
		if let Some(&selected) = self.tabs.get(index) {
			select(ui, self.root, selected);
		}
	}
}

fn select<A: 'static>(ui: &mut Ui<A>, root: NodeId, selected: NodeId) {
	let mut stack = ui.children(root).to_vec();
	while let Some(node) = stack.pop() {
		if ui
			.attr(node, "role")
			.and_then(|v| v.text())
			.is_some_and(|v| v == "tab")
		{
			let on = node == selected;
			ui.toggle_class(node, "on", on);
			ui.set_attr(node, "aria-selected", if on { "true" } else { "false" });
			ui.set_attr(node, "tabindex", if on { "0" } else { "-1" });
		} else {
			stack.extend_from_slice(ui.children(node));
		}
	}
}
impl<A: HasUi> Component<A> for Tabs<A> {
	type Handle = TabsHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> TabsHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "kit-tabs-underline");
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		ui.append(parent, root);
		Self::attach(ui, root, &self.label);
		let mut tabs = Vec::with_capacity(self.items.len());
		for tab in self.items {
			let button = ui.create(Tag::Button);
			ui.add_class(button, "kit-tab");
			if !self.tab_class.is_empty() {
				ui.add_class(button, &self.tab_class);
			}
			ui.set_attr(button, "role", "tab");
			ui.set_attr(
				button,
				"aria-selected",
				if tab.value == self.selected {
					"true"
				} else {
					"false"
				},
			);
			ui.toggle_class(button, "on", tab.value == self.selected);
			if let Some(id) = tab.controls {
				ui.set_attr(button, "aria-controls", id);
			}
			if let Some(icon) = tab.icon {
				super::decorative_icon(ui, icon, button);
			}
			ui.append_text(button, &tab.label);
			if let Some(badge) = tab.badge {
				let node = ui.create(Tag::Span);
				ui.add_class(node, "kit-tab-badge");
				ui.append_text(node, &badge);
				ui.append(button, node);
			}
			let holder = if tab.close {
				let holder = ui.create(Tag::Span);
				ui.add_class(holder, "kit-tab-item");
				ui.append(root, holder);
				holder
			} else {
				root
			};
			ui.append(holder, button);
			let value = tab.value.clone();
			let callback = self.on_select.clone();
			ui.on(button, EventKind::Click, move |app: &mut A, _| {
				select(app.ui(), root, button);
				if let Some(callback) = &callback {
					callback(app, &value);
				}
			});
			if tab.close {
				let close = ui.create(Tag::Button);
				ui.add_class(close, "kit-tab-close");
				ui.set_attr(
					close,
					"aria-label",
					stencil_i18n::tr!("tabs.close", tab = tab.label.as_str()),
				);
				ui.append_text(close, "×");
				ui.append(holder, close);
				let callback = self.on_close.clone();
				ui.on(close, EventKind::Click, move |app: &mut A, ev| {
					ev.stop();
					if let Some(callback) = &callback {
						callback(app, &tab.value);
					}
				});
			}
			tabs.push(button);
		}
		crate::focus::rove(ui, root);
		TabsHandle { root, tabs }
	}
}
