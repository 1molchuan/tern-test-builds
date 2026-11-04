//! Choosers: [`Select`] (a compact button showing the current option that
//! opens a kit [`Menu`] of the options, the current one checked) and
//! [`Combo`] (an editable field with a dropdown of suggestions, for free
//! text with common values: SQL types, collations).
//!
//! Both are tier-2 components (see [`super`]): their live state is typed
//! per-node state on the root ([`Ui::state`]), their handles `Copy`.

use std::{marker::PhantomData, rc::Rc};

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, Props, Tag, Ui, css::Property as P,
};

use super::{FieldHandle, Menu, MenuHandle, MenuItem, TypeAhead};

/// One choice of a [`Select`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOption<T> {
	/// What choosing it sets.
	pub value:    T,
	/// Its label (the button shows it while chosen).
	pub label:    String,
	/// Leading icon.
	pub icon:     Option<AnyIcon>,
	/// Trailing detail in the menu (mono, dim): a keycap, a count.
	pub detail:   Option<String>,
	/// Shown but not choosable.
	pub disabled: bool,
}

impl<T> SelectOption<T> {
	/// An option labeled `label`.
	pub fn new(value: T, label: impl Into<String>) -> Self {
		Self { value, label: label.into(), icon: None, detail: None, disabled: false }
	}

	/// Sets the leading icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Sets the trailing detail.
	#[must_use]
	pub fn detail(mut self, detail: impl Into<String>) -> Self {
		self.detail = Some(detail.into());
		self
	}

	/// Makes it not choosable.
	#[must_use]
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}
}

/// Change callback.
type OnChange<A, T> = Rc<dyn Fn(&mut A, &T)>;

/// A dropdown chooser: `<button class="sel-btn" aria-haspopup="menu"
/// aria-expanded="…">[icon]<span class="v">Label</span><svg chev/></button>`.
///
/// Click, Space, ⏎, ↓ or ↑ open the options as a kit [`Menu`] under it,
/// the current one checked and highlighted; letters typed on the closed
/// button choose the next option starting with them (Finder-style), as a
/// native popup button does. `on_change` runs after the user chose a
/// different option.
#[derive(Props)]
pub struct Select<A: 'static, T: 'static> {
	/// Replaces the options.
	options:     Vec<SelectOption<T>>,
	/// Sets the current value.
	value:       Option<T>,
	/// Sets the text shown while nothing is chosen.
	#[prop(into)]
	placeholder: String,
	/// Names the control (`aria-label`) when no form label does.
	#[prop(into)]
	label:       Option<String>,
	/// Compact (26px) variant for toolbars.
	sm:          bool,
	/// Mono labels (types, encodings, identifiers).
	mono:        bool,
	/// Starts disabled.
	disabled:    bool,
	/// Sets the callback run with the new value.
	#[prop(skip)]
	on_change:   Option<OnChange<A, T>>,
}

impl<A: 'static, T: 'static> Select<A, T> {
	/// Sets the callback run with the new value.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &T) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}
}

impl<A: 'static, T: Clone + PartialEq + 'static> Select<A, T> {
	/// Appends one option.
	#[must_use]
	pub fn option(mut self, value: T, label: impl Into<String>) -> Self {
		self.options.push(SelectOption::new(value, label));
		self
	}
}

/// A [`Select`]'s live state, on its `.sel-btn`.
struct SelectState<A: 'static, T: 'static> {
	/// The button's icon slot.
	icon:        NodeId,
	/// Its label text node.
	text:        NodeId,
	/// The choices.
	options:     Vec<SelectOption<T>>,
	/// The current choice.
	value:       Option<T>,
	/// Shown while nothing is chosen.
	placeholder: String,
	/// The open menu.
	menu:        Option<MenuHandle>,
	/// A press on the button closed the menu: the click that follows must
	/// not open it again.
	toggled:     bool,
	/// Type-ahead on the closed button.
	typed:       TypeAhead,
	/// Change callback.
	on_change:   Option<OnChange<A, T>>,
}

/// A mounted [`Select`]: its `.sel-btn`, whose state it reads.
pub struct SelectHandle<A: 'static, T: 'static> {
	/// The `.sel-btn`.
	root:   NodeId,
	/// The state's types.
	marker: PhantomData<fn() -> (A, T)>,
}

