//! Popover menus (`.pop` with `.mi` items, `.mi-row` control rows, `.mi-sec`
//! section titles and `.sep` separators), with submenus, check marks,
//! disabled and danger items and full keyboard navigation.
//!
//! Keys (the menu takes focus when it opens and gives it back when it
//! closes): ↑↓ move through the enabled items (wrapping, skipping disabled
//! ones, separators, titles and control rows), Home/End jump, ⏎/Space choose,
//! → opens a submenu (and ⏎ on its item), ← or Esc closes the submenu, Esc
//! on the top level closes the menu, typed letters jump to the next item
//! starting with them, Tab/⇧Tab go through the control rows' controls (a
//! slider, swatches). The pointer selects what it rests on; a submenu opens
//! after the pointer rests on its item for [`SUBMENU_DELAY_MS`]; a control
//! row under the pointer or focus takes the highlight away. Choosing an item
//! closes the menu unless it is [`MenuItem::keep_open`].
//!
//! A press, scroll or pinch outside the menu and its invoker closes it
//! ([`Ui::light_dismiss`]), whatever handles that input, as does focus
//! moving out of it.
//!
//! Leaving: Esc, input or focus outside and [`MenuHandle::close`] remove the
//! menu after the exit its stylesheet gives it ([`crate::motion::leave`],
//! `--leave`), or at once without one. A
//! choice inside it runs first, then the menu is closed for the app (inert,
//! off the Escape stack, focus back; [`MenuHandle::is_open`] false, so
//! another menu may open over it) while the chosen item blinks once
//! ([`MENU_BLINK_MS`]) and the card fades ([`MENU_FADE_MS`]), on the
//! document clock; under reduced motion it only fades. An action that closes
//! the menu it sits in ([`MenuHandle::close`]) gets the same exit.

use std::{
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
};

use stencil_ui::{
	Child, Component, EventKind, Fragment, Handle, HasUi, IntoChild, Key, NodeId, Tag, Ui,
	css::Property as P,
};

use super::{Kbds, TypeAhead};
use crate::motion;

/// Callback for choosing a host-independent menu item.
type OnChoose<A, C> = Rc<dyn Fn(&mut A, C)>;

/// The structural role of a host-independent menu row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuDataKind {
	/// A command or submenu.
	#[default]
	Item,
	/// A separator between groups.
	Separator,
	/// A section heading.
	Section,
}

/// A menu row carrying an application command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuData<C> {
	/// The row's structural role.
	pub kind:            MenuDataKind,
	/// Command selected by this row, or none for a submenu.
	pub command:         Option<C>,
	/// Display label.
	pub label:           String,
	/// Display shortcut, if any.
	pub keys:            Option<String>,
	/// Optional second line of descriptive text.
	pub detail:          Option<String>,
	/// Optional icon identifier, resolved by the host.
	pub icon:            Option<String>,
	/// Reason the row is disabled, if one is available.
	pub disabled_reason: Option<String>,
	/// Radio group identity, when this row belongs to a group.
	pub radio_group:     Option<String>,
	/// Whether the action is destructive.
	pub danger:          bool,
	/// Whether the row can be chosen.
	pub enabled:         bool,
	/// Whether a separator precedes this row.
	pub separator:       bool,
	/// Checkbox state, if the row is checkable.
	pub checked:         Option<bool>,
	/// Whether a checkable row uses radio semantics.
	pub radio:           bool,
	/// A detached leading visual, if the host supplies one.
	pub lead:            Option<NodeId>,
	/// Nested rows, empty for a command.
	pub submenu:         Vec<Self>,
}

impl<C> MenuData<C> {
	/// Creates an enabled command row.
	pub fn new(command: C, label: impl Into<String>) -> Self {
		Self {
			kind:            MenuDataKind::Item,
			command:         Some(command),
			label:           label.into(),
			keys:            None,
			detail:          None,
			icon:            None,
			disabled_reason: None,
			radio_group:     None,
			danger:          false,
			enabled:         true,
			separator:       false,
			checked:         None,
			radio:           false,
			lead:            None,
			submenu:         Vec::new(),
		}
	}

	/// Creates a submenu row.
	pub fn submenu(label: impl Into<String>, submenu: Vec<Self>) -> Self {
		Self {
			kind: MenuDataKind::Item,
			command: None,
			label: label.into(),
			keys: None,
			detail: None,
			icon: None,
			disabled_reason: None,
			radio_group: None,
			danger: false,
			enabled: true,
			separator: false,
			checked: None,
			radio: false,
			lead: None,
			submenu,
		}
	}

	/// Creates a separator row.
	pub fn separator() -> Self {
		let mut row = Self::submenu("", Vec::new());
		row.kind = MenuDataKind::Separator;
		row
	}

	/// Creates a section heading.
	pub fn section(label: impl Into<String>) -> Self {
		let mut row = Self::submenu(label, Vec::new());
		row.kind = MenuDataKind::Section;
		row
	}

	/// Adds a separator before this row.
	#[must_use]
	pub const fn after_separator(mut self) -> Self {
		self.separator = true;
		self
	}

	/// Sets a checkable row's state.
	#[must_use]
	pub const fn checked(mut self, checked: bool) -> Self {
		self.checked = Some(checked);
		self
	}

	/// Sets whether the row can be chosen.
	#[must_use]
	pub const fn enabled(mut self, enabled: bool) -> Self {
		self.enabled = enabled;
		self
	}

	/// Sets the displayed shortcut.
	#[must_use]
	pub fn keys(mut self, keys: Option<String>) -> Self {
		self.keys = keys;
		self
	}
}

/// CSS classes used to render a menu row's label and optional detail.
pub struct MenuTextClasses<'a> {
	/// Container for the two text lines.
	pub text:   &'a str,
	/// Primary label.
	pub label:  &'a str,
	/// Secondary description.
	pub detail: &'a str,
}

/// Draws the text slot of a menu row using host-provided CSS classes.
pub fn menu_row_text<A: 'static>(
	ui: &mut Ui<A>,
	row: NodeId,
	label: &str,
	detail: Option<&str>,
	classes: &MenuTextClasses<'_>,
) {
	let text = ui.create(Tag::Span);
	ui.add_class(text, classes.text);
	ui.append(row, text);
	let name = ui.create(Tag::Span);
	ui.add_class(name, classes.label);
	ui.append_text(name, label);
	ui.append(text, name);
	if let Some(detail) = detail {
		let description = ui.create(Tag::Span);
		ui.add_class(description, classes.detail);
		ui.append_text(description, detail);
		ui.append(text, description);
	}
}

/// Menu callback.
type Callback<A> = Rc<dyn Fn(&mut A)>;
/// What runs as an item gains or loses the highlight
/// ([`MenuItem::on_highlight`]).
type Highlighted<A> = Rc<dyn Fn(&mut A, bool)>;

/// How long the pointer rests on an item before its submenu opens (or an
/// open sibling submenu closes), ms: long enough to cross other items on
/// the way into an open submenu.
pub const SUBMENU_DELAY_MS: f64 = 150.0;

/// How long a chosen item blinks before its menu fades (`.mi.chosen` under
/// `.pop.closing.chose`, base.css: its highlight off for the first half,
/// back for the second), ms of document time.
pub const MENU_BLINK_MS: f64 = 100.0;
/// How long a menu fades after a choice (`.pop.closing`, `popOut` in
/// base.css, for the theme's `--leave-pop`): about half its entrance, ms of
/// document time. A menu's own `--leave` overrides it.
pub const MENU_FADE_MS: f64 = 120.0;

/// Gap kept between a menu and the viewport edge (px).
const EDGE: f32 = 8.0;
/// The least room (px) a menu opened below an anchor scrolls in rather
/// than covering the anchor.
const MIN_SCROLL: f32 = 160.0;

/// One row of a [`Menu`]: an item, a submenu, a control row, a section title
/// or a separator.
///
/// An item is `<button class="mi" role="menuitem">[check][lead]Label<span
/// class="sub">…</span></button>` (the lead `aria-hidden`); a control row is
/// [`MenuItem::row`] or [`MenuItem::bare_row`]; a section title
/// [`MenuItem::section`]; a separator is
/// `<div class="sep" role="separator">`.
pub struct MenuItem<A: 'static> {
	/// Leading visual (icon or avatar).
	pub lead:     Option<Child<A>>,
	/// Label text.
	pub label:    String,
	/// Trailing content (`.sub`): keycaps, a value.
	pub sub:      Option<Child<A>>,
	/// Optional second line of descriptive text.
	pub detail:   Option<String>,
	/// Click action (runs before the menu closes).
	pub on_click: Option<Callback<A>>,
	/// Runs as the row gains (`true`) or loses (`false`) the highlight.
	on_highlight: Option<Highlighted<A>>,
	/// What the row is.
	kind:         Kind<A>,
	/// Tooltip.
	title:        Option<String>,
	/// Check state: `Some` makes the item a checkbox (or radio) item.
	check:        Option<Check>,
	/// Shown dimmed and skipped by the keys; clicks do nothing.
	disabled:     bool,
	/// Destructive action (`--bad` tone).
	danger:       bool,
	/// Choosing it leaves the menu open ([`MenuItem::keep_open`]).
	keep_open:    bool,
}

