//! Filtered, keyboard-navigable option lists shared by pickers and palettes.

use std::{marker::PhantomData, rc::Rc};

use stencil_icons::AnyIcon;
use stencil_textbuf::fuzzy::{self, Match};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, Modifiers, NodeId, ScrollBlock, Tag, Ui,
};

use super::Kbd;

/// A drawable list option; `score` bypasses the matcher when supplied.
#[derive(Clone, Default)]
pub struct ListboxRow {
	/// Group heading, empty for an ungrouped row.
	pub group:    String,
	/// Optional decorative glyph.
	pub icon:     Option<AnyIcon>,
	/// Primary searchable text.
	pub label:    String,
	/// Dim secondary text.
	pub detail:   String,
	/// Keycap labels.
	pub keys:     Vec<String>,
	/// Destructive styling.
	pub danger:   bool,
	/// Current-value marker, independent of the keyboard highlight.
	pub selected: bool,
	/// Source-provided match score, bypassing filtering.
	pub score:    Option<f64>,
	/// Source-provided character indices to mark.
	pub marks:    Option<Vec<usize>>,
}

impl ListboxRow {
	/// Matches this row against a query, honoring source-provided scores and
	/// marks.
	pub fn matches(&self, query: &str) -> Option<Match> {
		if let Some(score) = self.score {
			Some(Match { score, hits: self.marks.clone().unwrap_or_default() })
		} else {
			fuzzy::fuzzy(query, &self.label)
		}
	}
}

/// Appends text with matched character indices wrapped in contiguous `<mark>`
/// elements.
pub fn mark_hits<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, hits: &[usize]) {
	let mut start = 0;
	let mut marked = false;
	for (index, (byte, _)) in text.char_indices().enumerate() {
		let next = hits.contains(&index);
		if next != marked {
			append_run(ui, parent, &text[start..byte], marked);
			start = byte;
			marked = next;
		}
	}
	append_run(ui, parent, &text[start..], marked);
}

/// Classes and highlight state for a standalone listbox row.
#[derive(Default)]
pub struct ListboxRowStyle<'a> {
	/// Additional class on the option.
	pub class:      &'a str,
	/// Additional class on the leading icon slot.
	pub lead_class: &'a str,
	/// Whether this row is the active option.
	pub active:     bool,
}

/// Nodes exposed by the standalone row renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListboxRowNodes {
	/// Option root.
	pub root:   NodeId,
	/// Leading icon slot, available even when no icon is supplied.
	pub lead:   NodeId,
	/// Primary text slot.
	pub label:  NodeId,
	/// Dim trailing text, when the row has a detail.
	pub detail: Option<NodeId>,
}

/// Appends one accessible option without installing event handlers or requiring
/// `HasUi`.
pub fn render_listbox_row<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	row: &ListboxRow,
	hits: &[usize],
	style: &ListboxRowStyle<'_>,
) -> ListboxRowNodes {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "ck-item");
	if !style.class.is_empty() {
		ui.add_class(node, style.class);
	}
	ui.toggle_class(node, "danger", row.danger);
	ui.toggle_class(node, "sel", style.active);
	ui.set_attr(node, "role", "option");
	ui.set_attr(node, "aria-selected", if style.active { "true" } else { "false" });
	let lead = ui.create(Tag::Span);
	ui.add_class(lead, "ck-ic");
	if !style.lead_class.is_empty() {
		ui.add_class(lead, style.lead_class);
	}
	if let Some(icon) = row.icon {
		super::decorative_icon(ui, icon, lead);
	} else {
		ui.set_attr(lead, "hidden", true);
	}
	ui.append(node, lead);
	let label = ui.create(Tag::Span);
	ui.add_class(label, "ck-label");
	mark_hits(ui, label, &row.label, hits);
	ui.append(node, label);
	let detail = (!row.detail.is_empty()).then(|| {
		let sub = ui.create(Tag::Span);
		ui.add_class(sub, "ck-sub");
		ui.append_text(sub, &row.detail);
		ui.append(node, sub);
		sub
	});
	if !row.keys.is_empty() {
		let hint = ui.create(Tag::Span);
		ui.add_class(hint, "ck-hint");
		for key in &row.keys {
			Component::mount(Kbd::default().key(key), ui, hint);
		}
		ui.append(node, hint);
	}
	if row.selected {
		let check = ui.create(Tag::Span);
		ui.add_class(check, "ck-check");
		ui.set_attr(check, "aria-hidden", "true");
		ui.append_text(check, "✓");
		ui.append(node, check);
	}
	ui.append(parent, node);
	ListboxRowNodes { root: node, lead, label, detail }
}

