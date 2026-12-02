//! Font family pickers.
//!
//! [`FontPicker::attach`] makes a text field one: its dropdown lists the
//! families there are ([`FontSystem::families`]), each name drawn in its own
//! face (a symbol font's in the interface's), over a specimen of the
//! highlighted family; [`FontField`] is a picker
//! in the kit's field look, with a chevron. Typing filters the families
//! ([`rank`]); in a field holding a family list (`JetBrains Mono, Symbols
//! Nerd Font`) the filter and a pick work on the family at the caret. A click
//! on the field (or its chevron) or ↓↑ open the list on every family, the
//! field's own highlighted; ↓↑ move through it, ⏎ or a click takes the
//! highlighted family, Esc closes it. A pick edits the field as typing does
//! (one undo step, an `Input` event), so whatever saves the field as it
//! changes saves it. The field draws its text in the families it names.
//!
//! [`families`] and [`quoted_families`] read a family list as typed, for the
//! pickers and for what applies the setting alike.
//!
//! [`FontSystem::families`]: stencil_ui::text::FontSystem::families

use std::{marker::PhantomData, ops::Range, rc::Rc};

use stencil_i18n::tr;
use stencil_textbuf::fuzzy::{self, Match};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui,
	css::Property as P,
	text::{FamilyInfo, FontSystem, family_key},
};

use super::{
	Activation, ActivationVia, FieldHandle, Listbox, ListboxHandle, ListboxQuery, ListboxReveal,
	ListboxRow, TextField, popover, select::hang,
};

/// CSS generic family keywords: typed bare, one stays a keyword.
const GENERICS: [&str; 13] = [
	"serif",
	"sans-serif",
	"monospace",
	"cursive",
	"fantasy",
	"system-ui",
	"ui-serif",
	"ui-sans-serif",
	"ui-monospace",
	"ui-rounded",
	"math",
	"emoji",
	"fangsong",
];

/// The families of `list` (a CSS family list, or names separated by
/// commas with or without quotes), each trimmed and unquoted, empty ones
/// dropped; a bare generic keyword comes as its keyword.
pub fn families(list: &str) -> impl Iterator<Item = (&str, Option<&'static str>)> {
	list.split(',').filter_map(|entry| {
		let entry = entry.trim();
		let name = entry.trim_matches(['"', '\'']).trim();
		let bare = name.len() == entry.len();
		let generic = GENERICS
			.into_iter()
			.find(|g| bare && g.eq_ignore_ascii_case(name));
		(!name.is_empty()).then_some((name, generic))
	})
}

/// The families `list` names as a CSS family list, quoted (generics bare);
/// empty when it names none.
pub fn quoted_families(list: &str) -> String {
	let mut css = String::new();
	for (name, generic) in families(list) {
		if !css.is_empty() {
			css.push_str(", ");
		}
		match generic {
			Some(generic) => css.push_str(generic),
			None => quote(&mut css, name),
		}
	}
	css
}

/// Appends family `name` to `css` as a CSS string (what would end it or
/// escape out of it left out).
fn quote(css: &mut String, name: &str) {
	css.push('"');
	css.extend(
		name
			.chars()
			.filter(|&c| !matches!(c, '"' | '\\') && !c.is_control()),
	);
	css.push('"');
}

/// Family `name` alone as a CSS family list.
fn quoted(name: &str) -> String {
	let mut css = String::new();
	quote(&mut css, name);
	css
}

/// Draws `node`'s text in family `name` (a picker's row, a specimen).
pub fn set_family<A: 'static>(ui: &mut Ui<A>, node: NodeId, name: &str) {
	ui.style(node).text(P::FontFamily, &quoted(name));
}

/// Which families a font picker leads with, and its specimen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontKind {
	/// Every family alphabetically; a sentence as the specimen: interface
	/// and prose text.
	#[default]
	Text,
	/// The fixed-pitch families first, then the others under a heading of
	/// their own; code as the specimen (look-alike characters, operators a
	/// font may join into ligatures): terminal grids and code.
	Mono,
}

