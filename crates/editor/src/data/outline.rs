//! The outline: any structured data file as rows of keys and values,
//! edited in place.
//!
//! DOM: `.ed-dt` (the keyboard's home, an edit context for type-to-edit,
//! Copy and Paste) holding the filter bar `.ed-dt-find`, the broken-source
//! ribbon `.ed-dt-ribbon`, the state card `.ed-dt-card` (not a format the
//! outline reads, the first parse failing, loading), the scroller
//! `.ed-dt-scroll` with the rows (`.ed-dt-rows`, an engine virtual
//! container of pooled 26px `.ed-dt-row`s), the inline editor
//! `.ed-dt-edit` and its popover `.ed-dt-pop` (enum choices, schema
//! options), a host editor for long strings, and the foot line `.ed-dt-foot`
//! (the selection's schema description, an edit's error, else the keys).
//!
//! The rows come from [`model::flatten`]; every edit is a
//! [`ops::Step`] carried out by [`handlers`] through
//! [`crate::host::apply_edit`], so ⌘Z undoes it in any mode.

pub mod extends;
mod handlers;
pub mod model;
pub mod ops;
pub mod schema;

use std::{borrow::Cow, sync::Arc};

use serde_json::Value as Json;
use stencil_data::{Format, NodeId, Seg, Tree, Value, schema::Type};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_textbuf::{
	Rope,
	encoding::{EolCounts, Meta},
};
use stencil_thread::Wake;
use stencil_ui::{
	Component, EditContext, Items, NodeId as El, ScrollBlock, Tag, Ui, css::Property as P, ui,
};

pub use self::handlers::save_value;
use self::{
	extends::Extends,
	model::{Folds, Kind, ROW, Row, Rows, SegRef, step},
	schema::SchemaState,
};
use super::{Net, Parsed};
use crate::{EditorHost, EditorMut};

/// A structured string handed to the host's editor without a backing file.
pub struct ValueDraft {
	/// The localized title of the value editor.
	pub title:     Cow<'static, str>,
	/// The key path shown in the editor's location.
	pub path:      String,
	/// Decoded string contents, not source syntax.
	pub text:      Rope,
	/// The original string's line endings, used by Return.
	pub stored:    Meta,
	/// The initial caret's byte offset.
	pub caret:     usize,
	/// Why the value can be viewed but not changed.
	pub read_only: Option<String>,
}

/// The rows' inset from the scroller's sides (CSS px; the sheet's).
const INSET: f32 = 6.0;
/// A row's left padding before its first level (CSS px; the sheet's).
const PAD_LEFT: f32 = 8.0;
/// The chevron's box and the gap after it (CSS px; the sheet's).
const TWISTY: f32 = 20.0;
/// The widest outline string preview, in monospace characters.
const PREVIEW_COLS: usize = 48;
/// A short string chip takes less room than a scalar row.
const CHIP_PREVIEW_COLS: usize = 24;

/// What [`OutlineView::show`] shows besides the parse.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
	/// The file's path.
	pub path:      &'a str,
	/// What may be fetched.
	pub net:       &'a Net,
	/// Its format (`None`: not one the outline reads).
	pub format:    Option<Format>,
	/// Nothing may be edited (a read-only document, a binary file).
	pub read_only: bool,
	/// A parse of a newer version is out.
	pub pending:   bool,
}

/// Which state the outline is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
	/// Not mounted with anything yet.
	None,
	/// Not a format the outline reads.
	Quiet,
	/// Waiting for the first parse.
	Loading,
	/// The text does not parse and never did here.
	Failed,
	/// Rows.
	Rows,
}

/// What an inline edit changes; paths resolve against the tree the edit
/// commits on.
#[derive(Clone, Debug, PartialEq)]
enum Target {
	/// A scalar's value.
	Value(Vec<Seg>),
	/// A member's key (F2).
	Key(Vec<Seg>),
	/// A new member's key; then its value.
	NewKey {
		/// The map.
		parent: Vec<Seg>,
		/// Where.
		index:  usize,
		/// What its neighbours hold.
		like:   Like,
	},
	/// A new member's or item's value.
	NewValue {
		/// The container.
		parent: Vec<Seg>,
		/// Where.
		index:  usize,
		/// The member's key (maps).
		key:    Option<String>,
		/// What its neighbours hold.
		like:   Option<Value>,
	},
	/// A grid cell.
	Cell {
		/// The record.
		item:   Vec<Seg>,
		/// The column.
		column: usize,
	},
	/// A chip (`None`: a new one at the end).
	Chip {
		/// The list.
		list:  Vec<Seg>,
		/// Which chip.
		index: Option<usize>,
	},
	/// The comment above an entry.
	Comment(Vec<Seg>),
	/// An inherited option (writes an override).
	Inherited(usize),
	/// A schema property to add to a map (the popover lists them).
	AddOption(Vec<Seg>),
}

/// What a new entry's neighbours hold.
#[derive(Clone, Debug, PartialEq)]
enum Like {
	/// Scalars like this one (or nothing known).
	Scalar(Option<Value>),
	/// Maps.
	Map,
	/// Lists.
	List,
}

/// How an edit starts: directly in the row if it fits, or from the disclosure.
#[derive(Clone, Copy)]
enum EditStart<'a> {
	Entry(Option<&'a str>),
	Expand,
}

/// An edit in the row or in the host's expanded editor.
struct Editing {
	/// What it changes.
	target:   Target,
	/// The row it sits on.
	row:      usize,
	/// The value it replaces (type kept on commit).
	was:      Option<Value>,
	/// The types the schema allows.
	types:    Vec<Type>,
	/// The initial inline text, before filtering the picker.
	initial:  String,
	/// The string before an expanded edit, for a no-op save.
	expanded: Option<Rope>,
}

/// A popover row: an enum choice or a schema property.
#[derive(Clone, Debug)]
struct PopItem {
	/// What it reads.
	label:  String,
	/// A dim note after it (a property's description).
	detail: Option<String>,
	/// It is the value now (checked).
	on:     bool,
	/// What choosing it writes.
	value:  PopValue,
}

/// What a popover row writes.
#[derive(Clone, Debug)]
enum PopValue {
	/// The value itself.
	Json(Json),
	/// A new member with this key.
	Property(String),
}

/// A row dragged by its grip.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// The row.
	row:    usize,
	/// Where it would land (a row index and whether below its middle).
	target: Option<(usize, bool)>,
}

/// A data file's outline (see the module docs).
pub struct OutlineView {
	id:        u64,
	root:      El,
	find:      El,
	find_in:   El,
	find_n:    El,
	find_x:    El,
	ribbon:    El,
	ribbon_t:  El,
	ribbon_s:  El,
	/// The rows show what was read before the error (no version parsed).
	partial:   bool,
	ribbon_go: El,
	card:      El,
	card_t:    El,
	card_msg:  El,
	card_go:   El,
	scroll:    El,
	list:      El,
	edit:      El,
	edit_in:   El,
	edit_hint: El,
	edit_err:  El,
	pop:       El,
	pop_list:  El,
	pop_desc:  El,
	pop_link:  El,
	drop:      El,
	foot_t:    El,
	foot_keys: El,
	/// Spare row elements.
	pool:      Vec<El>,
	/// Rows mounted now, with their elements.
	mounted:   Vec<(usize, El)>,
	state:     State,
	/// The parse the rows come from.
	shown:     Option<Parsed>,
	/// The current text's first syntax error (byte offset, line, message)
	/// while it does not parse.
	error:     Option<(usize, usize, String)>,
	format:    Option<Format>,
	read_only: bool,
	path:      String,
	net:       Net,
	rows:      Rows,
	folds:     Folds,
	/// The filter, lower case.
	query:     String,
	sel:       Option<usize>,
	/// The selected row's key: the selection follows it through edits.
	sel_hash:  Option<u64>,
	editing:   Option<Editing>,
	/// An edit to start once the rows show the next version (⇥ after a
	/// commit, a new record's first cell).
	pending:   Option<Target>,
	pop_items: Vec<PopItem>,
	/// The popover rows shown (indices into `pop_items`).
	pop_shown: Vec<usize>,
	pop_sel:   Option<usize>,
	/// An edit's error, shown in the foot until the selection moves.
	status:    Option<String>,
	schema:    SchemaState,
	extends:   Extends,
	drag:      Option<Drag>,
	/// Where the inline editor starts (CSS px from the scroller's left).
	edit_x:    f32,
}

