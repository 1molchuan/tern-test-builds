//! Color choosing: [`ColorPicker`], a glass popover with a palette tuned
//! to the current theme, a "none"/default swatch, recent colors and a hex
//! field; and [`ColorWell`], the button showing a color that opens it.
//! Colors are `#rrggbb` (or `#rrggbbaa`) strings; none is `None`.

use std::{marker::PhantomData, rc::Rc};

use stencil_math::Vec2;
use stencil_ui::{
	Component, Document, Event, EventKind, Handle, HasUi, Key, NodeId, Props, Tag, Ui,
	css::Property as P,
};

use crate::{Glyphs, Installed, Theme};

/// Pick callback: the chosen color, `None` for none / default.
type OnPick<A> = Rc<dyn Fn(&mut A, &Option<String>)>;
/// Close callback.
type OnClose<A> = Rc<dyn Fn(&mut A)>;

/// How a picker closed.
enum Outcome {
	/// Without a choice.
	Cancelled,
	/// With a color, or none (the theme's).
	Picked(Option<String>),
}

/// Swatches per palette row ([`Swatches`]).
pub const SWATCH_COLUMNS: usize = 9;

/// The light theme's palette: neutrals, strong hues (text, marks), mid
/// tints, soft tints (cell backgrounds).
const LIGHT: [[&str; SWATCH_COLUMNS]; 4] = [
	[
		"#000000", "#1b1c20", "#55575f", "#8a8c94", "#b3b5bb", "#d9dadd", "#ececea", "#f6f6f4",
		"#ffffff",
	],
	[
		"#e5484d", "#f76b15", "#d98a0b", "#2fae74", "#12a594", "#3d6fff", "#6e56cf", "#a86af4",
		"#d6409f",
	],
	[
		"#f2a5a7", "#fbb88a", "#f0c66d", "#8fd6b2", "#7fd3c7", "#9db6ff", "#b5a7ea", "#d3b4fa",
		"#ee9fcb",
	],
	[
		"#fde7e7", "#feeadd", "#fdf1d7", "#dff5ea", "#d9f4f0", "#e3ebff", "#ebe7fb", "#f2e9fd",
		"#fbe5f1",
	],
];

/// The dark theme's palette, tuned for a black page: neutrals, bright
/// hues, mid tones, deep tints (cell backgrounds).
const DARK: [[&str; SWATCH_COLUMNS]; 4] = [
	[
		"#ffffff", "#ededed", "#a1a1a1", "#757575", "#4f4f4f", "#2a2a2c", "#1c1c1e", "#111113",
		"#000000",
	],
	[
		"#ff6166", "#ff8b3e", "#f5a524", "#3ecf8e", "#2ec4b0", "#4f86ff", "#8e7cf0", "#b98cff",
		"#f065b5",
	],
	[
		"#a8383c", "#b35a20", "#a36d14", "#23845b", "#1e7f72", "#2f56b8", "#5a4aa8", "#7a4fb8",
		"#a3407a",
	],
	[
		"#3a1a1c", "#3a2414", "#392a10", "#10301f", "#0f2e2a", "#142449", "#221c40", "#2b1b40",
		"#3a1729",
	],
];

/// The [`ColorPicker`]'s palettes, one per theme, as rows of
/// [`SWATCH_COLUMNS`] `#rrggbb` swatches: a theme pack's
/// ([`crate::ThemePack::swatches`]), read at mount through [`Swatches::of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swatches {
	/// Under the light theme.
	pub light: &'static [[&'static str; SWATCH_COLUMNS]],
	/// Under the dark theme.
	pub dark:  &'static [[&'static str; SWATCH_COLUMNS]],
}

impl Swatches {
	/// Neutrals, strong hues, mid tints and soft tints, tuned per theme.
	pub const DEFAULT: Self = Self { light: &LIGHT, dark: &DARK };

	/// The palette for `theme`.
	#[must_use]
	pub const fn palette(&self, theme: Theme) -> &'static [[&'static str; SWATCH_COLUMNS]] {
		match theme {
			Theme::Light => self.light,
			Theme::Dark => self.dark,
		}
	}

	/// The swatches of the pack installed in `doc` ([`Installed`]), the
	/// defaults where none was.
	pub fn of(doc: &Document) -> &'static Self {
		doc.ext_ref::<Installed>()
			.map_or(&Self::DEFAULT, |i| i.swatches)
	}
}

/// `text` as a normalized lowercase `#rrggbb` / `#rrggbbaa` color: accepts
/// 3, 4, 6 or 8 hex digits with or without `#` (short forms expand).
pub fn parse_hex(text: &str) -> Option<String> {
	let digits = text.trim().trim_start_matches('#');
	if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
		return None;
	}
	let digits = digits.to_ascii_lowercase();
	match digits.len() {
		3 | 4 => Some(
			digits
				.chars()
				.flat_map(|c| [c, c])
				.fold(String::from("#"), |mut s, c| {
					s.push(c);
					s
				}),
		),
		6 | 8 => Some(format!("#{digits}")),
		_ => None,
	}
}

/// Puts `color` first in `recent` (once, any case), keeping at most `max`.
pub fn push_recent(recent: &mut Vec<String>, color: &str, max: usize) {
	recent.retain(|c| !c.eq_ignore_ascii_case(color));
	recent.insert(0, color.to_owned());
	recent.truncate(max);
}

