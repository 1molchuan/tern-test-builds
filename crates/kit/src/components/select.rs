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

use super::{
	Activation, ActivationVia, FieldHandle, Listbox, ListboxHandle, ListboxQuery, ListboxRow, Menu,
	MenuHandle, MenuItem, TypeAhead,
};

/// One choice of a [`Select`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOption<T> {
	/// What choosing it sets.
	pub value:    T,
	/// Its label (the button shows it while chosen).
	pub label:    String,
	/// Leading icon.
	pub icon:     Option<AnyIcon>,
	/// Trailing detail in the menu (dim): a keycap, a count.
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
	/// Mono labels, for code (SQL types, expressions).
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

/// A choice displayed by a host-controlled select.
pub trait SelectViewOption {
	/// Choice value.
	fn value(&self) -> &str;
	/// Visible label.
	fn label(&self) -> &str;
	/// Optional trailing detail.
	fn detail(&self) -> Option<&str>;
	/// Section heading.
	fn group(&self) -> Option<&str>;
	/// Whether the choice cannot be selected.
	fn disabled(&self) -> bool;
}

/// Icon slots in a host-controlled select.
pub enum SelectViewIcon {
	/// Search indicator.
	Search,
	/// Selection indicator.
	Check,
	/// Trigger chevron.
	Chevron,
	/// Leading icon of the choice at this index.
	Option(usize),
}

/// A select whose state, events and placement are controlled by its host.
///
/// The host supplies icon and label slots and may redraw the trigger and menu
/// independently. The menu remains a child of the host's chosen container.
pub struct SelectView<'a, O> {
	/// Available choices, already filtered by the host.
	pub options:     &'a [O],
	/// Current value.
	pub value:       Option<&'a str>,
	/// Highlighted value.
	pub active:      Option<&'a str>,
	/// Quiet trigger; the current option on the neutral plate.
	pub quiet:       bool,
	/// Compact trigger.
	pub small:       bool,
	/// Whether searching is enabled.
	pub search:      bool,
	/// Whether the menu is open.
	pub open:        bool,
	/// Visible label before the value.
	pub label:       &'a str,
	/// Accessible name.
	pub name:        Option<&'a str>,
	/// Trigger and search placeholder.
	pub placeholder: &'a str,
	/// Disabled reason; an empty reason disables without a tooltip.
	pub disabled:    Option<&'a str>,
	/// Search query.
	pub query:       &'a str,
	/// Search caret byte offset, on a character boundary.
	pub cursor:      usize,
	/// Total number of choices before filtering.
	pub total:       Option<usize>,
	/// Empty menu message, or an empty string for the default.
	pub empty:       &'a str,
}

