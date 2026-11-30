//! Text inputs in one style (`.fld`).
//!
//! [`TextField`] (plain or mono, invalid
//! state, optional clear button), [`NumberField`] (integers with a stepper
//! and ↑↓) and [`SearchField`] (a filter: search icon, clear button, Esc
//! clears).
//!
//! DOM: `<div class="fld [mono] [sm] [bad] [dis]">[icon]<input
//! class="fld-in">[extras]</div>`; the wrapper draws the well, its hairline
//! and the focus ring (`:focus-within`), so icons and buttons sit inside the
//! field.
//!
//! [`Atoms`] makes runs of any text field's value edit as one unit (a chat
//! field's attachment tokens).

use std::{any::Any, marker::PhantomData, ops::Range, rc::Rc};

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{
	Component, Event, EventKind, FieldBehavior, FieldHighlight, Handle, HasUi, Key, NodeId, Tag, Ui,
	css::HighlightName,
};

use crate::Glyphs;

/// Text callback.
type OnText<A> = Rc<dyn Fn(&mut A, &str)>;
/// Number callback.
type OnNumber<A> = Rc<dyn Fn(&mut A, &i64)>;
/// Floating-point number callback.
type OnFloat<A> = Rc<dyn Fn(&mut A, &f64)>;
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
		if ui.has_class(self.root, "search") {
			ui.toggle_class(self.root, "has-text", !value.is_empty());
		}
	}

	/// Updates the optional live search status, if the field has one.
	pub fn set_status<A: 'static>(self, ui: &mut Ui<A>, status: &str) {
		for node in ui.children(self.root).to_vec() {
			if ui.has_class(node, "fld-status") {
				ui.set_text(node, status);
				break;
			}
		}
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
	/// Mono text, for code (SQL, expressions).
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
	icon: Option<AnyIcon>,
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
	let label = stencil_i18n::tr!("field.clear");
	ui.set_attr(clear, "title", label.clone());
	ui.set_attr(clear, "aria-label", label);
	ui.set_attr(clear, "tabindex", "-1");
	super::decorative_glyph(ui, |g| g.close, clear);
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

		/// Mono text, for code (SQL, expressions).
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
	/// Leading icon.
	icon:      Option<AnyIcon>,
	/// Whether a clear button shows while there is text.
	clearable: bool,
	/// Called with the text after every edit.
	on_input:  Option<OnText<A>>,
	/// Called with the text on ⏎.
	on_commit: Option<OnText<A>>,
}

impl<A: 'static> Default for TextField<A> {
	fn default() -> Self {
		Self {
			look:      Look::default(),
			icon:      None,
			clearable: false,
			on_input:  None,
			on_commit: None,
		}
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

	/// Shows `icon` (of any set) before the text.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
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
		let (root, input) = mount_field(ui, parent, &self.look, self.icon, "");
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
		if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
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
	/// Optional live count or status.
	status:    Option<String>,
	/// Called with the text after every edit.
	on_input:  Option<OnText<A>>,
	/// Called with the text on ⏎.
	on_commit: Option<OnText<A>>,
	/// Called on Esc while empty.
	on_escape: Option<OnEvent<A>>,
	/// Whether Escape is handled by the field rather than its host.
	escape:    bool,
}

impl<A: 'static> Default for SearchField<A> {
	fn default() -> Self {
		Self {
			look:      Look {
				placeholder: stencil_i18n::tr!("field.filter").into(),
				..Look::default()
			},
			keys:      None,
			status:    None,
			on_input:  None,
			on_commit: None,
			on_escape: None,
			escape:    true,
		}
	}
}