impl<A: 'static, T: 'static> Clone for SelectHandle<A, T> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<A: 'static, T: 'static> Copy for SelectHandle<A, T> {}

impl<A: 'static, T: 'static> Handle for SelectHandle<A, T> {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: HasUi, T: Clone + PartialEq + 'static> SelectHandle<A, T> {
	/// The `.sel-btn`.
	pub const fn root(self) -> NodeId {
		self.root
	}

	/// The current value.
	pub fn value(self, ui: &Ui<A>) -> Option<T> {
		ui.state::<SelectState<A, T>>(self.root)
			.and_then(|s| s.value.clone())
	}

	/// Shows `value` as chosen (no callback runs); `None` shows the
	/// placeholder.
	pub fn set_value(self, ui: &mut Ui<A>, value: Option<T>) {
		if let Some(s) = ui.state_mut::<SelectState<A, T>>(self.root) {
			s.value = value;
		}
		render::<A, T>(ui, self.root);
	}

	/// Replaces the options, keeping the value (the app re-sets it when it
	/// is gone).
	pub fn set_options(self, ui: &mut Ui<A>, options: Vec<SelectOption<T>>) {
		if let Some(s) = ui.state_mut::<SelectState<A, T>>(self.root) {
			s.options = options;
		}
		self.close(ui);
		render::<A, T>(ui, self.root);
	}

	/// Enables or disables it (closing its menu).
	pub fn set_disabled(self, ui: &mut Ui<A>, disabled: bool) {
		self.close(ui);
		if disabled {
			ui.set_attr(self.root, "disabled", true);
		} else {
			ui.remove_attr(self.root, "disabled");
		}
		ui.toggle_class(self.root, "dis", disabled);
	}

	/// Opens the options menu.
	pub fn open(self, ui: &mut Ui<A>) {
		open::<A, T>(ui, self.root);
	}

	/// Closes the options menu if open.
	pub fn close(self, ui: &mut Ui<A>) {
		let menu = ui
			.state_mut::<SelectState<A, T>>(self.root)
			.and_then(|s| s.menu.take());
		if let Some(menu) = menu {
			menu.close(ui);
			ui.set_attr(self.root, "aria-expanded", "false");
		}
	}

	/// Whether the options menu is open.
	pub fn is_open(self, ui: &Ui<A>) -> bool {
		ui.state::<SelectState<A, T>>(self.root)
			.and_then(|s| s.menu)
			.is_some_and(|m| m.is_open(ui))
	}
}

/// Shows the current choice (or the placeholder) on button `root`.
fn render<A: 'static, T: PartialEq + 'static>(ui: &mut Ui<A>, root: NodeId) {
	let Some(s) = ui.state::<SelectState<A, T>>(root) else {
		return;
	};
	let current = s
		.value
		.as_ref()
		.and_then(|v| s.options.iter().find(|o| o.value == *v));
	let label = current
		.map_or(s.placeholder.as_str(), |o| o.label.as_str())
		.to_owned();
	let glyph = current.and_then(|o| o.icon);
	let (icon, text, empty) = (s.icon, s.text, current.is_none());
	ui.set_text(text, &label);
	ui.toggle_class(root, "empty", empty);
	ui.clear_children(icon);
	match glyph {
		Some(glyph) => {
			super::decorative_icon(ui, glyph, icon);
			ui.remove_attr(icon, "hidden");
		},
		None => ui.set_attr(icon, "hidden", true),
	}
}

