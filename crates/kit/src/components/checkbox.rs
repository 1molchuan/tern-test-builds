//! Checkbox (`.cbx`): a small square with an accent fill and a check (or a
//! dash when mixed) beside its label.

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_ui::{Component, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui};

/// A checkbox's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
	/// Unchecked.
	#[default]
	Off,
	/// Checked.
	On,
	/// Some of what it stands for is checked (`aria-checked="mixed"`): a
	/// "select all" over a partial selection. A click checks it.
	Mixed,
}

impl CheckState {
	/// The `aria-checked` value.
	pub const fn aria(self) -> &'static str {
		match self {
			Self::Off => "false",
			Self::On => "true",
			Self::Mixed => "mixed",
		}
	}

	/// The state a click moves to: on from off or mixed, off from on.
	pub const fn toggled(self) -> Self {
		match self {
			Self::On => Self::Off,
			Self::Off | Self::Mixed => Self::On,
		}
	}
}

impl From<bool> for CheckState {
	fn from(on: bool) -> Self {
		if on { Self::On } else { Self::Off }
	}
}

/// Change callback: the new checked state (never mixed).
type OnChange<A> = Rc<dyn Fn(&mut A, bool)>;

/// `<button class="cbx" role="checkbox" aria-checked="…"><span class="cbx-box"
/// aria-hidden="true"><svg check/><i class="cbx-dash"/></span><span
/// class="lbl">Label</span></button>`.
///
/// Space (and a click) toggles it; ⏎ is left to the form (a dialog's
/// primary action). A checkbox without a label is named by
/// [`Checkbox::aria_label`].
pub struct Checkbox<A: 'static> {
	/// Label text.
	label:     String,
	/// Accessible name when there is no visible label.
	aria:      Option<String>,
	/// Initial state.
	state:     CheckState,
	/// Disabled.
	disabled:  bool,
	/// Tooltip.
	title:     Option<String>,
	/// Called with the new state after a click or Space changed it.
	on_change: Option<OnChange<A>>,
}

impl<A: 'static> Default for Checkbox<A> {
	fn default() -> Self {
		Self {
			label:     String::new(),
			aria:      None,
			state:     CheckState::Off,
			disabled:  false,
			title:     None,
			on_change: None,
		}
	}
}

impl<A: 'static> Checkbox<A> {
	/// Sets the label shown beside the box.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Names a checkbox without a visible label (a grid's row checkbox).
	#[must_use]
	pub fn aria_label(mut self, label: impl Into<String>) -> Self {
		self.aria = Some(label.into());
		self
	}

	/// Sets the initial checked state.
	#[must_use]
	pub const fn checked(mut self, on: bool) -> Self {
		self.state = if on { CheckState::On } else { CheckState::Off };
		self
	}

	/// Sets the initial state, mixed included.
	#[must_use]
	pub const fn state(mut self, state: CheckState) -> Self {
		self.state = state;
		self
	}

	/// Disables it (dimmed, not focusable, clicks ignored).
	#[must_use]
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// Sets the tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// Sets the change callback.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, bool) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// A mounted [`Checkbox`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckboxHandle {
	/// The `.cbx` button.
	pub root:  NodeId,
	/// The label text node.
	pub label: NodeId,
}

impl Handle for CheckboxHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl CheckboxHandle {
	/// The current state.
	pub fn state<A: 'static>(self, ui: &Ui<A>) -> CheckState {
		match ui
			.attr(self.root, "aria-checked")
			.and_then(|v| v.text())
			.as_deref()
		{
			Some("true") => CheckState::On,
			Some("mixed") => CheckState::Mixed,
			_ => CheckState::Off,
		}
	}

	/// Whether it is checked (mixed is not).
	pub fn checked<A: 'static>(self, ui: &Ui<A>) -> bool {
		self.state(ui) == CheckState::On
	}

	/// Sets the state without calling `on_change`.
	pub fn set_state<A: 'static>(self, ui: &mut Ui<A>, state: impl Into<CheckState>) {
		let state = state.into();
		ui.set_attr(self.root, "aria-checked", state.aria());
		ui.toggle_class(self.root, "on", state == CheckState::On);
		ui.toggle_class(self.root, "mixed", state == CheckState::Mixed);
	}

	/// Enables or disables it.
	pub fn set_disabled<A: 'static>(self, ui: &mut Ui<A>, disabled: bool) {
		if disabled {
			ui.set_attr(self.root, "disabled", true);
		} else {
			ui.remove_attr(self.root, "disabled");
		}
		ui.toggle_class(self.root, "dis", disabled);
	}

	/// Replaces the label text.
	pub fn set_label<A: 'static>(self, ui: &mut Ui<A>, label: &str) {
		ui.set_text(self.label, label);
	}
}