/// How many recent colors the picker shows.
pub const RECENT_MAX: usize = SWATCH_COLUMNS;

/// Classes for the slots of an inline [`ColorSpectrum`]. Empty strings add no
/// class.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColorSpectrumClasses {
	/// Outer container.
	pub root:         &'static str,
	/// Swatch group.
	pub swatches:     &'static str,
	/// Spectrum field.
	pub field:        &'static str,
	/// Spectrum knob.
	pub knob:         &'static str,
	/// Recent colors group.
	pub recent:       &'static str,
	/// Recent colors label.
	pub recent_label: &'static str,
	/// Recent color buttons' container.
	pub chips:        &'static str,
}

/// Callback receiving a spectrum point as hue in degrees and HSL lightness.
type OnSpectrum<A> = Rc<dyn Fn(&mut A, &Vec2)>;

/// Inline swatch and recent-color slots around a two-dimensional HSL spectrum.
///
/// The application owns the swatches, recent colors and selection. Populate the
/// slots with [`ColorSpectrumHandle::swatch`], and synchronize the field with
/// [`ColorSpectrumHandle::set_point`]. Pointer drags preview until release;
/// cancellation restores the previous point. Arrow keys commit immediately.
pub struct ColorSpectrum<A: 'static> {
	classes:        ColorSpectrumClasses,
	root_role:      Option<String>,
	label:          String,
	swatches_label: String,
	field_label:    String,
	field_title:    Option<String>,
	recent_label:   String,
	recent_text:    String,
	on_preview:     Option<OnSpectrum<A>>,
	on_commit:      Option<OnSpectrum<A>>,
	on_cancel:      Option<OnClose<A>>,
}

impl<A: 'static> ColorSpectrum<A> {
	/// Creates an inline spectrum with caller-supplied slot classes.
	pub fn new(classes: ColorSpectrumClasses) -> Self {
		Self {
			classes,
			root_role: Some("dialog".into()),
			label: stencil_i18n::tr!("color.colors").into(),
			swatches_label: stencil_i18n::tr!("color.swatches").into(),
			field_label: stencil_i18n::tr!("color.custom").into(),
			field_title: Some(stencil_i18n::tr!(
				"color.custom_help",
				horizontal = "←→",
				vertical = "↑↓"
			)),
			recent_label: stencil_i18n::tr!("color.recent_colors").into(),
			recent_text: stencil_i18n::tr!("color.recent").into(),
			on_preview: None,
			on_commit: None,
			on_cancel: None,
		}
	}

	/// Overrides the root role; `None` leaves it without an explicit role.
	#[must_use]
	pub fn root_role(mut self, role: Option<&str>) -> Self {
		self.root_role = role.map(str::to_owned);
		self
	}

	/// Sets the accessible name of the root.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Sets the accessible name of the swatches group.
	#[must_use]
	pub fn swatches_label(mut self, label: impl Into<String>) -> Self {
		self.swatches_label = label.into();
		self
	}

	/// Sets the accessible name of the spectrum field.
	#[must_use]
	pub fn field_label(mut self, label: impl Into<String>) -> Self {
		self.field_label = label.into();
		self
	}

	/// Sets or removes the spectrum field's tooltip.
	#[must_use]
	pub fn field_title(mut self, title: Option<&str>) -> Self {
		self.field_title = title.map(str::to_owned);
		self
	}

	/// Sets the accessible name of the recent colors group.
	#[must_use]
	pub fn recent_label(mut self, label: impl Into<String>) -> Self {
		self.recent_label = label.into();
		self
	}

	/// Sets the visible recent colors heading.
	#[must_use]
	pub fn recent_text(mut self, text: impl Into<String>) -> Self {
		self.recent_text = text.into();
		self
	}

	/// Sets the callback for live pointer previews.
	#[must_use]
	pub fn on_preview(mut self, f: impl Fn(&mut A, &Vec2) + 'static) -> Self {
		self.on_preview = Some(Rc::new(f));
		self
	}

	/// Sets the callback for pointer release and keyboard commits.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &Vec2) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}

	/// Sets the callback for a cancelled pointer drag.
	#[must_use]
	pub fn on_cancel(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_cancel = Some(Rc::new(f));
		self
	}
}

/// Retained nodes and slot operations for an inline [`ColorSpectrum`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorSpectrumHandle {
	/// Outer container.
	pub root:         NodeId,
	/// Swatches group.
	pub swatches:     NodeId,
	/// Keyboard and pointer spectrum field.
	pub field:        NodeId,
	/// Spectrum knob.
	pub knob:         NodeId,
	/// Recent colors group.
	pub recent:       NodeId,
	/// Recent colors label.
	pub recent_label: NodeId,
	/// Recent color buttons' container.
	pub chips:        NodeId,
}