/// Opens the options menu under button `root`, the current choice checked
/// and highlighted.
fn open<A: HasUi, T: Clone + PartialEq + 'static>(ui: &mut Ui<A>, root: NodeId) {
	let Some(s) = ui.state::<SelectState<A, T>>(root) else {
		return;
	};
	if s.menu.is_some_and(|m| m.is_open(ui)) || ui.has_class(root, "dis") {
		return;
	}
	let mut menu = Menu::default().class("sel-menu");
	let mut current = None;
	for (i, o) in s.options.iter().enumerate() {
		let on = s.value.as_ref() == Some(&o.value);
		if on {
			current = Some(i);
		}
		let mut item = MenuItem::new(o.label.clone())
			.radio(on)
			.disabled(o.disabled);
		if let Some(icon) = o.icon {
			item = item.lead(icon);
		}
		if let Some(d) = &o.detail {
			item = item.sub(d.clone());
		}
		item = item.on_click(move |app: &mut A| choose::<A, T>(app, root, i));
		menu = menu.item(item);
	}
	menu = menu.select(current.unwrap_or(0));
	if let Some(label) = ui.attr(root, "aria-label").and_then(|v| v.text()) {
		menu = menu.label(label.into_owned());
	}
	menu = menu.on_close(move |app: &mut A| {
		let ui = app.ui();
		let menu = ui.state::<SelectState<A, T>>(root).and_then(|s| s.menu);
		if menu.is_some_and(|m| !m.is_open(ui)) {
			if let Some(s) = ui.state_mut::<SelectState<A, T>>(root) {
				s.menu = None;
			}
			ui.set_attr(root, "aria-expanded", "false");
		}
	});
	let handle = menu.open_below(ui, root);
	if ui.has_class(root, "mono") {
		ui.add_class(handle.root, "mono");
	}
	if let Some(s) = ui.state_mut::<SelectState<A, T>>(root) {
		s.menu = Some(handle);
	}
	ui.set_attr(root, "aria-expanded", "true");
}

/// Chooses option `i` of button `root` (no-op when it is current or
/// disabled).
fn choose<A: HasUi, T: Clone + PartialEq + 'static>(app: &mut A, root: NodeId, i: usize) {
	let ui = app.ui();
	let Some(s) = ui.state_mut::<SelectState<A, T>>(root) else {
		return;
	};
	let Some(o) = s.options.get(i).filter(|o| !o.disabled) else {
		return;
	};
	if s.value.as_ref() == Some(&o.value) {
		return;
	}
	let value = o.value.clone();
	s.value = Some(value.clone());
	let on_change = s.on_change.clone();
	render::<A, T>(ui, root);
	if let Some(f) = on_change {
		f(app, &value);
	}
}

impl<A: HasUi, T: Clone + PartialEq + 'static> Component<A> for Select<A, T> {
	type Handle = SelectHandle<A, T>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> SelectHandle<A, T> {
		let root = ui.create(Tag::Button);
		ui.add_class(root, "sel-btn");
		ui.toggle_class(root, "sm", self.sm);
		ui.toggle_class(root, "mono", self.mono);
		ui.set_attr(root, "aria-haspopup", "menu");
		ui.set_attr(root, "aria-expanded", "false");
		if let Some(label) = self.label {
			ui.set_attr(root, "aria-label", label);
		}
		let icon = ui.create(Tag::Span);
		ui.add_class(icon, "sel-ic");
		ui.append(root, icon);
		let v = ui.create(Tag::Span);
		ui.add_class(v, "v");
		let text = ui.append_text(v, "");
		ui.append(root, v);
		super::decorative_glyph(ui, |g| g.chev, root);
		ui.append(parent, root);
		ui.set_state(root, SelectState {
			icon,
			text,
			options: self.options,
			value: self.value,
			placeholder: self.placeholder,
			menu: None,
			toggled: false,
			typed: TypeAhead::new(),
			on_change: self.on_change,
		});
		render::<A, T>(ui, root);
		let handle = SelectHandle { root, marker: PhantomData };
		handle.set_disabled(ui, self.disabled);
		ui.on(root, EventKind::PointerDown, move |app: &mut A, _| {
			let ui = app.ui();
			let open = ui
				.state_mut::<SelectState<A, T>>(root)
				.and_then(|s| s.menu.take());
			let open = open.filter(|m| m.is_open(ui));
			if let Some(s) = ui.state_mut::<SelectState<A, T>>(root) {
				s.toggled = open.is_some();
			}
			if let Some(m) = open {
				m.close(ui);
				ui.set_attr(root, "aria-expanded", "false");
			}
		});
		ui.on(root, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let ui = app.ui();
			let toggled = ui
				.state_mut::<SelectState<A, T>>(root)
				.is_some_and(|s| std::mem::take(&mut s.toggled));
			if !toggled {
				open::<A, T>(ui, root);
			}
		});
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			match ev.key {
				Some(Key::Down | Key::Up) => {
					ev.prevent();
					open::<A, T>(app.ui(), root);
				},
				Some(Key::Char(c)) => {
					ev.prevent();
					let ui = app.ui();
					let now = ui.now;
					let Some(s) = ui.state_mut::<SelectState<A, T>>(root) else {
						return;
					};
					let from = s
						.value
						.as_ref()
						.and_then(|v| s.options.iter().position(|o| o.value == *v))
						.unwrap_or(0);
					s.typed.push(c, now);
					let options = &s.options;
					let found = s.typed.find(options.len(), from, |i| {
						if options[i].disabled {
							""
						} else {
							options[i].label.as_str()
						}
					});
					if let Some(i) = found {
						choose::<A, T>(app, root, i);
					}
				},
				_ => {},
			}
		});
		handle
	}
}