/// A font picker's behavior on a text field ([`FontPicker::attach`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontPicker {
	/// Which families lead, and the specimen.
	pub kind: FontKind,
	/// The field holds a family list (`JetBrains Mono, Symbols Nerd Font`):
	/// filtering and picking work on the family at the caret.
	pub list: bool,
}

/// The specimen of a [`FontKind::Mono`] picker: characters fonts tell apart
/// or not, and operators a coding font may join into ligatures.
const CODE_SPECIMEN: &str = "0O 1lI {} -> <= != =>";

/// The most families [`FontPicker::suggest`] lists: a list showing each in
/// its own face loads every one.
pub const SUGGESTIONS: usize = 40;

/// A picker's state, on its input.
struct State<A: 'static> {
	/// What it is.
	picker: FontPicker,
	/// What the list hangs under and the open look (`.open`) goes on: the
	/// field's `.fld`, else the input.
	anchor: NodeId,
	/// The open list.
	open:   Option<Open<A>>,
	/// The next `Input` event reports a pick: it leaves the list closed
	/// rather than filtering it.
	picked: bool,
}

/// An open list: its popover, listbox and specimen, and the families its
/// rows show, in order.
struct Open<A: 'static> {
	/// The `.pop.font-pop`.
	pop:      NodeId,
	/// The list of families.
	list:     ListboxHandle<A>,
	/// The specimen under it.
	specimen: NodeId,
	/// Every family, in the rows' order.
	families: Rc<[FamilyInfo]>,
}

impl<A: 'static> Clone for Open<A> {
	fn clone(&self) -> Self {
		Self {
			pop:      self.pop,
			list:     self.list,
			specimen: self.specimen,
			families: Rc::clone(&self.families),
		}
	}
}

/// Which families [`show`] lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Show {
	/// Every one: a click or an arrow opened the list.
	All,
	/// Those matching the family at the caret: typing.
	Matching,
}

impl FontPicker {
	/// Makes text field `input` this picker; `toggle` (a chevron over or
	/// beside it) opens and closes the list. The list hangs under the
	/// input's `.fld` wrapper (or the input); presses on the input's parent
	/// (field, chevron) leave it open.
	pub fn attach<A: HasUi>(self, ui: &mut Ui<A>, input: NodeId, toggle: Option<NodeId>) {
		let anchor = ui
			.parent(input)
			.filter(|&p| ui.has_class(p, "fld"))
			.unwrap_or(input);
		ui.set_attr(input, "role", "combobox");
		ui.set_attr(input, "aria-autocomplete", "list");
		ui.set_attr(input, "aria-expanded", "false");
		ui.set_state(input, State::<A> { picker: self, anchor, open: None, picked: false });
		preview(ui, input);
		ui.on(input, EventKind::Click, move |app: &mut A, _| show(app, input, Show::All));
		ui.on(input, EventKind::Input, move |app: &mut A, _| typed(app, input));
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| key(app, input, ev));
		ui.on(input, EventKind::Blur, move |app: &mut A, _| close(app.ui(), input));
		let Some(toggle) = toggle else {
			return;
		};
		ui.set_attr(toggle, "tabindex", "-1");
		ui.set_attr(toggle, "aria-label", tr!("font.show_fonts"));
		ui.on(toggle, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
		ui.on(toggle, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			let ui = app.ui();
			if is_open::<A>(ui, input) {
				close(ui, input);
			} else {
				ui.focus(input);
				show(app, input, Show::All);
			}
		});
	}

	/// The families `fonts` has for the family at byte `caret` of `text`
	/// (all of them, in order, when it names none or one of them), at most
	/// [`SUGGESTIONS`], each with the text a pick of it leaves: a stacked
	/// editor's suggestions, where no dropdown fits.
	pub fn suggest(self, fonts: &FontSystem, text: &str, caret: usize) -> Vec<(FamilyInfo, String)> {
		let families = ordered(fonts.families(), self.kind);
		let (range, name) = entry(text, caret, self.list);
		let rows = rows(&families, self.kind, name);
		rank(name, &rows)
			.into_iter()
			.take(SUGGESTIONS)
			.map(|(i, _)| {
				let family = families[i].clone();
				let mut picked = text.to_owned();
				picked.replace_range(range.clone(), &self.insertion(text, &range, &family.name));
				(family, picked)
			})
			.collect()
	}

	/// What a pick of family `name` writes over `range` of `text`: the name,
	/// after a space when it follows a list's bare comma.
	fn insertion(self, text: &str, range: &Range<usize>, name: &str) -> String {
		if self.list && text[..range.start].ends_with(',') {
			format!(" {name}")
		} else {
			name.to_owned()
		}
	}

	/// The specimen text.
	fn specimen(self) -> String {
		match self.kind {
			FontKind::Mono => CODE_SPECIMEN.to_owned(),
			FontKind::Text => tr!("font.specimen_text").into_owned(),
		}
	}
}