impl Handle for ColorSpectrumHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl ColorSpectrumHandle {
	/// Restores the last keyboard point without changing the displayed knob.
	pub fn seed_point<A: 'static>(self, ui: &mut Ui<A>, point: Vec2) {
		if let Some(s) = ui.state_mut::<SpectrumState<A>>(self.root) {
			s.point = Some(point);
		}
	}

	/// Shows a point, or hides the knob while retaining the last keyboard point.
	pub fn set_point<A: 'static>(self, ui: &mut Ui<A>, point: Option<Vec2>) {
		if let Some(s) = ui.state_mut::<SpectrumState<A>>(self.root) {
			s.shown = point;
			if point.is_some() {
				s.point = point;
			}
		}
		show_spectrum(ui, self, point);
	}

	/// Marks whether the recent slot is empty, retaining its layout space.
	pub fn set_recent_empty<A: 'static>(self, ui: &mut Ui<A>, empty: bool) {
		ui.toggle_class(self.recent, "empty", empty);
		ui.set_attr(self.recent, "aria-hidden", if empty { "true" } else { "false" });
	}

	/// Appends a radio swatch with a CSS background and application-owned
	/// action.
	pub fn swatch<A: 'static>(
		self,
		ui: &mut Ui<A>,
		parent: NodeId,
		label: &str,
		background: &str,
		button_class: &str,
		chip_class: &str,
		action: impl Fn(&mut A) + 'static,
	) -> NodeId {
		let button = ui.create(Tag::Button);
		spectrum_class(ui, button, button_class);
		ui.set_attr(button, "role", "radio");
		ui.set_attr(button, "aria-label", label.to_owned());
		ui.set_attr(button, "title", label.to_owned());
		ui.set_attr(button, "aria-checked", "false");
		let chip = ui.create(Tag::Span);
		spectrum_class(ui, chip, chip_class);
		ui.set_style(chip, format!("background:{background}"));
		ui.append(button, chip);
		ui.append(parent, button);
		ui.on(button, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.keep_focus());
		ui.on(button, EventKind::Click, move |app: &mut A, _: &mut Event| action(app));
		button
	}

	/// Updates a swatch's `on` class and radio selection state.
	pub fn select<A: 'static>(self, ui: &mut Ui<A>, node: NodeId, selected: bool) {
		ui.toggle_class(node, "on", selected);
		ui.set_attr(node, "aria-pressed", if selected { "true" } else { "false" });
		ui.set_attr(node, "aria-checked", if selected { "true" } else { "false" });
	}
}

struct SpectrumState<A: 'static> {
	point:        Option<Vec2>,
	shown:        Option<Vec2>,
	before:       Option<Vec2>,
	before_point: Option<Vec2>,
	dragging:     bool,
	on_preview:   Option<OnSpectrum<A>>,
	on_commit:    Option<OnSpectrum<A>>,
	on_cancel:    Option<OnClose<A>>,
}

/// Adds a class only when supplied.
fn spectrum_class<A: 'static>(ui: &mut Ui<A>, node: NodeId, class: &str) {
	for name in class.split_whitespace() {
		ui.add_class(node, name);
	}
}

/// Shows the field's current hue and lightness.
fn show_spectrum<A: 'static>(ui: &mut Ui<A>, handle: ColorSpectrumHandle, point: Option<Vec2>) {
	if let Some(Vec2 { x: h, y: l }) = point {
		let color = spectrum_hex(h, l);
		let x = h / 360.0 * 100.0;
		let y = (0.92 - l) / 0.84 * 100.0;
		ui.set_attr(handle.knob, "hidden", false);
		ui.set_style(handle.knob, format!("left:{x:.2}%;top:{y:.2}%;background:{color}"));
		ui.set_attr(handle.field, "aria-valuetext", color);
	} else {
		ui.set_attr(handle.knob, "hidden", true);
		ui.set_attr(handle.field, "aria-valuetext", stencil_i18n::tr!("color.none"));
	}
}

/// Converts a fully saturated HSL point to CSS hex.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "HSL sectors and rounded color channels are converted to bytes"
)]
fn spectrum_hex(h: f32, l: f32) -> String {
	let h = h.rem_euclid(360.0) / 60.0;
	let c = 1.0 - (2.0 * l - 1.0).abs();
	let x = c * (1.0 - (h % 2.0 - 1.0).abs());
	let (r, g, b) = match h as u8 {
		0 => (c, x, 0.0),
		1 => (x, c, 0.0),
		2 => (0.0, c, x),
		3 => (0.0, x, c),
		4 => (x, 0.0, c),
		_ => (c, 0.0, x),
	};
	let m = l - c / 2.0;
	let byte = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
	format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
}