impl<A: 'static> SearchField<A> {
	look_setters!();

	/// Adds a live status slot, such as “3 of 12”; update with `set_status`.
	#[must_use]
	pub fn status(mut self, status: impl Into<String>) -> Self {
		self.status = Some(status.into());
		self
	}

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

	/// Leaves Escape to the surrounding control instead of clearing the field.
	#[must_use]
	pub const fn host_escape(mut self) -> Self {
		self.escape = false;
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
		let search = Glyphs::of(ui).search;
		let (root, input) = mount_field(ui, parent, &self.look, Some(search), "search");
		ui.set_attr(input, "type", "search");
		if let Some(keys) = self.keys {
			let kbd = ui.create(Tag::Span);
			ui.add_class(kbd, "kbd");
			ui.add_class(kbd, "fld-kbd");
			ui.set_attr(kbd, "aria-hidden", "true");
			ui.append_text(kbd, &keys);
			ui.append(root, kbd);
		}
		if let Some(status) = self.status {
			let slot = ui.create(Tag::Span);
			ui.add_class(slot, "fld-status");
			ui.set_attr(slot, "aria-live", "polite");
			ui.append_text(slot, &status);
			ui.append(root, slot);
		}
		let clear = Some(mount_clear(ui, root));
		let handle = FieldHandle { root, input, clear };
		let escape = if self.escape {
			self.on_escape.map_or(Escape::Clear, Escape::ClearThen)
		} else {
			Escape::Off
		};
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

/// Floating-point bounds, step and display precision for a number field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatRange {
	/// Smallest accepted value.
	pub min:       f64,
	/// Largest accepted value.
	pub max:       f64,
	/// Increment for one step.
	pub step:      f64,
	/// Digits displayed after the decimal point.
	pub precision: usize,
}

impl FloatRange {
	/// Parses a finite value within the configured bounds.
	pub fn parse(self, text: &str) -> Option<f64> {
		text
			.trim()
			.parse::<f64>()
			.ok()
			.filter(|value| value.is_finite() && *value >= self.min && *value <= self.max)
	}
}

/// Integer mode for a number field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntegerNumber;

/// Floating-point mode for a number field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FloatNumber;

/// A numeric field with a stepper; integer mode is the default, and
/// [`NumberField::float`] constructs the separate floating-point mode.
/// ↑↓ step (⇧ ten steps); invalid or out-of-range text reports nothing.
pub struct NumberField<A: 'static, M = IntegerNumber> {
	/// Shared options (value is the formatted initial number).
	look:      Look,
	/// Bounds and step.
	range:     NumberRange,
	/// Unit shown after the number (`ms`, `KiB`).
	unit:      Option<String>,
	/// Called with each new valid value.
	on_change: Option<OnNumber<A>>,
	/// Optional floating-point mode and callback.
	float:     Option<(FloatRange, OnFloat<A>)>,
	/// Whether edits report immediately rather than only steps.
	live:      bool,
	/// Whether the stepper buttons are visible.
	stepper:   bool,
	mode:      PhantomData<M>,
}

impl<A: 'static> Default for NumberField<A> {
	fn default() -> Self {
		Self {
			look:      Look { value: "0".into(), ..Look::default() },
			range:     NumberRange::default(),
			unit:      None,
			on_change: None,
			float:     None,
			live:      true,
			stepper:   true,
			mode:      PhantomData,
		}
	}
}

impl<A: 'static> NumberField<A> {
	/// Creates a floating-point field with bounds, step, precision and callback.
	#[must_use]
	pub fn float(
		value: f64,
		range: FloatRange,
		on_change: impl Fn(&mut A, &f64) + 'static,
	) -> NumberField<A, FloatNumber> {
		NumberField {
			look:      Look {
				value: format!("{value:.precision$}", precision = range.precision),
				..Look::default()
			},
			range:     NumberRange::default(),
			unit:      None,
			on_change: None,
			float:     Some((range, Rc::new(on_change))),
			live:      true,
			stepper:   true,
			mode:      PhantomData,
		}
	}

	/// Sets the initial value.
	#[must_use]
	pub fn number(mut self, value: i64) -> Self {
		self.look.value = value.to_string();
		self
	}

	/// Sets the bounds and step for an integer field.
	#[must_use]
	pub const fn range(mut self, range: NumberRange) -> Self {
		self.range = range;
		self
	}

	/// Sets the callback run with each new valid integer.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &i64) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

