//! Text inputs in one style (`.fld`): [`TextField`] (plain or mono, invalid
//! state, optional clear button), [`NumberField`] (integers with a stepper
//! and ↑↓) and [`SearchField`] (a filter: search icon, clear button, Esc
//! clears).
//!
//! DOM: `<div class="fld [mono] [sm] [bad] [dis]">[icon]<input
//! class="fld-in">[extras]</div>`; the wrapper draws the well, its hairline
//! and the focus ring (`:focus-within`), so icons and buttons sit inside the
//! field.

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui};

/// Text callback.
type OnText<A> = Rc<dyn Fn(&mut A, &str)>;
/// Number callback.
type OnNumber<A> = Rc<dyn Fn(&mut A, &i64)>;
/// Plain callback.
type OnEvent<A> = Rc<dyn Fn(&mut A)>;

/// What Esc does in a text field.
enum Escape<A> {
	/// Nothing.
	Off,
	/// Clears the text.
	Clear,
	/// Clears the text, or, already empty, runs the callback.
	ClearThen(OnEvent<A>),
}

/// What every field shares: the wrapper and its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldHandle {
	/// The `.fld` wrapper.
	pub root:  NodeId,
	/// The `<input>`.
	pub input: NodeId,
	/// The clear button (`.fld-x`), when the field has one.
	pub clear: Option<NodeId>,
}

impl Handle for FieldHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl FieldHandle {
	/// The text in the field.
	pub fn value<A: 'static>(self, ui: &Ui<A>) -> String {
		ui.input_value(self.input).to_owned()
	}

	/// Replaces the text (no input callback runs).
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: &str) {
		ui.set_input_value(self.input, value);
		self.sync_clear(ui);
	}

	/// Marks the value invalid (`.bad`: a `--bad` ring, `aria-invalid`).
	pub fn set_invalid<A: 'static>(self, ui: &mut Ui<A>, invalid: bool) {
		ui.toggle_class(self.root, "bad", invalid);
		if invalid {
			ui.set_attr(self.input, "aria-invalid", "true");
		} else {
			ui.remove_attr(self.input, "aria-invalid");
		}
	}

	/// Enables or disables the field (dimmed, not focusable).
	pub fn set_disabled<A: 'static>(self, ui: &mut Ui<A>, disabled: bool) {
		ui.toggle_class(self.root, "dis", disabled);
		for node in [Some(self.input), self.clear].into_iter().flatten() {
			if disabled {
				ui.set_attr(node, "disabled", true);
			} else {
				ui.remove_attr(node, "disabled");
			}
		}
		for b in ui.children(self.root).to_vec() {
			if ui.has_class(b, "fld-step") {
				for s in ui.children(b).to_vec() {
					if disabled {
						ui.set_attr(s, "disabled", true);
					} else {
						ui.remove_attr(s, "disabled");
					}
				}
			}
		}
	}

	/// Focuses the input and selects its text.
	pub fn focus<A: 'static>(self, ui: &mut Ui<A>) {
		ui.focus(self.input);
		let len = ui.input_value(self.input).len();
		ui.select_input_range(self.input, 0, len);
	}

	/// Shows the clear button only while there is text to clear.
	fn sync_clear<A: 'static>(self, ui: &mut Ui<A>) {
		if let Some(clear) = self.clear {
			if ui.input_value(self.input).is_empty() {
				ui.set_attr(clear, "hidden", true);
			} else {
				ui.remove_attr(clear, "hidden");
			}
		}
	}
}

/// The options every field takes.
#[derive(Clone, Debug, Default)]
struct Look {
	/// Initial text.
	value:       String,
	/// Placeholder.
	placeholder: String,
	/// Accessible name (fields in form rows are named by their label).
	label:       Option<String>,
	/// Mono text (identifiers, SQL, numbers).
	mono:        bool,
	/// Compact (26px) for toolbars and grid filter rows.
	sm:          bool,
	/// Starts invalid.
	invalid:     bool,
	/// Starts disabled.
	disabled:    bool,
	/// Spell checking (off unless the text is prose).
	spellcheck:  bool,
}