fn append_run<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, marked: bool) {
	if text.is_empty() {
		return;
	}
	if marked {
		let mark = ui.create(Tag::Mark);
		ui.append_text(mark, text);
		ui.append(parent, mark);
	} else {
		ui.append_text(parent, text);
	}
}

/// Page length used by picker navigation.
pub const LISTBOX_PAGE: usize = 8;

/// Whether the associated query is empty, controlling Home/End behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListboxQuery {
	/// Home and End navigate the list.
	Empty,
	/// Home and End remain available for caret movement.
	NonEmpty,
}

/// Whether a changed listbox highlight is scrolled into view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListboxReveal {
	/// Leave the scroll position unchanged.
	None,
	/// Scroll just enough to reveal the active row.
	Nearest,
}

/// Resolves list navigation, wrapping arrows and preserving Home/End in
/// nonempty fields.
pub fn list_jump(ev: &Event, selected: usize, len: usize, query: ListboxQuery) -> Option<usize> {
	if len == 0 || ev.mods.primary || ev.mods.secondary || ev.mods.alt || ev.mods.shift {
		return None;
	}
	let selected = selected.min(len - 1);
	match ev.key {
		Some(Key::Down) => Some((selected + 1) % len),
		Some(Key::Up) => Some(if selected == 0 { len - 1 } else { selected - 1 }),
		Some(Key::PageDown) => Some(selected.saturating_add(LISTBOX_PAGE).min(len - 1)),
		Some(Key::PageUp) => Some(selected.saturating_sub(LISTBOX_PAGE)),
		Some(Key::Home) if query == ListboxQuery::Empty => Some(0),
		Some(Key::End) if query == ListboxQuery::Empty => Some(len - 1),
		_ => None,
	}
}

/// Matches rows with the default fuzzy ranking, returning source indices and
/// hits.
pub fn match_listbox_rows(query: &str, rows: &[ListboxRow]) -> Vec<(usize, Match)> {
	let mut found: Vec<_> = rows
		.iter()
		.enumerate()
		.filter_map(|(i, row)| {
			let matched = row.matches(query)?;
			Some((i, matched))
		})
		.collect();
	if !query.is_empty() {
		found.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
	}
	found
}

/// A matcher returns source indices and their scores in display order.
pub type ListboxMatcher = Rc<dyn Fn(&str, &[ListboxRow]) -> Vec<(usize, Match)>>;
/// How a list option was activated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationVia {
	/// Enter or another keyboard action.
	Key,
	/// A pointer click.
	Pointer,
}

/// The modifiers and input method accompanying an activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activation {
	/// Modifier keys held at activation.
	pub mods: Modifiers,
	/// Input method.
	pub via:  ActivationVia,
}

/// A callback receives the source row index.
type Callback<A> = Rc<dyn Fn(&mut A, &usize)>;
/// An activation callback receives its source row and input context.
type OnActivate<A> = Rc<dyn Fn(&mut A, &usize, &Activation)>;
/// A slot fills a container when mounted or when the list is empty.
type Slot<A> = Rc<dyn Fn(&mut Ui<A>, NodeId)>;
type RowSlot<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, usize)>;
/// Group decoration mounted after the group heading's text.
pub type ListboxGroupSlot<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, &str)>;

/// A reusable listbox. Attach an external input with [`Listbox::field`] or
/// drive its handle.
pub struct Listbox<A: 'static> {
	rows:              Vec<ListboxRow>,
	matcher:           Option<ListboxMatcher>,
	on_activate:       Option<OnActivate<A>>,
	on_select:         Option<Callback<A>>,
	empty:             Option<Slot<A>>,
	field:             Option<NodeId>,
	row_slot:          Option<RowSlot<A>>,
	group_slot:        Option<ListboxGroupSlot<A>>,
	input:             Option<NodeId>,
	keep_focus:        bool,
	class:             String,
	row_class:         String,
	initial_selection: bool,
}

impl<A: 'static> Default for Listbox<A> {
	fn default() -> Self {
		Self {
			rows:              Vec::new(),
			matcher:           None,
			on_activate:       None,
			on_select:         None,
			empty:             None,
			field:             None,
			row_slot:          None,
			group_slot:        None,
			input:             None,
			keep_focus:        false,
			class:             String::new(),
			row_class:         String::new(),
			initial_selection: true,
		}
	}
}