impl OutlineView {
	/// Mounts block `id`'s outline under `parent`; `waker` wakes the
	/// window when schemas and base configs arrive.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: El, id: u64, waker: &Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-dt" tabindex="0" role="tree" aria-label={tr!("data_outline.region")}>
				<div ref=find class="ed-dt-find" hidden>
					<i:search/>
					<input ref=find_in class="ed-dt-find-in" type="search" autocomplete="off"
						spellcheck="false" placeholder={tr!("data_outline.filter_placeholder")}
						aria-label={tr!("data_outline.filter_label")}/>
					<span ref=find_n class="ed-dt-find-n" aria-live="polite"/>
					<button ref=find_x class="ed-dt-find-x" type="button" aria-label={tr!("data_outline.filter_close")}><i:x/></button>
				</div>
				<div ref=ribbon class="ed-dt-ribbon" role="alert" hidden>
					<i:warn/>
					<div class="ed-dt-ribbon-b">
						<span ref=ribbon_t class="ed-dt-ribbon-t"/>
						<span ref=ribbon_s class="ed-dt-ribbon-s"/>
						<button ref=ribbon_go class="ed-dt-go" type="button"/>
					</div>
				</div>
				<div ref=card class="ed-dt-card" hidden>
					<span ref=card_t class="ed-dt-card-t"/>
					<span ref=card_msg class="ed-dt-card-m"/>
					<button ref=card_go class="btn sm ed-dt-card-go" type="button"/>
				</div>
				<div ref=scroll class="ed-dt-scroll">
					<div ref=list class="ed-dt-rows" role="group"/>
					<div ref=edit class="ed-dt-edit" hidden>
						<input ref=edit_in class="ed-dt-in" type="text" autocomplete="off" spellcheck="false"
							aria-label={tr!("data_outline.edit_label")}/>
						<span ref=edit_hint class="ed-dt-hint"/>
						<span class="ed-dt-pk"><i:chev/></span>
						<span ref=edit_err class="ed-dt-err"/>
					</div>
					<div ref=pop class="ed-dt-pop" role="listbox" hidden>
						<div ref=pop_list class="ed-dt-pop-l"/>
						<div ref=pop_desc class="ed-dt-pop-d"/>
						<button ref=pop_link class="ed-dt-pop-a" type="button" hidden>
							{tr!("data_outline.reference")}<i:arrow-diag/>
						</button>
					</div>
					<div ref=drop class="ed-dt-drop" hidden/>
				</div>
				<div class="ed-dt-foot">
					<span ref=foot_t class="ed-dt-foot-t" hidden/>
					<span ref=foot_keys class="ed-dt-keys"/>
				</div>
			</div>
		);
		legend(ui, r.foot_keys);
		ui.set_edit_context(r.root, Some(EditContext { multiline: false, read_only: false }));
		handlers::wire(ui, id, &handlers::Nodes {
			root:      r.root,
			list:      r.list,
			find_in:   r.find_in,
			find_x:    r.find_x,
			edit_in:   r.edit_in,
			pop:       r.pop,
			pop_link:  r.pop_link,
			ribbon_go: r.ribbon_go,
			card_go:   r.card_go,
		});
		ui.set_items(r.list, Items {
			mount:   Box::new(move |app: &mut A, i| handlers::mount_row(app, id, i)),
			unmount: Box::new(move |app: &mut A, i, el| handlers::unmount_row(app, id, i, el)),
		});
		Self {
			id,
			root: r.root,
			find: r.find,
			find_in: r.find_in,
			find_n: r.find_n,
			find_x: r.find_x,
			ribbon: r.ribbon,
			ribbon_t: r.ribbon_t,
			ribbon_s: r.ribbon_s,
			partial: false,
			ribbon_go: r.ribbon_go,
			card: r.card,
			card_t: r.card_t,
			card_msg: r.card_msg,
			card_go: r.card_go,
			scroll: r.scroll,
			list: r.list,
			edit: r.edit,
			edit_in: r.edit_in,
			edit_hint: r.edit_hint,
			edit_err: r.edit_err,
			pop: r.pop,
			pop_list: r.pop_list,
			pop_desc: r.pop_desc,
			pop_link: r.pop_link,
			drop: r.drop,
			foot_t: r.foot_t,
			foot_keys: r.foot_keys,
			pool: Vec::new(),
			mounted: Vec::new(),
			state: State::None,
			shown: None,
			error: None,
			format: None,
			read_only: false,
			path: String::new(),
			net: Net::default(),
			rows: Rows::default(),
			folds: Folds::default(),
			query: String::new(),
			sel: None,
			sel_hash: None,
			editing: None,
			pending: None,
			pop_items: Vec::new(),
			pop_shown: Vec::new(),
			pop_sel: None,
			status: None,
			schema: SchemaState::new(waker.clone()),
			extends: Extends::new(waker.clone()),
			drag: None,
			edit_x: 0.0,
		}
	}

	/// The root element.
	pub const fn root(&self) -> El {
		self.root
	}

	/// Shows `current` (the newest parse; `None` while the first one is
	/// out), falling back to `good` (the last one without errors) while
	/// the text does not parse; cheap when nothing changed.
	pub fn show<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		current: Option<&Parsed>,
		good: Option<&Parsed>,
		cx: &Context<'_>,
	) {
		let moved = self.path != cx.path;
		if moved {
			self.dismiss_expanded(ui);
			cx.path.clone_into(&mut self.path);
			self.folds = Folds::default();
			self.sel = None;
			self.sel_hash = None;
		}
		if moved || self.format != cx.format {
			self.query.clear();
			ui.set_input_value(self.find_in, "");
			ui.set_text(self.find_n, "");
			let records = cx.format == Some(Format::Jsonl);
			let hint = tr!("data_outline.filter_placeholder");
			ui.set_attr(
				self.find_in,
				"placeholder",
				if records {
					format!("{hint} · .level=error · jq: .event")
				} else {
					hint.into_owned()
				},
			);
			ui.set_attr(self.find, "hidden", !records);
			ui.set_attr(self.find_x, "hidden", records);
			ui.set_attr(
				self.find_x,
				"aria-label",
				if records {
					tr!("field.clear")
				} else {
					tr!("data_outline.filter_close")
				},
			);
		}
		self.format = cx.format;
		let net_changed = self.net != *cx.net;
		self.net = cx.net.clone();
		let read_only = cx.read_only;
		if cx.format.is_none() {
			self.set_state(ui, State::Quiet);
			return;
		}
		let Some(current) = current else {
			if self.shown.is_none() {
				self.set_state(ui, State::Loading);
			}
			return;
		};
		let error = current.tree.errors.first().map(|e| {
			let at = e.span.start.min(current.text.len());
			let line = current
				.text
				.get(..at)
				.map_or(0, |s| s.matches('\n').count())
				+ 1;
			(at, line, e.message.clone())
		});
		// Broken text shows the last good tree, else what was read before
		// the error; the card only when nothing was.
		let source = match error {
			Some(_) => good.or_else(|| (!current.tree.root().children.is_empty()).then_some(current)),
			None => Some(current),
		};
		let partial = error.is_some() && good.is_none();
		let Some(source) = source else {
			self.error = error;
			self.shown = None;
			self.set_state(ui, State::Failed);
			return;
		};
		let same_tree = self
			.shown
			.as_ref()
			.is_some_and(|s| Arc::ptr_eq(&s.tree, &source.tree));
		if same_tree
			&& self.error == error
			&& self.read_only == read_only
			&& self.state == State::Rows
			&& !net_changed
		{
			return;
		}
		self.read_only = read_only;
		self.error = error;
		self.partial = partial;
		if !same_tree || net_changed {
			self.shown = Some(source.clone());
			if self.error.is_none() && !source.text.is_empty() {
				self
					.schema
					.update(&source.tree, &source.text, &self.path, &self.net);
				self.extends.update(&source.tree, &self.path);
			}
		}
		self.set_state(ui, State::Rows);
		self.ribbon(ui);
		self.relayout(ui);
		if let Some(target) = self.pending.take() {
			self.begin(ui, target, None);
		}
	}

	/// Switches the card, ribbon and rows for `state`.
	fn set_state<A: EditorHost>(&mut self, ui: &mut Ui<A>, state: State) {
		let changed = self.state != state;
		self.state = state;
		let card = matches!(state, State::Quiet | State::Failed);
		ui.set_attr(self.card, "hidden", !card);
		ui.toggle_class(self.root, "quiet", state == State::Quiet);
		ui.toggle_class(self.root, "failed", state == State::Failed);
		ui.toggle_class(self.root, "loading", state == State::Loading);
		ui.toggle_class(self.scroll, "ed-off", card);
		if state != State::Rows {
			ui.set_attr(self.ribbon, "hidden", true);
			self.close_edit(ui);
		}
		match state {
			State::Quiet if changed => {
				ui.set_text(self.card_t, &tr!("data_outline.not_a_format"));
				ui.set_text(self.card_msg, &tr!("data_outline.not_a_format_hint"));
				ui.remove_class(self.card_msg, "mono");
				ui.set_attr(self.card_go, "hidden", true);
			},
			State::Failed => {
				let (line, msg) = self
					.error
					.as_ref()
					.map_or((1, String::new()), |(_, l, m)| (*l, m.clone()));
				ui.set_text(self.card_t, &tr!("data_outline.broken_card"));
				ui.set_text(
					self.card_msg,
					&tr!("data_outline.broken_title", line = line, message = msg),
				);
				ui.add_class(self.card_msg, "mono");
				ui.set_text(self.card_go, &tr!("data_outline.broken_go", line = line));
				ui.remove_attr(self.card_go, "hidden");
			},
			State::Loading if changed => {
				self.rows = Rows::default();
				self.skeleton(ui);
			},
			_ => {},
		}
	}

	/// Loading: a few skeleton rows.
	fn skeleton<A: EditorHost>(&self, ui: &mut Ui<A>) {
		ui.set_uniform_items_css(self.list, 0, ROW);
		let sk = ui
			.children(self.scroll)
			.iter()
			.copied()
			.find(|&c| ui.has_class(c, "ed-dt-sk"));
		if sk.is_some() {
			return;
		}
		let r =
			ui!(ui, self.scroll => <div class="ed-dt-sk" aria-label={tr!("data_outline.loading")}/>)
				.root;
		for (i, w) in [38, 62, 54, 70, 46, 58, 40].into_iter().enumerate() {
			let row = ui!(ui, r => <div class="ed-dt-skr"><span class="ed-dt-skb"/></div>).root;
			ui.style(row).var("--d", (i % 3).min(1 + i % 2));
			if let Some(&b) = ui.children(row).first() {
				ui.style(b).var("--w", w);
			}
		}
	}

	/// The broken-source ribbon and the rows' read-only look.
	fn ribbon<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let broken = self.error.is_some();
		ui.set_attr(self.ribbon, "hidden", !broken);
		ui.toggle_class(self.root, "broken", broken);
		ui.toggle_class(self.root, "ro", self.read_only || broken);
		if let Some(sk) = ui
			.children(self.scroll)
			.iter()
			.copied()
			.find(|&c| ui.has_class(c, "ed-dt-sk"))
		{
			ui.remove(sk);
		}
		let kept = if self.partial {
			tr!("data_outline.broken_partial")
		} else {
			tr!("data_outline.broken_kept")
		};
		ui.set_text(self.ribbon_s, &kept);
		if let Some((_, line, msg)) = &self.error {
			ui.set_text(
				self.ribbon_t,
				&tr!("data_outline.broken_title", line = *line, message = msg.as_str()),
			);
			ui.set_text(self.ribbon_go, &tr!("data_outline.broken_go", line = *line));
		}
	}

	/// Flattens the shown tree again and refills the mounted rows,
	/// keeping the selection on its key.
	fn relayout<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		let Some(shown) = &self.shown else {
			return;
		};
		let _span = tracing::debug_span!("outline_rows", nodes = shown.tree.len()).entered();
		let tree = Arc::clone(&shown.tree);
		let text = (!shown.text.is_empty()).then(|| Arc::clone(&shown.text));
		let inherited_at = step(model::ROOT_HASH, SegRef::Key("compilerOptions"));
		let extras = model::Extras {
			options:   self
				.schema
				.checked()
				.map(|c| &c.options)
				.filter(|_| !self.read_only),
			inherited: (!self.extends.keys().is_empty()).then(|| (inherited_at, self.extends.keys())),
		};
		self.rows = model::flatten(&tree, text.as_deref(), &self.folds, &self.query, extras);
		ui.style(self.list).var("--vx", self.rows.values);
		if tree.format == Format::Jsonl {
			ui.style(self.list)
				.var("--record-vx", record_value_x(&tree));
		}
		let n = self.rows.rows.len();
		self.sel = self
			.sel_hash
			.and_then(|h| self.rows.rows.iter().position(|r| r.hash == h))
			.or_else(|| self.sel.map(|s| s.min(n.saturating_sub(1))))
			.or_else(|| self.rows.rows.iter().position(model::selectable))
			.filter(|&s| s < n);
		self.sel = self.sel.map(|s| self.selectable_near(s));
		self.sel_hash = self.sel.map(|s| self.rows.rows[s].hash);
		ui.set_uniform_items_css(self.list, n, ROW);
		let mounted = std::mem::take(&mut self.mounted);
		for &(i, el) in &mounted {
			if i < n {
				self.fill(ui, el, i);
			}
		}
		self.mounted = mounted;
		let invalid = self.rows.error.is_some();
		ui.set_attr(self.find_in, "aria-invalid", if invalid { "true" } else { "false" });
		ui.toggle_class(self.find_n, "invalid", invalid);
		if let Some(error) = self.rows.error.take() {
			ui.set_text(self.find_n, &error);
			ui.set_attr(self.find_n, "title", error);
		} else if !self.query.is_empty() {
			ui.set_text(self.find_n, &tr!("data_outline.filter_count", count = self.rows.hits));
		} else if tree.format == Format::Jsonl {
			ui.set_text(self.find_n, &tr!("data_outline.items", count = tree.root().children.len()));
		}
		if !invalid {
			ui.remove_attr(self.find_n, "title");
		}
		ui.set_attr(self.find_x, "hidden", tree.format == Format::Jsonl && self.query.is_empty());
		self.foot(ui);
	}

	/// The nearest selectable row at or after `i` (else before it).
	fn selectable_near(&self, i: usize) -> usize {
		let rows = &self.rows.rows;
		(i..rows.len())
			.find(|&k| model::selectable(&rows[k]))
			.or_else(|| (0..i).rev().find(|&k| model::selectable(&rows[k])))
			.unwrap_or(i)
	}

	/// A row element: a pooled one or a new one, filled with row `i`.
	fn row_el<A: EditorHost>(&mut self, ui: &mut Ui<A>, i: usize) -> El {
		let el = self.pool.pop().unwrap_or_else(|| new_row(ui));
		self.mounted.push((i, el));
		self.fill(ui, el, i);
		el
	}

	/// Takes row `i`'s element back into the pool.
	fn release(&mut self, i: usize, el: El) {
		self.mounted.retain(|&(k, e)| !(k == i && e == el));
		self.pool.push(el);
	}

	/// The shown tree and its text (`None` for binary files).
	fn tree(&self) -> Option<(&Tree, Option<&str>)> {
		let s = self.shown.as_ref()?;
		Some((&s.tree, (!s.text.is_empty()).then_some(&*s.text)))
	}

	/// The marker comments show with.
	fn marker(&self) -> &'static str {
		self.format.and_then(Format::comment).unwrap_or("//")
	}

	/// Fills row element `el` with row `i`.
	fn fill<A: EditorHost>(&self, ui: &mut Ui<A>, el: El, i: usize) {
		let Some(&row) = self.rows.rows.get(i) else {
			ui.set_attr(el, "hidden", true);
			return;
		};
		let Some((tree, text)) = self.tree() else {
			return;
		};
		ui.remove_attr(el, "hidden");
		let part = |ui: &Ui<A>, class: &str| {
			ui.children(el)
				.iter()
				.copied()
				.find(|&c| ui.has_class(c, class))
				.unwrap_or(el)
		};
		let [tw, k, v, x] =
			[part(ui, "ed-dt-tw"), part(ui, "ed-dt-k"), part(ui, "ed-dt-v"), part(ui, "ed-dt-x")];
		ui.style(el).var("--d", usize::from(row.depth));
		if let Kind::GridHead { list } | Kind::GridRow { list, .. } | Kind::GridAdd { list } =
			row.kind
			&& let Some(grid) = self.rows.grids.get(&list)
		{
			ui.style(el).var("--gw", grid.widths.iter().sum::<f32>());
		}
		ui.set_attr(el, "data-row", i as f64);
		let mut class = String::from("ed-dt-row");
		let on = self.sel == Some(i);
		if on {
			class.push_str(" on");
		}
		if row.hit {
			class.push_str(" dt-hit");
		}
		ui.clear_children(k);
		ui.clear_children(v);
		ui.clear_children(x);
		match row.kind {
			Kind::Comment { node, line } => {
				class.push_str(" dt-c");
				let text = tree
					.node(node)
					.comments
					.before
					.get(line as usize)
					.map_or("", |c| c.text.as_str());
				ui.set_text(k, &format!("{} {text}", self.marker()));
			},
			Kind::Entry { node } => {
				self.fill_entry(ui, &mut class, row, [tw, k, v, x], tree, text, node);
			},
			Kind::GridHead { list } => {
				class.push_str(" dt-g dt-gh");
				if let Some(grid) = self.rows.grids.get(&list) {
					for (name, &w) in grid.columns.iter().zip(&grid.widths) {
						let c = span(ui, v, "gc");
						ui.style(c).set(P::Width, w);
						ui.set_text(c, name);
					}
				}
			},
			Kind::GridRow { list, item } => {
				class.push_str(" dt-g dt-gr");
				if let Some(grid) = self.rows.grids.get(&list) {
					for (col, (name, &w)) in grid.columns.iter().zip(&grid.widths).enumerate() {
						let c = span(ui, v, "gc");
						ui.style(c).set(P::Width, w);
						ui.set_attr(c, "data-act", "cell");
						ui.set_attr(c, "data-n", col as f64);
						if let Some(cell) = tree.child(item, name) {
							if let Value::Bool(b) = tree.node(cell).value {
								{
									let cb = span(ui, c, if b { "cb on" } else { "cb" });
									ui.set_attr(cb, "data-act", "cell");
									ui.set_attr(cb, "data-n", col as f64);
									ui.set_attr(cb, "role", "checkbox");
									ui.set_attr(cb, "aria-checked", if b { "true" } else { "false" });
									if b {
										Component::<A>::mount(Icon::Check, ui, cb);
									}
								}
							} else if let Value::Str(value) = &tree.node(cell).value {
								string_preview(ui, c, value, "", model::GRID_PREVIEW_COLS, col);
							} else {
								let s = span(ui, c, value_class(&tree.node(cell).value));
								ui.set_text(s, &model::literal(tree, text, cell));
							}
						}
					}
				}
			},
			Kind::GridAdd { .. } => {
				class.push_str(" dt-g dt-ga");
				let b = span(ui, v, "gadd");
				ui.set_attr(b, "data-act", "new-row");
				Component::<A>::mount(Icon::Plus, ui, b);
				let t = span(ui, b, "");
				ui.set_text(t, &tr!("data_outline.new_row"));
			},
			Kind::AddOption { count, .. } => {
				class.push_str(" dt-opt");
				let b = span(ui, k, "addopt");
				Component::<A>::mount(Icon::Plus, ui, b);
				let t = span(ui, b, "");
				ui.set_text(t, &tr!("data_outline.add_option"));
				let m = span(ui, v, "more");
				ui.set_text(m, &tr!("data_outline.add_option_more", count = count));
			},
			Kind::Inherited { index } => {
				class.push_str(" dt-inh dt-note");
				if let Some(o) = self.extends.get(index as usize) {
					ui.set_text(k, &o.key);
					if let Value::Str(value) = &o.value {
						string_preview(ui, v, value, "", model::GRID_PREVIEW_COLS, 0);
					} else {
						let s = span(ui, v, value_class(&o.value));
						ui.set_text(s, &o.literal);
					}
					let a = span(ui, x, "base");
					ui.set_attr(a, "data-act", "base");
					let name = o.from.file_name().and_then(|n| n.to_str()).unwrap_or("");
					ui.set_attr(a, "title", tr!("data_outline.inherited_from", name = name));
					Component::<A>::mount(Icon::Link, ui, a);
					let t = span(ui, a, "");
					ui.set_text(t, name);
				}
			},
		}
		ui.set_attr(el, "aria-selected", if on { "true" } else { "false" });
		for c in ROW_STATES {
			ui.toggle_class(el, c, class.split(' ').any(|t| t == c));
		}
		if ui.has_class(el, "dt-ctr") {
			let expanded = !ui.has_class(el, "dt-shut");
			ui.set_attr(el, "aria-expanded", if expanded { "true" } else { "false" });
		} else {
			ui.remove_attr(el, "aria-expanded");
		}
	}

	/// Fills an entry row: chevron, key, value, note.
	#[expect(clippy::too_many_arguments, reason = "the row's parts and what fills them")]
	fn fill_entry<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		class: &mut String,
		row: Row,
		[tw, k, v, x]: [El; 4],
		tree: &Tree,
		text: Option<&str>,
		id: NodeId,
	) {
		let node = tree.node(id);
		let shape = node.value.is_container().then(|| model::shape(tree, id));
		let foldable =
			matches!(shape, Some(model::Shape::Map | model::Shape::List | model::Shape::Grid(_)));
		let open =
			foldable && (self.unfold_matches() || self.folds.open(row.hash, row.depth as usize, tree));
		let record = tree.format == Format::Jsonl && node.parent == Some(NodeId::ROOT);
		if record {
			class.push_str(" dt-record");
		}
		if foldable {
			class.push_str(if open { " dt-ctr" } else { " dt-ctr dt-shut" });
		}
		ui.toggle_class(tw, "none", !foldable);
		// The key: a member's name, an item's index.
		let projected = row.hit && !record && tree.format == Format::Jsonl;
		let key: Cow<'_, str> = match node.name() {
			_ if projected => model::dotted(&tree.path(id)).into(),
			Some(name) => name.into(),
			None if id == NodeId::ROOT => "".into(),
			None => {
				let parent = node.parent.unwrap_or(NodeId::ROOT);
				let i = tree.child_index(parent, id).unwrap_or(0);
				class.push_str(" dt-idx");
				i.to_string().into()
			},
		};
		let q = if row.hit
			&& (tree.format != Format::Jsonl
				|| (model::jq_program(&self.query).is_none()
					&& model::field_filter(&self.query).is_none()))
		{
			&*self.query
		} else {
			""
		};
		marked(ui, k, &key, q);
		if key.len() <= 96 && !key.contains(['\n', '\r']) {
			ui.set_attr(k, "title", key.into_owned());
		} else {
			ui.remove_attr(k, "title");
		}
		let mut key_fix = None;
		let mut value_bad = None;
		for p in self.schema.problems(row.hash) {
			if p.key {
				class.push_str(" dt-kbad");
				if let Some(stencil_data::schema::Fix::Rename(to)) = &p.fix {
					key_fix = Some(to.clone());
				}
			} else if value_bad.is_none() {
				value_bad = Some(p.severity);
			}
		}
		match value_bad {
			Some(stencil_data::schema::Severity::Error) => class.push_str(" dt-vbad"),
			Some(stencil_data::schema::Severity::Warning) => class.push_str(" dt-vwarn"),
			None => {},
		}
		match shape {
			None => self.scalar(ui, v, tree, text, id, q),
			Some(_) if record && let Some(src) = text => {
				record_preview(ui, v, tree, src, id, q);
			},
			Some(model::Shape::Chips) => {
				for (n, &c) in node.children.iter().enumerate() {
					let chip = span(ui, v, "chip");
					ui.set_attr(chip, "data-act", "chip");
					ui.set_attr(chip, "data-n", n as f64);
					if let Value::Str(value) = &tree.node(c).value {
						string_preview(ui, chip, value, q, CHIP_PREVIEW_COLS, n);
					} else {
						marked(ui, chip, &model::literal(tree, text, c), q);
					}
				}
				if !self.read_only && self.error.is_none() {
					let add = span(ui, v, "chip add");
					ui.set_attr(add, "data-act", "add-chip");
					ui.set_attr(add, "title", tr!("data_outline.add_item"));
					Component::<A>::mount(Icon::Plus, ui, add);
				}
			},
			Some(model::Shape::Grid(_)) if open => {
				let c = span(ui, v, "dtc");
				ui.set_text(c, &tr!("data_outline.items", count = node.children.len()));
			},
			Some(_) if !open => {
				let p = span(ui, v, "pv");
				ui.set_text(p, &model::preview(tree, id));
			},
			Some(_) => {},
		}
		if key_fix.is_some() || node.comments.after.is_some() {
			class.push_str(" dt-note");
		}
		if let Some(to) = key_fix {
			let chip = span(ui, x, "fix");
			ui.set_attr(chip, "data-act", "fix");
			let t = tr!("data_outline.did_you_mean", name = "\u{1}");
			let (a, b) = t.split_once('\u{1}').unwrap_or((t.as_str(), ""));
			let s = span(ui, chip, "");
			ui.set_text(s, a);
			let code = span(ui, chip, "code");
			ui.set_text(code, &to);
			let s = span(ui, chip, "");
			ui.set_text(s, b);
			let hint = span(ui, x, "fixk");
			ui.set_text(hint, &tr!("data_outline.fixes"));
		} else if let Some(after) = &node.comments.after {
			let c = span(ui, x, "ac");
			ui.set_text(c, &format!("{} {}", self.marker(), after.text));
		}
	}

	/// A scalar's value: typed by look.
	fn scalar<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		v: El,
		tree: &Tree,
		text: Option<&str>,
		id: NodeId,
		q: &str,
	) {
		let node = tree.node(id);
		match &node.value {
			Value::Bool(b) => {
				let sw = span(ui, v, if *b { "sw on" } else { "sw" });
				ui.set_attr(sw, "data-act", "switch");
				ui.set_attr(sw, "role", "switch");
				ui.set_attr(sw, "aria-checked", if *b { "true" } else { "false" });
				span(ui, sw, "knob");
				let l = span(ui, v, "b");
				ui.set_text(l, &model::literal(tree, text, id));
			},
			Value::Str(s) if s.is_empty() => {
				let e = span(ui, v, "s empty");
				ui.set_text(e, "\"\"");
			},
			Value::Str(s) if self.is_extends(tree, id) => {
				let a = span(ui, v, "lnk");
				ui.set_attr(a, "data-act", "extends");
				let t = span(ui, a, "");
				ui.set_text(t, s);
				Component::<A>::mount(Icon::ArrowDiag, ui, a);
			},
			Value::Bytes(b) => {
				let tag = span(ui, v, "tag");
				ui.set_text(tag, &tr!("data_outline.bytes", count = b.len()));
				let h = span(ui, v, "o");
				ui.set_text(h, &model::literal(tree, text, id));
			},
			Value::Other { tag, text: t } => {
				let chip = span(ui, v, "tag");
				ui.set_text(chip, tag);
				let o = span(ui, v, "o");
				marked(ui, o, t, q);
			},
			Value::Str(value) => string_preview(ui, v, value, q, PREVIEW_COLS, 0),
			value => {
				let s = span(ui, v, value_class(value));
				marked(ui, s, first_line(&model::literal(tree, text, id)), q);
			},
		}
	}

	/// Whether `id` is a TypeScript config's `extends` entry (a link).
	fn is_extends(&self, tree: &Tree, id: NodeId) -> bool {
		if !Extends::applies(&self.path) {
			return false;
		}
		let node = tree.node(id);
		match node.parent {
			Some(NodeId::ROOT) => node.name() == Some("extends"),
			Some(p) => {
				tree.node(p).name() == Some("extends") && tree.node(p).parent == Some(NodeId::ROOT)
			},
			None => false,
		}
	}

	/// Moves the selection to row `i` (marking the mounted rows), scrolling
	/// it into view when `reveal`.
	fn select<A: EditorHost>(&mut self, ui: &mut Ui<A>, i: Option<usize>, reveal: bool) {
		let i = i.filter(|&i| i < self.rows.rows.len());
		if self.sel != i {
			for &(k, el) in &self.mounted {
				if Some(k) == self.sel || Some(k) == i {
					ui.toggle_class(el, "on", Some(k) == i);
					ui.set_attr(el, "aria-selected", if Some(k) == i { "true" } else { "false" });
				}
			}
			self.sel = i;
			self.sel_hash = i.map(|i| self.rows.rows[i].hash);
			self.status = None;
		}
		if reveal && let Some(i) = i {
			ui.reveal_item(self.list, i, ScrollBlock::Nearest);
		}
		self.foot(ui);
	}

	/// The foot line: an edit's error, the selection's problem or schema
	/// description, else the keys.
	fn foot<A: EditorHost>(&self, ui: &mut Ui<A>) {
		let (text, tone) = if let Some(status) = &self.status {
			(Some(status.clone()), "err")
		} else if self.error.is_some() {
			(Some(tr!("data_outline.read_only_broken").into_owned()), "")
		} else if let Some(row) = self.sel.and_then(|s| self.rows.rows.get(s)).copied() {
			let problem = self
				.schema
				.problems(row.hash)
				.find(|p| !p.key || p.fix.is_none());
			match problem {
				Some(p) => (
					Some(p.message.clone()),
					if p.severity == stencil_data::schema::Severity::Error {
						"err"
					} else {
						"warn"
					},
				),
				None => (self.description(&row), ""),
			}
		} else {
			(None, "")
		};
		let text = text.or_else(|| {
			self
				.read_only
				.then(|| match self.format.filter(|f| f.is_binary()) {
					Some(f) => tr!("data_outline.read_only_format", format = f.name()),
					None => tr!("data_outline.read_only").into_owned(),
				})
		});
		ui.set_attr(self.foot_t, "hidden", text.is_none());
		ui.set_attr(self.foot_keys, "hidden", text.is_some() || self.read_only);
		ui.toggle_class(self.foot_t, "err", tone == "err");
		ui.toggle_class(self.foot_t, "warn", tone == "warn");
		if let Some(text) = text {
			ui.set_text(self.foot_t, &text);
		}
	}

	/// The schema's description of `row`'s value.
	fn description(&self, row: &Row) -> Option<String> {
		if !self.schema.active() {
			return None;
		}
		let path = self.row_path(row)?;
		self
			.schema
			.describe(&path)
			.and_then(|i| i.description.or(i.title))
	}

	/// The path of the value `row` stands for.
	fn row_path(&self, row: &Row) -> Option<Vec<Seg>> {
		let (tree, _) = self.tree()?;
		match row.kind {
			Kind::Inherited { index } => {
				let o = self.extends.get(index as usize)?;
				Some(vec![Seg::key("compilerOptions"), Seg::key(o.key.clone())])
			},
			_ => Some(tree.path(model::node_of(row)?)),
		}
	}

	/// Applies finished background work; true when anything changed.
	pub fn refresh<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let schema = self.schema.poll();
		let extends = self.extends.poll();
		if (schema || extends) && self.state == State::Rows {
			self.relayout(ui);
		}
		schema || extends
	}

	/// Whether no background work is out.
	pub const fn settled(&self) -> bool {
		self.schema.settled() && self.extends.settled()
	}

	/// Gives the outline the keyboard.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(if self.editing.as_ref().is_some_and(|e| e.expanded.is_none()) {
			self.edit_in
		} else {
			self.root
		});
	}

	/// Whether the host's expanded editor still owns this value edit.
	pub fn has_expanded(&self) -> bool {
		self.editing.as_ref().is_some_and(|e| e.expanded.is_some())
	}

	/// The selection's key path (`server`, `port`; list items `[i]`).
	pub fn crumbs(&self) -> Vec<String> {
		self
			.sel
			.and_then(|s| self.rows.rows.get(s))
			.and_then(|r| self.row_path(r))
			.map_or_default(|p| p.iter().map(super::crumb).collect())
	}

	/// The selection's byte offset in the text (the error's while the text
	/// does not parse).
	pub fn offset(&self) -> Option<usize> {
		if let Some((at, ..)) = &self.error {
			return Some(*at);
		}
		let (tree, _) = self.tree()?;
		let row = self.rows.rows.get(self.sel?)?;
		let id = match row.kind {
			Kind::Inherited { .. } => tree.child(NodeId::ROOT, "compilerOptions")?,
			_ => model::node_of(row)?,
		};
		let node = tree.node(id);
		Some(
			node
				.key
				.as_ref()
				.filter(|k| !k.span.is_empty())
				.map_or(node.span.start, |k| k.span.start),
		)
	}

	/// Selects and scrolls to the entry at byte `offset`.
	pub fn reveal<A: EditorHost>(&mut self, ui: &mut Ui<A>, offset: usize) {
		let Some((tree, _)) = self.tree() else {
			return;
		};
		let path = tree.path(tree.at(offset));
		self.reveal_path(ui, &path);
	}

	/// Selects and scrolls to the entry at `path`, unfolding its
	/// containers.
	pub fn reveal_path<A: EditorHost>(&mut self, ui: &mut Ui<A>, path: &[Seg]) {
		let Some(shown) = &self.shown else {
			return;
		};
		let tree = &shown.tree;
		let mut at = path.len();
		while at > 0 && tree.find(&path[..at]).is_none() {
			at -= 1;
		}
		let path = &path[..at];
		let mut hash = model::ROOT_HASH;
		for (depth, seg) in path.iter().enumerate().take(path.len().saturating_sub(1)) {
			hash = step(hash, seg.into());
			self.folds.set(hash, depth, tree, true);
		}
		self.sel_hash = Some(model::path_hash(path));
		self.relayout(ui);
		let sel = self.sel;
		self.select(ui, sel, true);
	}

	/// Tree search reveals matching descendants; a record filter leaves
	/// disclosure alone.
	fn unfold_matches(&self) -> bool {
		!self.query.is_empty() && self.format != Some(Format::Jsonl)
	}

	/// Opens the filter (⌘F).
	pub fn open_find<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		ui.remove_attr(self.find, "hidden");
		ui.add_class(self.root, "finding");
		ui.focus(self.find_in);
		ui.select_input(self.find_in);
	}

	/// The schema's toolbar chip: its label and the problem count.
	pub fn schema_chip(&self) -> Option<(String, usize)> {
		self.schema.chip()
	}

	/// Discards a draft when the outline is replaced or hidden.
	pub fn dismiss_expanded<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		if self.has_expanded() {
			self.close_edit(ui);
		}
	}

	/// Hides the editor and its popover.
	fn close_edit<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.editing = None;
		ui.set_attr(self.edit, "hidden", true);
		ui.remove_class(self.root, "editing");
		self.close_pop(ui);
	}

	/// Hides the popover.
	fn close_pop<A: EditorHost>(&mut self, ui: &mut Ui<A>) {
		self.pop_items.clear();
		self.pop_shown.clear();
		self.pop_sel = None;
		ui.set_attr(self.pop, "hidden", true);
	}

	/// Starts editing `target` (`typed`: what type-to-edit typed, replacing the
	/// value).
	fn begin<A: EditorHost>(&mut self, ui: &mut Ui<A>, target: Target, typed: Option<&str>) {
		self.edit_target(ui, target, EditStart::Entry(typed));
	}

	/// Opens a string from its preview, even if the file is read-only.
	fn edit_target<A: EditorHost>(&mut self, ui: &mut Ui<A>, target: Target, start: EditStart<'_>) {
		let view = matches!(start, EditStart::Expand);
		let editable = !self.read_only && self.error.is_none();
		if (!editable && !view) || self.has_expanded() {
			return;
		}
		let Some((tree, text)) = self.tree() else {
			return;
		};
		let node_at = |p: &[Seg]| tree.find(p);
		// The row the editor sits on, the text it starts with, what it
		// replaces, and the column it starts at (CSS px).
		let key_x = |depth: u16| INSET + PAD_LEFT + f32::from(depth) * model::INDENT + TWISTY;
		let value_x = INSET + self.rows.values;
		let (row, initial, was, x, path_for_schema): (
			usize,
			String,
			Option<&Value>,
			f32,
			Option<Vec<Seg>>,
		) = match &target {
			Target::Value(p) => {
				let Some(id) = node_at(p) else { return };
				let Some(r) = model::row_of(&self.rows.rows, id) else {
					return;
				};
				(
					r,
					model::edit_text(tree, text, id),
					Some(&tree.node(id).value),
					if tree.format == Format::Jsonl && p.len() == 1 {
						INSET + record_value_x(tree)
					} else {
						value_x
					},
					Some(p.clone()),
				)
			},
			Target::Key(p) => {
				let Some(id) = node_at(p) else { return };
				let Some(r) = model::row_of(&self.rows.rows, id) else {
					return;
				};
				let name = tree.node(id).name().unwrap_or("").to_owned();
				(r, name, None, key_x(self.rows.rows[r].depth), None)
			},
			Target::NewKey { parent, index, .. } | Target::NewValue { parent, index, .. } => {
				let Some(pid) = node_at(parent) else { return };
				let kids = &tree.node(pid).children;
				let anchor = if *index > 0 {
					kids.get(index - 1).copied()
				} else {
					None
				};
				let r = anchor
					.and_then(|a| self.row_after(tree, a))
					.or_else(|| model::row_of(&self.rows.rows, pid))
					.unwrap_or(0);
				let depth = self.rows.rows.get(r).map_or(0, |row| row.depth);
				let x = if matches!(target, Target::NewKey { .. }) {
					key_x(depth)
				} else {
					value_x
				};
				let like = match &target {
					Target::NewValue { like, .. } => like.as_ref(),
					_ => None,
				};
				let mut sp = parent.clone();
				if let Target::NewValue { key: Some(k), .. } = &target {
					sp.push(Seg::key(k.clone()));
				}
				(r, String::new(), like, x, matches!(target, Target::NewValue { .. }).then_some(sp))
			},
			Target::Cell { item, column } => {
				let Some(id) = node_at(item) else { return };
				let Some(r) = model::row_of(&self.rows.rows, id) else {
					return;
				};
				let Some(Kind::GridRow { list, .. }) = self.rows.rows.get(r).map(|r| r.kind) else {
					return;
				};
				let Some(grid) = self.rows.grids.get(&list) else {
					return;
				};
				let x = key_x(self.rows.rows[r].depth) + grid.widths[..*column].iter().sum::<f32>();
				let cell = grid.columns.get(*column).and_then(|c| tree.child(id, c));
				let mut p = item.clone();
				p.push(Seg::key(grid.columns.get(*column).cloned().unwrap_or_default()));
				(
					r,
					cell.map_or_default(|c| model::edit_text(tree, text, c)),
					cell.map(|c| &tree.node(c).value),
					x,
					Some(p),
				)
			},
			Target::Chip { list, index } => {
				let Some(id) = node_at(list) else { return };
				let Some(r) = model::row_of(&self.rows.rows, id) else {
					return;
				};
				let chip = index.and_then(|n| tree.node(id).children.get(n).copied());
				let like = chip.or_else(|| tree.node(id).children.first().copied());
				(
					r,
					chip.map_or_default(|c| model::edit_text(tree, text, c)),
					like.map(|c| &tree.node(c).value),
					value_x,
					None,
				)
			},
			Target::Comment(p) => {
				let Some(id) = node_at(p) else { return };
				let Some(r) = model::row_of(&self.rows.rows, id) else {
					return;
				};
				let lines: Vec<&str> = tree
					.node(id)
					.comments
					.before
					.iter()
					.map(|c| c.text.as_str())
					.collect();
				(r, lines.join(" "), None, value_x, None)
			},
			Target::Inherited(k) => {
				let Some(r) = self
					.rows
					.rows
					.iter()
					.position(|row| row.kind == Kind::Inherited { index: *k as u32 })
				else {
					return;
				};
				let Some(o) = self.extends.get(*k) else {
					return;
				};
				let initial = match &o.value {
					Value::Str(s) => s.clone(),
					_ => o.literal.clone(),
				};
				(
					r,
					initial,
					Some(&o.value),
					value_x,
					Some(vec![Seg::key("compilerOptions"), Seg::key(o.key.clone())]),
				)
			},
			Target::AddOption(p) => {
				let Some(id) = node_at(p) else { return };
				let Some(r) = self
					.rows
					.rows
					.iter()
					.position(|row| matches!(row.kind, Kind::AddOption { map, .. } if map == id))
				else {
					return;
				};
				(r, String::new(), None, key_x(self.rows.rows[r].depth), None)
			},
		};
		let typed = match start {
			EditStart::Entry(typed) => typed,
			EditStart::Expand => None,
		};
		let cols = match &target {
			Target::Cell { .. } | Target::Inherited(_) => model::GRID_PREVIEW_COLS,
			Target::Chip { .. } => CHIP_PREVIEW_COLS,
			_ => PREVIEW_COLS,
		};
		let expand = |s: &str| model::preview_span(s, cols).0 < s.len() || s.contains(['\n', '\r']);
		if matches!(was, Some(Value::Str(_)))
			&& (view || expand(&initial) || typed.is_some_and(expand))
		{
			let path = path_for_schema.unwrap_or_else(|| match &target {
				Target::Chip { list, index } => {
					let mut path = list.clone();
					if let Some(n) = index {
						path.push(Seg::Index(*n));
					}
					path
				},
				_ => Vec::new(),
			});
			self.begin_expanded(ui, target, row, initial, typed, model::dotted(&path));
			return;
		}
		if view {
			return;
		}
		let was = was.cloned();
		let info = path_for_schema
			.as_deref()
			.and_then(|p| self.schema.describe(p));
		let types = info.as_ref().map_or_default(|i| i.types.clone());
		let hint = match &target {
			Target::Key(_) | Target::NewKey { .. } | Target::AddOption(_) => {
				tr!("data_outline.hint_key")
			},
			Target::Comment(_) => tr!("data_outline.hint_comment"),
			_ => hint_label(model::hint(was.as_ref(), &types)),
		};
		// The popover: enum choices, or the schema's unset properties.
		let mut items = Vec::new();
		if let Some(info) = &info {
			let current = match (&target, &was) {
				(Target::Value(p), _) => tree.find(p).map(|id| tree.to_json(id)),
				_ => None,
			};
			for c in &info.choices {
				let label = match c {
					Json::String(s) => s.clone(),
					other => other.to_string(),
				};
				items.push(PopItem {
					label,
					detail: None,
					on: current.as_ref() == Some(c),
					value: PopValue::Json(c.clone()),
				});
			}
		}
		if let Target::AddOption(p) = &target
			&& let Some(id) = node_at(p)
			&& let Some(info) = self.schema.describe(p)
		{
			for prop in info.properties {
				if tree.child(id, &prop.name).is_none() {
					let detail = prop
						.description
						.as_deref()
						.map(|d| first_sentence(d).to_owned());
					items.push(PopItem {
						label: prop.name.clone(),
						detail,
						on: false,
						value: PopValue::Property(prop.name),
					});
				}
			}
		}
		let initial = typed.map_or(initial, str::to_owned);
		self.editing =
			Some(Editing { target, row, was, types, initial: initial.clone(), expanded: None });
		self.edit_x = x;
		ui.style(self.edit).var("--i", row);
		ui.style(self.edit).var("--x", x);
		ui.remove_attr(self.edit, "hidden");
		ui.add_class(self.root, "editing");
		ui.toggle_class(
			self.edit,
			"pick",
			!items.is_empty()
				&& matches!(self.editing.as_ref().map(|e| &e.target), Some(Target::Value(_))),
		);
		ui.set_text(self.edit_hint, &hint);
		ui.set_text(self.edit_err, "");
		ui.remove_class(self.edit, "bad");
		ui.set_input_value(self.edit_in, &initial);
		let placeholder = match self.editing.as_ref().map(|e| &e.target) {
			Some(Target::AddOption(_)) => tr!("data_outline.add_option"),
			Some(Target::NewKey { .. }) => tr!("data_outline.key_placeholder"),
			_ => "".into(),
		};
		ui.set_attr(self.edit_in, "placeholder", placeholder);
		ui.focus(self.edit_in);
		if typed.is_none() {
			ui.select_input(self.edit_in);
		}
		let sel = Some(row);
		self.select(ui, sel, true);
		self.pop_items = items;
		self.pop_link_info(
			ui,
			info.as_ref().and_then(|i| i.link.clone()),
			info.and_then(|i| i.description),
		);
		self.filter_pop(ui, &initial);
	}

	/// Hands the string to the host's file editor without changing the row.
	fn begin_expanded<A: EditorHost>(
		&mut self,
		ui: &mut Ui<A>,
		target: Target,
		row: usize,
		initial: String,
		typed: Option<&str>,
		path: String,
	) {
		if self.editing.is_some() {
			self.close_edit(ui);
		}
		self.select(ui, Some(row), true);
		ui.focus(self.root);

		let original = Rope::from(initial.as_str());
		let text = typed.map_or_else(|| original.clone(), Rope::from);
		let endings = EolCounts::of(&original);
		let stored = Meta { eol: endings.eol(), newline: endings.dominant(), ..Meta::default() };
		let read_only = if self.error.is_some() {
			Some(tr!("data_outline.read_only_broken").into_owned())
		} else {
			self
				.read_only
				.then(|| tr!("data_outline.read_only").into_owned())
		};
		let title = if read_only.is_some() {
			tr!("data_outline.edit_label")
		} else {
			tr!("data_outline.menu_edit")
		};
		let draft =
			ValueDraft { title, path, caret: typed.map_or(0, str::len), text, stored, read_only };
		self.editing = Some(Editing {
			target,
			row,
			was: None,
			types: Vec::new(),
			initial: String::new(),
			expanded: Some(original),
		});
		let id = self.id;
		ui.after(0.0, move |app: &mut A| {
			if outline(app, id).is_some_and(|(_, o)| o.has_expanded())
				&& !app.open_value_editor(id, draft)
			{
				handlers::cancel_edit(app, id);
			}
		});
	}

	/// The first row after `id`'s subtree (where a sibling inserted after
	/// it shows).
	fn row_after(&self, tree: &Tree, id: NodeId) -> Option<usize> {
		let r = model::row_of(&self.rows.rows, id)?;
		let depth = self.rows.rows[r].depth;
		let mut k = r + 1;
		while k < self.rows.rows.len() && self.rows.rows[k].depth > depth {
			k += 1;
		}
		let _ = tree;
		Some(k.min(self.rows.rows.len().saturating_sub(1)).max(r))
	}

	/// The popover's description footer and link.
	fn pop_link_info<A: EditorHost>(
		&self,
		ui: &mut Ui<A>,
		link: Option<String>,
		desc: Option<String>,
	) {
		ui.set_attr(self.pop_link, "hidden", link.is_none());
		if let Some(link) = link {
			ui.set_attr(self.pop_link, "data-url", link);
		}
		ui.set_attr(self.pop_desc, "hidden", desc.is_none());
		ui.set_text(self.pop_desc, desc.as_deref().unwrap_or(""));
	}

	/// Shows the popover rows matching the editor's `input`.
	fn filter_pop<A: EditorHost>(&mut self, ui: &mut Ui<A>, input: &str) {
		if self.pop_items.is_empty() {
			ui.set_attr(self.pop, "hidden", true);
			return;
		}
		let untouched = self.editing.as_ref().is_some_and(|e| e.initial == input);
		let q = input.trim().to_lowercase();
		let mut scratch = String::new();
		self.pop_shown = (0..self.pop_items.len())
			.filter(|&i| {
				untouched
					|| q.is_empty()
					|| model::contains_ci(&self.pop_items[i].label, &q, &mut scratch)
			})
			.collect();
		self.pop_sel = self
			.pop_shown
			.iter()
			.position(|&i| self.pop_items[i].on)
			.or_else(|| (!untouched && !q.is_empty() && !self.pop_shown.is_empty()).then_some(0))
			.or_else(|| {
				matches!(self.editing.as_ref().map(|e| &e.target), Some(Target::AddOption(_)))
					.then_some(0)
			})
			.filter(|_| !self.pop_shown.is_empty());
		ui.clear_children(self.pop_list);
		for (n, &i) in self.pop_shown.iter().enumerate() {
			let item = &self.pop_items[i];
			let row = ui.create(Tag::Div);
			ui.add_class(row, "ed-dt-pi");
			ui.toggle_class(row, "on", self.pop_sel == Some(n));
			ui.set_attr(row, "role", "option");
			ui.set_attr(row, "data-n", n as f64);
			ui.append(self.pop_list, row);
			let l = span(ui, row, "pl");
			ui.set_text(l, &item.label);
			if let Some(d) = &item.detail {
				let s = span(ui, row, "pd");
				ui.set_text(s, d);
			}
			if item.on {
				let c = span(ui, row, "pc");
				Component::<A>::mount(Icon::Check, ui, c);
			}
		}
		let Some(e) = &self.editing else {
			return;
		};
		ui.style(self.pop).var("--i", e.row);
		ui.style(self.pop).var("--x", self.edit_x);
		ui.set_attr(self.pop, "hidden", self.pop_shown.is_empty());
		if let Some(n) = self.pop_sel
			&& let Some(&el) = ui
				.children(self.pop_list)
				.iter()
				.filter(|&&c| ui.has_class(c, "ed-dt-pi"))
				.nth(n)
		{
			ui.scroll_into_view(el, ScrollBlock::Center);
		}
	}

	/// Moves the popover's highlight by `by`.
	fn pop_step<A: EditorHost>(&mut self, ui: &mut Ui<A>, by: isize) -> bool {
		let n = self.pop_shown.len();
		if n == 0 {
			return false;
		}
		let next = match self.pop_sel {
			Some(s) => (s as isize + by).rem_euclid(n as isize) as usize,
			None if by > 0 => 0,
			None => n - 1,
		};
		self.pop_sel = Some(next);
		let rows: Vec<El> = ui
			.children(self.pop_list)
			.iter()
			.copied()
			.filter(|&c| ui.has_class(c, "ed-dt-pi"))
			.collect();
		for (k, &el) in rows.iter().enumerate() {
			ui.toggle_class(el, "on", k == next);
		}
		if let Some(&el) = rows.get(next) {
			ui.scroll_into_view(el, ScrollBlock::Nearest);
		}
		true
	}
}

