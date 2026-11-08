//! Accessible on/off switch.

use std::rc::Rc;

use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Props, Tag, Ui};

type OnChange<A> = Rc<dyn Fn(&mut A, &bool)>;

/// A switch with an optional visible label and a change callback.
#[derive(Props)]
pub struct Switch<A: 'static> {
	/// Initial checked state.
	checked:    bool,
	/// Visible label text.
	#[prop(into)]
	label:      String,
	/// Accessible name when the visible label is elsewhere.
	#[prop(into)]
	aria_label: Option<String>,
	/// Tooltip.
	#[prop(into)]
	title:      Option<String>,
	/// Whether interaction is disabled.
	disabled:   bool,
	#[prop(skip)]
	on_change:  Option<OnChange<A>>,
}
impl<A: 'static> Switch<A> {
	/// Runs after the checked state changes.
	pub fn on_change(mut self, f: impl Fn(&mut A, &bool) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// Layout of a labeled switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchLayout {
	/// Label before a track.
	Row,
	/// Track before the label.
	Compact,
	/// Two selectable words.
	Segment,
}

/// Nodes of a skinnable switch, including optional segment targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchParts {
	/// Off and on segment targets, when present.
	pub options: Option<[NodeId; 2]>,
}

impl SwitchParts {
	/// Builds a switch into an existing root.
	///
	/// Classes name text, label, hint, track, knob, segment, thumb and option.
	pub fn mount_into<A: 'static>(
		ui: &mut Ui<A>,
		root: NodeId,
		layout: SwitchLayout,
		label: &str,
		hint: &str,
		words: [&str; 2],
		classes: [&str; 8],
	) -> Self {
		fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
			let node = ui.create(Tag::Span);
			ui.add_class(node, class);
			ui.append(parent, node);
			node
		}
		fn text<A: 'static>(
			ui: &mut Ui<A>,
			root: NodeId,
			label: &str,
			hint: &str,
			classes: [&str; 8],
		) {
			if label.is_empty() && hint.is_empty() {
				return;
			}
			let node = span(ui, root, classes[0]);
			if !label.is_empty() {
				let part = span(ui, node, classes[1]);
				ui.append_text(part, label);
			}
			if !hint.is_empty() {
				let part = span(ui, node, classes[2]);
				ui.append_text(part, hint);
			}
		}
		fn track<A: 'static>(ui: &mut Ui<A>, root: NodeId, classes: [&str; 8]) {
			let node = span(ui, root, classes[3]);
			ui.set_attr(node, "aria-hidden", "true");
			span(ui, node, classes[4]);
		}
		ui.clear_children(root);
		let options = match layout {
			SwitchLayout::Compact => {
				track(ui, root, classes);
				text(ui, root, label, hint, classes);
				None
			},
			SwitchLayout::Segment => {
				text(ui, root, label, hint, classes);
				let segment = span(ui, root, classes[5]);
				ui.set_attr(segment, "aria-hidden", "true");
				span(ui, segment, classes[6]);
				let options = words.map(|word| {
					let node = span(ui, segment, classes[7]);
					ui.append_text(node, word);
					node
				});
				ui.add_class(options[0], "off");
				ui.add_class(options[1], "on");
				Some(options)
			},
			SwitchLayout::Row => {
				text(ui, root, label, hint, classes);
				track(ui, root, classes);
				None
			},
		};
		Self { options }
	}
}

/// The mounted switch and its label slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchHandle {
	/// The switch button.
	pub root:  NodeId,
	/// The slot for a visible label or other label children.
	pub label: NodeId,
}
impl Handle for SwitchHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl SwitchHandle {
	/// Reads the checked state.
	pub fn checked<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.has_class(self.root, "on")
	}

	/// Updates the checked state without invoking the callback.
	pub fn set_checked<A: 'static>(self, ui: &mut Ui<A>, checked: bool) {
		ui.toggle_class(self.root, "on", checked);
		ui.set_attr(self.root, "aria-checked", if checked { "true" } else { "false" });
	}

	/// Enables or disables the switch.
	pub fn set_disabled<A: 'static>(self, ui: &mut Ui<A>, disabled: bool) {
		if disabled {
			ui.set_attr(self.root, "disabled", true);
		} else {
			ui.remove_attr(self.root, "disabled");
		}
		ui.toggle_class(self.root, "dis", disabled);
	}
}
impl<A: HasUi> Component<A> for Switch<A> {
	type Handle = SwitchHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> SwitchHandle {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "pf-sw");
		ui.set_attr(root, "role", "switch");
		if let Some(label) = self.aria_label {
			ui.set_attr(root, "aria-label", label);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		let knob = ui.create(Tag::I);
		ui.add_class(knob, "knob");
		ui.set_attr(knob, "aria-hidden", "true");
		ui.append(root, knob);
		let label = ui.create(Tag::Span);
		if !self.label.is_empty() {
			ui.append_text(label, &self.label);
			ui.add_class(root, "labeled");
		}
		ui.append(root, label);
		let handle = SwitchHandle { root, label };
		handle.set_checked(ui, self.checked);
		handle.set_disabled(ui, self.disabled);
		let callback = self.on_change;
		ui.on(root, EventKind::Click, move |app: &mut A, _| {
			let ui = app.ui();
			if ui.has_class(root, "dis") {
				return;
			}
			let next = !handle.checked(ui);
			handle.set_checked(ui, next);
			if let Some(f) = &callback {
				f(app, &next);
			}
		});
		ui.append(parent, root);
		handle
	}
}