impl<A: 'static> Listbox<A> {
	/// Creates a list over source rows.
	pub fn new(rows: Vec<ListboxRow>) -> Self {
		Self { rows, ..Self::default() }
	}

	/// Supplies an alternative bulk matcher and ordering.
	#[must_use]
	pub fn matcher(
		mut self,
		f: impl Fn(&str, &[ListboxRow]) -> Vec<(usize, Match)> + 'static,
	) -> Self {
		self.matcher = Some(Rc::new(f));
		self
	}

	/// Runs when a row is activated.
	#[must_use]
	pub fn on_activate(mut self, f: impl Fn(&mut A, &usize, &Activation) + 'static) -> Self {
		self.on_activate = Some(Rc::new(f));
		self
	}

	/// Runs when the highlighted row changes.
	#[must_use]
	pub fn on_select(mut self, f: impl Fn(&mut A, &usize) + 'static) -> Self {
		self.on_select = Some(Rc::new(f));
		self
	}

	/// Mounts custom content for an empty result.
	#[must_use]
	pub fn empty(mut self, f: impl Fn(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.empty = Some(Rc::new(f));
		self
	}

	/// Connects an existing input for filtering and keyboard handling.
	#[must_use]
	pub const fn field(mut self, field: NodeId) -> Self {
		self.field = Some(field);
		self
	}

	/// Mounts additional row content, indexed by the original source row.
	#[must_use]
	pub fn row_slot(mut self, slot: impl Fn(&mut Ui<A>, NodeId, usize) + 'static) -> Self {
		self.row_slot = Some(Rc::new(slot));
		self
	}

	/// Adds controls or decorations to each group heading.
	#[must_use]
	pub fn group_slot(mut self, slot: impl Fn(&mut Ui<A>, NodeId, &str) + 'static) -> Self {
		self.group_slot = Some(Rc::new(slot));
		self
	}

	/// Connects an input for accessibility without installing input or key
	/// handlers.
	#[must_use]
	pub const fn input(mut self, input: NodeId) -> Self {
		self.input = Some(input);
		self
	}

	/// Keeps pointer presses from moving focus out of the input.
	#[must_use]
	pub const fn keep_focus(mut self, keep: bool) -> Self {
		self.keep_focus = keep;
		self
	}

	/// Adds a class to the list root.
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = class.into();
		self
	}

	/// Adds a class to every option.
	#[must_use]
	pub fn row_class(mut self, class: impl Into<String>) -> Self {
		self.row_class = class.into();
		self
	}

	/// Chooses whether the first result is initially highlighted.
	#[must_use]
	pub const fn initial_selection(mut self, selected: bool) -> Self {
		self.initial_selection = selected;
		self
	}
}

struct State<A: 'static> {
	rows:              Rc<Vec<ListboxRow>>,
	shown:             Vec<usize>,
	nodes:             Vec<NodeId>,
	groups:            Vec<(String, NodeId)>,
	selected:          Option<usize>,
	matcher:           Option<ListboxMatcher>,
	activate:          Option<OnActivate<A>>,
	select:            Option<Callback<A>>,
	empty:             Option<Slot<A>>,
	row_slot:          Option<RowSlot<A>>,
	group_slot:        Option<ListboxGroupSlot<A>>,
	keep_focus:        bool,
	row_class:         String,
	initial_selection: bool,
}