/// Text callback.
type OnText<A> = Rc<dyn Fn(&mut A, &str)>;

/// The suggestions matching `text`, as indices into `all`.
///
/// Every one when `text` is empty or is itself a suggestion (the list then
/// shows all the alternatives), else those containing it case-insensitively,
/// prefix matches first.
pub fn suggest(all: &[String], text: &str) -> Vec<usize> {
	let needle = text.trim().to_lowercase();
	if needle.is_empty() || all.iter().any(|s| s.to_lowercase() == needle) {
		return (0..all.len()).collect();
	}
	let mut prefix = Vec::new();
	let mut inner = Vec::new();
	for (i, s) in all.iter().enumerate() {
		let s = s.to_lowercase();
		if s.starts_with(&needle) {
			prefix.push(i);
		} else if s.contains(&needle) {
			inner.push(i);
		}
	}
	prefix.extend(inner);
	prefix
}

/// An editable chooser: a text field whose dropdown offers suggestions.
///
/// The dropdown is a `.pop.combo-list` listbox (`role=combobox`) under the
/// field. Typing filters them ([`suggest`]); ↓↑ open and move through them, ⏎
/// takes the highlighted one, Esc closes the list; the chevron shows them all.
/// Focus stays in the field throughout.
#[derive(Props)]
pub struct Combo<A: 'static> {
	/// The field's look.
	#[prop(skip)]
	field:       super::TextField<A>,
	/// Sets the suggestions.
	suggestions: Vec<String>,
	/// Sets the callback run with the text after every edit or pick.
	#[prop(skip)]
	on_change:   Option<OnText<A>>,
}

impl<A: 'static> Combo<A> {
	/// Sets the callback run with the text after every edit or pick.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_change = Some(Rc::new(f));
		self
	}

	/// Sets the initial text.
	#[must_use]
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.field = self.field.value(value);
		self
	}

	/// Sets the placeholder.
	#[must_use]
	pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
		self.field = self.field.placeholder(placeholder);
		self
	}

	/// Names the field when no form label does.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.field = self.field.label(label);
		self
	}

	/// Mono text.
	#[must_use]
	pub fn mono(mut self, mono: bool) -> Self {
		self.field = self.field.mono(mono);
		self
	}

	/// Compact (26px) variant.
	#[must_use]
	pub fn sm(mut self, sm: bool) -> Self {
		self.field = self.field.sm(sm);
		self
	}

	/// Starts disabled.
	#[must_use]
	pub fn disabled(mut self, disabled: bool) -> Self {
		self.field = self.field.disabled(disabled);
		self
	}
}

/// A [`Combo`]'s live state, on its field's root.
struct ComboState<A: 'static> {
	/// The field.
	field:       FieldHandle,
	/// The open list.
	list:        Option<NodeId>,
	/// The listed suggestions (indices into `suggestions`).
	shown:       Vec<usize>,
	/// The highlighted row of the list.
	sel:         Option<usize>,
	/// The suggestions.
	suggestions: Vec<String>,
	/// Change callback.
	on_change:   Option<OnText<A>>,
}

/// A mounted [`Combo`]: its field, whose root holds the state.
pub struct ComboHandle<A: 'static> {
	/// The field.
	field:  FieldHandle,
	/// The state's type.
	marker: PhantomData<fn() -> A>,
}

impl<A: 'static> Clone for ComboHandle<A> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<A: 'static> Copy for ComboHandle<A> {}

impl<A: 'static> Handle for ComboHandle<A> {
	fn root(&self) -> NodeId {
		self.field.root
	}
}

impl<A: HasUi> ComboHandle<A> {
	/// The field (value, invalid state, focus).
	pub const fn field(self) -> FieldHandle {
		self.field
	}

	/// The text.
	pub fn value(self, ui: &Ui<A>) -> String {
		self.field.value(ui)
	}