impl<O: SelectViewOption> SelectView<'_, O> {
	/// Draws the controlled trigger, using `icon` for its visual slots.
	pub fn trigger<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		btn: NodeId,
		icon: &impl Fn(&mut Ui<A>, NodeId, SelectViewIcon) -> Option<NodeId>,
	) {
		let searching = self.search && !self.quiet && self.open;
		ui.add_class(btn, "sf-select-btn");
		ui.toggle_class(btn, "sel-btn", !self.quiet);
		ui.toggle_class(btn, "sm", self.small && !self.quiet);
		ui.toggle_class(btn, "searching", searching);
		ui.set_attr(btn, "role", "combobox");
		ui.set_attr(btn, "aria-haspopup", "listbox");
		ui.set_attr(btn, "aria-expanded", if self.open { "true" } else { "false" });
		if let Some(name) = self.name {
			ui.set_attr(btn, "aria-label", name.to_owned());
		} else {
			ui.remove_attr(btn, "aria-label");
		}
		if let Some(reason) = self.disabled {
			ui.set_attr(btn, "aria-disabled", "true");
			if reason.is_empty() {
				ui.remove_attr(btn, "title");
			} else {
				ui.set_attr(btn, "title", reason.to_owned());
			}
		} else {
			ui.remove_attr(btn, "aria-disabled");
			ui.remove_attr(btn, "title");
		}
		ui.clear_children(btn);
		if searching {
			ui.remove_class(btn, "empty");
			self.search_line(ui, btn, icon);
			return;
		}
		let current = self
			.value
			.and_then(|v| self.options.iter().position(|o| o.value() == v));
		if let Some(i) = current {
			let slot = select_view_add(ui, btn, Tag::Span, "sf-select-ic");
			if icon(ui, slot, SelectViewIcon::Option(i)).is_none() {
				ui.remove(slot);
			}
		}
		if !self.label.is_empty() {
			let label = select_view_add(ui, btn, Tag::Span, "sf-select-label");
			ui.append_text(label, self.label);
		}
		let value = select_view_add(ui, btn, Tag::Span, "sf-select-v v");
		if let Some(text) = current.map(|i| self.options[i].label()).or(self.value) {
			ui.append_text(value, text);
		} else {
			ui.add_class(value, "ph");
			ui.append_text(
				value,
				&if self.placeholder.is_empty() {
					stencil_i18n::tr!("select.prompt")
				} else {
					std::borrow::Cow::Borrowed(self.placeholder)
				},
			);
		}
		ui.toggle_class(btn, "empty", self.value.is_none());
		if let Some(chevron) = icon(ui, btn, SelectViewIcon::Chevron) {
			ui.add_class(chevron, "sf-select-chev");
		}
	}

	/// Draws the controlled menu with host-provided icon and label slots.
	pub fn menu<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		menu: NodeId,
		icon: &impl Fn(&mut Ui<A>, NodeId, SelectViewIcon) -> Option<NodeId>,
		label: &impl Fn(&mut Ui<A>, NodeId, &str, &str),
	) {
		if self.search && self.quiet {
			let find = select_view_add(ui, menu, Tag::Div, "sf-select-find");
			self.search_line(ui, find, icon);
		}
		let rows = select_view_add(ui, menu, Tag::Div, "sf-select-rows");
		if self.options.is_empty() {
			let empty = select_view_add(ui, rows, Tag::Div, "sf-select-empty");
			let text = if !self.empty.is_empty() {
				std::borrow::Cow::Borrowed(self.empty)
			} else if self.search && !self.query.is_empty() {
				stencil_i18n::tr!("search.no_matches")
			} else {
				stencil_i18n::tr!("select.no_options")
			};
			ui.append_text(empty, &text);
			return;
		}
		let mut group = None;
		for (i, option) in self.options.iter().enumerate() {
			if let Some(g) = option.group()
				&& group != Some(g)
			{
				let head = select_view_add(ui, rows, Tag::Div, "mi-sec sf-select-group");
				ui.set_attr(head, "role", "presentation");
				ui.append_text(head, g);
			}
			group = option.group();
			let on = self.value == Some(option.value());
			let row = select_view_add(ui, rows, Tag::Div, "mi sf-select-opt");
			ui.set_attr(row, "role", "option");
			ui.set_attr(row, "data-i", i.to_string());
			ui.set_attr(row, "aria-selected", if on { "true" } else { "false" });
			ui.toggle_class(row, "cur", on);
			ui.toggle_class(row, "sel", self.active == Some(option.value()));
			ui.toggle_class(row, "dis", option.disabled());
			if option.disabled() {
				ui.set_attr(row, "aria-disabled", "true");
			}
			if !self.quiet {
				let check = select_view_add(ui, row, Tag::Span, "mi-ck");
				ui.set_attr(check, "aria-hidden", "true");
				if on {
					icon(ui, check, SelectViewIcon::Check);
				}
			}
			let slot = select_view_add(ui, row, Tag::Span, "sf-select-ic");
			if icon(ui, slot, SelectViewIcon::Option(i)).is_none() {
				ui.remove(slot);
			}
			let text = select_view_add(ui, row, Tag::Span, "sf-select-text");
			label(ui, text, option.label(), if self.search { self.query } else { "" });
			if let Some(detail) = option.detail() {
				let sub = select_view_add(ui, row, Tag::Span, "sub");
				ui.append_text(sub, detail);
			}
		}
	}

	fn search_line<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		parent: NodeId,
		icon: &impl Fn(&mut Ui<A>, NodeId, SelectViewIcon) -> Option<NodeId>,
	) {
		let lead = select_view_add(ui, parent, Tag::Span, "sf-select-find-ic");
		ui.set_attr(lead, "aria-hidden", "true");
		icon(ui, lead, SelectViewIcon::Search);
		let field = select_view_add(ui, parent, Tag::Span, "sf-select-field");
		if self.query.is_empty() {
			select_view_add(ui, field, Tag::Span, "sf-select-caret");
			let ph = select_view_add(ui, field, Tag::Span, "sf-select-ph");
			ui.append_text(
				ph,
				&if self.placeholder.is_empty() {
					stencil_i18n::tr!("search.prompt")
				} else {
					std::borrow::Cow::Borrowed(self.placeholder)
				},
			);
			return;
		}
		let (before, after) = self.query.split_at(self.cursor);
		if !before.is_empty() {
			let q = select_view_add(ui, field, Tag::Span, "sf-select-q");
			ui.append_text(q, before);
		}
		select_view_add(ui, field, Tag::Span, "sf-select-caret");
		if !after.is_empty() {
			let q = select_view_add(ui, field, Tag::Span, "sf-select-q");
			ui.append_text(q, after);
		}
		let n = self.options.len();
		let count = match self.total {
			Some(total) if total != n => format!("{n} of {total}"),
			_ => n.to_string(),
		};
		let count_el = select_view_add(ui, parent, Tag::Span, "sf-select-count");
		ui.append_text(count_el, &count);
	}
}

