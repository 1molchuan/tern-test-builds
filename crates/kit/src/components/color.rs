//! Color choosing: [`ColorPicker`], a glass popover with a palette tuned
//! to the current theme, a "none"/default swatch, recent colors and a hex
//! field; and [`ColorWell`], the button showing a color that opens it.
//! Colors are `#rrggbb` (or `#rrggbbaa`) strings; none is `None`.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui, css::Property as P,
};

use crate::Theme;

/// Pick callback: the chosen color, `None` for none / default.
type OnPick<A> = Rc<dyn Fn(&mut A, Option<String>)>;
/// Close callback.
type OnClose<A> = Rc<dyn Fn(&mut A)>;

/// How a picker closed.
enum Outcome {
	/// Without a choice.
	Cancelled,
	/// With a color, or none (the theme's).
	Picked(Option<String>),
}

/// Swatches per palette row.
const COLUMNS: usize = 9;

/// The light theme's palette: neutrals, strong hues (text, marks), mid
/// tints, soft tints (cell backgrounds).
const LIGHT: [[&str; COLUMNS]; 4] = [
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
const DARK: [[&str; COLUMNS]; 4] = [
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

/// The palette for `theme`.
pub const fn palette(theme: Theme) -> &'static [[&'static str; COLUMNS]; 4] {
	match theme {
		Theme::Light => &LIGHT,
		Theme::Dark => &DARK,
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
pub const RECENT_MAX: usize = COLUMNS;

/// A color popover: [`ColorPicker::open`] / [`ColorPicker::open_below`].
///
/// Keys: arrows move between swatches (rows keep the column), ⏎/Space
/// choose, Tab reaches the hex field (⏎ there applies a valid color), Esc
/// closes. Input outside it and its anchor ([`Ui::light_dismiss`]) or focus
/// leaving it closes it.
pub struct ColorPicker<A: 'static> {
	/// The current color.
	value:    Option<String>,
	/// Label of the none swatch (`None`: no such swatch).
	none:     Option<String>,
	/// Recent colors, newest first.
	recent:   Vec<String>,
	/// Called with the choice; the picker has closed.
	on_pick:  Option<OnPick<A>>,
	/// Called when it closed without a choice.
	on_close: Option<OnClose<A>>,
	/// The control it opened under ([`ColorPicker::open_below`]), whose
	/// own toggle closes it.
	invoker:  Option<NodeId>,
}

impl<A: 'static> Default for ColorPicker<A> {
	fn default() -> Self {
		Self {
			value:    None,
			none:     None,
			recent:   Vec::new(),
			on_pick:  None,
			on_close: None,
			invoker:  None,
		}
	}
}

impl<A: 'static> ColorPicker<A> {
	/// Sets the current color (marked in the palette, filled in the field).
	#[must_use]
	pub fn value(mut self, value: Option<String>) -> Self {
		self.value = value;
		self
	}

	/// Offers a "none" swatch labeled `label` (`"Default"`, `"No color"`)
	/// that picks `None`.
	#[must_use]
	pub fn none(mut self, label: impl Into<String>) -> Self {
		self.none = Some(label.into());
		self
	}

	/// Sets the recent colors (newest first; the app keeps them).
	#[must_use]
	pub fn recent(mut self, recent: Vec<String>) -> Self {
		self.recent = recent;
		self
	}

	/// Sets the pick callback.
	#[must_use]
	pub fn on_pick(mut self, f: impl Fn(&mut A, Option<String>) + 'static) -> Self {
		self.on_pick = Some(Rc::new(f));
		self
	}

	/// Sets the callback run when it closed without a pick (Esc, input or
	/// focus elsewhere).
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

/// What the picker's handlers share.
struct Shared<A: 'static> {
	/// The popover.
	handle:   ColorPickerHandle,
	/// Swatch rows for arrow keys.
	rows:     Vec<Vec<NodeId>>,
	/// Pick callback.
	on_pick:  Option<OnPick<A>>,
	/// Close callback.
	on_close: Option<OnClose<A>>,
	/// Set once a pick closed it (focus-out after that is not a cancel).
	done:     Cell<bool>,
}