/// The entry of `text` around byte `caret` (a list's, when `list`; else
/// the whole text): its byte range without surrounding spaces and quotes,
/// and the name it holds.
fn entry(text: &str, caret: usize, list: bool) -> (Range<usize>, &str) {
	let caret = caret.min(text.len());
	let (start, end) = if list {
		(
			text[..caret].rfind(',').map_or(0, |i| i + 1),
			text[caret..].find(',').map_or(text.len(), |i| caret + i),
		)
	} else {
		(0, text.len())
	};
	let raw = &text[start..end];
	let lead = raw.len()
		- raw
			.trim_start_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'')
			.len();
	let name = raw[lead..].trim_end_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'');
	let start = start + lead;
	(start..start + name.len(), name)
}

/// `families` in the order a picker lists them: a mono picker's
/// fixed-pitch ones first, each run in the order given (by name).
fn ordered(mut families: Vec<FamilyInfo>, kind: FontKind) -> Vec<FamilyInfo> {
	if kind == FontKind::Mono {
		families.sort_by_key(|family| !family.mono);
	}
	families
}

/// `families` (in [`ordered`] order) as rows: a mono picker's grouped,
/// the app's own marked built in, the one named `current` checked.
fn rows(families: &[FamilyInfo], kind: FontKind, current: &str) -> Vec<ListboxRow> {
	let current = family_key(current);
	let (mono, other, built_in) =
		(tr!("font.monospaced"), tr!("font.other_fonts"), tr!("font.built_in"));
	families
		.iter()
		.map(|family| ListboxRow {
			group: match kind {
				FontKind::Mono if family.mono => mono.to_string(),
				FontKind::Mono => other.to_string(),
				FontKind::Text => String::new(),
			},
			label: family.name.clone(),
			detail: if family.registered {
				built_in.to_string()
			} else {
				String::new()
			},
			selected: !current.is_empty() && family_key(&family.name) == current,
			..ListboxRow::default()
		})
		.collect()
}

/// The rows matching `query` (a family's name, typed in part), in display
/// order, with the characters matched: every row for an empty query or one
/// naming a listed family (to choose another); else, group by group, names
/// starting with it, then those with a word starting with it, then those
/// containing it (spaces, `-`, `_` and case ignored), then those holding
/// its letters in order, best first.
fn rank(query: &str, rows: &[ListboxRow]) -> Vec<(usize, Match)> {
	let needle = family_key(query);
	if needle.is_empty() || rows.iter().any(|row| family_key(&row.label) == needle) {
		return (0..rows.len()).map(|i| (i, Match::default())).collect();
	}
	let needle: Vec<char> = needle.chars().collect();
	let mut group = 0;
	let mut found = Vec::new();
	for (i, row) in rows.iter().enumerate() {
		if i > 0 && row.group != rows[i - 1].group {
			group += 1;
		}
		let (tier, m) = match contains(&row.label, &needle) {
			Some((tier, hits)) => (tier, Match { score: 0.0, hits }),
			None => match fuzzy::fuzzy(query, &row.label) {
				Some(m) => (3, m),
				None => continue,
			},
		};
		found.push((group, tier, i, m));
	}
	found.sort_by(|a, b| {
		(a.0, a.1)
			.cmp(&(b.0, b.1))
			.then(b.3.score.total_cmp(&a.3.score))
			.then(a.2.cmp(&b.2))
	});
	found.into_iter().map(|(_, _, i, m)| (i, m)).collect()
}

