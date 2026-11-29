//! Command palette chrome backed by a reusable listbox and an app-owned source.

use std::{collections::HashMap, marker::PhantomData, rc::Rc};

use stencil_icons::AnyIcon;
use stencil_textbuf::fuzzy::{self, Match};
use stencil_ui::{Component, Event, EventKind, Handle, HasUi, Key, NodeId, Tag, Ui};

use super::{
	Activation, Kbd, Listbox, ListboxGroupSlot, ListboxHandle, ListboxMatcher, ListboxQuery,
	ListboxRow,
};

/// App-supplied palette entries and optional group ordering.
pub trait PaletteSource<A: 'static>: 'static {
	/// Returns candidates for the raw query, including any pre-ranked entries.
	fn rows(&self, app: &A, query: &str) -> Vec<PaletteRow<A>>;
	/// Orders groups when scores tie; `None` preserves source order.
	fn group_rank(&self, _group: &str) -> Option<u32> {
		None
	}
}

/// Callback run when a palette entry is activated.
pub type PaletteAction<A> = Rc<dyn Fn(&mut A)>;

/// A palette row action receives the activation's input context.
pub type PaletteRun<A> = Rc<dyn Fn(&mut A, &Activation)>;

/// What happens after a palette entry runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteAfter {
	/// Close, run the action, then restore the opener's focus.
	#[default]
	CloseRestore,
	/// Close and run the action without restoring the opener.
	CloseKeepFocus,
	/// Run the action without closing the palette.
	StayOpen,
}

/// A palette entry and its action.
pub struct PaletteRow<A: 'static> {
	/// Group heading.
	pub group:    String,
	/// Decorative icon.
	pub icon:     Option<AnyIcon>,
	/// Searchable label.
	pub label:    String,
	/// Dim trailing detail.
	pub detail:   String,
	/// Keycap labels.
	pub keys:     Vec<String>,
	/// Destructive styling.
	pub danger:   bool,
	/// Current-value check marker.
	pub selected: bool,
	/// Precomputed rank; bypasses fuzzy filtering.
	pub score:    Option<f64>,
	/// Precomputed matched character indices.
	pub marks:    Option<Vec<usize>>,
	/// Action invoked when the row is activated.
	pub on_run:   PaletteRun<A>,
	/// Close and focus policy applied around the action.
	pub after:    PaletteAfter,
}

impl<A: 'static> PaletteRow<A> {
	/// Creates a labeled row with an activation action.
	pub fn new(label: impl Into<String>, on_run: impl Fn(&mut A, &Activation) + 'static) -> Self {
		Self {
			group:    String::new(),
			icon:     None,
			label:    label.into(),
			detail:   String::new(),
			keys:     Vec::new(),
			danger:   false,
			selected: false,
			score:    None,
			marks:    None,
			on_run:   Rc::new(on_run),
			after:    PaletteAfter::default(),
		}
	}

	/// Sets what happens to the palette and focus when this row runs.
	#[must_use]
	pub const fn after(mut self, after: PaletteAfter) -> Self {
		self.after = after;
		self
	}

	fn list_row(&self) -> ListboxRow {
		ListboxRow {
			group:    self.group.clone(),
			icon:     self.icon,
			label:    self.label.clone(),
			detail:   self.detail.clone(),
			keys:     self.keys.clone(),
			danger:   self.danger,
			selected: self.selected,
			score:    self.score,
			marks:    self.marks.clone(),
		}
	}
}

type Slot<A> = Box<dyn FnOnce(&mut Ui<A>, NodeId)>;
type Empty<A> = Rc<dyn Fn(&mut Ui<A>, NodeId)>;
type RowSlot<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, usize)>;
type KeyHandler<A> = Rc<dyn Fn(&mut A, &mut Event) -> bool>;
/// Updates the footer status node with the visible result count.
pub type PaletteStatus<A> = Rc<dyn Fn(&mut Ui<A>, NodeId, usize)>;
/// Decorates an option with application state as it mounts: its node and
/// source row.
pub type PaletteDecorate<A> = Rc<dyn Fn(&mut A, NodeId, usize)>;