/// Handle to a mounted listbox and its per-node state.
pub struct ListboxHandle<A: 'static> {
	/// Listbox root.
	pub root:  NodeId,
	/// The connected external query input, if any.
	pub input: Option<NodeId>,
	marker:    PhantomData<fn() -> A>,
}
impl<A: 'static> Copy for ListboxHandle<A> {}
impl<A: 'static> Clone for ListboxHandle<A> {
	fn clone(&self) -> Self {
		*self
	}
}
impl<A: 'static> Handle for ListboxHandle<A> {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: HasUi> ListboxHandle<A> {
	/// Replaces rows and filters them for `query`.
	pub fn set_rows(self, ui: &mut Ui<A>, rows: Vec<ListboxRow>, query: &str) {
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.rows = Rc::new(rows);
		}
		self.filter(ui, query);
	}

	/// Filters and redraws the list, retaining a valid highlight.
	pub fn filter(self, ui: &mut Ui<A>, query: &str) {
		let Some(s) = ui.state::<State<A>>(self.root) else {
			return;
		};
		let mut matches = if let Some(matcher) = &s.matcher {
			matcher(query, &s.rows)
		} else {
			match_listbox_rows(query, &s.rows)
		};
		matches.retain(|(i, _)| *i < s.rows.len());
		let rows = Rc::clone(&s.rows);
		let (empty, row_slot, group_slot, keep, row_class, selected) = (
			s.empty.clone(),
			s.row_slot.clone(),
			s.group_slot.clone(),
			s.keep_focus,
			s.row_class.clone(),
			if matches.is_empty() {
				None
			} else {
				s.selected
					.map(|i| i.min(matches.len() - 1))
					.or(if s.initial_selection { Some(0) } else { None })
			},
		);
		ui.clear_children(self.root);
		let mut nodes = Vec::new();
		let mut groups = Vec::new();
		let mut group = String::new();
		for (position, (index, m)) in matches.iter().enumerate() {
			let row = &rows[*index];
			if row.group != group {
				group.clone_from(&row.group);
				if !group.is_empty() {
					let head = ui.create(Tag::Div);
					ui.add_class(head, "ck-group");
					ui.append_text(head, &group);
					ui.append(self.root, head);
					if let Some(slot) = &group_slot {
						slot(ui, head, &group);
					}
					groups.push((group.clone(), head));
				}
			}
			let style = ListboxRowStyle {
				class: &row_class,
				active: selected == Some(position),
				..ListboxRowStyle::default()
			};
			let node =
				render_listbox_row(ui, self.root, row, row.marks.as_deref().unwrap_or(&m.hits), &style)
					.root;
			ui.set_attr(node, "id", format!("listbox-{:?}-option-{index}", self.root));
			if let Some(slot) = &row_slot {
				slot(ui, node, *index);
			}
			if keep {
				ui.on(node, EventKind::PointerDown, |_: &mut A, ev: &mut Event| ev.prevent());
			}
			let handle = self;
			ui.on(node, EventKind::PointerMove, move |app: &mut A, _| {
				handle.select(app, Some(position), ListboxReveal::None);
			});
			ui.on(node, EventKind::Click, move |app: &mut A, ev: &mut Event| {
				ev.stop();
				handle.select(app, Some(position), ListboxReveal::None);
				handle.activate(app, &Activation { mods: ev.mods, via: ActivationVia::Pointer });
			});
			nodes.push(node);
		}
		if nodes.is_empty() {
			if let Some(empty) = empty {
				empty(ui, self.root);
			} else {
				let el = ui.create(Tag::Div);
				ui.add_class(el, "ck-empty");
				ui.append_text(el, "No matches");
				ui.append(self.root, el);
			}
		}
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.shown = matches.into_iter().map(|(i, _)| i).collect();
			s.nodes = nodes;
			s.groups = groups;
			s.selected = selected;
		}
		self.sync_active(ui);
		ui.clamp_scroll(self.root);
	}

	/// Clears the highlight before a fresh filtering operation.
	pub fn clear_selection(self, ui: &mut Ui<A>) {
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.selected = None;
		}
		self.sync_active(ui);
	}

	/// Returns the highlighted display index.
	pub fn selected(self, ui: &Ui<A>) -> Option<usize> {
		ui.state::<State<A>>(self.root).and_then(|s| s.selected)
	}

	/// Returns each visible source index and its mounted option node.
	pub fn shown_nodes(self, ui: &Ui<A>) -> Vec<(usize, NodeId)> {
		ui.state::<State<A>>(self.root).map_or_else(Vec::new, |s| {
			s.shown
				.iter()
				.copied()
				.zip(s.nodes.iter().copied())
				.collect()
		})
	}

	/// Returns each rendered group label and its heading node.
	pub fn group_nodes(self, ui: &Ui<A>) -> Vec<(String, NodeId)> {
		ui.state::<State<A>>(self.root)
			.map_or_else(Vec::new, |s| s.groups.clone())
	}

	/// Returns the highlighted row's original source index.
	pub fn selected_source(self, ui: &Ui<A>) -> Option<usize> {
		ui.state::<State<A>>(self.root)
			.and_then(|s| s.selected.and_then(|i| s.shown.get(i)).copied())
	}

	/// Selects a visible source row and returns whether it was found.
	pub fn select_source(self, app: &mut A, index: usize, reveal: ListboxReveal) -> bool {
		let position = app
			.ui()
			.state::<State<A>>(self.root)
			.and_then(|s| s.shown.iter().position(|&source| source == index));
		if let Some(position) = position {
			self.select(app, Some(position), reveal);
			true
		} else {
			false
		}
	}

	/// Returns the number of displayed options.
	pub fn len(self, ui: &Ui<A>) -> usize {
		ui.state::<State<A>>(self.root).map_or(0, |s| s.shown.len())
	}

	/// Moves the highlight and optionally reveals it, notifying the selection
	/// callback.
	pub fn select(self, app: &mut A, selected: Option<usize>, reveal: ListboxReveal) {
		let ui = app.ui();
		let Some(s) = ui.state_mut::<State<A>>(self.root) else {
			return;
		};
		let selected = selected.filter(|&i| i < s.nodes.len());
		let old = std::mem::replace(&mut s.selected, selected);
		let (old_node, node, index, callback) = (
			old.and_then(|i| s.nodes.get(i)).copied(),
			selected.and_then(|i| s.nodes.get(i)).copied(),
			selected.and_then(|i| s.shown.get(i)).copied(),
			s.select.clone(),
		);
		if let Some(n) = old_node {
			ui.remove_class(n, "sel");
			ui.set_attr(n, "aria-selected", "false");
		}
		if let Some(n) = node {
			ui.add_class(n, "sel");
			ui.set_attr(n, "aria-selected", "true");
			if reveal == ListboxReveal::Nearest {
				ui.scroll_into_view(n, ScrollBlock::Nearest);
			}
		}
		self.sync_active(ui);
		if old != selected
			&& let (Some(f), Some(i)) = (callback, index)
		{
			f(app, &i);
		}
	}

	fn sync_active(self, ui: &mut Ui<A>) {
		let Some(input) = self.input else {
			return;
		};
		let active = ui
			.state::<State<A>>(self.root)
			.and_then(|s| s.selected.and_then(|i| s.shown.get(i)))
			.copied();
		if let Some(index) = active {
			ui.set_attr(
				input,
				"aria-activedescendant",
				format!("listbox-{:?}-option-{index}", self.root),
			);
		} else {
			ui.remove_attr(input, "aria-activedescendant");
		}
	}

	/// Activates the highlighted source row.
	pub fn activate(self, app: &mut A, activation: &Activation) {
		let ui = app.ui();
		let Some(s) = ui.state::<State<A>>(self.root) else {
			return;
		};
		let (callback, index) =
			(s.activate.clone(), s.selected.and_then(|i| s.shown.get(i)).copied());
		if let (Some(f), Some(i)) = (callback, index) {
			f(app, &i, activation);
		}
	}

	/// Handles navigation and Enter on an external input; returns whether
	/// consumed.
	pub fn key(self, app: &mut A, ev: &Event, query: ListboxQuery) -> bool {
		let ui = app.ui();
		let len = self.len(ui);
		let current = self.selected(ui);
		if let Some(key) = ev.key {
			if current.is_none()
				&& len > 0
				&& matches!(key, Key::Down | Key::Up)
				&& !ev.mods.primary
				&& !ev.mods.secondary
				&& !ev.mods.alt
				&& !ev.mods.shift
			{
				self.select(
					app,
					Some(if key == Key::Down { 0 } else { len - 1 }),
					ListboxReveal::Nearest,
				);
				return true;
			}
			if let Some(next) = list_jump(ev, current.unwrap_or(0), len, query) {
				self.select(app, Some(next), ListboxReveal::Nearest);
				return true;
			}
			if key == Key::Enter && current.is_some() {
				self.activate(app, &Activation { mods: ev.mods, via: ActivationVia::Key });
				return true;
			}
		}
		false
	}
}