/// What a [`MenuItem`] mounts as.
enum Kind<A: 'static> {
	/// A `.mi` button.
	Item,
	/// A `.mi` button opening the nested items.
	Submenu(Vec<MenuItem<A>>),
	/// A `.mi-row` group; unlabeled, a `.bare` one ([`MenuItem::bare_row`]).
	Row { labeled: bool },
	/// A `.mi-sec` title.
	Section,
	/// A `.sep` line.
	Separator,
}

/// The check state of a checkable item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
	/// `role=menuitemcheckbox`.
	Box(bool),
	/// `role=menuitemradio` (one of a group).
	Radio(bool),
}

impl<A: 'static> MenuItem<A> {
	/// A labeled item.
	pub fn new(label: impl Into<String>) -> Self {
		Self {
			lead:         None,
			label:        label.into(),
			sub:          None,
			detail:       None,
			on_click:     None,
			on_highlight: None,
			kind:         Kind::Item,
			title:        None,
			check:        None,
			disabled:     false,
			danger:       false,
			keep_open:    false,
		}
	}

	/// A separator.
	pub fn separator() -> Self {
		Self { kind: Kind::Separator, ..Self::new("") }
	}

	/// A section title (`<div class="mi-sec" role="presentation">`): a dim
	/// label over the items that follow, skipped by the keys.
	pub fn section(title: impl Into<String>) -> Self {
		Self { kind: Kind::Section, ..Self::new(title) }
	}

	/// An item opening `items` as a submenu beside it (`aria-haspopup`, a
	/// trailing chevron): on → / ⏎ / a click, or after the pointer rests on
	/// it.
	pub fn submenu(label: impl Into<String>, items: Vec<Self>) -> Self {
		Self { kind: Kind::Submenu(items), ..Self::new(label) }
	}

	/// A row of controls: `<div class="mi-row" role="group">[lead]Label<span
	/// class="sub">controls</span></div>`, labeled `label`. The controls
	/// (swatches, a segmented choice) handle their own clicks; a click on
	/// one still closes the menu.
	pub fn row(label: impl Into<String>, controls: impl IntoChild<A> + 'static) -> Self {
		Self { kind: Kind::Row { labeled: true }, ..Self::new(label) }.sub(controls)
	}

	/// A row of controls that say what they do themselves, such as an app's
	/// Send to cloud machine tiles: `<div class="mi-row bare" role="group"
	/// aria-label=label><span class="sub">controls</span></div>`. `label`
	/// names the row for assistive tech only; the controls take the row's
	/// width.
	pub fn bare_row(label: impl Into<String>, controls: impl IntoChild<A> + 'static) -> Self {
		Self { kind: Kind::Row { labeled: false }, ..Self::new(label) }.sub(controls)
	}

	/// Sets the leading visual.
	#[must_use]
	pub fn lead(mut self, lead: impl IntoChild<A> + 'static) -> Self {
		self.lead = Some(Child::new(lead));
		self
	}

	/// Sets the trailing `.sub` content.
	#[must_use]
	#[allow(clippy::should_implement_trait, reason = "mirrors the page's `.sub` slot name")]
	pub fn sub(mut self, sub: impl IntoChild<A> + 'static) -> Self {
		self.sub = Some(Child::new(sub));
		self
	}

	/// Sets the trailing content to the shortcut ([`Kbds::plain`]: one glyph
	/// string in secondary ink) `written` as one label (`⇧⌘C`, `Ctrl+Shift+T`,
	/// `⌃B %`: [`written_caps`](super::written_caps)); an empty one leaves the
	/// slot as it is.
	#[must_use]
	pub fn keys(self, written: &str) -> Self {
		let caps: Vec<String> = super::written_caps(written)
			.into_iter()
			.map(str::to_owned)
			.collect();
		if caps.is_empty() {
			return self;
		}
		self.sub(Fragment::new(move |ui: &mut Ui<A>, slot: NodeId| {
			let caps: Vec<&str> = caps.iter().map(String::as_str).collect();
			Component::<A>::mount(Kbds::default().keys(&caps).plain(), ui, slot);
		}))
	}

	/// Sets an optional second line of descriptive text.
	#[must_use]
	pub fn detail(mut self, detail: impl Into<String>) -> Self {
		self.detail = Some(detail.into());
		self
	}

	/// Sets the click action.
	#[must_use]
	pub fn on_click(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_click = Some(Rc::new(f));
		self
	}

	/// Runs `f` as the item gains the highlight (`true`: the pointer rests on
	/// it, or the keys move to it) and as it loses it (`false`), right after
	/// the change: a preview of what choosing it would do. Leaving the menu
	/// open with the highlight elsewhere calls it with `false`; closing it
	/// does not (the opener ends its preview then).
	#[must_use]
	pub fn on_highlight(mut self, f: impl Fn(&mut A, bool) + 'static) -> Self {
		self.on_highlight = Some(Rc::new(f));
		self
	}

	/// Makes this a checkbox item (`role=menuitemcheckbox`, `aria-checked`)
	/// showing a check mark before its label while `on`. Every item of a
	/// menu with checkable items keeps the check's column, so labels align.
	#[must_use]
	pub const fn checked(mut self, on: bool) -> Self {
		self.check = Some(Check::Box(on));
		self
	}

	/// Makes this one choice of a group (`role=menuitemradio`,
	/// `aria-checked`), marked like [`MenuItem::checked`].
	#[must_use]
	pub const fn radio(mut self, on: bool) -> Self {
		self.check = Some(Check::Radio(on));
		self
	}

	/// Sets the tooltip (`title`) of an item or control row.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// Disables the item: dimmed (`.dis`, `aria-disabled`), skipped by the
	/// keys and the pointer, its click ignored. A control row only dims; its
	/// controls disable themselves.
	#[must_use]
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// Marks a destructive action (`.danger`: `--bad` text and icon).
	#[must_use]
	pub const fn danger(mut self) -> Self {
		self.danger = true;
		self
	}

	/// Leaves the menu open when the item is chosen (click, tap, ⏎ or
	/// Space), as tldraw's `noClose` items do: for actions people repeat
	/// while watching what they change around the menu, such as Zoom in.
	#[must_use]
	pub const fn keep_open(mut self) -> Self {
		self.keep_open = true;
		self
	}

	/// Whether the keys and the pointer can choose this row.
	const fn navigable(&self) -> bool {
		matches!(self.kind, Kind::Item | Kind::Submenu(_)) && !self.disabled
	}
}

/// Converts host-independent rows into the kit renderer's items.
pub fn menu_items<A: 'static, C: Clone + 'static>(
	rows: Vec<MenuData<C>>,
	on_choose: impl Fn(&mut A, C) + 'static,
) -> Vec<MenuItem<A>> {
	fn convert<A: 'static, C: Clone + 'static>(
		rows: Vec<MenuData<C>>,
		on_choose: &OnChoose<A, C>,
	) -> Vec<MenuItem<A>> {
		let mut items = Vec::new();
		for row in rows {
			if row.separator {
				items.push(MenuItem::separator());
			}
			match row.kind {
				MenuDataKind::Separator => {
					items.push(MenuItem::separator());
					continue;
				},
				MenuDataKind::Section => {
					items.push(MenuItem::section(row.label));
					continue;
				},
				MenuDataKind::Item => {},
			}
			let mut item = if !row.submenu.is_empty() {
				MenuItem::submenu(row.label, convert(row.submenu, on_choose))
			} else if let Some(command) = row.command {
				let choose = Rc::clone(on_choose);
				MenuItem::new(row.label).on_click(move |app| choose(app, command.clone()))
			} else {
				MenuItem::submenu(row.label, Vec::new())
			};
			if let Some(keys) = row.keys {
				item = item.keys(&keys);
			}
			if let Some(checked) = row.checked {
				item = if row.radio || row.radio_group.is_some() {
					item.radio(checked)
				} else {
					item.checked(checked)
				};
			}
			if let Some(lead) = row.lead {
				item = item.lead(lead);
			}
			if let Some(detail) = row.detail {
				item = item.detail(detail);
			}
			if let Some(reason) = row.disabled_reason {
				item = item.title(reason);
			}
			if row.danger {
				item = item.danger();
			}
			items.push(item.disabled(!row.enabled));
		}
		items
	}

	let on_choose: OnChoose<A, C> = Rc::new(on_choose);
	convert(rows, &on_choose)
}