/// Where `needle` (a [`family_key`]) occurs in `name`, spaces, `-`, `_` and
/// case ignored: its tier (0 at the start, 1 at a word's, 2 elsewhere) and
/// the characters of `name` it covers.
fn contains(name: &str, needle: &[char]) -> Option<(u8, Vec<usize>)> {
	let chars: Vec<char> = name.chars().collect();
	let separator = |c: char| c.is_whitespace() || matches!(c, '-' | '_');
	let (key, at): (Vec<char>, Vec<usize>) = chars
		.iter()
		.enumerate()
		.filter(|&(_, &c)| !separator(c))
		.flat_map(|(i, c)| c.to_lowercase().map(move |l| (l, i)))
		.unzip();
	let start = key.windows(needle.len()).position(|w| w == needle)?;
	let first = at[start];
	let tier = if start == 0 {
		0
	} else {
		let (prev, this) = (chars[first - 1], chars[first]);
		if separator(prev) || (prev.is_lowercase() && this.is_uppercase()) {
			1
		} else {
			2
		}
	};
	let mut hits = at[start..start + needle.len()].to_vec();
	hits.dedup();
	Some((tier, hits))
}

/// Whether `input`'s picker list is open.
fn is_open<A: 'static>(ui: &Ui<A>, input: NodeId) -> bool {
	ui.state::<State<A>>(input)
		.is_some_and(|s| s.open.is_some())
}

/// Draws `input`'s text in the families it names (the interface's after
/// them, for any it lacks).
fn preview<A: 'static>(ui: &mut Ui<A>, input: NodeId) {
	let Some(list) = ui.state::<State<A>>(input).map(|s| s.picker.list) else {
		return;
	};
	let value = ui.input_value(input);
	let css = if list {
		quoted_families(value)
	} else if value.trim().is_empty() {
		String::new()
	} else {
		quoted(value.trim())
	};
	if css.is_empty() {
		ui.style(input).clear(P::FontFamily);
	} else {
		ui.style(input)
			.text(P::FontFamily, &format!("{css}, var(--sans)"));
	}
}

/// The field changed: a pick (the list stays closed) or typing (the list
/// filters for the family at the caret).
fn typed<A: HasUi>(app: &mut A, input: NodeId) {
	let ui = app.ui();
	preview(ui, input);
	let Some(s) = ui.state_mut::<State<A>>(input) else {
		return;
	};
	if std::mem::take(&mut s.picked) {
		return;
	}
	show(app, input, Show::Matching);
}

/// Opens or refreshes `input`'s list on `which` families, closing it when
/// none match. The family the field names at the caret is highlighted;
/// failing that, typing highlights the best match and opening nothing.
fn show<A: HasUi>(app: &mut A, input: NodeId, which: Show) {
	let ui = app.ui();
	let Some(s) = ui.state::<State<A>>(input) else {
		return;
	};
	let (picker, anchor) = (s.picker, s.anchor);
	let open = s.open.clone().filter(|o| ui.contains(o.pop));
	let open = match open {
		Some(open) => open,
		None => mount(ui, input, picker, anchor),
	};
	let text = ui.input_value(input).to_owned();
	let caret = ui.node(input).input().caret();
	let (_, name) = entry(&text, caret, picker.list);
	let rows = rows(&open.families, picker.kind, name);
	let query = match which {
		Show::All => "",
		Show::Matching => name,
	};
	open.list.clear_selection(ui);
	open.list.set_rows(ui, rows, query);
	if open.list.len(ui) == 0 {
		close(ui, input);
		return;
	}
	let key = family_key(name);
	let current = open
		.families
		.iter()
		.position(|family| !key.is_empty() && family_key(&family.name) == key);
	match (current, which) {
		(Some(i), _) => {
			open.list.select_source(app, i, ListboxReveal::Nearest);
		},
		(None, Show::All) => open.list.clear_selection(app.ui()),
		(None, Show::Matching) => {},
	}
	let ui = app.ui();
	specimen(ui, input);
	hang(ui, open.pop, anchor);
}