impl<A: 'static, M> NumberField<A, M> {
	/// Enables callbacks for typed edits; stepping always reports its new value.
	#[must_use]
	pub const fn live(mut self, live: bool) -> Self {
		self.live = live;
		self
	}

	/// Shows or hides the stepper buttons; arrow keys remain available.
	#[must_use]
	pub const fn stepper(mut self, stepper: bool) -> Self {
		self.stepper = stepper;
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

	/// Sets the unit shown after the number.
	#[must_use]
	pub fn unit(mut self, unit: impl Into<String>) -> Self {
		self.unit = Some(unit.into());
		self
	}
}

/// A mounted [`NumberField`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberHandle<M = IntegerNumber> {
	/// The field.
	pub field: FieldHandle,
	/// Integer bounds and step; float mode uses the configured `FloatRange`.
	pub range: NumberRange,
	mode:      PhantomData<M>,
}

impl<M: 'static> Handle for NumberHandle<M> {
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

impl NumberHandle<FloatNumber> {
	/// Returns the floating-point value in float mode.
	pub fn float<A: 'static>(self, ui: &Ui<A>) -> Option<f64> {
		ui.state::<FloatRange>(self.field.root)?
			.parse(ui.input_value(self.field.input))
	}

	/// Shows a floating-point value using the configured precision.
	pub fn set_float<A: 'static>(self, ui: &mut Ui<A>, value: f64) {
		if let Some(range) = ui.state::<FloatRange>(self.field.root).copied() {
			self
				.field
				.set_value(ui, &format!("{value:.precision$}", precision = range.precision));
			self.field.set_invalid(ui, false);
		}
	}
}

impl<A: HasUi, M: Clone + Copy + 'static> Component<A> for NumberField<A, M> {
	type Handle = NumberHandle<M>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NumberHandle<M> {
		let (root, input) = mount_field(ui, parent, &self.look, None, "num");
		ui.set_attr(
			input,
			"inputmode",
			if self.float.is_some() {
				"decimal"
			} else {
				"numeric"
			},
		);
		if let Some((range, _)) = &self.float {
			ui.set_state(root, *range);
		}
		if let Some(unit) = &self.unit {
			let u = ui.create(Tag::Span);
			ui.add_class(u, "fld-unit");
			ui.append_text(u, unit);
			ui.append(root, u);
		}
		let field = FieldHandle { root, input, clear: None };
		let handle = NumberHandle { field, range: self.range, mode: PhantomData };
		let steps = ui.create(Tag::Span);
		ui.add_class(steps, "fld-step");
		ui.append(root, steps);
		if !self.stepper {
			ui.set_attr(steps, "hidden", true);
		}
		let glyphs = Glyphs::of(ui);
		for (icon, label, dir) in [
			(glyphs.chev_up, stencil_i18n::tr!("field.increase"), 1),
			(glyphs.chev, stencil_i18n::tr!("field.decrease"), -1),
		] {
			let b = ui.create(Tag::Button);
			ui.set_attr(b, "aria-label", label);
			ui.set_attr(b, "tabindex", "-1");
			super::decorative_icon(ui, icon, b);
			ui.append(steps, b);
			ui.on(b, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
			let f = self.on_change.clone();
			let float = self.float.clone();
			ui.on(b, EventKind::Click, move |app: &mut A, ev: &mut Event| {
				let times = if ev.mods.shift { dir * 10 } else { dir };
				if let Some((range, callback)) = &float {
					nudge_float(app, handle.field, *range, times, callback);
				} else {
					nudge(app, handle.field, handle.range, times, f.as_ref());
				}
			});
		}
		let f = self.on_change.clone();
		let float = self.float.clone();
		let live = self.live;
		ui.on(input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = ui.input_value(input).to_owned();
			if let Some((range, callback)) = &float {
				let value = range.parse(&text);
				handle
					.field
					.set_invalid(ui, value.is_none() && !text.trim().is_empty());
				if live && let Some(value) = value {
					callback(app, &value);
				}
				return;
			}
			let value = handle.range.parse(&text);
			handle
				.field
				.set_invalid(ui, value.is_none() && !text.trim().is_empty());
			if live && let (Some(v), Some(f)) = (value, &f) {
				f(app, &v);
			}
		});
		let f = self.on_change;
		let float = self.float;
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			let dir = match ev.key {
				Some(Key::Up) => 1,
				Some(Key::Down) => -1,
				_ => return,
			};
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			ev.prevent();
			let times = if ev.mods.shift { dir * 10 } else { dir };
			if let Some((range, callback)) = &float {
				nudge_float(app, handle.field, *range, times, callback);
			} else {
				nudge(app, handle.field, handle.range, times, f.as_ref());
			}
		});
		handle.field.set_invalid(ui, self.look.invalid);
		handle.field.set_disabled(ui, self.look.disabled);
		handle
	}
}