/// Mounts the `.fld` wrapper (with `icon` first) and its input.
fn mount_field<A: HasUi>(
	ui: &mut Ui<A>,
	parent: NodeId,
	look: &Look,
	icon: Option<Icon>,
	class: &str,
) -> (NodeId, NodeId) {
	let root = ui.create(Tag::Div);
	ui.add_class(root, "fld");
	for c in class.split_whitespace() {
		ui.add_class(root, c);
	}
	ui.toggle_class(root, "mono", look.mono);
	ui.toggle_class(root, "sm", look.sm);
	if let Some(icon) = icon {
		super::decorative_icon(ui, icon, root);
	}
	let input = ui.create(Tag::Input);
	ui.add_class(input, "fld-in");
	ui.set_attr(input, "autocomplete", "off");
	ui.set_attr(input, "spellcheck", if look.spellcheck { "true" } else { "false" });
	if !look.placeholder.is_empty() {
		ui.set_attr(input, "placeholder", look.placeholder.clone());
	}
	if let Some(label) = &look.label {
		ui.set_attr(input, "aria-label", label.clone());
	}
	ui.append(root, input);
	ui.append(parent, root);
	ui.set_input_value(input, &look.value);
	// A press on the well (padding, icon, unit) focuses the input; its
	// buttons handle their own presses.
	ui.on(root, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
		let ui = app.ui();
		if ev.target == input || ui.closest(ev.target, "button").is_some() {
			return;
		}
		ev.prevent();
		ui.focus(input);
	});
	(root, input)
}

/// Adds the `.fld-x` clear button to `root`.
fn mount_clear<A: 'static>(ui: &mut Ui<A>, root: NodeId) -> NodeId {
	let clear = ui.create(Tag::Button);
	ui.add_class(clear, "fld-x");
	ui.set_attr(clear, "aria-label", "Clear");
	ui.set_attr(clear, "title", "Clear");
	ui.set_attr(clear, "tabindex", "-1");
	super::decorative_icon(ui, Icon::X, clear);
	ui.append(root, clear);
	clear
}

/// Defines the shared builder setters of a field type.
macro_rules! look_setters {
	() => {
		/// Sets the initial text.
		#[must_use]
		pub fn value(mut self, value: impl Into<String>) -> Self {
			self.look.value = value.into();
			self
		}

		/// Sets the placeholder.
		#[must_use]
		pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
			self.look.placeholder = placeholder.into();
			self
		}

		/// Names the input (`aria-label`) when no form label does.
		#[must_use]
		pub fn label(mut self, label: impl Into<String>) -> Self {
			self.look.label = Some(label.into());
			self
		}

		/// Mono text, for identifiers, SQL and numbers.
		#[must_use]
		pub const fn mono(mut self, mono: bool) -> Self {
			self.look.mono = mono;
			self
		}

		/// Compact (26px) variant for toolbars and filter rows.
		#[must_use]
		pub const fn sm(mut self, sm: bool) -> Self {
			self.look.sm = sm;
			self
		}

		/// Starts marked invalid.
		#[must_use]
		pub const fn invalid(mut self, invalid: bool) -> Self {
			self.look.invalid = invalid;
			self
		}

		/// Starts disabled.
		#[must_use]
		pub const fn disabled(mut self, disabled: bool) -> Self {
			self.look.disabled = disabled;
			self
		}
	};
}

/// A single-line text field.
pub struct TextField<A: 'static> {
	/// Shared options.
	look:      Look,
	/// Whether a clear button shows while there is text.
	clearable: bool,
	/// Called with the text after every edit.
	on_input:  Option<OnText<A>>,
	/// Called with the text on ⏎.
	on_commit: Option<OnText<A>>,
}

impl<A: 'static> Default for TextField<A> {
	fn default() -> Self {
		Self { look: Look::default(), clearable: false, on_input: None, on_commit: None }
	}
}

impl<A: 'static> TextField<A> {
	look_setters!();

	/// Spell-checks the text (prose fields; off by default).
	#[must_use]
	pub const fn spellcheck(mut self, on: bool) -> Self {
		self.look.spellcheck = on;
		self
	}

	/// Shows a clear button while there is text.
	#[must_use]
	pub const fn clearable(mut self, clearable: bool) -> Self {
		self.clearable = clearable;
		self
	}

	/// Sets the callback run with the text after every edit (and a clear).
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Sets the callback run with the text on ⏎.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}
}