/// Updates the point from a pointer event and dispatches preview or commit.
fn spectrum_pointer<A: HasUi>(app: &mut A, handle: ColorSpectrumHandle, ev: &mut Event, phase: u8) {
	let ui = app.ui();
	let Some(s) = ui.state_mut::<SpectrumState<A>>(handle.root) else {
		return;
	};
	if phase == 0 {
		s.before = s.shown;
		s.before_point = s.point;
		s.dragging = true;
	} else if !s.dragging {
		return;
	}
	ev.stop();
	if phase == 0 {
		ev.keep_focus();
		ui.set_pointer_capture(handle.field);
	}
	let r = ui.rect(handle.field);
	let x = ((ev.x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
	let y = ((ev.y - r.y) / r.h.max(1.0)).clamp(0.0, 1.0);
	let point = Vec2::new(x * 360.0, 0.92 - 0.84 * y);
	let s = ui.state_mut::<SpectrumState<A>>(handle.root).unwrap();
	s.point = Some(point);
	s.shown = Some(point);
	let callback = if phase == 2 {
		s.dragging = false;
		s.on_commit.clone()
	} else {
		s.on_preview.clone()
	};
	show_spectrum(ui, handle, Some(point));
	if phase == 2 {
		ui.release_pointer_capture();
	}
	if let Some(f) = callback {
		f(app, &point);
	}
}

impl<A: HasUi> Component<A> for ColorSpectrum<A> {
	type Handle = ColorSpectrumHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ColorSpectrumHandle {
		let root = ui.create(Tag::Div);
		spectrum_class(ui, root, self.classes.root);
		if let Some(role) = self.root_role {
			ui.set_attr(root, "role", role);
		}
		ui.set_attr(root, "aria-label", self.label);
		ui.append(parent, root);
		let swatches = ui.create(Tag::Div);
		spectrum_class(ui, swatches, self.classes.swatches);
		ui.set_attr(swatches, "role", "radiogroup");
		ui.set_attr(swatches, "aria-label", self.swatches_label);
		ui.append(root, swatches);
		let field = ui.create(Tag::Div);
		spectrum_class(ui, field, self.classes.field);
		ui.set_attr(field, "role", "slider");
		ui.set_attr(field, "tabindex", "0");
		ui.set_attr(field, "aria-label", self.field_label);
		if let Some(title) = self.field_title {
			ui.set_attr(field, "title", title);
		}
		ui.append(root, field);
		let knob = ui.create(Tag::Span);
		spectrum_class(ui, knob, self.classes.knob);
		ui.append(field, knob);
		let recent = ui.create(Tag::Div);
		spectrum_class(ui, recent, self.classes.recent);
		ui.set_attr(recent, "role", "radiogroup");
		ui.set_attr(recent, "aria-label", self.recent_label);
		ui.append(root, recent);
		let recent_label = ui.create(Tag::Span);
		spectrum_class(ui, recent_label, self.classes.recent_label);
		ui.append_text(recent_label, &self.recent_text);
		ui.append(recent, recent_label);
		let chips = ui.create(Tag::Div);
		spectrum_class(ui, chips, self.classes.chips);
		ui.append(recent, chips);
		let handle = ColorSpectrumHandle { root, swatches, field, knob, recent, recent_label, chips };
		ui.set_state(root, SpectrumState {
			point:        None,
			shown:        None,
			before:       None,
			before_point: None,
			dragging:     false,
			on_preview:   self.on_preview,
			on_commit:    self.on_commit,
			on_cancel:    self.on_cancel,
		});
		handle.set_point(ui, None);
		handle.set_recent_empty(ui, true);
		ui.on(field, EventKind::PointerDown, move |app: &mut A, ev| {
			spectrum_pointer(app, handle, ev, 0);
		});
		ui.on(field, EventKind::PointerMove, move |app: &mut A, ev| {
			spectrum_pointer(app, handle, ev, 1);
		});
		ui.on(field, EventKind::PointerUp, move |app: &mut A, ev| {
			spectrum_pointer(app, handle, ev, 2);
		});
		ui.on(field, EventKind::PointerCancel, move |app: &mut A, ev: &mut Event| {
			let ui = app.ui();
			let Some(s) = ui.state_mut::<SpectrumState<A>>(root) else {
				return;
			};
			if !s.dragging {
				return;
			}
			s.dragging = false;
			s.point = s.before_point;
			s.shown = s.before;
			let (point, callback) = (s.shown, s.on_cancel.clone());
			ev.stop();
			show_spectrum(ui, handle, point);
			ui.release_pointer_capture();
			if let Some(f) = callback {
				f(app);
			}
		});
		ui.on(field, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			let step = match ev.key {
				Some(Key::Left) => Vec2::new(-6.0, 0.0),
				Some(Key::Right) => Vec2::new(6.0, 0.0),
				Some(Key::Up) => Vec2::new(0.0, 0.04),
				Some(Key::Down) => Vec2::new(0.0, -0.04),
				_ => return,
			};
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			let Some(s) = ui.state_mut::<SpectrumState<A>>(root) else {
				return;
			};
			let Vec2 { x: h, y: l } = s.point.unwrap_or(Vec2::new(210.0, 0.5));
			let point = Vec2::new((h + step.x).rem_euclid(360.0), (l + step.y).clamp(0.08, 0.92));
			s.point = Some(point);
			s.shown = Some(point);
			let callback = s.on_commit.clone();
			show_spectrum(ui, handle, Some(point));
			if let Some(f) = callback {
				f(app, &point);
			}
		});
		handle
	}
}

/// A color popover: [`ColorPicker::open`] / [`ColorPicker::open_below`].
///
/// Keys: arrows move between swatches (rows keep the column), ⏎/Space
/// choose, Tab reaches the hex field (⏎ there applies a valid color), Esc
/// closes. Input outside it and its anchor ([`Ui::light_dismiss`]) or focus
/// leaving it closes it.
#[derive(Props)]
pub struct ColorPicker<A: 'static> {
	/// Sets the current color (marked in the palette, filled in the field).
	#[prop(option)]
	value:    Option<String>,
	/// Offers a "none" swatch labeled with this (`"Default"`, `"No color"`)
	/// that picks `None`.
	#[prop(into)]
	none:     Option<String>,
	/// Sets the recent colors (newest first; the app keeps them).
	recent:   Vec<String>,
	/// Sets the callback run with the choice; the picker has closed.
	#[prop(skip)]
	on_pick:  Option<OnPick<A>>,
	/// Sets the callback run when it closed without a pick (Esc, input or
	/// focus elsewhere).
	#[prop(skip)]
	on_close: Option<OnClose<A>>,
	/// The control it opened under ([`ColorPicker::open_below`]), whose
	/// own toggle closes it.
	#[prop(skip)]
	invoker:  Option<NodeId>,
}

