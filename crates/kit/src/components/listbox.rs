//! Filtered, keyboard-navigable option lists shared by pickers and palettes.

use std::{marker::PhantomData, rc::Rc};

use stencil_icons::AnyIcon;
use stencil_textbuf::fuzzy::{self, Match};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Items, Key, Modifiers, NodeId, ScrollBlock, Tag, Ui,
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
	let nodes = build_listbox_row(ui, row, hits, style);
	ui.append(parent, nodes.root);
	nodes
}

/// Builds one accessible option, detached ([`render_listbox_row`] appends
/// it; a virtual list's engine places it).
fn build_listbox_row<A: 'static>(
	ui: &mut Ui<A>,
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
/// Decorates an option as it mounts, with the app: its node and source row.
pub type ListboxDecorate<A> = Rc<dyn Fn(&mut A, NodeId, usize)>;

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
	decorate:          Option<ListboxDecorate<A>>,
	input:             Option<NodeId>,
	keep_focus:        bool,
	class:             String,
	row_class:         String,
	initial_selection: bool,
	fade_edges:        bool,
	virtual_rows:      bool,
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
			decorate:          None,
			input:             None,
			keep_focus:        false,
			class:             String::new(),
			row_class:         String::new(),
			initial_selection: true,
			fade_edges:        false,
			virtual_rows:      false,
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

	/// Fades the list's top and bottom edges (`.kit-scroll-fade`), for a
	/// list whose rows scroll under chrome or a floating bar.
	#[must_use]
	pub const fn fade_edges(mut self) -> Self {
		self.fade_edges = true;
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

	/// Mounts only the options and headings near the list's scrollport (the
	/// list root is the engine's virtual container and scrolls itself): a
	/// long list opens and refilters at the cost of what shows, not of every
	/// match. Options mount on the next [`stencil_ui::settle_items`] (each
	/// frame's callbacks; [`PaletteHandle`](super::PaletteHandle) settles at
	/// once); the highlighted one stays mounted wherever it is.
	#[must_use]
	pub const fn virtual_rows(mut self) -> Self {
		self.virtual_rows = true;
		self
	}

	/// Decorates each option with the app as it mounts (`node`, source row).
	/// Virtual lists only ([`Self::virtual_rows`]): an eager list mounts its
	/// options while filtering, without the app.
	#[must_use]
	pub fn decorate(mut self, f: impl Fn(&mut A, NodeId, usize) + 'static) -> Self {
		self.decorate = Some(Rc::new(f));
		self
	}
}

/// One entry of a listbox's displayed sequence (a virtual list's item).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
	/// The heading of group `groups[i]`.
	Head(usize),
	/// The option at display position `i`.
	Row(usize),
}

/// What a virtual list estimates a heading and an option at (CSS px) until
/// it has laid one out.
const ESTIMATE: [f32; 2] = [32.0, 36.0];

struct State<A: 'static> {
	rows:              Rc<Vec<ListboxRow>>,
	/// Each displayed option's source row, by position.
	shown:             Vec<usize>,
	/// Each displayed option's matched characters.
	hits:              Vec<Vec<usize>>,
	/// Headings and options in display order.
	entries:           Vec<Entry>,
	/// Each displayed option's entry.
	entry_of:          Vec<usize>,
	/// Each displayed option's element while mounted.
	nodes:             Vec<Option<NodeId>>,
	/// Each group's label and heading element while mounted.
	groups:            Vec<(String, Option<NodeId>)>,
	selected:          Option<usize>,
	matcher:           Option<ListboxMatcher>,
	activate:          Option<OnActivate<A>>,
	select:            Option<Callback<A>>,
	empty:             Option<Slot<A>>,
	row_slot:          Option<RowSlot<A>>,
	group_slot:        Option<ListboxGroupSlot<A>>,
	decorate:          Option<ListboxDecorate<A>>,
	keep_focus:        bool,
	row_class:         String,
	initial_selection: bool,
	virtual_rows:      bool,
	/// The window px a virtual list last laid out a heading and an option
	/// at: what entries it has not shown yet are estimated at.
	extents:           [Option<f32>; 2],
}