/// A popover menu (`<div class="pop" role="menu">`), opened at a viewport
/// point under `<body>`.
pub struct Menu<A: 'static> {
	/// Rows in order.
	items:     Vec<MenuItem<A>>,
	/// Called whenever the menu closes itself (a click inside it, a chosen
	/// item, Esc, input or focus outside it).
	on_close:  Option<Callback<A>>,
	/// Extra classes on the `.pop`.
	class:     Option<String>,
	/// Accessible name.
	label:     Option<String>,
	/// The row highlighted when it opens.
	select:    Option<usize>,
	/// The control toggling the menu ([`Menu::invoker`]).
	invoker:   Option<NodeId>,
	/// Focus stays where it is when the menu opens ([`Menu::keep_focus`]).
	unfocused: bool,
}

impl<A: 'static> Default for Menu<A> {
	fn default() -> Self {
		Self {
			items:     Vec::new(),
			on_close:  None,
			class:     None,
			label:     None,
			select:    None,
			invoker:   None,
			unfocused: false,
		}
	}
}

/// A mounted [`Menu`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuHandle {
	/// The `.pop` element.
	pub root:    NodeId,
	/// The element focused when the menu opened, focused again when it
	/// closes (unless focus moved elsewhere meanwhile).
	pub restore: Option<NodeId>,
}

impl Handle for MenuHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl MenuHandle {
	/// Closes the menu (no-op when already removed): closed for the app at
	/// once (inert, off the Escape stack, focus back to where it was when
	/// the menu opened if it was inside), drawn for the exit its stylesheet
	/// gives it ([`motion::leave`]), then removed; removed at once without
	/// one. One still leaving goes at once.
	///
	/// Called by the action of the item being chosen in it (`.choosing`: an
	/// app's command closing its chrome before it runs), it closes the menu
	/// for the app and leaves it drawn: the choice takes it away with its
	/// exit once the action returns.
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		if !ui.contains(self.root) {
			return;
		}
		if ui.has_class(self.root, "choosing") {
			self.retire(ui);
			return;
		}
		if self.is_open(ui) && motion::exit(ui, self.root).is_some() {
			self.retire(ui);
			let root = self.root;
			motion::leave_prepared(ui, root, move |ui| {
				if ui.contains(root) {
					ui.remove(root);
				}
			});
			return;
		}
		let inside = self.holds_focus(ui);
		super::popover::unregister_layer(ui, self.root);
		ui.end_light_dismiss(self.root);
		ui.remove(self.root);
		if inside && let Some(restore) = self.restore.filter(|&r| ui.contains(r)) {
			ui.focus(restore);
		}
	}

	/// Whether the menu is open: mounted and not fading out after a choice
	/// (it takes no input then, and another menu may open over it).
	pub fn is_open<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.contains(self.root) && !ui.has_class(self.root, "closing")
	}

	/// Whether focus is in the menu, or nowhere.
	fn holds_focus<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.focused()
			.is_none_or(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Closes the menu for the app and leaves it drawn (`.closing`, `inert`):
	/// off the Escape stack, the light dismissal and the accessibility tree,
	/// hits passing through to what is under it, focus back as
	/// [`MenuHandle::close`] gives it. [`MenuHandle::leave`] takes it away.
	fn retire<A: 'static>(self, ui: &mut Ui<A>) {
		if !self.is_open(ui) {
			return;
		}
		let inside = self.holds_focus(ui);
		super::popover::unregister_layer(ui, self.root);
		ui.end_light_dismiss(self.root);
		ui.add_class(self.root, "closing");
		ui.set_attr(self.root, "inert", true);
		if inside {
			match self.restore.filter(|&r| ui.contains(r)) {
				Some(restore) => ui.focus(restore),
				// Nothing to give the keys back to: they leave the menu all the
				// same.
				None => ui.blur(),
			}
		}
	}

	/// Takes the menu away after a choice inside it: closed for the app at
	/// once ([`MenuHandle::retire`]), drawn until the chosen `item` (if the
	/// choice was one) has blinked ([`MENU_BLINK_MS`]) and the card has
	/// faded ([`MENU_FADE_MS`]), then removed. Timed on the document clock;
	/// with reduced motion only the exit fade plays.
	fn leave<A: HasUi>(self, ui: &mut Ui<A>, item: Option<NodeId>) {
		if !ui.contains(self.root) {
			return;
		}
		ui.remove_class(self.root, "choosing");
		if ui.reduced_motion {
			// No blink: the plain exit fade (its action may have retired it).
			self.retire(ui);
			let root = self.root;
			motion::leave_prepared(ui, root, move |ui| {
				if ui.contains(root) {
					ui.remove(root);
				}
			});
			return;
		}
		self.retire(ui);
		let exit = motion::exit(ui, self.root);
		let root = self.root;
		let mut stay = exit.unwrap_or(MENU_FADE_MS);
		if let Some(item) = item.filter(|&i| ui.contains(i)) {
			ui.add_class(item, "chosen");
			ui.add_class(root, "chose");
			if exit.is_some() {
				// A custom exit can keep playing its entrance during the blink,
				// then turn around from wherever it got to.
				ui.add_class(root, "blinking");
				ui.after(MENU_BLINK_MS, move |app: &mut A| {
					let ui = app.ui();
					if ui.contains(root) {
						ui.remove_class(root, "blinking");
					}
				});
			}
			stay += MENU_BLINK_MS;
		}
		ui.after(stay, move |app: &mut A| {
			let ui = app.ui();
			if ui.contains(root) {
				ui.remove(root);
			}
		});
	}
}

/// How a menu leaves.
#[derive(Clone, Copy, Debug)]
enum Exit {
	/// At once: Esc, input or focus outside it.
	Dismissed,
	/// After a choice inside it: the chosen item (when the choice was an
	/// item, not a control row's control) blinks once, then the menu fades
	/// ([`MenuHandle::leave`]).
	Chose(Option<NodeId>),
}

/// One navigable item of a [`Level`].
struct Entry<A: 'static> {
	/// The `.mi` button.
	node:      NodeId,
	/// Its label, for type-ahead.
	label:     String,
	/// Whether it can be chosen.
	enabled:   bool,
	/// The click action.
	on_click:  Option<Callback<A>>,
	/// What runs as it gains or loses the highlight.
	lit:       Option<Highlighted<A>>,
	/// The submenu it opens.
	sub:       Option<Rc<Level<A>>>,
	/// Choosing it leaves the menu open.
	keep_open: bool,
}

/// One menu level: the top `.pop` or a submenu's.
struct Level<A: 'static> {
	/// The level's `.pop`.
	root:    NodeId,
	/// Its items (separators, titles and rows left out).
	entries: Vec<Entry<A>>,
	/// The highlighted entry.
	sel:     Cell<Option<usize>>,
	/// The entry whose submenu is open.
	open:    Cell<Option<usize>>,
	/// The level this one is a submenu of, and the entry opening it.
	parent:  RefCell<Option<(Weak<Self>, usize)>>,
	/// Typed characters.
	typed:   RefCell<TypeAhead>,
	/// What the whole menu shares.
	top:     Rc<Top<A>>,
}

/// What every level of one menu shares.
struct Top<A: 'static> {
	/// The top level's handle.
	handle:    MenuHandle,
	/// Called after the menu closed itself.
	on_close:  Option<Callback<A>>,
	/// The menu never takes focus ([`Menu::keep_focus`]).
	unfocused: bool,
}

/// The next enabled index after `from` going forward (or back), wrapping;
/// from nothing, the first (or last) enabled one. `None` when nothing is
/// enabled.
pub fn step(enabled: &[bool], from: Option<usize>, forward: bool) -> Option<usize> {
	let n = enabled.len();
	if n == 0 {
		return None;
	}
	(1..=n)
		.map(|k| match (from, forward) {
			(Some(f), true) => (f + k) % n,
			(Some(f), false) => (f + n * 2 - k) % n,
			(None, true) => k - 1,
			(None, false) => n - k,
		})
		.find(|&i| enabled[i])
}

impl<A: HasUi> Menu<A> {
	/// Appends a row.
	#[must_use]
	pub fn item(mut self, item: MenuItem<A>) -> Self {
		self.items.push(item);
		self
	}

	/// Appends rows.
	#[must_use]
	pub fn items(mut self, items: impl IntoIterator<Item = MenuItem<A>>) -> Self {
		self.items.extend(items);
		self
	}