/// Builds `input`'s list (empty) under `anchor` and marks it open.
fn mount<A: HasUi>(ui: &mut Ui<A>, input: NodeId, picker: FontPicker, anchor: NodeId) -> Open<A> {
	let families: Rc<[FamilyInfo]> = ordered(ui.fonts.families(), picker.kind).into();
	let body = ui.body();
	let pop = ui.create(Tag::Div);
	ui.add_class(pop, "pop");
	ui.add_class(pop, "font-pop");
	ui.append(body, pop);
	let names = Rc::clone(&families);
	let list = Listbox::new(Vec::new())
		.class("font-list")
		.input(input)
		.row_class("mi")
		.keep_focus(true)
		.virtual_rows()
		.matcher(rank)
		.row_slot(move |ui: &mut Ui<A>, node, i| {
			if let Some(family) = names.get(i).filter(|family| !family.symbol) {
				face(ui, node, &family.name);
			}
		})
		.on_select(move |app: &mut A, _| specimen(app.ui(), input))
		.on_activate(move |app: &mut A, &i, _| pick(app, input, i))
		.mount(ui, pop);
	let specimen = ui.create(Tag::Div);
	ui.add_class(specimen, "font-spec");
	ui.toggle_class(specimen, "code", picker.kind == FontKind::Mono);
	ui.set_attr(specimen, "aria-hidden", "true");
	ui.append_text(specimen, &picker.specimen());
	ui.append(pop, specimen);
	// Presses inside (the specimen, the scrollbar) keep the field's focus.
	ui.on(pop, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
	crate::motion::prepare_leave(ui, pop);
	popover::register_layer(ui, pop, Rc::new(move |app: &mut A| dismiss(app.ui(), input, pop)));
	let invoker = ui.parent(input).unwrap_or(input);
	ui.light_dismiss(pop, Some(invoker), move |app: &mut A| dismiss(app.ui(), input, pop));
	ui.add_class(anchor, "open");
	let open = Open { pop, list, specimen, families };
	if let Some(s) = ui.state_mut::<State<A>>(input) {
		s.open = Some(open.clone());
	}
	open
}

/// Draws a row's name (`row`'s `.ck-label`) in family `name` (not for a
/// symbol font, whose name would read as pictures).
fn face<A: 'static>(ui: &mut Ui<A>, row: NodeId, name: &str) {
	let label = ui
		.children(row)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "ck-label"));
	if let Some(label) = label {
		set_family(ui, label, name);
	}
}

/// Draws `input`'s specimen in the highlighted family, else in the families
/// the field (or its placeholder) names.
fn specimen<A: HasUi>(ui: &mut Ui<A>, input: NodeId) {
	let Some(open) = ui.state::<State<A>>(input).and_then(|s| s.open.clone()) else {
		return;
	};
	let highlighted = open
		.list
		.selected_source(ui)
		.and_then(|i| open.families.get(i));
	let css = if let Some(family) = highlighted {
		quoted(&family.name)
	} else {
		let named = quoted_families(ui.input_value(input));
		if named.is_empty() {
			let placeholder = ui.attr(input, "placeholder").and_then(|p| p.text());
			quoted_families(placeholder.as_deref().unwrap_or_default())
		} else {
			named
		}
	};
	ui.style(open.specimen).text(P::FontFamily, &css);
}