	/// Replaces the text (no callback runs).
	pub fn set_value(self, ui: &mut Ui<A>, value: &str) {
		self.field.set_value(ui, value);
	}

	/// Replaces the suggestions.
	pub fn set_suggestions(self, ui: &mut Ui<A>, suggestions: Vec<String>) {
		if let Some(s) = ui.state_mut::<ComboState<A>>(self.field.root) {
			s.suggestions = suggestions;
		}
		close_list(ui, self.field.root);
	}

	/// Whether the suggestion list is open.
	pub fn is_open(self, ui: &Ui<A>) -> bool {
		ui.state::<ComboState<A>>(self.field.root)
			.is_some_and(|s| s.list.is_some())
	}
}

/// Closes the suggestion list of the combo on field root `root`.
fn close_list<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	let Some(s) = ui.state_mut::<ComboState<A>>(root) else {
		return;
	};
	let list = s.list.take();
	s.sel = None;
	let field = s.field;
	if let Some(list) = list
		&& ui.contains(list)
	{
		ui.remove(list);
	}
	ui.set_attr(field.input, "aria-expanded", "false");
	ui.remove_class(field.root, "open");
}

/// Opens (or refreshes) the list of the combo on field root `root` with the
/// suggestions for the field's text (`all`: every one); closes it when none
/// match.
fn show_list<A: HasUi>(ui: &mut Ui<A>, root: NodeId, all: bool) {
	let Some(s) = ui.state::<ComboState<A>>(root) else {
		return;
	};
	let field = s.field;
	let text = field.value(ui);
	let shown = if all {
		(0..s.suggestions.len()).collect()
	} else {
		suggest(&s.suggestions, &text)
	};
	if shown.is_empty() {
		close_list(ui, root);
		return;
	}
	let list = if let Some(list) = s.list.filter(|&l| ui.contains(l)) {
		ui.clear_children(list);
		list
	} else {
		let list = ui.create(Tag::Div);
		ui.add_class(list, "pop");
		ui.add_class(list, "combo-list");
		ui.set_attr(list, "role", "listbox");
		if ui.has_class(field.root, "mono") {
			ui.add_class(list, "mono");
		}
		let body = ui.body();
		ui.append(body, list);
		if let Some(s) = ui.state_mut::<ComboState<A>>(root) {
			s.list = Some(list);
		}
		ui.light_dismiss(list, Some(field.root), move |app: &mut A| close_list(app.ui(), root));
		list
	};
	let suggestions = ui
		.state_mut::<ComboState<A>>(root)
		.map_or_default(|s| std::mem::take(&mut s.suggestions));
	for (row, &i) in shown.iter().enumerate() {
		let opt = ui.create(Tag::Div);
		ui.add_class(opt, "mi");
		ui.set_attr(opt, "role", "option");
		ui.set_attr(opt, "aria-selected", "false");
		ui.append_text(opt, &suggestions[i]);
		ui.append(list, opt);
		// Keep focus (and the caret) in the field.
		ui.on(opt, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
		ui.on(opt, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			pick(app, root, row);
		});
	}
	if let Some(s) = ui.state_mut::<ComboState<A>>(root) {
		s.suggestions = suggestions;
		s.shown = shown;
		s.sel = None;
	}
	ui.set_attr(field.input, "aria-expanded", "true");
	ui.add_class(field.root, "open");
	// Window px into the list's style: over its zoom (an app may zoom
	// popovers); the gaps are the list's own px.
	let r = ui.rect(field.root);
	let z = ui.current_zoom(list);
	let gap = 4.0 * z;
	ui.style(list)
		.set(P::Left, r.x / z)
		.set(P::Top, (r.y + r.h + gap) / z)
		.set(P::MinWidth, r.w / z);
	ui.rect(list);
	let stencil_ui::gfx::Size { w: _, h } = ui.box_size(list);
	let vh = ui.viewport.h;
	if r.y + r.h + gap + h > vh - 8.0 * z && r.y - gap - h >= 8.0 * z {
		ui.style(list).set(P::Top, (r.y - gap - h) / z);
	}
}