/// Appends a controlled select element.
fn select_view_add<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, classes: &str) -> NodeId {
	let node = ui.create(tag);
	for class in classes.split_whitespace() {
		ui.add_class(node, class);
	}
	ui.append(parent, node);
	node
}

/// Draws the first whole-query match, or fuzzy hits, in `mark.sf-mark`.
pub fn controlled_select_marked<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	text: &str,
	query: &str,
) {
	let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
	let query = query.trim();
	let needle: Vec<char> = query.chars().map(lower).collect();
	if needle.is_empty() {
		ui.append_text(parent, text);
		return;
	}
	let chars: Vec<char> = text.chars().map(lower).collect();
	let hits: Vec<usize> = if let Some(at) = chars.windows(needle.len()).position(|w| w == needle) {
		(at..at + needle.len()).collect()
	} else {
		stencil_textbuf::fuzzy::fuzzy(query, text).map_or_else(Vec::new, |m| m.hits)
	};
	if hits.is_empty() {
		ui.append_text(parent, text);
		return;
	}
	let bytes: Vec<_> = text
		.char_indices()
		.map(|(i, _)| i)
		.chain(std::iter::once(text.len()))
		.collect();
	let mut at = 0;
	let mut i = 0;
	while i < hits.len() {
		let start = hits[i];
		let mut end = start + 1;
		i += 1;
		while i < hits.len() && hits[i] == end {
			end += 1;
			i += 1;
		}
		if start >= chars.len() || end > chars.len() || start < at {
			continue;
		}
		if start > at {
			ui.append_text(parent, &text[bytes[at]..bytes[start]]);
		}
		let mark = select_view_add(ui, parent, Tag::Mark, "sf-mark");
		ui.append_text(mark, &text[bytes[start]..bytes[end]]);
		at = end;
	}
	if at < chars.len() {
		ui.append_text(parent, &text[bytes[at]..]);
	}
}

/// An owned option for a pointer-controlled select.
#[derive(Clone, Default)]
pub struct ControlledSelectOption {
	/// Wire value.
	pub value:    String,
	/// Display label.
	pub label:    String,
	/// Trailing detail.
	pub detail:   Option<String>,
	/// Section heading.
	pub group:    Option<String>,
	/// Whether this option cannot be chosen.
	pub disabled: bool,
}

impl SelectViewOption for ControlledSelectOption {
	fn value(&self) -> &str {
		&self.value
	}

	fn label(&self) -> &str {
		&self.label
	}

	fn detail(&self) -> Option<&str> {
		self.detail.as_deref()
	}

	fn group(&self) -> Option<&str> {
		self.group.as_deref()
	}

	fn disabled(&self) -> bool {
		self.disabled
	}
}