/// Closes the picker with `pick`.
fn finish<A: HasUi>(app: &mut A, s: &Shared<A>, pick: Outcome) {
	if s.done.replace(true) {
		return;
	}
	s.handle.close(app.ui());
	match pick {
		Outcome::Picked(color) => {
			if let Some(f) = &s.on_pick {
				f(app, color);
			}
		},
		Outcome::Cancelled => {
			if let Some(f) = &s.on_close {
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
		ui.set_attr(root, "aria-label", "Color");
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
		for row in palette(Theme::current(ui)) {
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
			ui.append_text(t, "Recent");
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
				.label("Hex color")
				.placeholder("#rrggbb")
				.mono(true)
				.sm(true)
				.value(current.clone().unwrap_or_default()),
			ui,
			hexrow,
		);
		set_preview(ui, prev, current.as_deref());

		let shared = Rc::new(Shared {
			handle,
			rows,
			on_pick: self.on_pick,
			on_close: self.on_close,
			done: Cell::new(false),
		});
		for (node, color) in picks {
			let s = Rc::clone(&shared);
			ui.on(node, EventKind::Click, move |app: &mut A, ev: &mut Event| {
				ev.stop();
				finish(app, &s, Outcome::Picked(color.clone()));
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
		let s = Rc::clone(&shared);
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.key != Some(Key::Enter) {
				return;
			}
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			match parse_hex(&field.value(ui)) {
				Some(c) => finish(app, &s, Outcome::Picked(Some(c))),
				None => field.set_invalid(ui, true),
			}
		});
		let s = Rc::clone(&shared);
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
				return;
			}
			let Some(key) = ev.key.clone() else {
				return;
			};
			if key == Key::Escape {
				ev.prevent();
				ev.stop();
				finish(app, &s, Outcome::Cancelled);
				return;
			}
			let ui = app.ui();
			let Some(at) = ui.focused().and_then(|f| locate(&s.rows, f)) else {
				return;
			};
			if let Some(next) = arrow(&s.rows, at, &key) {
				ev.prevent();
				ev.stop();
				ui.focus(s.rows[next.0][next.1]);
			}
		});
		let s = Rc::clone(&shared);
		ui.light_dismiss(root, invoker, move |app: &mut A| finish(app, &s, Outcome::Cancelled));
		// Focus moving elsewhere without a press (Tab out) closes it too;
		// focus going back where it was or to the anchor is its own closing
		// or the anchor's toggle.
		let s = Rc::clone(&shared);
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
				finish(app, &s, Outcome::Cancelled);
			}
		});
		ui.on(root, EventKind::Click, |_: &mut A, ev: &mut Event| ev.stop());
		ui.focus(focus.unwrap_or_else(|| {
			shared
				.rows
				.first()
				.and_then(|r| r.first().copied())
				.unwrap_or(root)
		}));
		handle
	}

	/// Opens the picker under `anchor` (above it without room), kept in the
	/// viewport.
	pub fn open_below(mut self, ui: &mut Ui<A>, anchor: NodeId) -> ColorPickerHandle {
		self.invoker = Some(anchor);
		let r = ui.rect(anchor);
		let handle = self.open(ui, r.x, r.y + r.h + 4.0);
		ui.rect(handle.root);
		let [w, h] = ui.box_size(handle.root);
		let [vw, vh] = ui.viewport;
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
fn arrow(rows: &[Vec<NodeId>], at: (usize, usize), key: &Key) -> Option<(usize, usize)> {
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
type OnChange<A> = Rc<dyn Fn(&mut A, Option<String>)>;

/// A button showing a color (swatch + mono hex, or the none label) that
/// opens a [`ColorPicker`] under itself; picks update it and the recent
/// colors it keeps.
pub struct ColorWell<A: 'static> {
	/// The color.
	value:     Option<String>,
	/// Label of the none choice (`None`: a color is required).
	none:      Option<String>,
	/// Accessible name (`"Text color"`).
	label:     Option<String>,
	/// Recent colors, shared by the app's wells if it passes the same list.
	recent:    Vec<String>,
	/// Called after the user picked.
	on_change: Option<OnChange<A>>,
}

impl<A: 'static> Default for ColorWell<A> {
	fn default() -> Self {
		Self {
			value:     None,
			none:      None,
			label:     None,
			recent:    Vec::new(),
			on_change: None,
		}
	}
}

impl<A: 'static> ColorWell<A> {
	/// Sets the color.
	#[must_use]
	pub fn value(mut self, value: Option<String>) -> Self {
		self.value = value;
		self
	}

	/// Allows no color, shown and offered as `label`.
	#[must_use]
	pub fn none(mut self, label: impl Into<String>) -> Self {
		self.none = Some(label.into());
		self
	}

	/// Names the well.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = Some(label.into());
		self
	}

	/// Sets the recent colors.
	#[must_use]
	pub fn recent(mut self, recent: Vec<String>) -> Self {
		self.recent = recent;
		self
	}

	/// Sets the callback run with the picked color.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, Option<String>) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