	/// Sets the callback run after the menu closed itself (a click inside
	/// it, a chosen item, Esc, input or focus outside it).
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// Adds classes to the `.pop` (space-separated).
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = Some(class.into());
		self
	}

	/// Sets the accessible name (`aria-label`).
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = Some(label.into());
		self
	}

	/// Highlights row `index` (of the rows as added; the next choosable one
	/// when it is a separator, title or disabled) when the menu opens: a
	/// menu opened from the keyboard starts on its first item, a select on
	/// its current choice.
	#[must_use]
	pub const fn select(mut self, index: usize) -> Self {
		self.select = Some(index);
		self
	}

	/// Names the control that toggles the menu (a toolbar button opening it
	/// with [`Menu::open`]; [`Menu::open_below`] takes its anchor): pressing
	/// it, or focus moving to it, leaves the closing to its own toggle
	/// instead of closing the menu for it to reopen.
	#[must_use]
	pub const fn invoker(mut self, node: NodeId) -> Self {
		self.invoker = Some(node);
		self
	}

	/// Leaves focus where it is when the menu opens, instead of taking it:
	/// for a menu a finger opens beside the text field it is typing in,
	/// whose software keyboard (and whatever stands on it) would leave with
	/// the focus. Its rows are tapped; the arrow keys don't reach it, Escape
	/// still closes it.
	#[must_use]
	pub const fn keep_focus(mut self) -> Self {
		self.unfocused = true;
		self
	}

	/// Mounts the menu under `<body>` with its top-left corner at viewport
	/// (`x`, `y`) px (whatever `zoom` the app's sheets give `.pop`) and
	/// focuses it (unless [`Menu::keep_focus`]). Pressing an item keeps the
	/// document selection; any click inside stops propagation, runs the clicked
	/// item's action and closes the menu (except on a submenu's, title's,
	/// disabled or [`MenuItem::keep_open`] item). Input outside it and its
	/// [`Menu::invoker`] closes it
	/// ([`Ui::light_dismiss`]).
	pub fn open(self, ui: &mut Ui<A>, x: f32, y: f32) -> MenuHandle {
		let restore = ui.focused();
		let invoker = self.invoker;
		let root = ui.create(Tag::Div);
		let handle = MenuHandle { root, restore };
		motion::prepare_leave(ui, root);
		ui.add_class(root, "pop");
		if let Some(class) = &self.class {
			for c in class.split_whitespace() {
				ui.add_class(root, c);
			}
		}
		let body = ui.body();
		ui.append(body, root);
		let top = Rc::new(Top { handle, on_close: self.on_close, unfocused: self.unfocused });
		let select = self.select.and_then(|i| {
			let navigable: Vec<bool> = self.items.iter().map(MenuItem::navigable).collect();
			let at = navigable.iter().skip(i).position(|&n| n)? + i;
			Some(navigable[..at].iter().filter(|&&n| n).count())
		});
		let level = build(ui, root, self.items, &top);
		let escape_level = Rc::clone(&level);
		super::popover::register_layer(
			ui,
			root,
			Rc::new(move |app: &mut A| {
				let active = app
					.ui()
					.focused()
					.and_then(|focused| app.ui().closest(focused, ".pop"))
					.and_then(|root| find_level(&escape_level, root))
					.unwrap_or_else(|| Rc::clone(&escape_level));
				key_down(app, &active, Key::Escape);
			}),
		);
		if let Some(label) = self.label {
			ui.set_attr(root, "aria-label", label);
		}
		put(ui, root, x, y);
		let t = Rc::clone(&top);
		ui.on(root, EventKind::Click, move |app: &mut A, ev| {
			ev.stop();
			let ui = app.ui();
			let item = if ui.contains(ev.target) {
				ui.closest(ev.target, ".mi")
			} else {
				None
			};
			close_all(app, &t, Exit::Chose(item));
		});
		let t = Rc::clone(&top);
		ui.light_dismiss(root, invoker, move |app: &mut A| close_all(app, &t, Exit::Dismissed));
		// Focus moving elsewhere without a press (Tab out, a shortcut
		// focusing a pane) closes it too. Focus going back to where it was
		// or to the invoker is the menu's own closing or the invoker's
		// toggle.
		ui.on(root, EventKind::FocusOut, move |app: &mut A, _| {
			let ui = app.ui();
			// Removed, or fading after a choice: closed already.
			if !top.handle.is_open(ui) {
				return;
			}
			let stays = ui.focused().is_some_and(|to| {
				Some(to) == restore
					|| ui
						.inclusive_ancestors(to)
						.any(|a| a == root || Some(a) == invoker)
			});
			if !stays {
				close_all(app, &top, Exit::Dismissed);
			}
		});
		if self.unfocused {
			// Nor does a press on its card take it.
			ui.on(root, EventKind::PointerDown, |_: &mut A, ev| ev.keep_focus());
		} else {
			ui.focus(root);
		}
		if let Some(i) = select {
			highlight(ui, &level, Some(i));
		}
		handle
	}

	/// Opens the menu under `anchor` (left-aligned with it, 4px below; above
	/// it, or shifted left, when the viewport has no room), as a select or
	/// a toolbar button does. The menu is at least as wide as the anchor.
	/// A menu without submenus that fits neither below nor above scrolls
	/// on the roomier side (`.pop.scroll`), clear of the anchor.
	pub fn open_below(mut self, ui: &mut Ui<A>, anchor: NodeId) -> MenuHandle {
		self.invoker.get_or_insert(anchor);
		let r = ui.rect(anchor);
		// Submenus sit beside their level, inside its box: a scrolling level
		// would clip them.
		let flat = !self
			.items
			.iter()
			.any(|i| matches!(i.kind, Kind::Submenu(_)));
		let handle = self.open(ui, r.x, r.y + r.h + 4.0);
		let root = handle.root;
		let z = ui.current_zoom(root);
		ui.style(root).set(P::MinWidth, r.w.max(0.0) / z);
		// Measured at the viewport's left edge: at the anchor's x a fixed box
		// only gets the room right of it and wraps its rows.
		put(ui, root, 0.0, 0.0);
		ui.rect(root);
		// Its box, not its rect: the rect is still scaled by the opening
		// animation.
		let stencil_ui::gfx::Size { w, h } = ui.box_size(root);
		let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
		let bounds = stencil_ui::gfx::Rect::new(0.0, 0.0, vw, vh);
		let at = stencil_ui::placement::place(
			r,
			[w, h].into(),
			bounds,
			4.0,
			EDGE,
			stencil_ui::placement::Side::Below,
		);
		if h > at.max_h && flat && at.max_h >= MIN_SCROLL {
			ui.add_class(root, "scroll");
			ui.style(root).set(P::MaxHeight, at.max_h / z);
			put(ui, root, at.x, at.y);
		} else {
			let at = stencil_ui::placement::place_fixed(
				r,
				[w, h].into(),
				bounds,
				4.0,
				EDGE,
				stencil_ui::placement::Side::Below,
				stencil_ui::placement::Overflow::Prefer,
			);
			put(ui, root, at.x, at.y);
		}
		handle
	}

	/// Opens the menu as a context menu at viewport (`x`, `y`), kept on
	/// screen as [`place_at`] places it.
	pub fn open_at(self, ui: &mut Ui<A>, x: f32, y: f32) -> MenuHandle {
		let handle = self.open(ui, x, y);
		place_at(ui, handle.root, x, y);
		handle
	}
}

/// Moves popover `root` (a `position: fixed` element under `<body>`) to
/// viewport (`x`, `y`).
///
/// As a context menu opens at the pointer: its top-left
/// corner there, shifted left where it would cross the right edge, and above
/// the point where it would cross the bottom.
pub fn place_at<A: 'static>(ui: &mut Ui<A>, root: NodeId, x: f32, y: f32) {
	// Laid out, measured by its box: its bounding rect is still scaled down
	// by the opening animation.
	ui.rect(root);
	let stencil_ui::gfx::Size { w, h } = ui.box_size(root);
	let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
	let at = stencil_ui::placement::place_fixed(
		stencil_ui::gfx::Rect::new(x, y, 0.0, 0.0),
		[w, h].into(),
		stencil_ui::gfx::Rect::new(0.0, 0.0, vw, vh),
		0.0,
		EDGE,
		stencil_ui::placement::Side::Below,
		stencil_ui::placement::Overflow::Flip,
	);
	put(ui, root, at.x, at.y);
}

/// Moves `pop` to (`left`, `top`) window px from its containing block: its
/// own px, which its `zoom` multiplies, are those over the zoom.
fn put<A: 'static>(ui: &mut Ui<A>, pop: NodeId, left: f32, top: f32) {
	let z = ui.current_zoom(pop);
	ui.style(pop).set(P::Left, left / z).set(P::Top, top / z);
}