/// Distinct keys of a virtual list's entries, so an entry listed again
/// keeps its measured extent: a heading by its label, an option by what it
/// shows.
fn entry_keys(
	rows: &[ListboxRow],
	shown: &[usize],
	groups: &[(String, Option<NodeId>)],
	entries: &[Entry],
) -> Vec<u64> {
	let mut seen = stencil_hash::HashSet::<u64>::default();
	entries
		.iter()
		.map(|entry| {
			let mut key = match *entry {
				Entry::Head(g) => stencil_hash::hash((0u8, &groups[g].0)),
				Entry::Row(p) => {
					let row = &rows[shown[p]];
					stencil_hash::hash((
						1u8,
						&row.group,
						&row.label,
						&row.detail,
						&row.keys,
						row.danger,
						row.selected,
					))
				},
			};
			while !seen.insert(key) {
				key = key.wrapping_add(0x9e37_79b9_7f4a_7c15);
			}
			key
		})
		.collect()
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
		let (empty, virtual_rows) = (s.empty.clone(), s.virtual_rows);
		let selected = if matches.is_empty() {
			None
		} else {
			s.selected
				.map(|i| i.min(matches.len() - 1))
				.or(if s.initial_selection { Some(0) } else { None })
		};
		// Headings and options in display order: a heading leads each run of
		// a nonempty group.
		let mut entries = Vec::with_capacity(matches.len() + 8);
		let mut entry_of = Vec::with_capacity(matches.len());
		let mut groups: Vec<(String, Option<NodeId>)> = Vec::new();
		let mut group = "";
		for (position, (index, _)) in matches.iter().enumerate() {
			let row = &rows[*index];
			if row.group != group {
				group = &row.group;
				if !group.is_empty() {
					entries.push(Entry::Head(groups.len()));
					groups.push((row.group.clone(), None));
				}
			}
			entry_of.push(entries.len());
			entries.push(Entry::Row(position));
		}
		let shown: Vec<usize> = matches.iter().map(|(i, _)| *i).collect();
		let hits = matches.into_iter().map(|(_, m)| m.hits).collect();
		let positions = shown.len();
		let count = entries.len();
		let pinned = selected.map(|p| entry_of[p]);
		if virtual_rows {
			self.remember_extents(ui);
			// The mounted entries go; the new ones mount afresh.
			ui.set_mounted_items(self.root, 0, &[]);
		}
		ui.clear_children(self.root);
		let keyed = virtual_rows && count > 0;
		let keys = if keyed {
			entry_keys(&rows, &shown, &groups, &entries)
		} else {
			Vec::new()
		};
		let estimates: Vec<f32> = if keyed {
			let zoom = ui.zoom_of(self.root);
			let extents = ui
				.state::<State<A>>(self.root)
				.map_or([None; 2], |s| s.extents);
			let px = [0, 1].map(|k| extents[k].unwrap_or_else(|| zoom.window(ESTIMATE[k])));
			entries
				.iter()
				.map(|e| px[usize::from(matches!(e, Entry::Row(_)))])
				.collect()
		} else {
			Vec::new()
		};
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.shown = shown;
			s.hits = hits;
			s.entries = entries;
			s.entry_of = entry_of;
			s.nodes = vec![None; positions];
			s.groups = groups;
			s.selected = selected;
		}
		if keyed {
			ui.sync_items(self.root, keys.iter().map(|&key| (key, 0)), |i, _| estimates[i]);
			ui.pin_item(self.root, pinned);
		} else if virtual_rows {
			if ui.items_revision(self.root).is_some() {
				ui.clear_items(self.root);
			}
		} else {
			for entry in 0..count {
				let node = self.build(ui, entry);
				ui.append(self.root, node);
			}
		}
		if positions == 0 {
			if let Some(empty) = empty {
				empty(ui, self.root);
			} else {
				let el = ui.create(Tag::Div);
				ui.add_class(el, "ck-empty");
				ui.append_text(el, &stencil_i18n::tr!("search.no_matches"));
				ui.append(self.root, el);
			}
		}
		self.sync_active(ui);
		ui.clamp_scroll(self.root);
	}

	/// Builds entry `entry`'s element (detached), its option selected or not,
	/// and records it.
	fn build(self, ui: &mut Ui<A>, entry: usize) -> NodeId {
		let Some(s) = ui.state::<State<A>>(self.root) else {
			return ui.create(Tag::Div);
		};
		match s.entries.get(entry).copied() {
			Some(Entry::Head(g)) => {
				let label = s.groups[g].0.clone();
				let slot = s.group_slot.clone();
				let head = ui.create(Tag::Div);
				ui.add_class(head, "ck-group");
				ui.append_text(head, &label);
				if let Some(slot) = slot {
					slot(ui, head, &label);
				}
				if let Some(s) = ui.state_mut::<State<A>>(self.root) {
					s.groups[g].1 = Some(head);
				}
				head
			},
			Some(Entry::Row(position)) => {
				let index = s.shown[position];
				let rows = Rc::clone(&s.rows);
				let hits = s.hits[position].clone();
				let (row_slot, keep, row_class, active) = (
					s.row_slot.clone(),
					s.keep_focus,
					s.row_class.clone(),
					s.selected == Some(position),
				);
				let row = &rows[index];
				let style = ListboxRowStyle { class: &row_class, active, ..ListboxRowStyle::default() };
				let node =
					build_listbox_row(ui, row, row.marks.as_deref().unwrap_or(&hits), &style).root;
				ui.set_attr(node, "id", format!("listbox-{:?}-option-{index}", self.root));
				if let Some(slot) = &row_slot {
					slot(ui, node, index);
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
				if let Some(s) = ui.state_mut::<State<A>>(self.root) {
					s.nodes[position] = Some(node);
				}
				node
			},
			None => ui.create(Tag::Div),
		}
	}

	/// Mounts a virtual list's entry `entry`, decorating an option with the
	/// app ([`Listbox::decorate`]).
	fn mount_entry(self, app: &mut A, entry: usize) -> NodeId {
		let node = self.build(app.ui(), entry);
		let decorate =
			app.ui()
				.state::<State<A>>(self.root)
				.and_then(|s| match s.entries.get(entry) {
					Some(&Entry::Row(position)) => Some((s.decorate.clone()?, s.shown[position])),
					_ => None,
				});
		if let Some((decorate, index)) = decorate {
			decorate(app, node, index);
		}
		node
	}

	/// Releases a virtual list's entry `entry`, element `node`.
	fn unmount_entry(self, ui: &mut Ui<A>, entry: usize, node: NodeId) {
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			match s.entries.get(entry).copied() {
				Some(Entry::Row(p)) if s.nodes[p] == Some(node) => s.nodes[p] = None,
				Some(Entry::Head(g)) if s.groups[g].1 == Some(node) => s.groups[g].1 = None,
				_ => {},
			}
		}
		ui.remove(node);
	}

	/// Keeps the extents a virtual list laid its mounted heading and option
	/// out at, for the entries it lists next.
	fn remember_extents(self, ui: &mut Ui<A>) {
		let Some(s) = ui.state::<State<A>>(self.root) else {
			return;
		};
		let mut extents = s.extents;
		for i in ui.mounted_items(self.root) {
			let Some(entry) = s.entries.get(i) else {
				continue;
			};
			let extent = ui.item_extent(self.root, i);
			if extent.epoch != 0 {
				extents[usize::from(matches!(entry, Entry::Row(_)))] = Some(extent.px);
			}
		}
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.extents = extents;
		}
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

	/// Returns each displayed source index whose option is mounted, and its
	/// node (a virtual list mounts those near its scrollport and the
	/// highlighted one).
	pub fn shown_nodes(self, ui: &Ui<A>) -> Vec<(usize, NodeId)> {
		ui.state::<State<A>>(self.root).map_or_else(Vec::new, |s| {
			s.shown
				.iter()
				.zip(&s.nodes)
				.filter_map(|(&index, node)| Some((index, (*node)?)))
				.collect()
		})
	}

	/// Returns each mounted group label and its heading node.
	pub fn group_nodes(self, ui: &Ui<A>) -> Vec<(String, NodeId)> {
		ui.state::<State<A>>(self.root).map_or_else(Vec::new, |s| {
			s.groups
				.iter()
				.filter_map(|(label, node)| Some((label.clone(), (*node)?)))
				.collect()
		})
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
		let selected = selected.filter(|&i| i < s.shown.len());
		let old = std::mem::replace(&mut s.selected, selected);
		let (old_node, node, index, callback, entry, virtual_rows) = (
			old.and_then(|i| s.nodes.get(i).copied().flatten()),
			selected.and_then(|i| s.nodes.get(i).copied().flatten()),
			selected.and_then(|i| s.shown.get(i)).copied(),
			s.select.clone(),
			selected.and_then(|i| s.entry_of.get(i)).copied(),
			s.virtual_rows,
		);
		if let Some(n) = old_node {
			ui.remove_class(n, "sel");
			ui.set_attr(n, "aria-selected", "false");
		}
		if let Some(n) = node {
			ui.add_class(n, "sel");
			ui.set_attr(n, "aria-selected", "true");
			if reveal == ListboxReveal::Nearest && !virtual_rows {
				ui.scroll_into_view(n, ScrollBlock::Nearest);
			}
		}
		if virtual_rows {
			// The highlighted option stays mounted (it is the input's active
			// descendant) and mounts selected when it was not.
			ui.pin_item(self.root, entry);
			if reveal == ListboxReveal::Nearest
				&& let Some(entry) = entry
			{
				ui.reveal_item(self.root, entry, ScrollBlock::Nearest);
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
		ui.toggle_class(root, "kit-scroll-fade", self.fade_edges);
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		ui.append(parent, root);
		debug_assert!(self.virtual_rows || self.decorate.is_none(), "decorate needs virtual_rows");
		let virtual_rows = self.virtual_rows;
		ui.set_state(root, State {
			rows: Rc::new(self.rows),
			shown: Vec::new(),
			hits: Vec::new(),
			entries: Vec::new(),
			entry_of: Vec::new(),
			nodes: Vec::new(),
			groups: Vec::new(),
			selected: None,
			matcher: self.matcher,
			activate: self.on_activate,
			select: self.on_select,
			empty: self.empty,
			row_slot: self.row_slot,
			group_slot: self.group_slot,
			decorate: self.decorate,
			keep_focus: self.keep_focus,
			row_class: self.row_class,
			initial_selection: self.initial_selection,
			virtual_rows,
			extents: [None; 2],
		});
		let handle = ListboxHandle { root, input, marker: PhantomData };
		if virtual_rows {
			ui.set_items(root, Items {
				mount:   Box::new(move |app: &mut A, entry| handle.mount_entry(app, entry)),
				unmount: Box::new(move |app: &mut A, entry, node| {
					handle.unmount_entry(app.ui(), entry, node);
				}),
			});
		}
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