/// Configures a hidden `#pal` layer and its `.cmdk` card.
pub struct Palette<A: 'static> {
	source:      Rc<dyn PaletteSource<A>>,
	placeholder: String,
	label:       String,
	top:         Option<Slot<A>>,
	lead:        Option<Slot<A>>,
	foot:        Option<Slot<A>>,
	empty:       Option<Empty<A>>,
	row_slot:    Option<RowSlot<A>>,
	group_slot:  Option<ListboxGroupSlot<A>>,
	on_key:      Option<KeyHandler<A>>,
	matcher:     Option<ListboxMatcher>,
	on_close:    Option<PaletteAction<A>>,
	status:      Option<PaletteStatus<A>>,
	on_input:    Option<PaletteAction<A>>,
	decorate:    Option<PaletteDecorate<A>>,
	row_class:   String,
	on_dismiss:  Option<PaletteAction<A>>,
}

impl<A: 'static> Palette<A> {
	/// Creates a palette driven by `source`.
	pub fn new(source: impl PaletteSource<A>) -> Self {
		Self {
			source:      Rc::new(source),
			placeholder: String::new(),
			label:       stencil_i18n::tr!("palette.name").into(),
			top:         None,
			lead:        None,
			foot:        None,
			empty:       None,
			row_slot:    None,
			group_slot:  None,
			on_key:      None,
			matcher:     None,
			on_close:    None,
			status:      None,
			on_input:    None,
			decorate:    None,
			row_class:   String::new(),
			on_dismiss:  None,
		}
	}

	/// Sets the search placeholder.
	#[must_use]
	pub fn placeholder(mut self, text: impl Into<String>) -> Self {
		self.placeholder = text.into();
		self
	}

	/// Names the dialog for assistive technology.
	#[must_use]
	pub fn label(mut self, text: impl Into<String>) -> Self {
		self.label = text.into();
		self
	}

	/// Mounts a scope strip between the input and list.
	#[must_use]
	pub fn top(mut self, slot: impl FnOnce(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.top = Some(Box::new(slot));
		self
	}

	/// Replaces the search glyph with caller-provided content.
	#[must_use]
	pub fn lead(mut self, slot: impl FnOnce(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.lead = Some(Box::new(slot));
		self
	}

	/// Fills the footer with caller-provided hints.
	#[must_use]
	pub fn foot(mut self, slot: impl FnOnce(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.foot = Some(Box::new(slot));
		self
	}

	/// Supplies the empty result content.
	#[must_use]
	pub fn empty(mut self, slot: impl Fn(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.empty = Some(Rc::new(slot));
		self
	}

	/// Adds app-specific decorations to each source row.
	#[must_use]
	pub fn row_slot(mut self, slot: impl Fn(&mut Ui<A>, NodeId, usize) + 'static) -> Self {
		self.row_slot = Some(Rc::new(slot));
		self
	}

	/// Adds app-specific controls to each group heading.
	#[must_use]
	pub fn group_slot(mut self, slot: impl Fn(&mut Ui<A>, NodeId, &str) + 'static) -> Self {
		self.group_slot = Some(Rc::new(slot));
		self
	}

	/// Intercepts input keys before palette navigation; return true when
	/// handled.
	#[must_use]
	pub fn on_key(mut self, f: impl Fn(&mut A, &mut Event) -> bool + 'static) -> Self {
		self.on_key = Some(Rc::new(f));
		self
	}

	/// Runs whenever the palette closes, including dismissal and activation.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// Runs when the palette is closed without activating a row.
	#[must_use]
	pub fn on_dismiss(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_dismiss = Some(Rc::new(f));
		self
	}

	/// Adds a footer status slot updated after each list refresh.
	#[must_use]
	pub fn status(mut self, f: impl Fn(&mut Ui<A>, NodeId, usize) + 'static) -> Self {
		self.status = Some(Rc::new(f));
		self
	}

	/// Runs before refreshing a changed query; it may edit the input or close
	/// the palette.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Decorates each option with the app as it mounts (`node`, source
	/// row): the list mounts the options near its scrollport, so this runs
	/// for those, and for others as they scroll in.
	#[must_use]
	pub fn decorate(mut self, f: impl Fn(&mut A, NodeId, usize) + 'static) -> Self {
		self.decorate = Some(Rc::new(f));
		self
	}

	/// Adds an application-specific class to every option.
	#[must_use]
	pub fn row_class(mut self, class: impl Into<String>) -> Self {
		self.row_class = class.into();
		self
	}

	/// Overrides filtering and ordering, including application-specific pinned
	/// groups.
	#[must_use]
	pub fn matcher(
		mut self,
		f: impl Fn(&str, &[ListboxRow]) -> Vec<(usize, Match)> + 'static,
	) -> Self {
		self.matcher = Some(Rc::new(f));
		self
	}
}

struct State<A: 'static> {
	source:     Rc<dyn PaletteSource<A>>,
	actions:    Vec<(PaletteRun<A>, PaletteAfter)>,
	restore:    Option<NodeId>,
	list:       ListboxHandle<A>,
	on_close:   Option<PaletteAction<A>>,
	on_dismiss: Option<PaletteAction<A>>,
	status:     Option<(NodeId, PaletteStatus<A>)>,
	on_input:   Option<PaletteAction<A>>,
}

/// Mounted palette nodes and operations.
pub struct PaletteHandle<A: 'static> {
	/// Overlay layer.
	pub root:  NodeId,
	/// Search input.
	pub input: NodeId,
	/// Card container.
	pub card:  NodeId,
	/// Footer slot.
	pub foot:  NodeId,
	marker:    PhantomData<fn() -> A>,
}
impl<A: 'static> Copy for PaletteHandle<A> {}
impl<A: 'static> Clone for PaletteHandle<A> {
	fn clone(&self) -> Self {
		*self
	}
}
impl<A: 'static> Handle for PaletteHandle<A> {
	fn root(&self) -> NodeId {
		self.root
	}
}