/// Host-supplied state of a pointer-controlled select.
#[derive(Clone, Default)]
pub struct ControlledSelectState {
	/// Filtered options in display order.
	pub options:     Vec<ControlledSelectOption>,
	/// Selected value.
	pub value:       Option<String>,
	/// Highlighted value.
	pub active:      Option<String>,
	/// Quiet variant.
	pub quiet:       bool,
	/// Compact variant.
	pub small:       bool,
	/// Search presentation.
	pub search:      bool,
	/// Whether the menu is open.
	pub open:        bool,
	/// Visible prefix label.
	pub label:       String,
	/// Accessible name.
	pub name:        Option<String>,
	/// Placeholder.
	pub placeholder: String,
	/// Disabled reason, including an empty reason.
	pub disabled:    Option<String>,
	/// Search text.
	pub query:       String,
	/// Search caret byte offset.
	pub cursor:      usize,
	/// Unfiltered count.
	pub total:       Option<usize>,
	/// Empty message.
	pub empty:       String,
}

/// Intent emitted by a pointer-controlled select.
pub enum ControlledSelectIntent {
	/// A different option was chosen.
	Change(String),
	/// The menu was opened or closed.
	Toggle(bool),
}

type ControlledIcon<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, SelectViewIcon) -> Option<NodeId>>;
type ControlledLabel<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, &str, &str)>;
type ControlledIntent<A> = Rc<dyn Fn(&mut A, ControlledSelectIntent)>;
type ControlledEnabled = Rc<dyn Fn() -> bool>;

/// The value a host last set on a controlled select (which may be no value).
#[derive(Clone, Debug, PartialEq, Eq)]
enum HostValue {
	/// The host has not set a value yet.
	Unset,
	/// The host's last value.
	Set(Option<String>),
}

struct ControlledSelectInner<A: 'static> {
	root:       NodeId,
	button:     NodeId,
	menu:       Option<NodeId>,
	state:      ControlledSelectState,
	host_value: HostValue,
	host_open:  Option<bool>,
	icon:       ControlledIcon<A>,
	label:      ControlledLabel<A>,
	intent:     ControlledIntent<A>,
	enabled:    ControlledEnabled,
	up:         bool,
	end:        bool,
	reveal:     bool,
}

/// A pointer-only select whose host supplies data and receives user intent.
///
/// Programmatic updates never emit callbacks. Pointer interactions
/// optimistically update the presentation until the next host update.
pub struct ControlledSelect<A: 'static> {
	inner: Rc<std::cell::RefCell<ControlledSelectInner<A>>>,
}

impl<A: 'static> Clone for ControlledSelect<A> {
	fn clone(&self) -> Self {
		Self { inner: Rc::clone(&self.inner) }
	}
}