/// Takes family `i` of `input`'s list: writes it over the family at the
/// caret as typing would, and closes the list.
fn pick<A: HasUi>(app: &mut A, input: NodeId, i: usize) {
	let ui = app.ui();
	let Some((picker, name)) = ui.state::<State<A>>(input).and_then(|s| {
		let family = s.open.as_ref()?.families.get(i)?;
		Some((s.picker, family.name.clone()))
	}) else {
		return;
	};
	let text = ui.input_value(input).to_owned();
	let caret = ui.node(input).input().caret();
	let (range, _) = entry(&text, caret, picker.list);
	let insertion = picker.insertion(&text, &range, &name);
	close(ui, input);
	let start = text[..range.start].chars().count();
	let end = start + text[range.clone()].chars().count();
	if text[range] == insertion {
		ui.select_input_range(input, end, end);
		return;
	}
	if let Some(s) = ui.state_mut::<State<A>>(input) {
		s.picked = true;
	}
	ui.select_input_range(input, start, end);
	ui.insert_input_text(input, &insertion);
}

/// Keys on the field: ↓↑ open the list and move through it, Alt+↑ and Esc
/// close it, ⏎ takes the highlighted family.
fn key<A: HasUi>(app: &mut A, input: NodeId, ev: &mut Event) {
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	let ui = app.ui();
	let Some(list) = ui
		.state::<State<A>>(input)
		.map(|s| s.open.as_ref().map(|o| o.list))
	else {
		return;
	};
	let handled = match (ev.key, list) {
		(Some(Key::Down | Key::Up), None) if !ev.mods.alt || ev.key == Some(Key::Down) => {
			show(app, input, Show::All);
			true
		},
		(Some(Key::Up), Some(_)) if ev.mods.alt => {
			close(ui, input);
			true
		},
		(Some(Key::Escape), Some(_)) => {
			close(ui, input);
			true
		},
		(Some(Key::Enter), Some(list)) => {
			if list.selected(ui).is_some() {
				list.activate(app, &Activation { mods: ev.mods, via: ActivationVia::Key });
			} else {
				close(ui, input);
			}
			true
		},
		(Some(_), Some(list)) if !ev.mods.alt => {
			let query = if ui.input_value(input).is_empty() {
				ListboxQuery::Empty
			} else {
				ListboxQuery::NonEmpty
			};
			list.key(app, ev, query)
		},
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Closes `input`'s list `pop`, or removes it when the input went with its
/// page (a rebuild) and no blur closed it.
fn dismiss<A: 'static>(ui: &mut Ui<A>, input: NodeId, pop: NodeId) {
	if ui.contains(input) {
		close(ui, input);
	} else if ui.contains(pop) {
		popover::unregister_layer(ui, pop);
		ui.remove(pop);
	}
}

/// Closes `input`'s list.
fn close<A: 'static>(ui: &mut Ui<A>, input: NodeId) {
	let Some(s) = ui.state_mut::<State<A>>(input) else {
		return;
	};
	let Some(open) = s.open.take() else {
		return;
	};
	let (anchor, pop) = (s.anchor, open.pop);
	popover::unregister_layer(ui, pop);
	ui.end_light_dismiss(pop);
	crate::motion::leave_prepared(ui, pop, move |ui| {
		if ui.contains(pop) {
			ui.remove(pop);
		}
	});
	ui.set_attr(input, "aria-expanded", "false");
	ui.remove_attr(input, "aria-controls");
	ui.remove_attr(input, "aria-activedescendant");
	ui.remove_class(anchor, "open");
}

/// A font picker in the kit's field look (`.fld.combo.font`): the field, a
/// chevron showing every family, and the picker's list ([`FontPicker`]).
pub struct FontField<A: 'static> {
	/// The field's look and change callback.
	field:  TextField<A>,
	/// The picker.
	picker: FontPicker,
}

impl<A: 'static> Default for FontField<A> {
	fn default() -> Self {
		Self { field: TextField::default(), picker: FontPicker::default() }
	}
}

impl<A: 'static> FontField<A> {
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

	/// Compact (26px) variant.
	#[must_use]
	pub fn sm(mut self, sm: bool) -> Self {
		self.field = self.field.sm(sm);
		self
	}

	/// Sets which families lead, and the specimen.
	#[must_use]
	pub const fn kind(mut self, kind: FontKind) -> Self {
		self.picker.kind = kind;
		self
	}

	/// Holds a family list: filtering and picking work on the family at the
	/// caret.
	#[must_use]
	pub const fn list(mut self, list: bool) -> Self {
		self.picker.list = list;
		self
	}

	/// Sets the callback run with the text after every edit or pick.
	#[must_use]
	pub fn on_change(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.field = self.field.on_input(f);
		self
	}
}