/// Hides palette layer `root`, after its exit when its stylesheet gives one
/// ([`crate::motion::leave`]).
fn hide<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
	crate::motion::leave(ui, root, move |ui| ui.set_attr(root, "hidden", true));
}

impl<A: HasUi> PaletteHandle<A> {
	/// Whether the overlay is open: shown, and not leaving
	/// ([`crate::motion::leave`]).
	pub fn is_open(self, ui: &Ui<A>) -> bool {
		ui.attr(self.root, "hidden").is_none() && !crate::motion::leaving(ui, self.root)
	}

	/// The most recent opener, retained while an activated action transfers
	/// focus.
	pub fn opener(self, ui: &Ui<A>) -> Option<NodeId> {
		ui.state::<State<A>>(self.root).and_then(|s| s.restore)
	}

	/// Opens the palette, remembers focus and refreshes the source.
	pub fn open(self, app: &mut A) {
		let ui = app.ui();
		if self.is_open(ui) {
			return;
		}
		// Opened again while it leaves: it stays.
		crate::motion::stay(ui, self.root);
		let restore = ui.focused();
		if let Some(s) = ui.state_mut::<State<A>>(self.root) {
			s.restore = restore;
		}
		ui.set_input_value(self.input, "");
		ui.remove_attr(self.root, "hidden");
		ui.set_attr(self.input, "aria-expanded", "true");
		ui.focus(self.input);
		let handle = self;
		app.ui()
			.light_dismiss(self.card, Some(self.root), move |app: &mut A| handle.close(app));
		self.relist(app);
	}

	/// Hides the palette and restores the opener when still present.
	pub fn close(self, app: &mut A) {
		let ui = app.ui();
		if !self.is_open(ui) {
			return;
		}
		let (restore, on_close, on_dismiss) = ui
			.state::<State<A>>(self.root)
			.map_or_default(|s| (s.restore, s.on_close.clone(), s.on_dismiss.clone()));
		hide(ui, self.root);
		ui.set_attr(self.input, "aria-expanded", "false");
		ui.remove_attr(self.input, "aria-activedescendant");
		ui.end_light_dismiss(self.card);
		if let Some(node) = restore.filter(|&node| ui.contains(node)) {
			ui.focus(node);
		} else {
			ui.blur();
		}
		if let Some(on_close) = on_close {
			on_close(app);
		}
		if let Some(on_dismiss) = on_dismiss {
			on_dismiss(app);
		}
	}

	/// Toggles visibility.
	pub fn toggle(self, app: &mut A) {
		if self.is_open(app.ui()) {
			self.close(app);
		} else {
			self.open(app);
		}
	}