/// The state classes a row's fill sets or clears.
const ROW_STATES: [&str; 17] = [
	"on",
	"dt-hit",
	"dt-c",
	"dt-ctr",
	"dt-shut",
	"dt-idx",
	"dt-kbad",
	"dt-vbad",
	"dt-vwarn",
	"dt-g",
	"dt-gh",
	"dt-gr",
	"dt-ga",
	"dt-opt",
	"dt-inh",
	"dt-note",
	"dt-record",
];

/// A new pooled row element: grip, chevron, key, value, note and the
/// hover actions.
fn new_row<A: EditorHost>(ui: &mut Ui<A>) -> El {
	let row = ui.create(Tag::Div);
	ui.add_class(row, "ed-dt-row");
	ui.set_attr(row, "role", "treeitem");
	ui!(ui, row => <span class="ed-dt-grip" data-act="grip" title={tr!("data_outline.grip")}><i:grip/></span>);
	ui!(ui, row => <span class="ed-dt-tw" data-act="tw"><i:chev/></span>);
	ui!(ui, row => <span class="ed-dt-k"/>);
	ui!(ui, row => <span class="ed-dt-v"/>);
	ui!(ui, row => <span class="ed-dt-x"/>);
	ui!(ui, row =>
		<span class="ed-dt-acts">
			<span class="ed-dt-act" data-act="ins" role="button" title={tr!("data_outline.insert_tip")}><i:plus/></span>
			<span class="ed-dt-act" data-act="more" role="button" title={tr!("data_outline.more")}><i:more/></span>
		</span>
	);
	row
}