impl<A: 'static> ColorPicker<A> {
	/// Creates an inline spectrum layout with application-owned color slots.
	pub fn spectrum(classes: ColorSpectrumClasses) -> ColorSpectrum<A> {
		ColorSpectrum::new(classes)
	}

	/// Sets the callback run with the choice; the picker has closed.
	#[must_use]
	pub fn on_pick(mut self, f: impl Fn(&mut A, &Option<String>) + 'static) -> Self {
		self.on_pick = Some(Rc::new(f));
		self
	}

	/// Sets the callback run when the picker closed without a pick.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}
}

/// A mounted [`ColorPicker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorPickerHandle {
	/// The `.pop.cp` popover.
	pub root:    NodeId,
	/// Where focus was when it opened.
	pub restore: Option<NodeId>,
}

impl Handle for ColorPickerHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl ColorPickerHandle {
	/// Removes the popover (no-op when closed), giving focus back.
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		if !ui.contains(self.root) {
			return;
		}
		let inside = ui
			.focused()
			.is_none_or(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root));
		ui.remove(self.root);
		if inside && let Some(r) = self.restore.filter(|&r| ui.contains(r)) {
			ui.focus(r);
		}
	}

	/// Whether it is still mounted.
	pub fn is_open<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.contains(self.root)
	}
}

/// An open picker's live state, on its popover.
struct PickerState<A: 'static> {
	/// The popover.
	handle:   ColorPickerHandle,
	/// Swatch rows for arrow keys.
	rows:     Vec<Vec<NodeId>>,
	/// Pick callback.
	on_pick:  Option<OnPick<A>>,
	/// Close callback.
	on_close: Option<OnClose<A>>,
	/// Set once a pick closed it (focus-out after that is not a cancel).
	done:     bool,
}

/// Closes the picker on popover `root` with `pick`.
fn finish<A: HasUi>(app: &mut A, root: NodeId, pick: Outcome) {
	let ui = app.ui();
	let Some(s) = ui.state_mut::<PickerState<A>>(root) else {
		return;
	};
	if std::mem::replace(&mut s.done, true) {
		return;
	}
	let (handle, on_pick, on_close) = (s.handle, s.on_pick.clone(), s.on_close.clone());
	handle.close(ui);
	match pick {
		Outcome::Picked(color) => {
			if let Some(f) = on_pick {
				f(app, &color);
			}
		},
		Outcome::Cancelled => {
			if let Some(f) = on_close {
				f(app);
			}
		},
	}
}

