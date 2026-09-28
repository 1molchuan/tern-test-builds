//! Segmented control with a sliding thumb (`.seg` + `.mthumb`).

use std::rc::Rc;

use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

/// Change callback.
type OnChange<A> = Rc<dyn Fn(&mut A, &str)>;

/// `<div class="seg" role="tablist"><i class="mthumb"></i><button data-m="…"
/// role="tab">…</button>…</div>`.
pub struct Segmented<A: 'static> {
	/// `(value, label)` per segment.
	options:   Vec<(String, String)>,
	/// Selected value.
	value:     String,
	/// Called with the new value after a click changed it.
	on_change: Option<OnChange<A>>,
}

impl<A: 'static> Default for Segmented<A> {
	fn default() -> Self {
		Self { options: Vec::new(), value: String::new(), on_change: None }
	}
}

impl<A: 'static> Segmented<A> {
	/// Replaces the options (`(value, label)` pairs).
	#[must_use]
	pub fn options(mut self, options: Vec<(String, String)>) -> Self {
		self.options = options;
		self
	}

	/// Appends one option.
	#[must_use]
	pub fn option(mut self, value: impl Into<String>, label: impl Into<String>) -> Self {
		self.options.push((value.into(), label.into()));
		self
	}

	/// Sets the selected value.
	#[must_use]
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.value = value.into();
		self
	}

	/// Sets the change callback.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// A mounted [`Segmented`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentedHandle {
	/// The `.seg` container.
	pub root:  NodeId,
	/// The `.mthumb`.
	pub thumb: NodeId,
}

impl Handle for SegmentedHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl SegmentedHandle {
	/// Selects `value`: toggles `.on` on the buttons and slides the thumb to
	/// the selected segment.
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: &str) {
		let buttons = ui.children(self.root).len();
		for i in 1..buttons {
			let button = ui.children(self.root)[i];
			let on = ui
				.attr(button, "data-m")
				.and_then(|v| v.text())
				.is_some_and(|v| v == value);
			ui.toggle_class(button, "on", on);
			if on {
				ui.set_style_prop(self.thumb, "transform", &format!("translateX({}%)", (i - 1) * 100));
			}
		}
	}

	/// The selected value.
	pub fn value<A: 'static>(self, ui: &Ui<A>) -> Option<String> {
		ui.children(self.root)
			.iter()
			.find(|&&n| n != self.thumb && ui.has_class(n, "on"))
			.and_then(|&n| {
				ui.attr(n, "data-m")
					.and_then(|v| v.text())
					.map(|v| v.into_owned())
			})
	}
}

impl<A: HasUi> Component<A> for Segmented<A> {
	type Handle = SegmentedHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> SegmentedHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "seg");
		ui.set_attr(root, "role", "tablist");
		let thumb = ui.create(Tag::I);
		ui.add_class(thumb, "mthumb");
		ui.append(root, thumb);
		let handle = SegmentedHandle { root, thumb };
		for (value, label) in self.options {
			let button = ui.create(Tag::Button);
			ui.set_attr(button, "data-m", value.clone());
			ui.set_attr(button, "role", "tab");
			ui.append_text(button, &label);
			ui.append(root, button);
			let on_change = self.on_change.clone();
			ui.on(button, EventKind::Click, move |app: &mut A, _| {
				handle.set_value(app.ui(), &value);
				if let Some(f) = &on_change {
					f(app, &value);
				}
			});
		}
		handle.set_value(ui, &self.value);
		ui.append(parent, root);
		handle
	}
}