	/// The raw search query, including prefixes.
	pub fn query(self, ui: &Ui<A>) -> String {
		ui.input_value(self.input).to_owned()
	}

	/// Changes the query and refreshes the source.
	pub fn set_query(self, app: &mut A, query: &str) {
		app.ui().set_input_value(self.input, query);
		self.input_changed(app);
	}

	fn input_changed(self, app: &mut A) {
		let ui = app.ui();
		let Some(s) = ui.state::<State<A>>(self.root) else {
			return;
		};
		let (list, on_input) = (s.list, s.on_input.clone());
		list.clear_selection(ui);
		if let Some(on_input) = on_input {
			on_input(app);
		}
		if self.is_open(app.ui()) {
			self.relist(app);
		}
	}

	/// Refreshes rows after the app's data changes, including asynchronous
	/// listings.
	pub fn relist(self, app: &mut A) {
		let ui = app.ui();
		let query = self.query(ui);
		let Some(source) = ui.state::<State<A>>(self.root).map(|s| s.source.clone()) else {
			return;
		};
		let rows = source.rows(app, &query);
		let list_rows = rows.iter().map(PaletteRow::list_row).collect();
		let actions = rows
			.into_iter()
			.map(|row| (row.on_run, row.after))
			.collect();
		let ui = app.ui();
		let Some(s) = ui.state_mut::<State<A>>(self.root) else {
			return;
		};
		s.actions = actions;
		let list = s.list;
		let status = s.status.clone();
		list.set_rows(ui, list_rows, &query);
		if let Some((node, status)) = status {
			let count = list.len(ui);
			status(ui, node, count);
		}
		// The options near the scrollport mount now, not a frame later.
		stencil_ui::settle_items(app);
	}

	/// The underlying listbox, for custom navigation or styling.
	pub fn list(self, ui: &Ui<A>) -> Option<ListboxHandle<A>> {
		ui.state::<State<A>>(self.root).map(|s| s.list)
	}
}