impl<A: HasUi> Component<A> for TextField<A> {
	type Handle = FieldHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> FieldHandle {
		let (root, input) = mount_field(ui, parent, &self.look, None, "");
		let clear = self.clearable.then(|| mount_clear(ui, root));
		let handle = FieldHandle { root, input, clear };
		wire_text(ui, handle, self.on_input, self.on_commit, Escape::Off);
		handle.sync_clear(ui);
		handle.set_invalid(ui, self.look.invalid);
		handle.set_disabled(ui, self.look.disabled);
		handle
	}
}

/// Wires input, ⏎, the clear button and (for search fields) Esc.
fn wire_text<A: HasUi>(
	ui: &mut Ui<A>,
	handle: FieldHandle,
	on_input: Option<OnText<A>>,
	on_commit: Option<OnText<A>>,
	on_escape: Escape<A>,
) {
	let input = handle.input;
	let f = on_input.clone();
	ui.on(input, EventKind::Input, move |app: &mut A, _| {
		let ui = app.ui();
		handle.sync_clear(ui);
		let v = ui.input_value(input).to_owned();
		if let Some(f) = &f {
			f(app, &v);
		}
	});
	let escape = !matches!(on_escape, Escape::Off);
	let on_escape = match on_escape {
		Escape::ClearThen(e) => Some(e),
		Escape::Off | Escape::Clear => None,
	};
	let f = on_input.clone();
	ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
		if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
			return;
		}
		match ev.key {
			Some(Key::Enter) => {
				if let Some(c) = &on_commit {
					let v = app.ui().input_value(input).to_owned();
					c(app, &v);
					ev.prevent();
				}
			},
			Some(Key::Escape) if escape => {
				let ui = app.ui();
				if ui.input_value(input).is_empty() {
					if let Some(e) = &on_escape {
						e(app);
						ev.prevent();
						ev.stop();
					}
					return;
				}
				handle.set_value(ui, "");
				if let Some(f) = &f {
					f(app, "");
				}
				ev.prevent();
				ev.stop();
			},
			_ => {},
		}
	});
	if let Some(clear) = handle.clear {
		ui.on(clear, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
		ui.on(clear, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let ui = app.ui();
			handle.set_value(ui, "");
			ui.focus(input);
			if let Some(f) = &on_input {
				f(app, "");
			}
		});
	}
}

/// A filter field: search icon, placeholder, clear button while there is
/// text; Esc clears it (or, already empty, runs `on_escape` — a find bar
/// closes).
pub struct SearchField<A: 'static> {
	/// Shared options.
	look:      Look,
	/// Keycap hint shown at the end while empty (`⌘F`).
	keys:      Option<String>,
	/// Called with the text after every edit.
	on_input:  Option<OnText<A>>,
	/// Called with the text on ⏎.
	on_commit: Option<OnText<A>>,
	/// Called on Esc while empty.
	on_escape: Option<OnEvent<A>>,
}

impl<A: 'static> Default for SearchField<A> {
	fn default() -> Self {
		Self {
			look:      Look { placeholder: "Filter".into(), ..Look::default() },
			keys:      None,
			on_input:  None,
			on_commit: None,
			on_escape: None,
		}
	}
}

impl<A: 'static> SearchField<A> {
	look_setters!();

	/// Shows `keys` as a keycap while the field is empty and unfocused.
	#[must_use]
	pub fn keys(mut self, keys: impl Into<String>) -> Self {
		self.keys = Some(keys.into());
		self
	}

	/// Sets the callback run with the text after every edit (and a clear).
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Sets the callback run with the text on ⏎.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}

	/// Sets the callback run on Esc while the field is already empty.
	#[must_use]
	pub fn on_escape(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_escape = Some(Rc::new(f));
		self
	}
}