/// Mounts `items` into `root` (a `.pop`) as one level, submenus nested
/// (hidden) inside it.
fn build<A: HasUi>(
	ui: &mut Ui<A>,
	root: NodeId,
	items: Vec<MenuItem<A>>,
	top: &Rc<Top<A>>,
) -> Rc<Level<A>> {
	ui.set_attr(root, "role", "menu");
	ui.set_attr(root, "tabindex", "-1");
	let checks = items.iter().any(|i| i.check.is_some());
	// When any item has a leading visual, every item keeps its column so
	// labels share one text edge (independently of check marks).
	let leads = items.iter().any(|i| i.lead.is_some());
	let mut entries = Vec::new();
	let mut subs = Vec::new();
	let mut rows = Vec::new();
	for item in items {
		let MenuItem {
			lead,
			label,
			sub,
			detail,
			on_click,
			on_highlight,
			kind,
			title,
			check,
			disabled,
			danger,
			keep_open,
		} = item;
		let bare = matches!(kind, Kind::Row { labeled: false });
		let item_row = matches!(kind, Kind::Item | Kind::Submenu(_));
		let content = |ui: &mut Ui<A>, row| {
			if let Some(title) = title {
				ui.set_attr(row, "title", title);
			}
			if item_row && checks {
				let mark = ui.create(Tag::Span);
				ui.add_class(mark, "mi-ck");
				ui.set_attr(mark, "aria-hidden", "true");
				ui.append(row, mark);
				if matches!(check, Some(Check::Box(true) | Check::Radio(true))) {
					super::decorative_glyph(ui, |g| g.check, mark);
				}
			}
			// One 20px leading slot (`.mi-lead`) whatever it holds (an icon,
			// an avatar, nothing beside rows that have one), so every label
			// starts on one column.
			if item_row && (lead.is_some() || leads) {
				let slot = ui.create(Tag::Span);
				ui.add_class(slot, "mi-lead");
				ui.set_attr(slot, "aria-hidden", "true");
				ui.append(row, slot);
				if let Some(lead) = lead {
					lead.mount_child(ui, slot);
				}
			} else if let Some(lead) = lead {
				let before = ui.children(row).len();
				lead.mount_child(ui, row);
				let lead: Vec<NodeId> = ui.children(row)[before..].to_vec();
				for n in lead {
					if !ui.node(n).is_text() {
						ui.set_attr(n, "aria-hidden", "true");
					}
				}
			}
			if let Some(detail) = detail {
				ui.add_class(row, "rich");
				menu_row_text(ui, row, &label, Some(&detail), &MenuTextClasses {
					text:   "mi-text",
					label:  "mi-label",
					detail: "mi-detail",
				});
			} else if !bare {
				ui.append_text(row, &label);
			}
			if let Some(sub) = sub {
				let span = ui.create(Tag::Span);
				ui.add_class(span, "sub");
				sub.mount_child(ui, span);
				ui.append(row, span);
			}
			if danger {
				ui.add_class(row, "danger");
			}
			if disabled {
				ui.add_class(row, "dis");
				ui.set_attr(row, "aria-disabled", "true");
			}
		};
		let row = match kind {
			Kind::Separator => {
				let sep = ui.create(Tag::Div);
				ui.add_class(sep, "sep");
				ui.set_attr(sep, "role", "separator");
				ui.append(root, sep);
				continue;
			},
			Kind::Section => {
				let sec = ui.create(Tag::Div);
				ui.add_class(sec, "mi-sec");
				ui.set_attr(sec, "role", "presentation");
				ui.append_text(sec, &label);
				// A press on a title neither chooses nor closes.
				ui.on(sec, EventKind::Click, |_: &mut A, ev| ev.stop());
				ui.append(root, sec);
				continue;
			},
			Kind::Item | Kind::Submenu(_) => {
				let mut data = MenuData::<()>::new((), label.clone());
				data.checked = check.map(|c| match c {
					Check::Box(on) | Check::Radio(on) => on,
				});
				data.radio = matches!(check, Some(Check::Radio(_)));
				data.enabled = !disabled;
				data.danger = danger;
				let row =
					super::menu_row::command_row(ui, root, Tag::Button, "mi", &data, None, content);
				ui.set_attr(row, "tabindex", "-1");
				// As in a native menu, choosing an item leaves the document
				// selection alone, so Copy still finds the text.
				ui.on(row, EventKind::PointerDown, |_: &mut A, ev| ev.prevent());
				row
			},
			Kind::Row { .. } => {
				let row = ui.create(Tag::Div);
				ui.add_class(row, "mi-row");
				ui.toggle_class(row, "bare", bare);
				ui.set_attr(row, "role", "group");
				ui.set_attr(row, "aria-label", label.clone());
				ui.append(root, row);
				content(ui, row);
				rows.push(row);
				continue;
			},
		};
		let index = entries.len();
		let child = match kind {
			Kind::Submenu(items) => {
				ui.add_class(row, "has-sub");
				ui.set_attr(row, "aria-haspopup", "menu");
				ui.set_attr(row, "aria-expanded", "false");
				let arrow = ui.create(Tag::Span);
				ui.add_class(arrow, "mi-arrow");
				super::decorative_glyph(ui, |g| g.chev_r, arrow);
				ui.append(row, arrow);
				let pop = ui.create(Tag::Div);
				ui.add_class(pop, "pop");
				ui.add_class(pop, "mi-subpop");
				ui.set_attr(pop, "aria-label", label.clone());
				ui.set_attr(pop, "hidden", true);
				ui.append(root, pop);
				let level = build(ui, pop, items, top);
				subs.push((Rc::clone(&level), index));
				Some(level)
			},
			_ => None,
		};
		if !disabled
			&& child.is_none()
			&& let Some(f) = on_click.clone()
		{
			if keep_open {
				ui.on(row, EventKind::Click, move |app: &mut A, _| f(app));
			} else {
				// The item closes the menu itself, around its action.
				let t = Rc::clone(top);
				ui.on(row, EventKind::Click, move |app: &mut A, ev| {
					ev.stop();
					chosen(app, &t, row, Some(&f));
				});
			}
		}
		if keep_open && !disabled && child.is_none() {
			// The click stops short of the `.pop`'s closing handler.
			ui.on(row, EventKind::Click, |_: &mut A, ev| ev.stop());
		}
		entries.push(Entry {
			node: row,
			label,
			enabled: !disabled,
			on_click,
			lit: on_highlight.filter(|_| !disabled),
			sub: child,
			keep_open,
		});
	}
	let level = Rc::new(Level {
		root,
		entries,
		sel: Cell::new(None),
		open: Cell::new(None),
		parent: RefCell::new(None),
		typed: RefCell::new(TypeAhead::new()),
		top: Rc::clone(top),
	});
	// Submenus hang outside the box: apps' scrolling `.pop` must not clip it.
	ui.toggle_class(root, "has-subs", !subs.is_empty());
	for (sub, index) in subs {
		*sub.parent.borrow_mut() = Some((Rc::downgrade(&level), index));
	}
	wire(ui, &level, &rows);
	level
}

/// Installs a level's pointer and key handlers (`rows`: its control rows).
fn wire<A: HasUi>(ui: &mut Ui<A>, level: &Rc<Level<A>>, rows: &[NodeId]) {
	for &row in rows {
		for kind in [EventKind::PointerEnter, EventKind::FocusIn] {
			let l = Rc::clone(level);
			ui.on(row, kind, move |app: &mut A, _| unhighlight(app.ui(), &l));
		}
	}
	for (i, entry) in level.entries.iter().enumerate() {
		let node = entry.node;
		if !entry.enabled {
			// Neither chooses nor closes.
			ui.on(node, EventKind::Click, |_: &mut A, ev| ev.stop());
			continue;
		}
		let l = Rc::clone(level);
		ui.on(node, EventKind::PointerEnter, move |app: &mut A, _| hover(app, &l, i));
		if entry.sub.is_some() {
			let l = Rc::clone(level);
			ui.on(node, EventKind::Click, move |app: &mut A, ev| {
				ev.stop();
				open_sub(app.ui(), &l, i, false);
			});
		}
	}
	let l = Rc::clone(level);
	ui.on(level.root, EventKind::KeyDown, move |app: &mut A, ev| {
		let ui = app.ui();
		// Keys belong to the level holding focus; a submenu's unhandled keys
		// bubble through its parent's `.pop` untouched.
		if ui.closest(ev.target, ".pop") != Some(l.root) || ev.mods.primary || ev.mods.secondary {
			return;
		}
		let Some(key) = ev.key else {
			return;
		};
		if key == Key::Tab {
			// Focus stays in the menu, going through its rows' controls.
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			if !crate::focus::focusables(ui, l.root).is_empty() {
				crate::focus::cycle(ui, l.root, !ev.mods.shift);
			}
			return;
		}
		if (key == Key::Escape && super::popover::dismiss_top_layer(app)) || key_down(app, &l, key) {
			ev.prevent();
			ev.stop();
		}
	});
}

/// Finds a mounted submenu level by its root.
fn find_level<A: 'static>(level: &Rc<Level<A>>, root: NodeId) -> Option<Rc<Level<A>>> {
	if level.root == root {
		return Some(Rc::clone(level));
	}
	level
		.entries
		.iter()
		.filter_map(|entry| entry.sub.as_ref())
		.find_map(|sub| find_level(sub, root))
}