/// Appends a `<span class=class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: El, class: &str) -> El {
	let s = ui.create(Tag::Span);
	if !class.is_empty() {
		for c in class.split(' ') {
			ui.add_class(s, c);
		}
	}
	ui.append(parent, s);
	s
}

/// Sets `el`'s text to `text`, the first match of `query` (lower case;
/// empty: none) in a `<mark>`.
fn marked<A: 'static>(ui: &mut Ui<A>, el: El, text: &str, query: &str) {
	match model::find_ci(text, query) {
		Some(r) => {
			ui.clear_children(el);
			ui.append_text(el, &text[..r.start]);
			let m = ui.create(Tag::Mark);
			ui.set_text(m, &text[r.clone()]);
			ui.append(el, m);
			ui.append_text(el, &text[r.end..]);
		},
		None => ui.set_text(el, text),
	}
}

/// The compact record gutter reserves enough digits for the last index.
fn record_value_x(tree: &Tree) -> f32 {
	let digits = tree
		.root()
		.children
		.len()
		.saturating_sub(1)
		.checked_ilog10()
		.unwrap_or(0)
		+ 1;
	48.0 + digits as f32 * 8.0
}

/// A bounded slice of the original JSON, with its top-level keys picked out.
fn record_preview<A: 'static>(
	ui: &mut Ui<A>,
	parent: El,
	tree: &Tree,
	src: &str,
	id: NodeId,
	query: &str,
) {
	let node = tree.node(id);
	let preview = span(ui, parent, "record-json");
	let start = node.span.start;
	let end = src.floor_char_boundary(node.span.end.min(start.saturating_add(384)));
	let mut at = start;
	for &child in &node.children {
		let Some(key) = &tree.node(child).key else {
			break;
		};
		if key.span.start >= end {
			break;
		}
		append_record_text(ui, preview, &src[at..key.span.start], query);
		let key_end = key.span.end.min(end);
		let label = span(ui, preview, "tk-property");
		marked(ui, label, &src[key.span.start..key_end], query);
		at = key_end;
	}
	append_record_text(ui, preview, &src[at..end], query);
	if end < node.span.end {
		ui.append_text(preview, "…");
	}
}