/// A [`ColorWell`]'s live state.
struct WellState<A: 'static> {
	/// The `.cw` button.
	root:      NodeId,
	/// Its swatch.
	chip:      NodeId,
	/// Its text node.
	text:      NodeId,
	/// The color.
	value:     RefCell<Option<String>>,
	/// The none label.
	none:      Option<String>,
	/// Recent colors.
	recent:    RefCell<Vec<String>>,
	/// The open picker.
	open:      Cell<Option<ColorPickerHandle>>,
	/// A press on the well closed the picker: the click must not reopen it.
	toggled:   Cell<bool>,
	/// Change callback.
	on_change: Option<OnChange<A>>,
}

/// A mounted [`ColorWell`]; cheap to clone.
pub struct ColorWellHandle<A: 'static> {
	/// Shared state.
	state: Rc<WellState<A>>,
}

impl<A: 'static> Clone for ColorWellHandle<A> {
	fn clone(&self) -> Self {
		Self { state: Rc::clone(&self.state) }
	}
}

impl<A: 'static> Handle for ColorWellHandle<A> {
	fn root(&self) -> NodeId {
		self.state.root
	}
}

impl<A: HasUi> ColorWellHandle<A> {
	/// The color.
	pub fn value(&self) -> Option<String> {
		self.state.value.borrow().clone()
	}

	/// Shows `value` (no callback runs).
	pub fn set_value(&self, ui: &mut Ui<A>, value: Option<String>) {
		*self.state.value.borrow_mut() = value;
		render_well(ui, &self.state);
	}

	/// The recent colors (newest first), to persist.
	pub fn recent(&self) -> Vec<String> {
		self.state.recent.borrow().clone()
	}

	/// Replaces the recent colors.
	pub fn set_recent(&self, recent: Vec<String>) {
		*self.state.recent.borrow_mut() = recent;
	}
}

/// Shows the well's color.
fn render_well<A: 'static>(ui: &mut Ui<A>, s: &WellState<A>) {
	let value = s.value.borrow();
	if let Some(c) = value.as_deref() {
		ui.style(s.chip).var("--c", c);
		ui.remove_class(s.chip, "none");
		ui.set_text(s.text, c);
	} else {
		ui.add_class(s.chip, "none");
		ui.set_text(s.text, s.none.as_deref().unwrap_or(""));
	}
	ui.toggle_class(s.root, "empty", value.is_none());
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
		super::decorative_icon(ui, Icon::Chev, root);
		ui.append(parent, root);
		let state = Rc::new(WellState {
			root,
			chip,
			text,
			value: RefCell::new(self.value.as_deref().and_then(parse_hex)),
			none: self.none,
			recent: RefCell::new(self.recent),
			open: Cell::new(None),
			toggled: Cell::new(false),
			on_change: self.on_change,
		});
		render_well(ui, &state);
		let s = Rc::clone(&state);
		ui.on(root, EventKind::PointerDown, move |app: &mut A, _| {
			let ui = app.ui();
			let open = s.open.take().filter(|p| p.is_open(ui));
			s.toggled.set(open.is_some());
			if let Some(p) = open {
				p.close(ui);
			}
		});
		let s = Rc::clone(&state);
		ui.on(root, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			if s.toggled.replace(false) {
				return;
			}
			let mut picker = ColorPicker::default()
				.value(s.value.borrow().clone())
				.recent(s.recent.borrow().clone());
			if let Some(n) = &s.none {
				picker = picker.none(n.clone());
			}
			let st = Rc::clone(&s);
			picker = picker.on_pick(move |app: &mut A, color| {
				st.open.set(None);
				if let Some(c) = &color {
					push_recent(&mut st.recent.borrow_mut(), c, RECENT_MAX);
				}
				st.value.borrow_mut().clone_from(&color);
				render_well(app.ui(), &st);
				if let Some(f) = &st.on_change {
					f(app, color);
				}
			});
			let st = Rc::clone(&s);
			picker = picker.on_close(move |_: &mut A| st.open.set(None));
			let handle = picker.open_below(app.ui(), s.root);
			s.open.set(Some(handle));
		});
		ColorWellHandle { state }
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
		assert_eq!(arrow(&rows, (0, 0), &Key::Down), Some((1, 0)));
		assert_eq!(arrow(&rows, (1, 2), &Key::Down), Some((2, 1)));
		assert_eq!(arrow(&rows, (1, 2), &Key::Right), Some((2, 0)));
		assert_eq!(arrow(&rows, (1, 0), &Key::Left), Some((0, 0)));
		assert_eq!(arrow(&rows, (2, 1), &Key::Down), None);
		assert_eq!(arrow(&rows, (0, 0), &Key::Up), None);
	}
}