/// Handles `key` on `level`; returns whether it was one of the menu's keys.
fn key_down<A: HasUi>(app: &mut A, level: &Rc<Level<A>>, key: Key) -> bool {
	let enabled: Vec<bool> = level.entries.iter().map(|e| e.enabled).collect();
	let sel = level.sel.get();
	let ui = app.ui();
	match key {
		Key::Down | Key::Up => {
			let next = step(&enabled, sel, key == Key::Down);
			close_sub(ui, level);
			highlight(ui, level, next);
		},
		Key::Home | Key::End => {
			let next = step(&enabled, None, key == Key::Home);
			close_sub(ui, level);
			highlight(ui, level, next);
		},
		Key::Right => {
			if let Some(i) = sel.filter(|&i| level.entries[i].sub.is_some()) {
				open_sub(ui, level, i, true);
			}
		},
		Key::Left => {
			back_to_parent(ui, level);
		},
		Key::Escape => {
			if !back_to_parent(ui, level) {
				close_all(app, &level.top, Exit::Dismissed);
			}
		},
		Key::Enter | Key::Space => {
			if let Some(i) = sel {
				choose(app, level, i);
			}
		},
		Key::Char(c) => {
			let now = ui.now;
			let found = {
				let mut typed = level.typed.borrow_mut();
				typed.push(c, now);
				let entries = &level.entries;
				typed.find(entries.len(), sel.unwrap_or(0), |i| {
					if entries[i].enabled {
						entries[i].label.as_str()
					} else {
						""
					}
				})
			};
			if found.is_some() {
				close_sub(ui, level);
				highlight(ui, level, found);
			}
		},
		_ => return false,
	}
	true
}

/// Closes `level` when it is a submenu, highlighting its item in the
/// parent; returns whether it was one.
fn back_to_parent<A: 'static>(ui: &mut Ui<A>, level: &Rc<Level<A>>) -> bool {
	let parent = level
		.parent
		.borrow()
		.as_ref()
		.and_then(|(p, i)| Some((p.upgrade()?, *i)));
	let Some((parent, index)) = parent else {
		return false;
	};
	close_sub(ui, &parent);
	highlight(ui, &parent, Some(index));
	true
}

/// Chooses entry `i` of `level`: opens its submenu (on its first item) or
/// runs its action and closes the whole menu (unless the entry keeps it
/// open).
fn choose<A: HasUi>(app: &mut A, level: &Rc<Level<A>>, i: usize) {
	let entry = &level.entries[i];
	if !entry.enabled {
		return;
	}
	if entry.sub.is_some() {
		open_sub(app.ui(), level, i, true);
		return;
	}
	let node = entry.node;
	let action = entry.on_click.clone();
	if entry.keep_open {
		if let Some(f) = action {
			f(app);
		}
	} else {
		chosen(app, &level.top, node, action.as_ref());
	}
}

/// Runs the `action` of chosen item `node`, then closes the whole menu as a
/// choice does ([`MenuHandle::leave`]). The menu is `.choosing` meanwhile:
/// an action closing the menu it sits in ([`MenuHandle::close`], as an
/// app's commands close its chrome) starts that exit instead of removing it.
fn chosen<A: HasUi>(app: &mut A, top: &Top<A>, node: NodeId, action: Option<&Callback<A>>) {
	let ui = app.ui();
	if ui.contains(top.handle.root) {
		ui.add_class(top.handle.root, "choosing");
	}
	if let Some(f) = action {
		f(app);
	}
	close_all(app, top, Exit::Chose(Some(node)));
}

/// The pointer entered entry `i`: highlights it and, once it has rested
/// there for [`SUBMENU_DELAY_MS`], opens its submenu or closes a sibling's.
fn hover<A: HasUi>(app: &mut A, level: &Rc<Level<A>>, i: usize) {
	let ui = app.ui();
	if level.sel.get() == Some(i) && ui.focused() == Some(level.entries[i].node) {
		return;
	}
	highlight(ui, level, Some(i));
	if level.open.get() == Some(i) {
		return;
	}
	let l = Rc::clone(level);
	ui.after(SUBMENU_DELAY_MS, move |app: &mut A| {
		let ui = app.ui();
		// Gone, or fading after a choice made while the pointer rested.
		if !l.top.handle.is_open(ui) || l.sel.get() != Some(i) || l.open.get() == Some(i) {
			return;
		}
		close_sub(ui, &l);
		if l.entries[i].sub.is_some() {
			open_sub(ui, &l, i, false);
		}
	});
}

/// Moves the highlight (`.sel`) of `level` to entry `to` and focuses it
/// (the level's `.pop` itself for none), unless the menu leaves focus
/// where it is ([`Menu::keep_focus`]).
fn highlight<A: 'static>(ui: &mut Ui<A>, level: &Level<A>, to: Option<usize>) {
	let was = level.sel.get();
	if let Some(old) = was {
		ui.remove_class(level.entries[old].node, "sel");
	}
	level.sel.set(to);
	if was != to {
		lit(ui, level, was, false);
		lit(ui, level, to, true);
	}
	let focus = !level.top.unfocused;
	match to {
		Some(i) => {
			let node = level.entries[i].node;
			ui.add_class(node, "sel");
			if focus {
				ui.focus(node);
			}
			ui.scroll_into_view(node, stencil_ui::ScrollBlock::Nearest);
		},
		None if focus => ui.focus(level.root),
		None => {},
	}
}

/// Takes the highlight off `level`'s entries, leaving focus where it is (a
/// control row's control, or the item it was on, which ⏎ then leaves
/// alone).
fn unhighlight<A: 'static>(ui: &mut Ui<A>, level: &Level<A>) {
	if let Some(old) = level.sel.take() {
		ui.remove_class(level.entries[old].node, "sel");
		lit(ui, level, Some(old), false);
	}
}

/// Tells entry `i` of `level` (if any) that it gained (`on`) or lost the
/// highlight ([`MenuItem::on_highlight`]), once the event at hand is done.
fn lit<A: 'static>(ui: &mut Ui<A>, level: &Level<A>, i: Option<usize>, on: bool) {
	if let Some(f) = i.and_then(|i| level.entries[i].lit.clone()) {
		ui.after(0.0, move |app: &mut A| f(app, on));
	}
}

/// Opens the submenu of entry `i` beside it (right, or left without room),
/// closing any other; `first` highlights its first item (keyboard).
fn open_sub<A: 'static>(ui: &mut Ui<A>, level: &Rc<Level<A>>, i: usize, first: bool) {
	let Some(sub) = level.entries[i].sub.clone() else {
		return;
	};
	if level.open.get() != Some(i) {
		close_sub(ui, level);
		let opener = level.entries[i].node;
		ui.remove_attr(sub.root, "hidden");
		ui.set_attr(opener, "aria-expanded", "true");
		ui.add_class(opener, "open");
		level.open.set(Some(i));
		place_sub(ui, level.root, opener, sub.root);
	}
	if level.sel.get() != Some(i) {
		highlight(ui, level, Some(i));
	}
	if first {
		let enabled: Vec<bool> = sub.entries.iter().map(|e| e.enabled).collect();
		highlight(ui, &sub, step(&enabled, None, true));
	}
}

/// Positions submenu `pop` (absolutely, in its parent `.pop`'s box) beside
/// `opener`, its first item level with the opener, kept in the viewport.
fn place_sub<A: 'static>(ui: &mut Ui<A>, parent: NodeId, opener: NodeId, pop: NodeId) {
	let p = ui.rect(parent);
	let o = ui.rect(opener);
	let stencil_ui::gfx::Size { w: pw, h: _ } = ui.box_size(parent);
	let stencil_ui::gfx::Size { w, h } = ui.box_size(pop);
	let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
	// The sheet's px (padding, the first item's offset) in window px.
	let z = ui.current_zoom(pop);
	// Overlap the parent's padding so the pointer crosses no gap.
	let right = pw - 4.0 * z;
	let left = if p.x + right + w > vw - EDGE && p.x - w + 4.0 * z >= EDGE {
		4.0 * z - w
	} else {
		right
	};
	let mut top = o.y - p.y - 6.0 * z;
	if p.y + top + h > vh - EDGE {
		top = vh - EDGE - h - p.y;
	}
	top = top.max(EDGE - p.y);
	put(ui, pop, left, top);
}

/// Closes `level`'s open submenu (and its own, recursively).
fn close_sub<A: 'static>(ui: &mut Ui<A>, level: &Level<A>) {
	let Some(i) = level.open.take() else {
		return;
	};
	let opener = level.entries[i].node;
	ui.set_attr(opener, "aria-expanded", "false");
	ui.remove_class(opener, "open");
	if let Some(sub) = &level.entries[i].sub {
		close_sub(ui, sub);
		if let Some(s) = sub.sel.take() {
			ui.remove_class(sub.entries[s].node, "sel");
		}
		ui.set_attr(sub.root, "hidden", true);
	}
	// Focus left in the closed submenu returns to its item.
	if ui.focused().is_some_and(|f| {
		ui.closest(f, ".pop") != Some(level.root) && ui.ancestors(f).any(|a| a == level.root)
	}) {
		ui.focus(opener);
	}
}