/// Appends a preview run, leaving ordinary text unwrapped unless highlighting a
/// filter.
fn append_record_text<A: 'static>(ui: &mut Ui<A>, parent: El, text: &str, query: &str) {
	if query.is_empty() {
		ui.append_text(parent, text);
	} else {
		let run = span(ui, parent, "");
		marked(ui, run, text, query);
	}
}

/// One line of a string, with a disclosure for the bytes left out of the
/// preview.
fn string_preview<A: 'static>(
	ui: &mut Ui<A>,
	parent: El,
	value: &str,
	query: &str,
	cols: usize,
	index: usize,
) {
	let preview = span(ui, parent, "ed-dt-preview");
	let text = span(ui, preview, "s");
	let (mut line, hidden) = preview_line(value, cols);
	if !line.contains(['\r', '\n']) {
		marked(ui, text, line, query);
	} else {
		while let Some((before, after)) = line.split_once(['\n', '\r']) {
			if !before.is_empty() {
				let run = span(ui, text, "");
				marked(ui, run, before, query);
			}
			let mark = span(ui, text, "ed-dt-break");
			ui.set_text(mark, "\u{2009}↵\u{2009}");
			line = if line.as_bytes()[before.len()] == b'\r' {
				after.strip_prefix('\n').unwrap_or(after)
			} else {
				after
			};
		}
		if !line.is_empty() {
			let run = span(ui, text, "");
			marked(ui, run, line, query);
		}
	}
	if hidden != 0 {
		let more = ui.create(Tag::Button);
		ui.add_class(more, "ed-dt-reveal");
		ui.set_attr(more, "type", "button");
		ui.set_attr(more, "data-act", "preview");
		ui.set_attr(more, "data-n", index as f64);
		ui.set_text(more, &tr!("data_outline.more_bytes", size = hidden));
		ui.append(preview, more);
	}
}