/// Steps a floating-point field and reports the rounded displayed value.
fn nudge_float<A: HasUi>(
	app: &mut A,
	field: FieldHandle,
	range: FloatRange,
	times: i64,
	callback: &OnFloat<A>,
) {
	let ui = app.ui();
	if ui.has_class(field.root, "dis") || range.min > range.max {
		return;
	}
	let from = range
		.parse(ui.input_value(field.input))
		.unwrap_or_else(|| 0.0_f64.clamp(range.min, range.max));
	let times = if times < 0 { -1.0 } else { 1.0 } * if times.abs() == 10 { 10.0 } else { 1.0 };
	let value = (from + range.step * times).clamp(range.min, range.max);
	field.set_value(ui, &format!("{value:.precision$}", precision = range.precision));
	field.set_invalid(ui, false);
	if let Some(value) = range.parse(ui.input_value(field.input)) {
		callback(app, &value);
	}
}

/// Steps the field `times` steps from its value (from the lower bound, or
/// zero inside the bounds, when it holds none) and reports the result.
fn nudge<A: HasUi>(
	app: &mut A,
	field: FieldHandle,
	range: NumberRange,
	times: i64,
	f: Option<&OnNumber<A>>,
) {
	let ui = app.ui();
	if ui.has_class(field.root, "dis") {
		return;
	}
	let from = range
		.parse(ui.input_value(field.input))
		.unwrap_or_else(|| 0.clamp(range.min, range.max));
	let to = range.nudge(from, times);
	field.set_value(ui, &to.to_string());
	field.set_invalid(ui, false);
	if let Some(f) = f {
		f(app, &to);
	}
}

/// Atoms of a text field's value (its [`FieldBehavior`]).
///
/// Runs edited as one unit, such as a chat field's attachment tokens. The caret
/// steps over an atom, a selection takes it in whole, a deletion that reaches
/// into one removes all of it, and an edit splitting one turns it into plain
/// text. Each paints in its custom highlight: the `color` and
/// `background-color` of the field's `::highlight(<name>)` (the field's own
/// text color without one). Undo and redo bring atoms back with their text;
/// setting the value drops them.
#[derive(Debug, Default)]
pub struct Atoms {
	/// The atoms, sorted and disjoint.
	runs:        Vec<FieldHighlight>,
	/// Decorations supplied independently of atomic editing.
	decorations: Vec<FieldHighlight>,
	/// Combined paint ranges.
	highlights:  Vec<FieldHighlight>,
}