impl<A: HasUi> ControlledSelect<A> {
	/// Mounts into an existing root, with icon and text-rendering slots.
	pub fn mount(
		ui: &mut Ui<A>,
		root: NodeId,
		icon: impl Fn(&mut Ui<A>, NodeId, SelectViewIcon) -> Option<NodeId> + 'static,
		label: impl Fn(&mut Ui<A>, NodeId, &str, &str) + 'static,
		enabled: impl Fn() -> bool + 'static,
		intent: impl Fn(&mut A, ControlledSelectIntent) + 'static,
	) -> Self {
		ui.add_class(root, "kit-controlled-select");
		let button = ui.create(Tag::Button);
		ui.append(root, button);
		let this = Self {
			inner: Rc::new(std::cell::RefCell::new(ControlledSelectInner {
				root,
				button,
				menu: None,
				state: ControlledSelectState::default(),
				host_value: HostValue::Unset,
				host_open: None,
				icon: Rc::new(icon),
				label: Rc::new(label),
				enabled: Rc::new(enabled),
				intent: Rc::new(intent),
				up: false,
				end: false,
				reveal: false,
			})),
		};
		ui.on(root, EventKind::PointerDown, |_: &mut A, ev: &mut Event| {
			if ev.button == stencil_ui::PointerButton::Primary {
				ev.keep_focus();
			}
		});
		let handle = this.clone();
		ui.on(root, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let inner = handle.inner.borrow();
			if !(inner.enabled)() || inner.state.disabled.is_some() {
				return;
			}
			let ui = app.ui();
			let mut on_button = false;
			let mut row = None;
			for node in ui.inclusive_ancestors(ev.target) {
				if node == inner.root {
					break;
				}
				if node == inner.button {
					on_button = true;
					break;
				}
				if ui.has_class(node, "sf-select-opt") {
					row = ui
						.attr(node, "data-i")
						.and_then(|v| v.text())
						.and_then(|v| v.parse::<usize>().ok());
					break;
				}
			}
			let mut intents = Vec::new();
			if on_button {
				if inner.state.search && !inner.state.quiet && inner.state.open {
					return;
				}
				intents.push(ControlledSelectIntent::Toggle(!inner.state.open));
			} else if let Some(option) = row
				.and_then(|i| inner.state.options.get(i))
				.filter(|o| !o.disabled)
			{
				if inner.state.value.as_deref() != Some(option.value.as_str()) {
					intents.push(ControlledSelectIntent::Change(option.value.clone()));
				}
				intents.push(ControlledSelectIntent::Toggle(false));
			}
			drop(inner);
			if intents.is_empty() {
				return;
			}
			{
				let mut inner = handle.inner.borrow_mut();
				for intent in &intents {
					match intent {
						ControlledSelectIntent::Change(value) => inner.state.value = Some(value.clone()),
						ControlledSelectIntent::Toggle(open) => inner.state.open = *open,
					}
				}
			}
			handle.draw(ui);
			let callback = Rc::clone(&handle.inner.borrow().intent);
			for intent in intents {
				callback(app, intent);
			}
		});
		this
	}

	/// Updates host state without reporting an intent. Unchanged value and open
	/// props retain optimistic pointer changes until the host changes them.
	pub fn update(&self, ui: &mut Ui<A>, mut state: ControlledSelectState) {
		let mut inner = self.inner.borrow_mut();
		if matches!(&inner.host_value, HostValue::Set(value) if *value == state.value) {
			state.value.clone_from(&inner.state.value);
		} else {
			inner.host_value = HostValue::Set(state.value.clone());
		}
		if inner.host_open == Some(state.open) {
			state.open = inner.state.open;
		} else {
			inner.host_open = Some(state.open);
		}
		inner.state = state;
		drop(inner);
		self.draw(ui);
	}

	fn draw(&self, ui: &mut Ui<A>) {
		let mut inner = self.inner.borrow_mut();
		let root = inner.root;
		let open = inner.state.open && inner.state.disabled.is_none();
		ui.set_attr(root, "data-variant", if inner.state.quiet { "quiet" } else { "field" });
		ui.set_attr(root, "data-size", if inner.state.small { "sm" } else { "md" });
		ui.toggle_class(root, "open", open);
		ui.toggle_class(root, "search", inner.state.search);
		ui.toggle_class(root, "disabled", inner.state.disabled.is_some());
		let s = &inner.state;
		let active = s
			.active
			.as_deref()
			.filter(|a| s.options.iter().any(|o| o.value == *a))
			.or(s.value.as_deref());
		let mut cursor = s.cursor.min(s.query.len());
		while !s.query.is_char_boundary(cursor) {
			cursor -= 1;
		}
		let view = SelectView {
			options: &s.options,
			value: s.value.as_deref(),
			active,
			quiet: s.quiet,
			small: s.small,
			search: s.search,
			open,
			label: &s.label,
			name: s.name.as_deref(),
			placeholder: &s.placeholder,
			disabled: s.disabled.as_deref(),
			query: &s.query,
			cursor,
			total: s.total,
			empty: &s.empty,
		};
		view.trigger(ui, inner.button, &|ui, parent, icon| (inner.icon)(ui, parent, icon));
		if !open {
			if let Some(menu) = inner.menu.take()
				&& ui.contains(menu)
				&& !crate::motion::leaving(ui, menu)
			{
				ui.end_light_dismiss(menu);
				crate::motion::leave(ui, menu, move |ui| {
					if ui.contains(menu) {
						ui.remove(menu);
					}
				});
			}
			return;
		}
		let menu = if let Some(menu) = inner.menu.filter(|m| ui.contains(*m)) {
			menu
		} else {
			let menu = select_view_add(ui, root, Tag::Div, "pop sel-menu sf-select-menu");
			ui.set_attr(menu, "role", "listbox");
			menu
		};
		ui.toggle_class(menu, "up", inner.up);
		ui.toggle_class(menu, "end", inner.end);
		if let Some(name) = s.name.as_deref() {
			ui.set_attr(menu, "aria-label", name.to_owned());
		} else {
			ui.remove_attr(menu, "aria-label");
		}
		ui.clear_children(menu);
		view.menu(
			ui,
			menu,
			&|ui, parent, icon| (inner.icon)(ui, parent, icon),
			&|ui, parent, text, query| (inner.label)(ui, parent, text, query),
		);
		let button = inner.button;
		inner.menu = Some(menu);
		inner.reveal = true;
		drop(inner);
		let handle = self.clone();
		ui.light_dismiss(menu, Some(button), move |app: &mut A| {
			let mut inner = handle.inner.borrow_mut();
			if !(inner.enabled)() || !inner.state.open {
				return;
			}
			inner.state.open = false;
			let callback = Rc::clone(&inner.intent);
			drop(inner);
			handle.draw(app.ui());
			callback(app, ControlledSelectIntent::Toggle(false));
		});
	}

	/// Fits the open menu inside `bounds`, then reveals the highlighted row.
	pub fn fit(&self, ui: &mut Ui<A>, bounds: NodeId, zoom: f32) {
		let mut inner = self.inner.borrow_mut();
		let Some(menu) = inner.menu.filter(|m| ui.contains(*m)) else {
			return;
		};
		let (pane, button, rect) =
			(ui.rect_now(bounds), ui.rect_now(inner.button), ui.rect_now(menu));
		if pane.h > 0.0 && rect.h > 0.0 {
			let at = stencil_ui::placement::place(
				button,
				[rect.w, rect.h].into(),
				pane,
				4.0 * zoom,
				0.0,
				stencil_ui::placement::Side::Below,
			);
			inner.up = at.side == stencil_ui::placement::Side::Above;
			inner.end = at.x < button.x;
			ui.toggle_class(menu, "up", inner.up);
			ui.toggle_class(menu, "end", inner.end);
		}
		if std::mem::take(&mut inner.reveal) {
			let mut stack = vec![menu];
			while let Some(node) = stack.pop() {
				if node != menu && ui.has_class(node, "sel") {
					ui.scroll_into_view(node, stencil_ui::ScrollBlock::Nearest);
					break;
				}
				stack.extend(ui.children(node).iter().rev().copied());
			}
		}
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
	list:        Option<ListboxHandle<A>>,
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
	let field = s.field;
	if let Some(list) = list {
		super::popover::unregister_layer(ui, list.root);
		ui.end_light_dismiss(list.root);
		let list = list.root;
		crate::motion::leave_prepared(ui, list, move |ui| {
			if ui.contains(list) {
				ui.remove(list);
			}
		});
	}
	ui.set_attr(field.input, "aria-expanded", "false");
	ui.remove_attr(field.input, "aria-controls");
	ui.remove_attr(field.input, "aria-activedescendant");
	ui.remove_class(field.root, "open");
}