impl<A: HasUi> ColorPicker<A> {
	/// Opens the picker under `<body>` at viewport (`x`, `y`), focused on
	/// the current color's swatch (else the first).
	pub fn open(self, ui: &mut Ui<A>, x: f32, y: f32) -> ColorPickerHandle {
		let restore = ui.focused();
		let invoker = self.invoker;
		let root = ui.create(Tag::Div);
		ui.add_class(root, "pop");
		ui.add_class(root, "cp");
		ui.set_attr(root, "role", "dialog");
		ui.set_attr(root, "aria-label", stencil_i18n::tr!("color.picker"));
		ui.set_attr(root, "tabindex", "-1");
		let body = ui.body();
		ui.append(body, root);
		put(ui, root, x, y);
		let handle = ColorPickerHandle { root, restore };
		let current = self.value.as_deref().and_then(parse_hex);
		let mut rows: Vec<Vec<NodeId>> = Vec::new();
		let mut picks: Vec<(NodeId, Option<String>)> = Vec::new();
		let mut focus = None;

		if let Some(label) = &self.none {
			let b = ui.create(Tag::Button);
			ui.add_class(b, "cp-none");
			ui.toggle_class(b, "on", current.is_none());
			ui.set_attr(b, "aria-pressed", if current.is_none() { "true" } else { "false" });
			let sw = ui.create(Tag::Span);
			ui.add_class(sw, "cp-sw");
			ui.add_class(sw, "none");
			ui.set_attr(sw, "aria-hidden", "true");
			ui.append(b, sw);
			ui.append_text(b, label);
			ui.append(root, b);
			rows.push(vec![b]);
			picks.push((b, None));
			if current.is_none() {
				focus = Some(b);
			}
		}
		let grid = ui.create(Tag::Div);
		ui.add_class(grid, "cp-grid");
		ui.append(root, grid);
		for row in Swatches::of(ui).palette(Theme::current(ui)) {
			let line = ui.create(Tag::Div);
			ui.add_class(line, "cp-row");
			ui.append(grid, line);
			let mut nodes = Vec::new();
			for &hex in row {
				let b = swatch(ui, line, hex, current.as_deref());
				if current.as_deref() == Some(hex) {
					focus = Some(b);
				}
				nodes.push(b);
				picks.push((b, Some(hex.to_owned())));
			}
			rows.push(nodes);
		}
		let recent: Vec<String> = self
			.recent
			.iter()
			.filter_map(|c| parse_hex(c))
			.take(RECENT_MAX)
			.collect();
		if !recent.is_empty() {
			let t = ui.create(Tag::Div);
			ui.add_class(t, "cp-sec");
			ui.append_text(t, &stencil_i18n::tr!("color.recent"));
			ui.append(root, t);
			let line = ui.create(Tag::Div);
			ui.add_class(line, "cp-row");
			ui.append(root, line);
			let mut nodes = Vec::new();
			for hex in recent {
				let b = swatch(ui, line, &hex, current.as_deref());
				if focus.is_none() && current.as_deref() == Some(hex.as_str()) {
					focus = Some(b);
				}
				nodes.push(b);
				picks.push((b, Some(hex)));
			}
			rows.push(nodes);
		}
		let hexrow = ui.create(Tag::Div);
		ui.add_class(hexrow, "cp-hex");
		ui.append(root, hexrow);
		let prev = ui.create(Tag::Span);
		ui.add_class(prev, "cp-prev");
		ui.set_attr(prev, "aria-hidden", "true");
		ui.append(hexrow, prev);
		let field = Component::mount(
			super::TextField::<A>::default()
				.label(stencil_i18n::tr!("color.hex"))
				.placeholder("#rrggbb")
				.sm(true)
				.value(current.clone().unwrap_or_default()),
			ui,
			hexrow,
		);
		set_preview(ui, prev, current.as_deref());

		let first = rows.first().and_then(|r| r.first().copied());
		ui.set_state(root, PickerState {
			handle,
			rows,
			on_pick: self.on_pick,
			on_close: self.on_close,
			done: false,
		});
		for (node, color) in picks {
			ui.on(node, EventKind::Click, move |app: &mut A, ev: &mut Event| {
				ev.stop();
				finish(app, root, Outcome::Picked(color.clone()));
			});
		}
		let input = field.input;
		ui.on(input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = field.value(ui);
			let parsed = parse_hex(&text);
			field.set_invalid(ui, parsed.is_none() && !text.trim().is_empty());
			if let Some(c) = parsed {
				set_preview(ui, prev, Some(&c));
			}
		});
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.key != Some(Key::Enter) {
				return;
			}
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			match parse_hex(&field.value(ui)) {
				Some(c) => finish(app, root, Outcome::Picked(Some(c))),
				None => field.set_invalid(ui, true),
			}
		});
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let Some(key) = ev.key else {
				return;
			};
			if key == Key::Escape {
				ev.prevent();
				ev.stop();
				finish(app, root, Outcome::Cancelled);
				return;
			}
			let ui = app.ui();
			let Some(s) = ui.state::<PickerState<A>>(root) else {
				return;
			};
			let Some(at) = ui.focused().and_then(|f| locate(&s.rows, f)) else {
				return;
			};
			if let Some(next) = arrow(&s.rows, at, key) {
				let to = s.rows[next.0][next.1];
				ev.prevent();
				ev.stop();
				ui.focus(to);
			}
		});
		ui.light_dismiss(root, invoker, move |app: &mut A| finish(app, root, Outcome::Cancelled));
		// Focus moving elsewhere without a press (Tab out) closes it too;
		// focus going back where it was or to the anchor is its own closing
		// or the anchor's toggle.
		ui.on(root, EventKind::FocusOut, move |app: &mut A, _| {
			let ui = app.ui();
			if !ui.contains(root) {
				return;
			}
			let stays = ui.focused().is_some_and(|to| {
				Some(to) == restore
					|| ui
						.inclusive_ancestors(to)
						.any(|a| a == root || Some(a) == invoker)
			});
			if !stays {
				finish(app, root, Outcome::Cancelled);
			}
		});
		ui.on(root, EventKind::Click, |_: &mut A, ev: &mut Event| ev.stop());
		ui.focus(focus.or(first).unwrap_or(root));
		handle
	}

	/// Opens the picker under `anchor` (above it without room), kept in the
	/// viewport.
	pub fn open_below(mut self, ui: &mut Ui<A>, anchor: NodeId) -> ColorPickerHandle {
		self.invoker = Some(anchor);
		let r = ui.rect(anchor);
		let handle = self.open(ui, r.x, r.y + r.h + 4.0);
		ui.rect(handle.root);
		let stencil_ui::gfx::Size { w, h } = ui.box_size(handle.root);
		let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
		let left = r.x.min(vw - w - 8.0).max(8.0);
		let below = r.y + r.h + 4.0;
		let top = if below + h > vh - 8.0 && r.y - 4.0 - h >= 8.0 {
			r.y - 4.0 - h
		} else {
			below
		};
		put(ui, handle.root, left, top);
		handle
	}
}

/// Moves `pop` to viewport (`left`, `top`): its own px, which an app's
/// `zoom` on popovers multiplies, are those over the zoom.
fn put<A: 'static>(ui: &mut Ui<A>, pop: NodeId, left: f32, top: f32) {
	let z = ui.current_zoom(pop);
	ui.style(pop).set(P::Left, left / z).set(P::Top, top / z);
}