/// A mounted [`FontField`].
pub struct FontFieldHandle<A: 'static> {
	/// The field.
	field:  FieldHandle,
	/// The state's type.
	marker: PhantomData<fn() -> A>,
}

impl<A: 'static> Clone for FontFieldHandle<A> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<A: 'static> Copy for FontFieldHandle<A> {}

impl<A: 'static> Handle for FontFieldHandle<A> {
	fn root(&self) -> NodeId {
		self.field.root
	}
}

impl<A: HasUi> FontFieldHandle<A> {
	/// The field (input, invalid state, focus).
	pub const fn field(self) -> FieldHandle {
		self.field
	}

	/// The text.
	pub fn value(self, ui: &Ui<A>) -> String {
		self.field.value(ui)
	}

	/// Replaces the text (no callback runs) and the face it is drawn in.
	pub fn set_value(self, ui: &mut Ui<A>, value: &str) {
		self.field.set_value(ui, value);
		preview(ui, self.field.input);
	}

	/// Whether the list is open.
	pub fn is_open(self, ui: &Ui<A>) -> bool {
		is_open(ui, self.field.input)
	}
}

impl<A: HasUi> Component<A> for FontField<A> {
	type Handle = FontFieldHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> FontFieldHandle<A> {
		let field = Component::mount(self.field, ui, parent);
		ui.add_class(field.root, "combo");
		ui.add_class(field.root, "font");
		let drop = ui.create(Tag::Button);
		ui.add_class(drop, "fld-drop");
		super::decorative_glyph(ui, |g| g.chev, drop);
		ui.append(field.root, drop);
		self.picker.attach(ui, field.input, Some(drop));
		FontFieldHandle { field, marker: PhantomData }
	}
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use stencil_ui::{
		Component, HasUi, InputEvent, Key, Modifiers, NodeId, Ui, settle_items, text::FamilyInfo,
	};

	use super::{FontField, FontFieldHandle, FontKind, entry, ordered, rank, rows};