/// Which suggestions the combo opens.
enum Suggestions {
	/// Every suggestion.
	All,
	/// Suggestions matching the field.
	Matching,
}

/// Opens or refreshes the suggestions, closing the list when none match.
fn show_list<A: HasUi>(ui: &mut Ui<A>, root: NodeId, mode: Suggestions) {
	let Some(s) = ui.state::<ComboState<A>>(root) else {
		return;
	};
	let field = s.field;
	let text = match mode {
		Suggestions::All => String::new(),
		Suggestions::Matching => field.value(ui),
	};
	let suggestions = s.suggestions.clone();
	if suggest(&suggestions, &text).is_empty() {
		close_list(ui, root);
		return;
	}
	let rows = suggestions
		.into_iter()
		.map(|label| ListboxRow { label, ..ListboxRow::default() })
		.collect();
	let list = if let Some(list) = s.list.filter(|l| ui.contains(l.root)) {
		list.clear_selection(ui);
		list.set_rows(ui, rows, &text);
		list
	} else {
		let body = ui.body();
		let list = Listbox::new(rows)
			.class("combo-list")
			.input(field.input)
			.row_class("mi")
			.keep_focus(true)
			.initial_selection(false)
			.matcher(|query, rows| {
				let labels: Vec<_> = rows.iter().map(|row| row.label.clone()).collect();
				suggest(&labels, query)
					.into_iter()
					.map(|i| (i, stencil_textbuf::fuzzy::Match::default()))
					.collect()
			})
			.on_activate(move |app: &mut A, index, _| pick(app, root, *index))
			.mount(ui, body);
		crate::motion::prepare_leave(ui, list.root);
		ui.add_class(list.root, "pop");
		if ui.has_class(field.root, "mono") {
			ui.add_class(list.root, "mono");
		}
		if let Some(s) = ui.state_mut::<ComboState<A>>(root) {
			s.list = Some(list);
		}
		super::popover::register_layer(
			ui,
			list.root,
			Rc::new(move |app: &mut A| {
				close_list(app.ui(), root);
			}),
		);
		ui.light_dismiss(list.root, Some(field.root), move |app: &mut A| close_list(app.ui(), root));
		list.filter(ui, &text);
		list
	};
	ui.set_attr(field.input, "aria-expanded", "true");
	ui.add_class(field.root, "open");
	hang(ui, list.root, field.root);
}