/// Appends a swatch button for `hex` to `parent` (`.on` when current).
fn swatch<A: 'static>(ui: &mut Ui<A>, parent: NodeId, hex: &str, current: Option<&str>) -> NodeId {
	let b = ui.create(Tag::Button);
	ui.add_class(b, "cp-sw");
	ui.style(b).var("--c", hex);
	ui.set_attr(b, "aria-label", hex.to_owned());
	ui.set_attr(b, "title", hex.to_owned());
	let on = current == Some(hex);
	ui.toggle_class(b, "on", on);
	ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
	ui.append(parent, b);
	b
}

/// Paints the hex row's preview chip.
fn set_preview<A: 'static>(ui: &mut Ui<A>, prev: NodeId, color: Option<&str>) {
	match color {
		Some(c) => {
			ui.style(prev).var("--c", c);
			ui.remove_class(prev, "none");
		},
		None => ui.add_class(prev, "none"),
	}
}

/// Where `node` sits in `rows`.
fn locate(rows: &[Vec<NodeId>], node: NodeId) -> Option<(usize, usize)> {
	rows
		.iter()
		.enumerate()
		.find_map(|(r, row)| row.iter().position(|&n| n == node).map(|c| (r, c)))
}

/// The swatch an arrow key moves to from `at`: ←→ along the row (wrapping
/// into the neighbor rows), ↑↓ to the row above/below at the same column
/// (clamped to its length). `None` for other keys and past the edges.
fn arrow(rows: &[Vec<NodeId>], at: (usize, usize), key: Key) -> Option<(usize, usize)> {
	let (r, c) = at;
	match key {
		Key::Right if c + 1 < rows[r].len() => Some((r, c + 1)),
		Key::Right if r + 1 < rows.len() => Some((r + 1, 0)),
		Key::Left if c > 0 => Some((r, c - 1)),
		Key::Left if r > 0 => Some((r - 1, rows[r - 1].len() - 1)),
		Key::Down if r + 1 < rows.len() => Some((r + 1, c.min(rows[r + 1].len() - 1))),
		Key::Up if r > 0 => Some((r - 1, c.min(rows[r - 1].len() - 1))),
		_ => None,
	}
}

/// Pick-or-clear callback of a [`ColorWell`].
type OnChange<A> = Rc<dyn Fn(&mut A, &Option<String>)>;

/// A button showing a color (swatch + hex, or the none label) that
/// opens a [`ColorPicker`] under itself; picks update it and the recent
/// colors it keeps.
#[derive(Props)]
pub struct ColorWell<A: 'static> {
	/// Sets the color.
	#[prop(option)]
	value:     Option<String>,
	/// Allows no color, shown and offered as this label (`None`: a color is
	/// required).
	#[prop(into)]
	none:      Option<String>,
	/// Names the well (`"Text color"`).
	#[prop(into)]
	label:     Option<String>,
	/// Sets the recent colors, shared by the app's wells if it passes the
	/// same list.
	recent:    Vec<String>,
	/// Sets the callback run with the picked color.
	#[prop(skip)]
	on_change: Option<OnChange<A>>,
}

impl<A: 'static> ColorWell<A> {
	/// Sets the callback run with the picked color.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &Option<String>) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// A [`ColorWell`]'s live state, on its `.cw` button.
struct WellState<A: 'static> {
	/// Its swatch.
	chip:      NodeId,
	/// Its text node.
	text:      NodeId,
	/// The color.
	value:     Option<String>,
	/// The none label.
	none:      Option<String>,
	/// Recent colors.
	recent:    Vec<String>,
	/// The open picker.
	open:      Option<ColorPickerHandle>,
	/// A press on the well closed the picker: the click must not reopen it.
	toggled:   bool,
	/// Change callback.
	on_change: Option<OnChange<A>>,
}

/// A mounted [`ColorWell`]: its `.cw` button, whose state it reads.
pub struct ColorWellHandle<A: 'static> {
	/// The `.cw` button.
	root:   NodeId,
	/// The state's type.
	marker: PhantomData<fn() -> A>,
}

impl<A: 'static> Clone for ColorWellHandle<A> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<A: 'static> Copy for ColorWellHandle<A> {}

impl<A: 'static> Handle for ColorWellHandle<A> {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: HasUi> ColorWellHandle<A> {
	/// The color.
	pub fn value(self, ui: &Ui<A>) -> Option<String> {
		ui.state::<WellState<A>>(self.root)
			.and_then(|s| s.value.clone())
	}

	/// Shows `value` (no callback runs).
	pub fn set_value(self, ui: &mut Ui<A>, value: Option<String>) {
		if let Some(s) = ui.state_mut::<WellState<A>>(self.root) {
			s.value = value;
		}
		render_well(ui, self.root);
	}

	/// The recent colors (newest first), to persist.
	pub fn recent(self, ui: &Ui<A>) -> Vec<String> {
		ui.state::<WellState<A>>(self.root)
			.map_or_default(|s| s.recent.clone())
	}

	/// Replaces the recent colors.
	pub fn set_recent(self, ui: &mut Ui<A>, recent: Vec<String>) {
		if let Some(s) = ui.state_mut::<WellState<A>>(self.root) {
			s.recent = recent;
		}
	}
}