impl<A: HasUi> Component<A> for Checkbox<A> {
	type Handle = CheckboxHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> CheckboxHandle {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "cbx");
		ui.set_attr(root, "role", "checkbox");
		let mark = ui.create(Tag::Span);
		ui.add_class(mark, "cbx-box");
		ui.set_attr(mark, "aria-hidden", "true");
		ui.append(root, mark);
		super::decorative_icon(ui, Icon::Check, mark);
		let dash = ui.create(Tag::I);
		ui.add_class(dash, "cbx-dash");
		ui.append(mark, dash);
		let text = ui.create(Tag::Span);
		ui.add_class(text, "lbl");
		let label = ui.append_text(text, &self.label);
		if !self.label.is_empty() {
			ui.append(root, text);
		}
		if let Some(aria) = self.aria {
			ui.set_attr(root, "aria-label", aria);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		let handle = CheckboxHandle { root, label };
		handle.set_state(ui, self.state);
		handle.set_disabled(ui, self.disabled);
		let on_change = self.on_change;
		ui.on(root, EventKind::Click, move |app: &mut A, _| {
			let ui = app.ui();
			if ui.has_class(root, "dis") {
				return;
			}
			let next = handle.state(ui).toggled();
			handle.set_state(ui, next);
			if let Some(f) = &on_change {
				f(app, next == CheckState::On);
			}
		});
		// ⏎ does not toggle the box (a button's default action would).
		ui.on(root, EventKind::KeyDown, |_: &mut A, ev| {
			if ev.key == Some(Key::Enter) && !ev.mods.meta && !ev.mods.ctrl {
				ev.prevent();
			}
		});
		ui.append(parent, root);
		handle
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Component, HasUi, InputEvent, Key, Modifiers, Ui};

	use super::{CheckState, Checkbox};

	/// Minimal app recording changes.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// States reported.
		got: Vec<bool>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn key(app: &mut App, key: Key, up: bool) {
		let mods = Modifiers::default();
		let event = if up {
			InputEvent::KeyUp { key, mods, physical: Default::default() }
		} else {
			InputEvent::KeyDown { key, mods, repeat: false, physical: Default::default() }
		};
		Ui::handle_input(app, |app| &mut app.ui, event);
	}

	#[test]
	fn space_toggles_and_mixed_checks() {
		let mut app = App { ui: Ui::new(), got: Vec::new() };
		let body = app.ui.body();
		let cb = Checkbox::default()
			.label("Not null")
			.state(CheckState::Mixed)
			.on_change(|app: &mut App, on| app.got.push(on));
		let cb = Component::mount(cb, &mut app.ui, body);
		assert_eq!(cb.state(&app.ui), CheckState::Mixed);
		app.ui.focus(cb.root);
		key(&mut app, Key::Space, false);
		key(&mut app, Key::Space, true);
		assert_eq!(cb.state(&app.ui), CheckState::On);
		key(&mut app, Key::Space, false);
		key(&mut app, Key::Space, true);
		assert_eq!(app.got, [true, false]);

		cb.set_disabled(&mut app.ui, true);
		cb.set_state(&mut app.ui, true);
		key(&mut app, Key::Space, false);
		key(&mut app, Key::Space, true);
		assert_eq!(app.got, [true, false], "disabled ignores keys");
		assert!(cb.checked(&app.ui));
	}
}