impl Atoms {
	/// Sets non-atomic highlights without changing the field's attachment atoms.
	pub fn decorate<A: 'static>(ui: &mut Ui<A>, node: NodeId, ranges: Vec<FieldHighlight>) {
		if ui.field_behavior::<Self>(node).is_none() {
			ui.set_field_behavior(node, Some(Box::new(Self::default())));
		}
		if let Some(atoms) = ui.field_behavior_mut::<Self>(node) {
			atoms.decorations = ranges;
			atoms.rebuild();
		}
		ui.mark_paint(node);
	}

	fn rebuild(&mut self) {
		self.highlights.clone_from(&self.runs);
		self.highlights.extend(self.decorations.iter().cloned());
		self.highlights.sort_by_key(|item| item.range.start);
	}

	/// Puts `atom` over the selection of text field `node` (ending any
	/// composition) as one unit in custom highlight `highlight`, giving the
	/// field [`Atoms`] unless it has them. A space keeps it apart from the
	/// text on either side; the caret lands after it. One undo step.
	pub fn insert<A: 'static>(ui: &mut Ui<A>, node: NodeId, atom: &str, highlight: &str) {
		// An input drops line breaks (a textarea keeps them).
		let textarea = ui.node(node).tag() == Some(Tag::Textarea);
		if atom.is_empty() || !textarea && atom.chars().all(|c| matches!(c, '\r' | '\n')) {
			return;
		}
		if ui.field_behavior::<Self>(node).is_none() {
			ui.set_field_behavior(node, Some(Box::new(Self::default())));
		}
		let input = ui.node(node).input();
		let (caret, anchor) = (input.caret(), input.anchor());
		let (from, to) = (caret.min(anchor), caret.max(anchor));
		let value = input.value();
		let lead = value[..from]
			.chars()
			.next_back()
			.is_some_and(|c| !c.is_whitespace());
		let trail = !value[to..].starts_with(char::is_whitespace);
		// The edit takes in the atoms the selection reaches into.
		let start = match ui.field_behavior::<Self>(node) {
			Some(atoms) if from < to => atoms.widen(value, from..to).start,
			_ => from,
		};
		let mut text = String::with_capacity(atom.len() + 2);
		if lead {
			text.push(' ');
		}
		text.push_str(atom);
		if trail {
			text.push(' ');
		}
		ui.insert_input_text(node, &text);
		let end = ui.node(node).input().caret() - usize::from(trail);
		let start = start + usize::from(lead);
		let Some(atoms) = ui.field_behavior_mut::<Self>(node) else {
			return;
		};
		let at = atoms.runs.partition_point(|a| a.range.end <= start);
		let highlight = HighlightName::new(highlight);
		atoms
			.runs
			.insert(at, FieldHighlight { range: start..end, highlight });
		atoms.rebuild();
	}

	/// The atoms of text field `node`, in order of their place in its
	/// value (none without [`Atoms`]).
	pub fn of<A: 'static>(ui: &Ui<A>, node: NodeId) -> &[FieldHighlight] {
		ui.field_behavior::<Self>(node)
			.map_or(&[][..], |atoms| &atoms.runs)
	}
}

impl FieldBehavior for Atoms {
	fn snap(&self, _value: &str, at: usize, forward: bool) -> usize {
		self
			.runs
			.iter()
			.map(|a| &a.range)
			.find(|a| a.start < at && at < a.end)
			.map_or(at, |a| if forward { a.end } else { a.start })
	}

	fn widen(&self, _value: &str, range: Range<usize>) -> Range<usize> {
		let Range { start: mut from, end: mut to } = range;
		// Sorted and disjoint: one pass reaches every atom the range touches.
		for FieldHighlight { range: atom, .. } in &self.runs {
			if atom.start < to && atom.end > from {
				from = from.min(atom.start);
				to = to.max(atom.end);
			}
		}
		from..to
	}

	fn edited(&mut self, from: usize, to: usize, inserted: usize) {
		self.runs.retain_mut(|FieldHighlight { range: atom, .. }| {
			if atom.end <= from {
				true
			} else if atom.start >= to {
				atom.start = atom.start - to + from + inserted;
				atom.end = atom.end - to + from + inserted;
				true
			} else {
				false
			}
		});
		self.decorations.clear();
		self.rebuild();
	}

	fn highlights(&self) -> &[FieldHighlight] {
		&self.highlights
	}

	fn save(&self) -> Option<Box<dyn Any + Send + Sync>> {
		if self.runs.is_empty() {
			return None;
		}
		Some(Box::new(self.runs.clone()))
	}