/// Shows the color of the well `root`.
fn render_well<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	let Some(s) = ui.state::<WellState<A>>(root) else {
		return;
	};
	let (chip, text) = (s.chip, s.text);
	let empty = s.value.is_none();
	let label = s
		.value
		.as_deref()
		.or(s.none.as_deref())
		.unwrap_or("")
		.to_owned();
	if empty {
		ui.add_class(chip, "none");
	} else {
		ui.style(chip).var("--c", &label);
		ui.remove_class(chip, "none");
	}
	ui.set_text(text, &label);
	ui.toggle_class(root, "empty", empty);
}

impl<A: HasUi> Component<A> for ColorWell<A> {
	type Handle = ColorWellHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ColorWellHandle<A> {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "cw");
		ui.set_attr(root, "aria-haspopup", "dialog");
		if let Some(l) = &self.label {
			ui.set_attr(root, "aria-label", l.clone());
			ui.set_attr(root, "title", l.clone());
		}
		let chip = ui.create(Tag::Span);
		ui.add_class(chip, "cp-sw");
		ui.set_attr(chip, "aria-hidden", "true");
		ui.append(root, chip);
		let t = ui.create(Tag::Span);
		ui.add_class(t, "v");
		let text = ui.append_text(t, "");
		ui.append(root, t);
		let chev = Glyphs::of(ui).chev;
		super::decorative_icon(ui, chev, root);
		ui.append(parent, root);
		ui.set_state(root, WellState {
			chip,
			text,
			value: self.value.as_deref().and_then(parse_hex),
			none: self.none,
			recent: self.recent,
			open: None,
			toggled: false,
			on_change: self.on_change,
		});
		render_well(ui, root);
		ui.on(root, EventKind::PointerDown, move |app: &mut A, _| {
			let ui = app.ui();
			let open = ui
				.state_mut::<WellState<A>>(root)
				.and_then(|s| s.open.take());
			let open = open.filter(|p| p.is_open(ui));
			if let Some(s) = ui.state_mut::<WellState<A>>(root) {
				s.toggled = open.is_some();
			}
			if let Some(p) = open {
				p.close(ui);
			}
		});
		ui.on(root, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let ui = app.ui();
			let Some(s) = ui.state_mut::<WellState<A>>(root) else {
				return;
			};
			if std::mem::take(&mut s.toggled) {
				return;
			}
			let mut picker = ColorPicker::default()
				.value(s.value.clone())
				.recent(s.recent.clone());
			if let Some(n) = &s.none {
				picker = picker.none(n.clone());
			}
			picker = picker.on_pick(move |app: &mut A, color: &Option<String>| {
				let ui = app.ui();
				let Some(s) = ui.state_mut::<WellState<A>>(root) else {
					return;
				};
				s.open = None;
				if let Some(c) = color {
					push_recent(&mut s.recent, c, RECENT_MAX);
				}
				s.value.clone_from(color);
				let on_change = s.on_change.clone();
				render_well(ui, root);
				if let Some(f) = on_change {
					f(app, color);
				}
			});
			picker = picker.on_close(move |app: &mut A| {
				if let Some(s) = app.ui().state_mut::<WellState<A>>(root) {
					s.open = None;
				}
			});
			let handle = picker.open_below(ui, root);
			if let Some(s) = ui.state_mut::<WellState<A>>(root) {
				s.open = Some(handle);
			}
		});
		ColorWellHandle { root, marker: PhantomData }
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Key, Tag, Ui};

	use super::{arrow, parse_hex, push_recent};

	#[test]
	fn hex_normalizes_short_and_long_forms() {
		assert_eq!(parse_hex("#ABC").as_deref(), Some("#aabbcc"));
		assert_eq!(parse_hex(" 3d6fff ").as_deref(), Some("#3d6fff"));
		assert_eq!(parse_hex("#3d6fff80").as_deref(), Some("#3d6fff80"));
		assert_eq!(parse_hex("f0a8").as_deref(), Some("#ff00aa88"));
		assert_eq!(parse_hex("#12345"), None);
		assert_eq!(parse_hex("#ggg"), None);
		assert_eq!(parse_hex(""), None);
	}

	#[test]
	fn recent_keeps_one_of_each_newest_first() {
		let mut r = vec!["#111111".to_owned(), "#222222".to_owned(), "#333333".to_owned()];
		push_recent(&mut r, "#222222", 3);
		assert_eq!(r, ["#222222", "#111111", "#333333"]);
		push_recent(&mut r, "#444444", 3);
		assert_eq!(r, ["#444444", "#222222", "#111111"]);
	}

	#[test]
	fn arrows_keep_the_column_and_clamp_short_rows() {
		let mut ui = Ui::<()>::new();
		let mut n = || ui.create(Tag::Div);
		let rows = vec![vec![n()], vec![n(), n(), n()], vec![n(), n()]];
		assert_eq!(arrow(&rows, (0, 0), Key::Down), Some((1, 0)));
		assert_eq!(arrow(&rows, (1, 2), Key::Down), Some((2, 1)));
		assert_eq!(arrow(&rows, (1, 2), Key::Right), Some((2, 0)));
		assert_eq!(arrow(&rows, (1, 0), Key::Left), Some((0, 0)));
		assert_eq!(arrow(&rows, (2, 1), Key::Down), None);
		assert_eq!(arrow(&rows, (0, 0), Key::Up), None);
	}
}