/// The bounded, visible prefix and the exact number of bytes omitted by the
/// cap.
fn preview_line(value: &str, cols: usize) -> (&str, usize) {
	let (end, _) = model::preview_span(value, cols);
	// Leave room in the preview's width for the trailing disclosure.
	let end = if end < value.len() {
		model::preview_span(value, cols - 12).0
	} else {
		end
	};
	(&value[..end], value.len() - end)
}

#[cfg(test)]
mod tests {
	use super::preview_line;

	#[test]
	fn preview_reserves_room_for_spaced_breaks_and_counts_hidden_utf8_bytes() {
		let tail = "next line that does not fit";
		for sep in ["\r\n", "\n", "\r"] {
			let value = format!("é界{sep}{tail}");
			assert_eq!(preview_line(&value, 17), (&value[..value.len() - tail.len()], tail.len()));
			assert_eq!(preview_line(&value, 16), ("é界", tail.len() + sep.len()));
		}
	}
}

/// A scalar value's class (its token color).
const fn value_class(value: &Value) -> &'static str {
	match value {
		Value::Str(_) => "s",
		Value::Int(_) | Value::Float(_) | Value::Number(_) => "n",
		Value::Bool(_) => "b",
		Value::Null => "nl",
		Value::Date(_) => "dtd",
		_ => "o",
	}
}