/// Places popover `pop` under `anchor`, at least as wide (over it when
/// there is no room below and there is above), within the window.
pub(super) fn hang<A: 'static>(ui: &mut Ui<A>, pop: NodeId, anchor: NodeId) {
	// Window px into the popover's style: over its zoom (an app may zoom
	// popovers); the gaps are the popover's own px.
	let r = ui.rect(anchor);
	let z = ui.current_zoom(pop);
	let gap = 4.0 * z;
	ui.style(pop)
		.set(P::Left, r.x / z)
		.set(P::Top, (r.y + r.h + gap) / z)
		.clear(P::Bottom)
		.set(P::MinWidth, r.w / z);
	ui.rect(pop);
	let stencil_ui::gfx::Size { w, h } = ui.box_size(pop);
	let (vw, vh) = (ui.viewport.w, ui.viewport.h);
	if r.y + r.h + gap + h > vh - 8.0 * z && r.y - gap - h >= 8.0 * z {
		// Held by its bottom edge: what grows later grows away from the
		// anchor.
		ui.style(pop)
			.clear(P::Top)
			.set(P::Bottom, (vh - r.y + gap) / z);
	}
	if r.x + w > vw - 8.0 * z {
		ui.style(pop)
			.set(P::Left, (vw - 8.0 * z - w).max(8.0 * z) / z);
	}
}

/// Takes the suggestion on list row `row` of the combo on field root
/// `root`.
fn pick<A: HasUi>(app: &mut A, root: NodeId, row: usize) {
	let ui = app.ui();
	let Some(s) = ui.state::<ComboState<A>>(root) else {
		return;
	};
	let Some(text) = s.suggestions.get(row).cloned() else {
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
		ui.set_attr(drop, "aria-label", stencil_i18n::tr!("select.show_suggestions"));
		ui.set_attr(drop, "tabindex", "-1");
		super::decorative_glyph(ui, |g| g.chev, drop);
		ui.append(root, drop);
		ui.set_state(root, ComboState {
			field,
			list: None,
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
				show_list(ui, root, Suggestions::All);
			}
		});
		ui.on(field.input, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = field.value(ui);
			if text.is_empty() {
				close_list(ui, root);
			} else {
				show_list(ui, root, Suggestions::Matching);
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
			let Some(list) = ui.state::<ComboState<A>>(root).map(|s| s.list) else {
				return;
			};
			let handled = match ev.key {
				Some(Key::Down | Key::Up) => {
					if list.is_none() {
						show_list(ui, root, Suggestions::All);
					}
					let list = ui.state::<ComboState<A>>(root).and_then(|s| s.list);
					if let Some(list) = list {
						list.key(app, ev, ListboxQuery::Empty);
					}
					true
				},
				Some(Key::Enter) if list.is_some() => {
					if let Some(list) = list {
						if list.selected(app.ui()).is_some() {
							list.activate(app, &Activation { mods: ev.mods, via: ActivationVia::Key });
						} else {
							close_list(app.ui(), root);
						}
					}
					true
				},
				Some(Key::Escape) if list.is_some() => {
					super::popover::dismiss_top_layer(app);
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