impl<A: HasUi> Component<A> for Palette<A> {
	type Handle = PaletteHandle<A>;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> Self::Handle {
		let root = ui.create(Tag::Div);
		ui.set_attr(root, "id", "pal");
		ui.set_attr(root, "hidden", true);
		ui.append(parent, root);
		let card = ui.create(Tag::Div);
		ui.add_class(card, "cmdk");
		ui.set_attr(card, "role", "dialog");
		ui.set_attr(card, "aria-label", self.label);
		ui.append(root, card);
		let top = ui.create(Tag::Div);
		ui.add_class(top, "ck-top");
		ui.append(card, top);
		if let Some(lead) = self.lead {
			lead(ui, top);
		} else {
			super::decorative_glyph(ui, |g| g.search, top);
		}
		let input = ui.create(Tag::Input);
		ui.set_attr(input, "autocomplete", "off");
		ui.set_attr(input, "spellcheck", "false");
		ui.set_attr(input, "placeholder", self.placeholder);
		ui.set_attr(input, "aria-label", stencil_i18n::tr!("search.label"));
		ui.set_attr(input, "role", "combobox");
		ui.set_attr(input, "aria-autocomplete", "list");
		ui.append(top, input);
		Component::mount(Kbd::default().key("esc"), ui, top);
		if let Some(slot) = self.top {
			slot(ui, card);
		}
		let source = self.source.clone();
		let mut list = Listbox::new(Vec::new())
			.virtual_rows()
			.class("ck-list")
			.row_class(self.row_class)
			.input(input)
			.matcher(move |query, rows| {
				let mut groups: Vec<(f64, u32, usize)> = Vec::new();
				let mut indices = HashMap::new();
				let mut hits = Vec::new();
				for (i, row) in rows.iter().enumerate() {
					let matched = if let Some(score) = row.score {
						Some(Match { score, hits: row.marks.clone().unwrap_or_default() })
					} else {
						fuzzy::fuzzy(query, &row.label).or_else(|| {
							let matched = fuzzy::fuzzy(query, &row.detail)?;
							Some(Match { score: matched.score - 3.0, hits: Vec::new() })
						})
					};
					let Some(matched) = matched else {
						continue;
					};
					let group = *indices.entry(row.group.as_str()).or_insert_with(|| {
						let index = groups.len();
						groups.push((
							matched.score,
							source.group_rank(&row.group).unwrap_or(u32::MAX),
							i,
						));
						index
					});
					groups[group].0 = groups[group].0.max(matched.score);
					hits.push((i, matched, group));
				}
				hits.sort_by(|a, b| {
					let ga = groups[a.2];
					let gb = groups[b.2];
					let best = if query.is_empty() {
						std::cmp::Ordering::Equal
					} else {
						gb.0.total_cmp(&ga.0)
					};
					best
						.then(ga.1.cmp(&gb.1))
						.then(ga.2.cmp(&gb.2))
						.then_with(|| {
							if query.is_empty() {
								std::cmp::Ordering::Equal
							} else {
								b.1.score.total_cmp(&a.1.score)
							}
						})
						.then(a.0.cmp(&b.0))
				});
				hits
					.into_iter()
					.map(|(index, matched, _)| (index, matched))
					.collect()
			})
			.on_activate(move |app: &mut A, index, activation| {
				let ui = app.ui();
				let action = ui
					.state::<State<A>>(root)
					.and_then(|s| s.actions.get(*index))
					.cloned();
				let Some((action, after)) = action else {
					return;
				};
				if after == PaletteAfter::StayOpen {
					action(app, activation);
					return;
				}
				let (restore, on_close) = ui
					.state_mut::<State<A>>(root)
					.map_or_default(|s| (s.restore, s.on_close.clone()));
				hide(ui, root);
				ui.set_attr(input, "aria-expanded", "false");
				ui.remove_attr(input, "aria-activedescendant");
				ui.end_light_dismiss(card);
				if ui.focused() == Some(input) {
					ui.blur();
				}
				if let Some(on_close) = on_close {
					on_close(app);
				}
				action(app, activation);
				if after == PaletteAfter::CloseRestore {
					let ui = app.ui();
					if let Some(node) = restore.filter(|&node| ui.contains(node)) {
						ui.focus(node);
					}
				}
			});
		if let Some(matcher) = self.matcher {
			list = list.matcher(move |query, rows| matcher(query, rows));
		}
		if let Some(empty) = self.empty {
			list = list.empty(move |ui, parent| empty(ui, parent));
		}
		if let Some(slot) = self.row_slot {
			list = list.row_slot(move |ui, node, index| slot(ui, node, index));
		}
		if let Some(slot) = self.group_slot {
			list = list.group_slot(move |ui, node, group| slot(ui, node, group));
		}
		if let Some(decorate) = self.decorate {
			list = list.decorate(move |app, node, index| decorate(app, node, index));
		}
		let list = list.mount(ui, card);
		ui.set_attr(input, "aria-expanded", "false");
		ui.remove_attr(input, "aria-activedescendant");
		let foot = ui.create(Tag::Div);
		ui.add_class(foot, "ck-foot");
		ui.append(card, foot);
		if let Some(slot) = self.foot {
			slot(ui, foot);
		}
		let status = self.status.map(|status| {
			let node = ui.create(Tag::Span);
			ui.append(foot, node);
			status(ui, node, 0);
			(node, status)
		});
		ui.set_state(root, State {
			source: self.source,
			actions: Vec::new(),
			restore: None,
			list,
			on_close: self.on_close,
			on_dismiss: self.on_dismiss,
			status,
			on_input: self.on_input,
		});
		let handle = PaletteHandle { root, input, card, foot, marker: PhantomData };
		ui.on(root, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			if ev.target == root {
				handle.close(app);
			}
		});
		ui.on(input, EventKind::Input, move |app: &mut A, _| handle.input_changed(app));
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if self.on_key.as_ref().is_some_and(|f| f(app, ev)) {
				ev.prevent();
				ev.stop();
				return;
			}
			if ev.key == Some(Key::Escape) {
				handle.close(app);
				ev.prevent();
				ev.stop();
				return;
			}
			let query = if app.ui().input_value(input).is_empty() {
				ListboxQuery::Empty
			} else {
				ListboxQuery::NonEmpty
			};
			if list.key(app, ev, query) {
				ev.prevent();
				ev.stop();
			}
		});
		handle
	}
}