/// Moves the highlight of the list of the combo on field root `root` to
/// `row`.
fn highlight_row<A: 'static>(ui: &mut Ui<A>, root: NodeId, row: Option<usize>) {
	let Some(s) = ui.state_mut::<ComboState<A>>(root) else {
		return;
	};
	let Some(list) = s.list else {
		return;
	};
	let old = std::mem::replace(&mut s.sel, row);
	let rows = ui.children(list).to_vec();
	if let Some(old) = old.and_then(|i| rows.get(i)) {
		ui.remove_class(*old, "sel");
		ui.set_attr(*old, "aria-selected", "false");
	}
	if let Some(&n) = row.and_then(|i| rows.get(i)) {
		ui.add_class(n, "sel");
		ui.set_attr(n, "aria-selected", "true");
		ui.scroll_into_view(n, stencil_ui::ScrollBlock::Nearest);
	}
}

/// Takes the suggestion on list row `row` of the combo on field root
/// `root`.
fn pick<A: HasUi>(app: &mut A, root: NodeId, row: usize) {
	let ui = app.ui();
	let Some(s) = ui.state::<ComboState<A>>(root) else {
		return;
	};
	let Some(text) = s
		.shown
		.get(row)
		.and_then(|&i| s.suggestions.get(i).cloned())
	else {
		return;
	};
	let (field, on_change) = (s.field, s.on_change.clone());
	field.set_value(ui, &text);
	close_list(ui, root);
	if let Some(f) = on_change {
		f(app, &text);
	}
}