impl<A: HasUi> Component<A> for Listbox<A> {
	type Handle = ListboxHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> Self::Handle {
		let field = self.field;
		let input = self.input.or(field);
		let root = ui.create(Tag::Div);
		ui.set_attr(root, "role", "listbox");
		let id = format!("listbox-{root:?}");
		ui.set_attr(root, "id", id.clone());
		if let Some(input) = input {
			ui.set_attr(input, "aria-controls", id);
			ui.set_attr(input, "aria-expanded", "true");
		}
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		ui.append(parent, root);
		ui.set_state(root, State {
			rows:              Rc::new(self.rows),
			shown:             Vec::new(),
			nodes:             Vec::new(),
			groups:            Vec::new(),
			selected:          None,
			matcher:           self.matcher,
			activate:          self.on_activate,
			select:            self.on_select,
			empty:             self.empty,
			row_slot:          self.row_slot,
			group_slot:        self.group_slot,
			keep_focus:        self.keep_focus,
			row_class:         self.row_class,
			initial_selection: self.initial_selection,
		});
		let handle = ListboxHandle { root, input, marker: PhantomData };
		handle.filter(ui, "");
		if let Some(field) = field {
			ui.on(field, EventKind::Input, move |app: &mut A, _| {
				let ui = app.ui();
				let query = ui.input_value(field).to_owned();
				handle.filter(ui, &query);
			});
			ui.on(field, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
				let query = if app.ui().input_value(field).is_empty() {
					ListboxQuery::Empty
				} else {
					ListboxQuery::NonEmpty
				};
				if handle.key(app, ev, query) {
					ev.prevent();
					ev.stop();
				}
			});
		}
		handle
	}
}