impl<A: HasUi> Component<A> for SearchField<A> {
	type Handle = FieldHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> FieldHandle {
		let (root, input) = mount_field(ui, parent, &self.look, Some(Icon::Search), "search");
		ui.set_attr(input, "type", "search");
		if let Some(keys) = self.keys {
			let kbd = ui.create(Tag::Span);
			ui.add_class(kbd, "kbd");
			ui.add_class(kbd, "fld-kbd");
			ui.set_attr(kbd, "aria-hidden", "true");
			ui.append_text(kbd, &keys);
			ui.append(root, kbd);
		}
		let clear = Some(mount_clear(ui, root));
		let handle = FieldHandle { root, input, clear };
		let escape = self.on_escape.map_or(Escape::Clear, Escape::ClearThen);
		wire_text(ui, handle, self.on_input, self.on_commit, escape);
		handle.sync_clear(ui);
		ui.toggle_class(root, "has-text", !self.look.value.is_empty());
		ui.on(input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let empty = ui.input_value(input).is_empty();
			ui.toggle_class(root, "has-text", !empty);
		});
		handle.set_invalid(ui, self.look.invalid);
		handle.set_disabled(ui, self.look.disabled);
		handle
	}
}

/// Integer bounds and step of a [`NumberField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberRange {
	/// Smallest value.
	pub min:  i64,
	/// Largest value.
	pub max:  i64,
	/// What ↑↓ and the stepper add (⇧ multiplies it by ten).
	pub step: i64,
}

impl Default for NumberRange {
	fn default() -> Self {
		Self { min: i64::MIN, max: i64::MAX, step: 1 }
	}
}

impl NumberRange {
	/// The value `text` holds, if it is an integer within the bounds
	/// (surrounding spaces and `_`/`,` digit separators allowed).
	pub fn parse(self, text: &str) -> Option<i64> {
		let clean: String = text
			.trim()
			.chars()
			.filter(|c| !matches!(c, '_' | ','))
			.collect();
		clean
			.parse::<i64>()
			.ok()
			.filter(|v| (self.min..=self.max).contains(v))
	}

	/// `value` moved `times` steps (negative: down), saturating at the
	/// bounds.
	pub fn nudge(self, value: i64, times: i64) -> i64 {
		value
			.saturating_add(self.step.saturating_mul(times))
			.clamp(self.min, self.max)
	}
}

/// An integer field: mono, right-aligned, with a stepper; ↑↓ step (⇧ ten
/// steps), text that is not an integer in range shows invalid and reports
/// nothing.
pub struct NumberField<A: 'static> {
	/// Shared options (value is the formatted initial number).
	look:      Look,
	/// Bounds and step.
	range:     NumberRange,
	/// Unit shown after the number (`ms`, `KiB`).
	unit:      Option<String>,
	/// Called with each new valid value.
	on_change: Option<OnNumber<A>>,
}

impl<A: 'static> Default for NumberField<A> {
	fn default() -> Self {
		Self {
			look:      Look { mono: true, value: "0".into(), ..Look::default() },
			range:     NumberRange::default(),
			unit:      None,
			on_change: None,
		}
	}
}

impl<A: 'static> NumberField<A> {
	/// Sets the initial value.
	#[must_use]
	pub fn number(mut self, value: i64) -> Self {
		self.look.value = value.to_string();
		self
	}

	/// Starts empty (a value not set yet), showing the placeholder.
	#[must_use]
	pub fn empty(mut self) -> Self {
		self.look.value.clear();
		self
	}

	/// Sets the placeholder.
	#[must_use]
	pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
		self.look.placeholder = placeholder.into();
		self
	}

	/// Names the input (`aria-label`) when no form label does.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.look.label = Some(label.into());
		self
	}

	/// Compact (26px) variant.
	#[must_use]
	pub const fn sm(mut self, sm: bool) -> Self {
		self.look.sm = sm;
		self
	}

	/// Starts disabled.
	#[must_use]
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.look.disabled = disabled;
		self
	}

	/// Sets the bounds and step.
	#[must_use]
	pub const fn range(mut self, range: NumberRange) -> Self {
		self.range = range;
		self
	}

	/// Sets the unit shown after the number.
	#[must_use]
	pub fn unit(mut self, unit: impl Into<String>) -> Self {
		self.unit = Some(unit.into());
		self
	}

	/// Sets the callback run with each new valid value (typed or stepped).
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &i64) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// A mounted [`NumberField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberHandle {
	/// The field.
	pub field: FieldHandle,
	/// Its bounds and step.
	pub range: NumberRange,
}