/// Closes the whole menu (focus goes back) as `exit` says and runs its
/// `on_close`; nothing for one already fading after a choice.
fn close_all<A: HasUi>(app: &mut A, top: &Top<A>, exit: Exit) {
	let ui = app.ui();
	let root = top.handle.root;
	if ui.contains(root) && ui.has_class(root, "closing") && !ui.has_class(root, "choosing") {
		return;
	}
	match exit {
		Exit::Dismissed => top.handle.close(ui),
		Exit::Chose(item) => top.handle.leave(ui, item),
	}
	if let Some(f) = &top.on_close {
		f(app);
	}
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use stencil_math::Vec2;
	use stencil_ui::{
		Event, EventKind, HasUi, InputEvent, Key, Modifiers, NodeId, Pointer, PointerButton, Tag, Ui,
	};

	use super::{Menu, MenuHandle, MenuItem, step};

	/// Minimal app logging chosen items.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// What ran.
		log: Rc<RefCell<Vec<String>>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// An item logging its label.
	fn item(label: &'static str) -> MenuItem<App> {
		MenuItem::new(label).on_click(move |app: &mut App| app.log.borrow_mut().push(label.into()))
	}

	/// An app with a focused button (the menu's opener) and `menu` open.
	fn open(menu: Menu<App>) -> (App, NodeId, MenuHandle) {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(800.0, 600.0, 1.0);
		let body = app.ui.body();
		let opener = app.ui.create(Tag::Button);
		app.ui.append(body, opener);
		app.ui.focus(opener);
		let log = Rc::clone(&app.log);
		let menu = menu.on_close(move |_: &mut App| log.borrow_mut().push("closed".into()));
		let handle = menu.open(&mut app.ui, 10.0, 10.0);
		app.ui.update(0.0);
		(app, opener, handle)
	}

	fn press(app: &mut App, key: Key) {
		let event = InputEvent::KeyDown {
			key,
			mods: Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		};
		Ui::handle_input(app, event);
	}

	/// The focused element's text.
	fn focused(app: &App) -> String {
		app.ui.focused().map_or_default(|f| app.ui.text_content(f))
	}

	/// Clicks the row of `menu` reading `label`.
	fn click(app: &mut App, menu: MenuHandle, label: &str) {
		let ui = &mut app.ui;
		let row = ui
			.children(menu.root)
			.iter()
			.copied()
			.find(|&n| ui.text_content(n) == label)
			.expect("row");
		let r = ui.rect(row);
		let (x, y) = r.center().into();
		Ui::handle_input(app, InputEvent::PointerDown {
			x,
			y,
			button: PointerButton::Primary,
			clicks: 1,
			pointer: Pointer::MOUSE,
			mods: Modifiers::default(),
		});
		Ui::handle_input(app, InputEvent::PointerUp {
			x,
			y,
			button: PointerButton::Primary,
			pointer: Pointer::MOUSE,
			mods: Modifiers::default(),
		});
	}

	/// An app with a `viewport` and a button at (`x`, `y`) opening `menu`
	/// below it.
	fn open_under(menu: Menu<App>, viewport: Vec2, x: f32, y: f32) -> (App, NodeId, NodeId) {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(viewport.x, viewport.y, 1.0);
		let body = app.ui.body();
		let anchor = app.ui.create(Tag::Button);
		app.ui.append(body, anchor);
		app.ui
			.set_style(anchor, format!("position:fixed;left:{x}px;top:{y}px;width:40px;height:30px"));
		app.ui.update(0.0);
		let handle = menu.open_below(&mut app.ui, anchor);
		app.ui.update(0.0);
		// Past the entrance animation: bounding rects include its transform.
		app.ui.update(1000.0);
		(app, anchor, handle.root)
	}

	fn rows(n: usize, label: &'static str) -> Menu<App> {
		(0..n).fold(Menu::default(), |m, _| m.item(item(label)))
	}

	#[test]
	fn a_menu_that_fits_opens_below_unchanged() {
		let (mut app, anchor, root) =
			open_under(rows(3, "Copy"), Vec2::new(800.0, 600.0), 20.0, 20.0);
		let (a, m) = (app.ui.rect(anchor), app.ui.rect(root));
		assert!((m.y - (a.y + a.h + 4.0)).abs() < 0.5, "4px below: {m:?}");
		assert!(!app.ui.has_class(root, "scroll"));
	}

	#[test]
	fn a_menu_taller_than_both_sides_scrolls_below_its_anchor() {
		let (mut app, anchor, root) =
			open_under(rows(20, "Copy"), Vec2::new(800.0, 400.0), 20.0, 20.0);
		let (a, m) = (app.ui.rect(anchor), app.ui.rect(root));
		assert!(app.ui.has_class(root, "scroll"));
		assert!(m.y >= a.y + a.h, "clear of the anchor: {m:?}");
		assert!(m.y + m.h <= 400.0 - 8.0 + 0.5, "inside the viewport: {m:?}");
	}

	#[test]
	fn a_menu_near_the_right_edge_keeps_its_width() {
		let label = "Keep the tool after drawing a shape";
		let (left, _, root) = open_under(rows(2, label), Vec2::new(800.0, 600.0), 20.0, 20.0);
		let wide = left.ui.box_size(root).w;
		let (mut right, _, root) = open_under(rows(2, label), Vec2::new(800.0, 600.0), 740.0, 20.0);
		let m = right.ui.rect(root);
		assert!((right.ui.box_size(root).w - wide).abs() < 0.5, "not squeezed");
		assert!(m.x + m.w <= 792.5, "shifted left onto the screen: {m:?}");
	}

	#[test]
	fn step_skips_disabled_and_wraps() {
		let enabled = [false, true, false, true, true];
		assert_eq!(step(&enabled, None, true), Some(1));
		assert_eq!(step(&enabled, None, false), Some(4));
		assert_eq!(step(&enabled, Some(1), true), Some(3));
		assert_eq!(step(&enabled, Some(4), true), Some(1));
		assert_eq!(step(&enabled, Some(1), false), Some(4));
		assert_eq!(step(&[false, false], None, true), None);
		assert_eq!(step(&[], Some(0), true), None);
	}

	#[test]
	fn keys_walk_enabled_items_and_choose() {
		let menu = Menu::default()
			.item(MenuItem::section("Edit"))
			.item(item("Cut").disabled(true))
			.item(item("Copy"))
			.item(MenuItem::separator())
			.item(item("Paste"));
		let (mut app, opener, handle) = open(menu);
		assert_eq!(app.ui.focused(), Some(handle.root));
		press(&mut app, Key::Down);
		assert_eq!(focused(&app), "Copy");
		press(&mut app, Key::Down);
		assert_eq!(focused(&app), "Paste");
		press(&mut app, Key::Down);
		assert_eq!(focused(&app), "Copy", "wraps past the disabled Cut");
		press(&mut app, Key::End);
		press(&mut app, Key::Enter);
		assert_eq!(*app.log.borrow(), ["Paste", "closed"]);
		assert!(!handle.is_open(&app.ui));
		assert_eq!(app.ui.focused(), Some(opener), "focus goes back to the opener");
	}

	#[test]
	fn submenus_open_right_and_close_left_one_layer_per_escape() {
		let menu = Menu::default()
			.item(item("Open"))
			.item(MenuItem::submenu("Export", vec![
				item("CSV").disabled(true),
				item("JSON"),
				MenuItem::submenu("SQL", vec![item("Schema"), item("Everything")]),
			]));
		let (mut app, _, handle) = open(menu);
		for key in [Key::Down, Key::Down, Key::Right] {
			press(&mut app, key);
		}
		assert_eq!(focused(&app), "JSON", "→ opens on the first enabled item");
		press(&mut app, Key::Down);
		press(&mut app, Key::Enter);
		assert_eq!(focused(&app), "Schema", "⏎ on a submenu item opens it");
		press(&mut app, Key::Escape);
		assert!(focused(&app).starts_with("SQL"), "Esc closes one level");
		press(&mut app, Key::Left);
		assert!(focused(&app).starts_with("Export"));
		press(&mut app, Key::Right);
		press(&mut app, Key::Up);
		press(&mut app, Key::Right);
		press(&mut app, Key::Down);
		press(&mut app, Key::Space);
		assert_eq!(*app.log.borrow(), ["Everything", "closed"]);
		assert!(!handle.is_open(&app.ui));
	}

	#[test]
	fn letters_jump_to_matching_items() {
		let menu = Menu::default()
			.item(item("Browse"))
			.item(item("Structure"))
			.item(item("Script").disabled(true))
			.item(item("SQL"));
		let (mut app, ..) = open(menu);
		press(&mut app, Key::Char('s'));
		assert_eq!(focused(&app), "Structure");
		press(&mut app, Key::Char('s'));
		assert_eq!(focused(&app), "SQL", "repeating the letter cycles, skipping disabled");
	}

	#[test]
	fn checks_and_select_mark_the_current_choice() {
		let menu = Menu::default()
			.item(item("Light").radio(false))
			.item(item("Dark").radio(true))
			.item(item("Plain"))
			.select(1);
		let (app, _, handle) = open(menu);
		let rows = app.ui.children(handle.root).to_vec();
		let attr = |n, a| {
			app.ui
				.attr(n, a)
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
		};
		assert_eq!(attr(rows[1], "role").as_deref(), Some("menuitemradio"));
		assert_eq!(attr(rows[1], "aria-checked").as_deref(), Some("true"));
		assert_eq!(attr(rows[2], "aria-checked"), None);
		assert!(app.ui.has_class(rows[1], "sel"));
		assert_eq!(focused(&app), "Dark");
	}

	#[test]
	fn keep_open_items_leave_the_menu_open_while_others_close_it() {
		let menu = Menu::default()
			.item(item("Zoom in").keep_open())
			.item(item("Zoom to fit"));
		let (mut app, opener, handle) = open(menu);
		app.ui.update(10_000.0);
		click(&mut app, handle, "Zoom in");
		click(&mut app, handle, "Zoom in");
		assert!(handle.is_open(&app.ui), "a click keeps it open");
		press(&mut app, Key::Home);
		assert_eq!(focused(&app), "Zoom in");
		press(&mut app, Key::Enter);
		assert!(handle.is_open(&app.ui), "so does ⏎");
		assert_eq!(*app.log.borrow(), ["Zoom in", "Zoom in", "Zoom in"]);
		click(&mut app, handle, "Zoom to fit");
		assert!(!handle.is_open(&app.ui), "any other item closes it");
		assert_eq!(*app.log.borrow(), ["Zoom in", "Zoom in", "Zoom in", "Zoom to fit", "closed"]);
		assert_eq!(app.ui.focused(), Some(opener));
	}

	/// A menu opened beside the field a finger types in: the keys never
	/// leave the field, so its keyboard stays up, and a row still runs.
	#[test]
	fn a_menu_keeping_focus_leaves_the_keys_where_they_were() {
		let menu = Menu::default()
			.item(item("Photo Library"))
			.item(item("Take Photo"))
			.keep_focus();
		let (mut app, field, handle) = open(menu);
		assert!(handle.is_open(&app.ui));
		assert_eq!(app.ui.focused(), Some(field), "opening it");
		app.ui.update(10_000.0);
		// A pointer resting on a row highlights it, no more.
		let row = app.ui.children(handle.root)[0];
		let r = app.ui.rect(row);
		let c = r.center();
		Ui::handle_input(&mut app, InputEvent::PointerMove {
			x:       c.x,
			y:       c.y,
			pointer: Pointer::MOUSE,
			mods:    Modifiers::default(),
		});
		assert!(app.ui.has_class(row, "sel"));
		assert_eq!(app.ui.focused(), Some(field), "pointing in it");
		click(&mut app, handle, "Take Photo");
		assert_eq!(*app.log.borrow(), ["Take Photo", "closed"]);
		assert!(!handle.is_open(&app.ui));
		assert_eq!(app.ui.focused(), Some(field), "and choosing in it");
	}

	#[test]
	fn a_chosen_item_blinks_and_its_menu_fades_before_it_goes() {
		let (mut app, opener, handle) = open(Menu::default().item(item("Copy")).item(item("Paste")));
		press(&mut app, Key::Down);
		let row = app.ui.focused().expect("the first item");
		press(&mut app, Key::Enter);
		assert!(!handle.is_open(&app.ui), "closed for the app at once");
		assert_eq!(app.ui.focused(), Some(opener), "the keys are back where they were");
		assert!(app.ui.contains(handle.root), "still drawn while it fades");
		assert!(app.ui.has_class(handle.root, "closing"));
		assert!(app.ui.has_class(row, "chosen"), "the chosen item blinks");
		assert!(app.ui.attr(handle.root, "inert").is_some(), "and takes no more input");
		assert_eq!(*app.log.borrow(), ["Copy", "closed"]);
		app.ui
			.update(super::MENU_BLINK_MS + super::MENU_FADE_MS + 1.0);
		stencil_ui::run_callbacks(&mut app);
		assert!(!app.ui.contains(handle.root), "gone after the blink and the fade");
	}

	#[test]
	fn an_action_closing_its_own_menu_still_leaves_with_the_exit() {
		let slot: Rc<RefCell<Option<MenuHandle>>> = Rc::default();
		let own = Rc::clone(&slot);
		let split = MenuItem::new("Split").on_click(move |app: &mut App| {
			if let Some(menu) = *own.borrow() {
				menu.close(&mut app.ui);
			}
		});
		let (mut app, opener, handle) = open(Menu::default().item(split));
		*slot.borrow_mut() = Some(handle);
		press(&mut app, Key::Down);
		press(&mut app, Key::Enter);
		assert!(!handle.is_open(&app.ui), "closed for the app by its own action");
		assert!(app.ui.contains(handle.root), "its exit still plays");
		assert_eq!(app.ui.focused(), Some(opener));
		assert_eq!(*app.log.borrow(), ["closed"]);
		app.ui
			.update(super::MENU_BLINK_MS + super::MENU_FADE_MS + 1.0);
		stencil_ui::run_callbacks(&mut app);
		assert!(!app.ui.contains(handle.root));
	}

	#[test]
	fn a_written_shortcut_becomes_a_plain_glyph_string() {
		let (app, _, handle) = open(Menu::default().item(item("Copy").keys("⇧⌘C")));
		let keys = app.ui.query_all(".mi > .sub .kbds.plain").expect("parses");
		let keys: Vec<String> = keys.iter().map(|&n| app.ui.text_content(n)).collect();
		assert_eq!(keys, ["⇧⌘C"]);
		assert!(handle.is_open(&app.ui));
	}

	#[test]
	fn escape_closes_and_disabled_clicks_are_ignored() {
		let menu = Menu::default().item(item("Delete").danger().disabled(true));
		let (mut app, opener, handle) = open(menu);
		press(&mut app, Key::Enter);
		assert!(handle.is_open(&app.ui));
		press(&mut app, Key::Escape);
		assert!(!handle.is_open(&app.ui));
		assert_eq!(*app.log.borrow(), ["closed"]);
		assert_eq!(app.ui.focused(), Some(opener));
	}

	#[test]
	fn a_press_on_a_surface_keeping_it_closes_the_menu_opened_from_there() {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(800.0, 600.0, 1.0);
		// A canvas: focused when the menu opened, it keeps every press to
		// itself and takes focus back.
		let body = app.ui.body();
		let canvas = app.ui.create(Tag::Div);
		app.ui.append(body, canvas);
		app.ui.set_attr(canvas, "tabindex", "0");
		app.ui
			.set_style(canvas, "position:fixed;left:400px;top:300px;width:100px;height:100px");
		app.ui
			.on(canvas, EventKind::PointerDown, move |app: &mut App, ev: &mut Event| {
				ev.prevent();
				ev.stop();
				app.ui.focus(canvas);
			});
		app.ui.focus(canvas);
		let log = Rc::clone(&app.log);
		let handle = rows(2, "Copy")
			.on_close(move |_: &mut App| log.borrow_mut().push("closed".into()))
			.open(&mut app.ui, 10.0, 10.0);
		app.ui.update(0.0);
		let down = InputEvent::PointerDown {
			x:       450.0,
			y:       350.0,
			button:  PointerButton::Primary,
			clicks:  1,
			pointer: Pointer::MOUSE,
			mods:    Modifiers::default(),
		};
		Ui::handle_input(&mut app, down);
		assert!(!handle.is_open(&app.ui));
		assert_eq!(*app.log.borrow(), ["closed"]);
		assert_eq!(app.ui.focused(), Some(canvas));
	}

	/// Opens a menu with a submenu at (100, 50) under `zoom`, then its
	/// submenu: the menu's top-left and the submenu's offset from it.
	fn zoomed(zoom: f32) -> (Vec2, Vec2) {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui
			.add_sheet("zoom", &format!("body>.pop{{zoom:{zoom}}}"));
		app.ui.set_viewport(1600.0, 1200.0, 1.0);
		let menu = Menu::default()
			.item(item("Open"))
			.item(MenuItem::submenu("Export", vec![item("CSV")]));
		let handle = menu.open(&mut app.ui, 100.0, 50.0);
		for key in [Key::Down, Key::Down, Key::Right] {
			press(&mut app, key);
		}
		// Past the opening animations (they start on the first frame):
		// rects without their scale.
		app.ui.update(0.0);
		app.ui.update(10_000.0);
		let r = app.ui.rect(handle.root);
		let sub = app
			.ui
			.focused()
			.and_then(|f| app.ui.parent(f))
			.expect("submenu");
		let s = app.ui.rect(sub);
		(r.origin(), s.origin() - r.origin())
	}

	#[test]
	fn a_zoomed_menu_opens_at_the_point_and_scales_its_submenu_offset() {
		let (at, plain) = zoomed(1.0);
		assert_eq!(at, Vec2::new(100.0, 50.0));
		let (at, double) = zoomed(2.0);
		assert_eq!(at, Vec2::new(100.0, 50.0), "window px, not multiplied by the zoom");
		for (d, p) in [double.x, double.y].into_iter().zip([plain.x, plain.y]) {
			assert!(
				(d - 2.0 * p).abs() < 0.5,
				"the submenu sits as at zoom 1, scaled: {double:?} {plain:?}"
			);
		}
	}
}
