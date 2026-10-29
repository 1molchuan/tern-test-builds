//! Segmented control with a sliding thumb (`.seg` + `.mthumb`): a radio
//! group, one Tab stop whose arrow keys choose the previous or next segment
//! ([`crate::focus::roving`]). Segments are words ([`Segmented::option`]) or
//! icons named by their tooltip ([`Segmented::icon_option`]).

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{
	Component, EventKind, Handle, HasUi, NodeId, Tag, Ui,
	css::{Length, Property as P, TransformFn},
};

/// Change callback.
type OnChange<A> = Rc<dyn Fn(&mut A, &str)>;

/// A segmented control.
///
/// `<div class="seg" role="radiogroup"><i class="mthumb"
/// aria-hidden="true"></i><button data-m="…" role="radio"
/// aria-checked="…">…</button>…</div>`; an icon segment's button is
/// `.ico-seg` holding the `<svg>`, with `title` and `aria-label`.
pub struct Segmented<A: 'static> {
	/// The segments, in order.
	options:   Vec<Segment>,
	/// Selected value.
	value:     String,
	/// Called with the new value after a click changed it.
	on_change: Option<OnChange<A>>,
}

/// One segment of a [`Segmented`].
struct Segment {
	/// What selecting it reports.
	value: String,
	/// Its text; with an icon, its tooltip in the house form `"Action  ⌘K"`
	/// (the accessible name drops the keys, [`super::title_name`]).
	label: String,
	/// Shown instead of the text.
	icon:  Option<AnyIcon>,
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
		self.options = options
			.into_iter()
			.map(|(value, label)| Segment { value, label, icon: None })
			.collect();
		self
	}

	/// Appends one option.
	#[must_use]
	pub fn option(mut self, value: impl Into<String>, label: impl Into<String>) -> Self {
		self
			.options
			.push(Segment { value: value.into(), label: label.into(), icon: None });
		self
	}

	/// Appends one option shown as `icon`: `title` is its tooltip in the
	/// house form (`"Source  ⌘E"`) and, without the keys, its accessible
	/// name.
	#[must_use]
	pub fn icon_option(
		mut self,
		value: impl Into<String>,
		icon: impl IconSet,
		title: impl Into<String>,
	) -> Self {
		self.options.push(Segment {
			value: value.into(),
			label: title.into(),
			icon:  Some(icon.any()),
		});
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
	/// Selects `value`: toggles `.on` and `aria-checked` on the buttons and
	/// slides the thumb to the selected segment.
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: &str) {
		let buttons = ui.children(self.root).len();
		for i in 1..buttons {
			let button = ui.children(self.root)[i];
			let on = ui
				.attr(button, "data-m")
				.and_then(|v| v.text())
				.is_some_and(|v| v == value);
			ui.toggle_class(button, "on", on);
			ui.set_attr(button, "aria-checked", if on { "true" } else { "false" });
			if on {
				ui.style(self.thumb).set(
					P::Transform,
					TransformFn::translate_x(Length::Percent((i - 1) as f32 * 100.0)),
				);
			}
		}
		crate::focus::rove(ui, self.root);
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
		ui.set_attr(root, "role", "radiogroup");
		let thumb = ui.create(Tag::I);
		ui.add_class(thumb, "mthumb");
		ui.set_attr(thumb, "aria-hidden", "true");
		ui.append(root, thumb);
		// Segments share the width equally; the thumb spans one (`--n`).
		ui.style(root).var("--n", self.options.len());
		let handle = SegmentedHandle { root, thumb };
		for Segment { value, label, icon } in self.options {
			let button = ui.create(Tag::Button);
			ui.set_attr(button, "data-m", value.clone());
			ui.set_attr(button, "role", "radio");
			match icon {
				Some(icon) => {
					ui.add_class(button, "ico-seg");
					ui.set_attr(button, "aria-label", super::title_name(&label).to_owned());
					ui.set_attr(button, "title", label);
					super::decorative_icon(ui, icon, button);
				},
				None => {
					ui.append_text(button, &label);
				},
			}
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
		crate::focus::roving(ui, root, crate::focus::Axis::Both);
		ui.append(parent, root);
		handle
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Component, HasUi, Ui};

	use super::Segmented;

	/// Minimal app hosting the control.
	struct App {
		/// The UI under test.
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// `aria-checked` of each segment, in order.
	fn checked(ui: &Ui<App>, handle: super::SegmentedHandle) -> Vec<String> {
		ui.children(handle.root)
			.iter()
			.filter(|&&n| n != handle.thumb)
			.map(|&n| {
				ui.attr(n, "aria-checked")
					.and_then(|v| v.text())
					.map_or_default(|v| v.into_owned())
			})
			.collect()
	}

	#[test]
	fn aria_checked_follows_selection() {
		let mut ui = Ui::<App>::new();
		let body = ui.body();
		let seg = Segmented::default()
			.option("canvas", "Canvas")
			.option("review", "Review")
			.value("canvas");
		let handle = Component::mount(seg, &mut ui, body);
		assert_eq!(checked(&ui, handle), ["true", "false"]);

		handle.set_value(&mut ui, "review");
		assert_eq!(checked(&ui, handle), ["false", "true"]);
		assert_eq!(handle.value(&ui).as_deref(), Some("review"));

		handle.set_value(&mut ui, "none");
		assert_eq!(checked(&ui, handle), ["false", "false"]);
	}
}