impl Handle for NumberHandle {
	fn root(&self) -> NodeId {
		self.field.root
	}
}

impl NumberHandle {
	/// The value, when the text is an integer within the bounds.
	pub fn number<A: 'static>(self, ui: &Ui<A>) -> Option<i64> {
		self.range.parse(ui.input_value(self.field.input))
	}

	/// Shows `value` (no callback runs), clearing the invalid mark.
	pub fn set_number<A: 'static>(self, ui: &mut Ui<A>, value: i64) {
		self.field.set_value(ui, &value.to_string());
		self.field.set_invalid(ui, false);
	}
}

impl<A: HasUi> Component<A> for NumberField<A> {
	type Handle = NumberHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NumberHandle {
		let (root, input) = mount_field(ui, parent, &self.look, None, "num");
		ui.set_attr(input, "inputmode", "numeric");
		if let Some(unit) = &self.unit {
			let u = ui.create(Tag::Span);
			ui.add_class(u, "fld-unit");
			ui.append_text(u, unit);
			ui.append(root, u);
		}
		let field = FieldHandle { root, input, clear: None };
		let handle = NumberHandle { field, range: self.range };
		let steps = ui.create(Tag::Span);
		ui.add_class(steps, "fld-step");
		ui.append(root, steps);
		for (icon, label, dir) in [(Icon::ChevUp, "Increase", 1), (Icon::Chev, "Decrease", -1)] {
			let b = ui.create(Tag::Button);
			ui.set_attr(b, "aria-label", label);
			ui.set_attr(b, "tabindex", "-1");
			super::decorative_icon(ui, icon, b);
			ui.append(steps, b);
			ui.on(b, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
			let f = self.on_change.clone();
			ui.on(b, EventKind::Click, move |app: &mut A, ev: &mut Event| {
				let times = if ev.mods.shift { dir * 10 } else { dir };
				nudge(app, handle, times, f.as_ref());
			});
		}
		let f = self.on_change.clone();
		ui.on(input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = ui.input_value(input).to_owned();
			let value = handle.range.parse(&text);
			handle
				.field
				.set_invalid(ui, value.is_none() && !text.trim().is_empty());
			if let (Some(v), Some(f)) = (value, &f) {
				f(app, &v);
			}
		});
		let f = self.on_change;
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			let dir = match ev.key {
				Some(Key::Up) => 1,
				Some(Key::Down) => -1,
				_ => return,
			};
			if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
				return;
			}
			ev.prevent();
			nudge(app, handle, if ev.mods.shift { dir * 10 } else { dir }, f.as_ref());
		});
		handle.field.set_invalid(ui, self.look.invalid);
		handle.field.set_disabled(ui, self.look.disabled);
		handle
	}
}

/// Steps the field `times` steps from its value (from the lower bound, or
/// zero inside the bounds, when it holds none) and reports the result.
fn nudge<A: HasUi>(app: &mut A, handle: NumberHandle, times: i64, f: Option<&OnNumber<A>>) {
	let ui = app.ui();
	if ui.has_class(handle.field.root, "dis") {
		return;
	}
	let range = handle.range;
	let from = handle
		.number(ui)
		.unwrap_or_else(|| 0.clamp(range.min, range.max));
	let to = range.nudge(from, times);
	handle.set_number(ui, to);
	if let Some(f) = f {
		f(app, &to);
	}
}

#[cfg(test)]
mod tests {
	use super::NumberRange;

	#[test]
	fn range_parses_integers_within_bounds() {
		let r = NumberRange { min: -10, max: 1_000_000, step: 5 };
		assert_eq!(r.parse(" 42 "), Some(42));
		assert_eq!(r.parse("1,000"), Some(1000));
		assert_eq!(r.parse("-11"), None);
		assert_eq!(r.parse("4.5"), None);
		assert_eq!(r.parse(""), None);
		assert_eq!(r.nudge(998_000, 1000), 1_000_000);
		assert_eq!(r.nudge(-5, -2), -10);
		assert_eq!(NumberRange::default().nudge(i64::MAX, 1), i64::MAX);
	}
}