	/// Minimal app recording the field's changes.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// Texts the field reported.
		got: Rc<RefCell<Vec<String>>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// A font field holding `value`, focused with the caret at its end.
	fn field(value: &str, list: bool) -> (App, FontFieldHandle<App>) {
		let mut app = App { ui: Ui::new(), got: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(800.0, 600.0, 1.0);
		let body = app.ui.body();
		let got = Rc::clone(&app.got);
		let field = FontField::default()
			.value(value)
			.kind(FontKind::Text)
			.list(list)
			.on_change(move |_: &mut App, v| got.borrow_mut().push(v.to_owned()));
		let field = Component::mount(field, &mut app.ui, body);
		app.ui.update(0.0);
		app.ui.focus(field.field().input);
		(app, field)
	}

	fn press(app: &mut App, key: Key) {
		Ui::handle_input(app, InputEvent::KeyDown {
			key,
			mods: Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		});
		settle_items(app);
	}

	fn type_text(app: &mut App, text: &str) {
		Ui::handle_input(app, InputEvent::Text(text.to_owned()));
		settle_items(app);
	}

	/// The elements under `node` with class `class`, in document order.
	fn with_class(ui: &Ui<App>, node: NodeId, class: &str) -> Vec<NodeId> {
		let mut found = Vec::new();
		for &child in ui.children(node) {
			if ui.has_class(child, class) {
				found.push(child);
			}
			found.extend(with_class(ui, child, class));
		}
		found
	}

	/// The highlighted family's name.
	fn highlighted(app: &App) -> Option<String> {
		let body = app.ui.body();
		with_class(&app.ui, body, "font-pop")
			.into_iter()
			.flat_map(|pop| with_class(&app.ui, pop, "sel"))
			.flat_map(|row| with_class(&app.ui, row, "ck-label"))
			.map(|label| app.ui.text_content(label))
			.next()
	}

	fn family(name: &str, mono: bool) -> FamilyInfo {
		FamilyInfo { name: name.to_owned(), mono, symbol: false, registered: false }
	}

	#[test]
	fn names_starting_with_the_query_come_first_then_words_then_inside_then_letters() {
		let families = ordered(
			vec![
				family("Andale Mono", true),
				family("JetBrainsMono Nerd Font", true),
				family("Menlo", true),
				family("Monaco", true),
				family("Monotype Corsiva", false),
				family("Simonetta", false),
			],
			FontKind::Text,
		);
		let names = |kind, query| {
			let families = ordered(families.clone(), kind);
			let rows = rows(&families, kind, "");
			rank(query, &rows)
				.into_iter()
				.map(|(i, _)| families[i].name.clone())
				.collect::<Vec<_>>()
		};
		assert_eq!(names(FontKind::Text, "mon"), [
			"Monaco",
			"Monotype Corsiva",
			"Andale Mono",
			"JetBrainsMono Nerd Font",
			"Simonetta"
		]);
		assert_eq!(
			names(FontKind::Mono, "mon"),
			["Monaco", "Andale Mono", "JetBrainsMono Nerd Font", "Monotype Corsiva", "Simonetta"],
			"a mono picker lists every fixed-pitch match before the others"
		);
		assert_eq!(names(FontKind::Text, "jetbrains mono"), ["JetBrainsMono Nerd Font"]);
		assert_eq!(names(FontKind::Text, "jbm"), ["JetBrainsMono Nerd Font"], "letters in order");
		assert_eq!(names(FontKind::Text, "menlo").len(), 6, "a listed name lists every family");
		assert!(names(FontKind::Text, "zz").is_empty());
	}

	#[test]
	fn a_list_edits_the_family_at_the_caret() {
		let text = "JetBrains Mono, 'Fira Code',Sym";
		assert_eq!(entry(text, 3, true), (0..14, "JetBrains Mono"));
		assert_eq!(entry(text, 20, true), (17..26, "Fira Code"), "quotes stay out");
		assert_eq!(entry(text, text.len(), true), (28..31, "Sym"));
		assert_eq!(entry("Menlo, ", 7, true), (7..7, ""));
		assert_eq!(
			entry("Menlo, Monaco", 3, false),
			(0..13, "Menlo, Monaco"),
			"no list: the whole text"
		);
	}

	#[test]
	fn typing_filters_and_enter_completes_the_family_being_typed() {
		let (mut app, field) = field("Menlo, ", true);
		type_text(&mut app, "Ioskel");
		assert!(field.is_open(&app.ui));
		assert_eq!(highlighted(&app).as_deref(), Some("Ioskeley Mono Term"), "the best match");
		press(&mut app, Key::Enter);
		assert!(!field.is_open(&app.ui));
		assert_eq!(field.value(&app.ui), "Menlo, Ioskeley Mono Term");
		assert_eq!(app.got.borrow().last().map(String::as_str), Some("Menlo, Ioskeley Mono Term"));
		type_text(&mut app, ", ");
		assert!(field.is_open(&app.ui), "typing after a pick filters again");
	}

	#[test]
	fn arrows_open_on_the_current_family_and_picking_it_again_changes_nothing() {
		let (mut app, field) = field("Geist", true);
		press(&mut app, Key::Down);
		assert!(field.is_open(&app.ui));
		assert_eq!(highlighted(&app).as_deref(), Some("Geist"));
		let changes = app.got.borrow().len();
		press(&mut app, Key::Enter);
		assert!(!field.is_open(&app.ui));
		assert_eq!(field.value(&app.ui), "Geist");
		assert_eq!(app.got.borrow().len(), changes, "the same family is no edit");
		type_text(&mut app, ",");
		assert!(field.is_open(&app.ui), "the next keystroke still filters");
		press(&mut app, Key::Escape);
		assert!(!field.is_open(&app.ui));
		assert_eq!(field.value(&app.ui), "Geist,");
	}
}