	fn restore(&mut self, saved: Option<Box<dyn Any + Send + Sync>>) {
		self.runs = saved
			.and_then(|saved| saved.downcast::<Vec<FieldHighlight>>().ok())
			.map_or_default(|atoms| *atoms);
		self.decorations.clear();
		self.rebuild();
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{EditCommand, HasUi, InputEvent, NodeId, Tag, Ui, css::HighlightName};

	use super::{Atoms, FloatRange, NumberRange};

	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// A focused `<input>`.
	fn field_app() -> (App, NodeId) {
		let mut app = App { ui: Ui::new() };
		let body = app.ui.body();
		let input = app.ui.create(Tag::Input);
		app.ui.append(body, input);
		app.ui.focus(input);
		(app, input)
	}

	fn command(app: &mut App, command: EditCommand) {
		Ui::handle_input(app, InputEvent::Command(command));
	}

	fn caret(app: &App, input: NodeId) -> (usize, usize) {
		let state = app.ui.node(input).input();
		(state.anchor(), state.caret())
	}

	#[test]
	fn atoms_are_spaced_stepped_over_and_deleted_whole() {
		let (mut app, input) = field_app();
		let atoms = |app: &App| -> Vec<(usize, usize)> {
			Atoms::of(&app.ui, input)
				.iter()
				.map(|a| (a.range.start, a.range.end))
				.collect()
		};
		Ui::handle_input(&mut app, InputEvent::Text("see".into()));
		Atoms::insert(&mut app.ui, input, "@#1", "ref");
		assert_eq!(app.ui.input_value(input), "see @#1 ", "a space keeps it apart on both sides");
		assert_eq!(atoms(&app), [(4, 7)]);
		Ui::handle_input(&mut app, InputEvent::Text("ok".into()));

		command(&mut app, EditCommand::MoveWordLeft { extend: false });
		command(&mut app, EditCommand::MoveLeft { extend: false });
		command(&mut app, EditCommand::MoveLeft { extend: false });
		assert_eq!(caret(&app, input), (4, 4), "the caret steps over the atom");
		command(&mut app, EditCommand::MoveRight { extend: true });
		assert_eq!(caret(&app, input), (4, 7), "a selection takes it in whole");
		command(&mut app, EditCommand::MoveRight { extend: false });

		command(&mut app, EditCommand::DeleteBackward);
		assert_eq!(app.ui.input_value(input), "see  ok", "one backspace removes all of it");
		assert!(Atoms::of(&app.ui, input).is_empty());
		command(&mut app, EditCommand::Undo);
		assert_eq!(app.ui.input_value(input), "see @#1 ok");
		assert_eq!(atoms(&app), [(4, 7)], "undo brings the atom back");

		// Text typed before it moves it along; an atom set at a space keeps it.
		command(&mut app, EditCommand::MoveDocStart { extend: false });
		Ui::handle_input(&mut app, InputEvent::Text("we ".into()));
		assert_eq!(atoms(&app), [(7, 10)]);
		command(&mut app, EditCommand::MoveDocEnd { extend: false });
		Atoms::insert(&mut app.ui, input, "@#2", "file");
		assert_eq!(app.ui.input_value(input), "we see @#1 ok @#2 ");
		assert_eq!(atoms(&app), [(7, 10), (14, 17)]);
		let highlights: Vec<_> = Atoms::of(&app.ui, input)
			.iter()
			.map(|a| a.highlight)
			.collect();
		let named = HighlightName::new;
		assert_eq!(highlights, [named("ref"), named("file")], "each atom keeps its highlight");
		app.ui.set_input_value(input, "plain");
		assert!(Atoms::of(&app.ui, input).is_empty(), "a new value has none");
	}

	#[test]
	fn float_range_rejects_non_finite_and_out_of_bounds() {
		let range = FloatRange { min: -1.0, max: 2.0, step: 0.1, precision: 2 };
		assert_eq!(range.parse(" 1.25 "), Some(1.25));
		assert_eq!(range.parse("NaN"), None);
		assert_eq!(range.parse("inf"), None);
		assert_eq!(range.parse("2.1"), None);
	}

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