impl<A: HasUi> Component<A> for Combo<A> {
	type Handle = ComboHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> ComboHandle<A> {
		let field = Component::mount(self.field, ui, parent);
		let root = field.root;
		ui.add_class(root, "combo");
		ui.set_attr(field.input, "role", "combobox");
		ui.set_attr(field.input, "aria-autocomplete", "list");
		ui.set_attr(field.input, "aria-expanded", "false");
		let drop = ui.create(Tag::Button);
		ui.add_class(drop, "fld-drop");
		ui.set_attr(drop, "aria-label", "Show suggestions");
		ui.set_attr(drop, "tabindex", "-1");
		super::decorative_glyph(ui, |g| g.chev, drop);
		ui.append(root, drop);
		ui.set_state(root, ComboState {
			field,
			list: None,
			shown: Vec::new(),
			sel: None,
			suggestions: self.suggestions,
			on_change: self.on_change,
		});
		ui.on(drop, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
		ui.on(drop, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let ui = app.ui();
			if ui.has_class(root, "dis") {
				return;
			}
			ui.focus(field.input);
			if ui
				.state::<ComboState<A>>(root)
				.is_some_and(|s| s.list.is_some())
			{
				close_list(ui, root);
			} else {
				show_list(ui, root, true);
			}
		});
		ui.on(field.input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = field.value(ui);
			if text.is_empty() {
				close_list(ui, root);
			} else {
				show_list(ui, root, false);
			}
			let on_change = ui
				.state::<ComboState<A>>(root)
				.and_then(|s| s.on_change.clone());
			if let Some(f) = on_change {
				f(app, &text);
			}
		});
		ui.on(field.input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let ui = app.ui();
			let Some((open, sel)) = ui
				.state::<ComboState<A>>(root)
				.map(|s| (s.list.is_some(), s.sel))
			else {
				return;
			};
			let handled = match ev.key {
				Some(Key::Down | Key::Up) => {
					if !open {
						show_list(ui, root, true);
					}
					let (n, sel) = ui
						.state::<ComboState<A>>(root)
						.map_or((0, None), |s| (s.shown.len(), s.sel));
					let enabled = vec![true; n];
					let next = super::menu::step(&enabled, sel, ev.key == Some(Key::Down));
					highlight_row(ui, root, next);
					true
				},
				Some(Key::Enter) if open => {
					match sel {
						Some(row) => pick(app, root, row),
						None => close_list(ui, root),
					}
					true
				},
				Some(Key::Escape) if open => {
					close_list(ui, root);
					true
				},
				_ => false,
			};
			if handled {
				ev.prevent();
				ev.stop();
			}
		});
		ui.on(field.input, EventKind::Blur, move |app: &mut A, _| close_list(app.ui(), root));
		ComboHandle { field, marker: PhantomData }
	}
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use stencil_ui::{Component, HasUi, InputEvent, Key, Modifiers, Ui};

	use super::{Combo, Select, SelectOption, suggest};

	/// Minimal app recording changes.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// Values reported.
		got: Rc<RefCell<Vec<String>>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn app() -> App {
		let mut app = App { ui: Ui::new(), got: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(800.0, 600.0, 1.0);
		app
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

	fn types() -> Select<App, &'static str> {
		Select::default()
			.options(vec![
				SelectOption::new("INTEGER", "INTEGER"),
				SelectOption::new("TEXT", "TEXT"),
				SelectOption::new("TIME", "TIME").disabled(true),
				SelectOption::new("BLOB", "BLOB"),
				SelectOption::new("REAL", "REAL"),
				SelectOption::new("NUMERIC", "NUMERIC"),
			])
			.value("TEXT")
	}

	#[test]
	fn typing_on_the_closed_button_chooses_by_prefix() {
		let mut app = app();
		let body = app.ui.body();
		let got = Rc::clone(&app.got);
		let sel = types().on_change(move |_: &mut App, v| got.borrow_mut().push((*v).to_owned()));
		let sel = Component::mount(sel, &mut app.ui, body);
		app.ui.focus(sel.root());
		press(&mut app, Key::Char('t'));
		assert_eq!(sel.value(&app.ui), Some("TEXT"), "T from TEXT skips the disabled TIME and wraps");
		app.ui.now += 2_000.0;
		press(&mut app, Key::Char('b'));
		assert_eq!(sel.value(&app.ui), Some("BLOB"), "a new letter after the pause starts over");
		app.ui.now += 2_000.0;
		press(&mut app, Key::Char('n'));
		assert_eq!(sel.value(&app.ui), Some("NUMERIC"));
		assert_eq!(*app.got.borrow(), ["BLOB", "NUMERIC"]);
		assert_eq!(app.ui.text_content(sel.root()), "NUMERIC");
	}

	#[test]
	fn arrow_opens_the_menu_on_the_current_choice_and_enter_picks() {
		let mut app = app();
		let body = app.ui.body();
		let got = Rc::clone(&app.got);
		let sel = types().on_change(move |_: &mut App, v| got.borrow_mut().push((*v).to_owned()));
		let sel = Component::mount(sel, &mut app.ui, body);
		app.ui.update(0.0);
		app.ui.focus(sel.root());
		press(&mut app, Key::Down);
		assert!(sel.is_open(&app.ui));
		let focused = app.ui.focused().map(|f| app.ui.text_content(f));
		assert_eq!(focused.as_deref(), Some("TEXT"));
		press(&mut app, Key::Down);
		press(&mut app, Key::Enter);
		assert!(!sel.is_open(&app.ui));
		assert_eq!(sel.value(&app.ui), Some("BLOB"));
		assert_eq!(app.ui.focused(), Some(sel.root()), "focus returns to the button");
		assert_eq!(*app.got.borrow(), ["BLOB"]);
	}

	#[test]
	fn suggestions_rank_prefix_matches_first() {
		let all: Vec<String> = ["BINARY", "NOCASE", "RTRIM", "UNICODE_NOCASE"]
			.map(String::from)
			.to_vec();
		assert_eq!(suggest(&all, "no"), [1, 3]);
		assert_eq!(suggest(&all, "case"), [1, 3]);
		assert_eq!(suggest(&all, "trim"), [2]);
		assert_eq!(suggest(&all, ""), [0, 1, 2, 3]);
		assert_eq!(suggest(&all, "nocase"), [0, 1, 2, 3], "an exact value lists every alternative");
		assert!(suggest(&all, "zz").is_empty());
	}

	#[test]
	fn combo_arrows_pick_a_suggestion_and_keep_focus() {
		let mut app = app();
		let body = app.ui.body();
		let got = Rc::clone(&app.got);
		let combo = Combo::default()
			.suggestions(["INTEGER", "INT", "TEXT"].map(String::from).to_vec())
			.on_change(move |_: &mut App, v| got.borrow_mut().push(v.to_owned()));
		let combo = Component::mount(combo, &mut app.ui, body);
		app.ui.update(0.0);
		let input = combo.field().input;
		app.ui.focus(input);
		press(&mut app, Key::Down);
		assert!(combo.is_open(&app.ui));
		press(&mut app, Key::Down);
		press(&mut app, Key::Enter);
		assert!(!combo.is_open(&app.ui));
		assert_eq!(combo.value(&app.ui), "INT");
		assert_eq!(app.ui.focused(), Some(input));
		assert_eq!(*app.got.borrow(), ["INT"]);
	}
}