/// A value's first line, for one row.
fn first_line(s: &str) -> &str {
	s.split(['\n', '\r']).next().unwrap_or(s)
}

/// A description's first sentence (popover rows).
fn first_sentence(s: &str) -> &str {
	let s = first_line(s);
	match s.find(". ") {
		Some(i) if i > 12 => &s[..=i],
		_ => s,
	}
}

/// The editor's type hint, translated.
fn hint_label(hint: &str) -> std::borrow::Cow<'static, str> {
	match hint {
		"string" => tr!("data_outline.hint_string"),
		"integer" => tr!("data_outline.hint_integer"),
		"number" => tr!("data_outline.hint_number"),
		"boolean" => tr!("data_outline.hint_boolean"),
		"null" => tr!("data_outline.hint_null"),
		"date" => tr!("data_outline.hint_date"),
		"object" => tr!("data_outline.hint_object"),
		"array" => tr!("data_outline.hint_array"),
		_ => tr!("data_outline.hint_value"),
	}
}

/// The foot's key legend: the keys nobody guesses.
fn legend<A: EditorHost>(ui: &mut Ui<A>, foot: El) {
	for (keys, label) in [
		("⏎", tr!("data_outline.legend_edit")),
		("⇥", tr!("data_outline.legend_next")),
		("⌘↑↓", tr!("data_outline.legend_reorder")),
		("⌘D", tr!("data_outline.legend_duplicate")),
		("⌥⏎", tr!("data_outline.legend_comment")),
		("⇧⌘C", tr!("data_outline.legend_copy_path")),
		("⌘E", tr!("data_outline.legend_source")),
	] {
		let k = ui!(ui, foot => <span class="ed-dt-key"><span class="kc">{keys}</span><span>{label}</span></span>).root;
		let _ = k;
	}
}

/// Re-borrows block `id`'s outline with its UI.
fn outline<A: EditorHost>(app: &mut A, id: u64) -> Option<(&mut Ui<A>, &mut OutlineView)> {
	let EditorMut { ui, view, .. } = app.editor(id)?;
	let o = view.data_mut()?.outline_mut()?;
	Some((ui, o))
}
