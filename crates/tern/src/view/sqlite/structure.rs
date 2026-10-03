//! The Database Structure area (DB4S's first tab) and the Schema sheet.
//!
//! The sheet is DB4S's DB Schema dock: every table, index, view and trigger of
//! each schema the connection sees (`main` at the top, then `temp` and each
//! attached database as a node of its own), with their `CREATE` statements;
//! tables and views unfold into their fields (key and link marks on primary-
//! and foreign-key columns), indices into their columns with their order.
//!
//! ```text
//! .sq-area.sq-structure
//!   .sq-st-bar     Create table · Create index · Modify · Delete │ Row counts · Refresh
//!   .sq-st-head    Name | Type | Schema
//!   .sq-st-list    sections (Tables 8 …) of rows; schema nodes; field rows
//! .sq-sheet-pane.sq-schema
//!   .sq-st-list.compact   the same rows, names and types only
//! ```
//!
//! Selection is a tree's: a press selects a row, ⌘ adds or removes one, ⇧
//! extends a range (⇧↑↓ too); ←/→ fold, ⏎ browses a table or view, ⌫
//! deletes (asking with DB4S's text and the `DROP` it runs), ⌘C copies the
//! `CREATE` statement (in the Schema sheet: the selection as a drop would
//! insert it), ⇧F10 or a secondary press opens the row's menu: Browse,
//! Modify (Edit Table/Index, or a view's or trigger's SQL in a new Execute
//! tab), Create index, Delete, Detach (attached databases), Copy create
//! statement, Copy name, Export as CSV/JSON, and in the sheet DB4S's
//! Clipboard/Drop options.
//!
//! Dragging rows out carries text: from the name column the names as the
//! drop options say (just names, a `SELECT` or an `INSERT`, qualified,
//! quoted: [`drop_text`]); from the Schema column the `CREATE` statements,
//! with every row of a table as `INSERT`s. Text dropped onto the listing
//! from elsewhere (another block's tables) runs as SQL, as DB4S copies
//! tables between databases.

use std::{
	collections::{HashMap, HashSet},
	fmt::{self, Write as _},
};

use stencil_icons::Icon;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_sqlite::{
	Pending,
	conn::{ObjectKind, Source},
	ident::{self, ObjectId},
	project::ExpandedItem,
	schema::{Objects, Schema},
};
use stencil_ui::{
	Component, DragData, DragOps, DropOp, Event, Key, NodeId, PointerButton, Ui, css::Length, ui,
};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};
use stencil_window::{MessageBox, MessageKind};

use super::{Reload, SqliteView, browse, dialogs, execute, tools};
use crate::{
	session::sqlite::{Area, SqliteBlock},
	settings::sqlite::{DropSettings, SqliteSettings},
	view::{
		Tern,
		keymap::{self, SqliteChord, sqlite::structure::Key as Chord},
		menus,
	},
};

/// Pointer travel (px) before a press on a row becomes a drag.
const DRAG_THRESHOLD: f32 = 4.0;

/// The kinds of objects, in the order the area lists them (DB4S's group
/// order, which project files number expanded rows by).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	/// Tables.
	Table,
	/// Indices.
	Index,
	/// Views.
	View,
	/// Triggers.
	Trigger,
}

impl Kind {
	/// Every kind, in listing order (DB4S's).
	pub const ALL: [Self; 4] = [Self::Table, Self::Index, Self::View, Self::Trigger];

	/// The section's title.
	const fn plural(self) -> &'static str {
		match self {
			Self::Table => "Tables",
			Self::Index => "Indices",
			Self::View => "Views",
			Self::Trigger => "Triggers",
		}
	}

	/// Its name in `state`, world commands and sentences (`table`).
	pub const fn code(self) -> &'static str {
		match self {
			Self::Table => "table",
			Self::Index => "index",
			Self::View => "view",
			Self::Trigger => "trigger",
		}
	}

	/// The engine's kind for `DROP`.
	const fn object_kind(self) -> ObjectKind {
		match self {
			Self::Table => ObjectKind::Table,
			Self::Index => ObjectKind::Index,
			Self::View => ObjectKind::View,
			Self::Trigger => ObjectKind::Trigger,
		}
	}

	/// Its row icon.
	const fn icon(self) -> Icon {
		match self {
			Self::Table => Icon::Grid,
			Self::Index => Icon::Key,
			Self::View => Icon::Eye,
			Self::Trigger => Icon::Bolt,
		}
	}

	/// Whether Browse shows it (tables and views).
	const fn browsable(self) -> bool {
		matches!(self, Self::Table | Self::View)
	}
}

/// What a row of the listing is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
	/// A schema other than `main` (`temp`, an attached database): its
	/// name.
	Schema(String),
	/// An object.
	Object(Kind, ObjectId),
	/// A field of a table or view, or a column of an index: its object's
	/// kind and id, and its name.
	Field(Kind, ObjectId, String),
}

impl Item {
	/// The object it is or belongs to.
	const fn object(&self) -> Option<(Kind, &ObjectId)> {
		match self {
			Self::Schema(_) => None,
			Self::Object(kind, id) | Self::Field(kind, id, _) => Some((*kind, id)),
		}
	}

	/// The table or view Browse shows for it.
	fn browsable(&self) -> Option<&ObjectId> {
		self
			.object()
			.filter(|(kind, _)| kind.browsable())
			.map(|(_, id)| id)
	}

	/// Its name as Copy name copies it.
	fn name(&self) -> &str {
		match self {
			Self::Schema(name) | Self::Field(_, _, name) => name,
			Self::Object(_, id) => &id.name,
		}
	}

	/// How `state` and world commands spell it: `main.table.albums`,
	/// `main.table.albums/title`, `aux`.
	fn spelled(&self) -> String {
		match self {
			Self::Schema(name) => name.clone(),
			Self::Object(kind, id) => format!("{}.{}.{}", id.schema, kind.code(), id.name),
			Self::Field(kind, id, field) => {
				format!("{}.{}.{}/{field}", id.schema, kind.code(), id.name)
			},
		}
	}
}

/// The text a drop of `items` onto the SQL editor inserts.
///
/// (DB4S
/// `DbStructureModel::mimeData` for names): each item's name as `opts`
/// say (schema-qualified, quoted), fields joined by `, `; when every item
/// is a field of one table (or one table) and the options ask, a `SELECT`
/// of them or an `INSERT` with `?name` parameters instead.
pub fn drop_text(items: &[Item], opts: DropSettings) -> String {
	let name = |domain: &str, object: &str, field: &str| {
		let q = |s: &str| {
			if opts.quoted {
				ident::quote(s)
			} else {
				s.to_owned()
			}
		};
		let mut out = String::new();
		if (domain != "main" && opts.qualified) || object.is_empty() {
			out.push_str(&q(domain));
			out.push('.');
		}
		if !object.is_empty() && (opts.qualified || field.is_empty()) {
			out.push_str(&q(object));
			out.push('.');
		}
		if !field.is_empty() {
			out.push_str(&q(field));
			out.push_str(", ");
		}
		out
	};
	let mut names = String::new();
	let mut params = String::new();
	// The one table every item belongs to: `None` none yet, `Some("")`
	// none can be, `Some("*")` several.
	let mut table: Option<String> = None;
	let mut kinds: Option<&str> = None;
	let note_table = |t: String, table: &mut Option<String>| match table {
		Some(have) if *have != t => *have = String::from("*"),
		Some(_) => {},
		None => *table = Some(t),
	};
	for item in items {
		let kind = match item {
			Item::Schema(_) => "database",
			Item::Field(..) => "field",
			Item::Object(kind, _) => kind.code(),
		};
		kinds = match kinds {
			None => Some(kind),
			Some(k) if k == kind => Some(k),
			Some(_) => Some("*"),
		};
		match item {
			Item::Field(_, id, field) => {
				names.push_str(&name(&id.schema, &id.name, field));
				params.push('?');
				params.push_str(field);
				params.push_str(", ");
				note_table(name(&id.schema, &id.name, ""), &mut table);
			},
			Item::Object(Kind::Table, id) => {
				let t = name(&id.schema, &id.name, "");
				names.push_str(&t);
				note_table(t, &mut table);
			},
			Item::Schema(schema) => {
				table = Some(String::new());
				names.push_str(&name(schema, "", ""));
			},
			Item::Object(_, id) => {
				table = Some(String::new());
				names.push_str(&name(&id.schema, &id.name, ""));
			},
		}
	}
	let chop = |s: &mut String| {
		if s.ends_with(", ") {
			s.truncate(s.len() - 2);
		} else if s.ends_with('.') {
			s.pop();
		}
	};
	chop(&mut names);
	chop(&mut params);
	let mut table = table.unwrap_or_default();
	if table.ends_with('.') {
		table.pop();
	}
	if table.is_empty() || table == "*" {
		return names;
	}
	match (kinds, opts.select_query, opts.insert) {
		(Some("field"), true, _) => format!("SELECT {names} FROM {table};\n"),
		(Some("table"), true, _) => format!("SELECT * FROM {table};"),
		(Some("field"), false, true) => format!("INSERT INTO {table} ({names}) VALUES ({params});\n"),
		(Some("table"), false, true) => format!("INSERT INTO {table} DEFAULT VALUES;\n"),
		_ => names,
	}
}

/// The `UNION` query counting every table's and view's rows in `main`
/// (DB4S Show Row Counts); `None` without any.
pub fn row_counts_sql(schema: &Schema) -> Option<String> {
	let objects = schema.schemata.get("main")?;
	let parts: Vec<String> = objects
		.tables
		.keys()
		.map(|n| (n, "table"))
		.chain(objects.views.keys().map(|n| (n, "view")))
		.map(|(name, kind)| {
			format!(
				"SELECT {} AS \"name\", '{kind}' AS \"type\", COUNT(*) AS \"rows\" FROM {}",
				ident::string(name),
				ident::quote(name)
			)
		})
		.collect();
	(!parts.is_empty()).then(|| parts.join("\nUNION "))
}

/// The SQL DB4S opens for editing a view or trigger: drop it, then create
/// it again as stored.
pub fn edit_sql(kind: Kind, id: &ObjectId, sql: &str) -> String {
	let sql = sql.trim_end().trim_end_matches(';');
	match kind {
		Kind::View => format!("DROP VIEW IF EXISTS {};\n{sql};\n", id.qualified()),
		_ => format!("DROP TRIGGER {};\n{sql};\n", id.qualified()),
	}
}

/// A row as the listing keeps it.
struct Row {
	/// Its key in folds and the selection.
	key:  String,
	/// What it is.
	item: Item,
	/// Its node.
	node: NodeId,
	/// What Copy create statement copies: the object's `CREATE`, a
	/// field's definition, a database's file.
	sql:  String,
}

/// A press on a row that may become a drag.
struct Press {
	/// Where it started.
	at:       (f32, f32),
	/// It pressed the Schema (SQL) column: the drag carries statements.
	sql:      bool,
	/// The row pressed inside a larger selection: selected alone when the
	/// press ends without a drag.
	collapse: Option<String>,
}

/// What a listing last showed, to skip unchanged rebuilds.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// The schema sequence.
	schema: u64,
	/// Bumped by folds.
	folds:  u64,
	/// SQL on one line.
	one:    bool,
	/// Bumped when row counts or database files land.
	facts:  u64,
}

/// A list of objects mounted somewhere (the area, the sheet).
struct Listing {
	/// The scrolling list (focusable: it takes ↑↓ ←→).
	list:     NodeId,
	/// What it listed from.
	shown:    Option<Shown>,
	/// Unfolded objects (their keys).
	open:     HashSet<String>,
	/// Folded schema nodes and sections (their keys).
	shut:     HashSet<String>,
	/// The current row (the one actions act on).
	current:  Option<String>,
	/// Where ⇧ ranges start.
	anchor:   Option<String>,
	/// The selected rows.
	picked:   HashSet<String>,
	/// Every selectable row in order.
	rows:     Vec<Row>,
	/// Bumped by folds.
	folds:    u64,
	/// An armed press.
	press:    Option<Press>,
	/// A drag out of it is in progress.
	dragging: bool,
	/// The project's expanded rows were applied.
	restored: bool,
	/// The font size (pt) the list shows (Settings › Databases).
	font:     u8,
}

impl Listing {
	/// An empty listing in `list`.
	fn new(list: NodeId) -> Self {
		Self {
			list,
			shown: None,
			open: HashSet::new(),
			shut: HashSet::new(),
			current: None,
			anchor: None,
			picked: HashSet::new(),
			rows: Vec::new(),
			folds: 0,
			press: None,
			dragging: false,
			restored: false,
			font: 0,
		}
	}

	/// Sizes the list's text from the settings' structure font (pt).
	fn set_font(&mut self, ui: &mut Ui<Tern>, pt: u8) {
		if self.font == pt {
			return;
		}
		self.font = pt;
		let px = f32::from(pt.clamp(6, 32)) * 4.0 / 3.0;
		// Tenths of a px, as the list's text has always been sized.
		ui.style(self.list)
			.var("--sq-st-fs", Length::Px((px * 10.0).round() / 10.0));
	}

	/// The current row.
	fn current(&self) -> Option<&Row> {
		let key = self.current.as_ref()?;
		self.rows.iter().find(|r| &r.key == key)
	}

	/// The selected rows, in listing order.
	fn picked(&self) -> Vec<&Row> {
		self
			.rows
			.iter()
			.filter(|r| self.picked.contains(&r.key))
			.collect()
	}

	/// Selects `key` alone.
	fn select(&mut self, key: &str) {
		self.picked.clear();
		self.picked.insert(key.to_owned());
		self.current = Some(key.to_owned());
		self.anchor = Some(key.to_owned());
	}

	/// Selects the rows from the anchor to `key` (⇧).
	fn extend(&mut self, key: &str) {
		let at = |k: &str| self.rows.iter().position(|r| r.key == k);
		let Some(to) = at(key) else {
			return;
		};
		let from = self.anchor.as_deref().and_then(at).unwrap_or(to);
		let (a, b) = (from.min(to), from.max(to));
		self.picked = self.rows[a..=b].iter().map(|r| r.key.clone()).collect();
		self.current = Some(key.to_owned());
	}

	/// Adds `key` to the selection or takes it out (⌘).
	fn toggle(&mut self, key: &str) {
		if !self.picked.remove(key) {
			self.picked.insert(key.to_owned());
		}
		self.current = Some(key.to_owned());
		self.anchor = Some(key.to_owned());
	}
}

/// Row counts as the area shows them (DB4S Show Row Counts, inline).
#[derive(Default)]
struct Counts {
	/// Shown.
	on:      bool,
	/// The counts by table or view name in `main`.
	by_name: HashMap<String, u64>,
	/// The query's error.
	error:   Option<String>,
	/// The schema and data sequences they were counted at.
	at:      Option<(u64, u64)>,
	/// The count in flight.
	pending: Option<Pending<Result<HashMap<String, u64>, String>>>,
}

/// The Database Structure area.
pub struct StructureView {
	/// `.sq-area.sq-structure`.
	pub root:  NodeId,
	/// The header line.
	head:      NodeId,
	/// The toolbar's buttons: Create table, Create index, Modify, Delete,
	/// Row counts.
	buttons:   [NodeId; 5],
	/// Modify's and Delete's labels.
	labels:    [NodeId; 2],
	/// What the toolbar last showed.
	bar_shown: Option<(Option<Item>, bool, bool)>,
	/// The objects.
	listing:   Listing,
	/// Row counts.
	counts:    Counts,
	/// Each schema's file (`PRAGMA database_list`).
	files:     HashMap<String, String>,
	/// The schema sequence the files were read at.
	files_at:  Option<u64>,
	/// The files in flight.
	files_job: Option<Pending<Vec<(String, String)>>>,
	/// Bumped whenever counts or files land.
	facts:     u64,
	/// Tools, project and dialogs state (`tools`).
	pub tools: tools::Tools,
}

impl StructureView {
	/// The objects list (the area's keyboard home).
	pub const fn list(&self) -> NodeId {
		self.listing.list
	}

	/// Whether it waits for a job of its own.
	pub const fn busy(&self) -> bool {
		self.counts.pending.is_some() || self.files_job.is_some() || self.tools.busy()
	}

	/// Takes its jobs' results; whether any landed.
	pub fn poll(&mut self) -> bool {
		let counted = if let Some(done) = self.counts.pending.as_mut().and_then(Pending::take) {
			self.counts.pending = None;
			match done {
				Ok(by_name) => {
					self.counts.by_name = by_name;
					self.counts.error = None;
				},
				Err(e) => self.counts.error = Some(e),
			}
			self.facts += 1;
			true
		} else {
			false
		};
		let listed = if let Some(list) = self.files_job.as_mut().and_then(Pending::take) {
			self.files_job = None;
			self.files = list.into_iter().collect();
			self.facts += 1;
			true
		} else {
			false
		};
		counted || listed
	}
}

/// The Schema sheet: the same listing beside another area.
pub struct SchemaSheet {
	/// `.sq-sheet-pane.sq-schema`.
	pub root: NodeId,
	/// The objects.
	listing:  Listing,
}

/// The listing's events, wired the same in the area and the sheet.
fn wire(ui: &mut Ui<Tern>, list: NodeId, id: u64, sheet: bool) {
	use stencil_ui::EventKind as K;
	ui.on(list, K::KeyDown, move |app: &mut Tern, ev: &mut Event| key(app, id, sheet, ev));
	ui.on(list, K::PointerMove, move |app: &mut Tern, ev: &mut Event| drag_move(app, id, sheet, ev));
	ui.on(list, K::PointerUp, move |app: &mut Tern, _: &mut Event| {
		let Some(l) = listing_mut(app, id, sheet) else {
			return;
		};
		if let Some(key) = l.press.take().and_then(|p| p.collapse) {
			l.select(&key);
			repaint(app, id, sheet);
		}
	});
	ui.on(list, K::DragEnd, move |app: &mut Tern, _: &mut Event| {
		if let Some(l) = listing_mut(app, id, sheet) {
			l.dragging = false;
			l.press = None;
		}
	});
	ui.on(list, K::DragEnter, move |app: &mut Tern, ev: &mut Event| drop_over(app, id, sheet, ev));
	ui.on(list, K::DragOver, move |app: &mut Tern, ev: &mut Event| drop_over(app, id, sheet, ev));
	ui.on(list, K::DragLeave, move |app: &mut Tern, ev: &mut Event| {
		if ev.target == ev.current
			&& let Some(l) = listing_mut(app, id, sheet)
		{
			let list = l.list;
			app.ui.remove_class(list, "drop");
		}
	});
	ui.on(list, K::Drop, move |app: &mut Tern, ev: &mut Event| dropped(app, id, sheet, ev));
}

/// Mounts block `id`'s Structure area into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> StructureView {
	let r = ui!(ui, parent =>
		<section class="sq-area sq-structure" aria-label="Database structure">
			<div class="sq-st-bar" role="toolbar" aria-label="Structure">
				<button ref=create class="sq-tb" title="Create a table"
					on:click={move |app: &mut Tern, _| dialogs::edit_table(app, id, None)}>
					<i:plus/><span class="lbl">"Create table"</span>
				</button>
				<button ref=index class="sq-tb" title="Create an index"
					on:click={move |app: &mut Tern, _| create_index(app, id)}>
					<i:key/><span class="lbl">"Create index"</span>
				</button>
				<span class="sq-tb-sep"/>
				<button ref=modify class="sq-tb"
					on:click={move |app: &mut Tern, _| modify(app, id, false)}>
					<i:pen/><span ref=modify_l class="lbl">"Modify"</span>
				</button>
				<button ref=delete class="sq-tb danger"
					on:click={move |app: &mut Tern, _| delete(app, id, false)}>
					<i:trash/><span ref=delete_l class="lbl">"Delete"</span>
				</button>
				<span class="sq-sp"/>
				<button ref=counts class="sq-tb" role="switch" aria-checked="false"
					on:click={move |app: &mut Tern, _| toggle_counts(app, id)}>
					<i:hash/><span class="lbl">"Row counts"</span>
				</button>
				<button class="sq-tb icon" aria-label="Refresh"
					title={chord_title(Chord::Refresh)}
					on:click={move |app: &mut Tern, _| refresh(app, id)}><i:repeat/></button>
			</div>
			<div ref=head class="sq-st-head">
				<span class="sq-st-c name">"Name"</span>
				<span class="sq-st-c type">"Type"</span>
				<span class="sq-st-c sql">"Schema"</span>
			</div>
			<div ref=list class="sq-st-list" role="tree" aria-label="Database structure" aria-multiselectable="true" tabindex="0"/>
		</section>
	);
	wire(ui, r.list, id, false);
	ui.set_attr(r.counts, "title", chord_title(Chord::RowCounts));
	StructureView {
		root:      r.root,
		head:      r.head,
		buttons:   [r.create, r.index, r.modify, r.delete, r.counts],
		labels:    [r.modify_l, r.delete_l],
		bar_shown: None,
		listing:   Listing::new(r.list),
		counts:    Counts::default(),
		files:     HashMap::new(),
		files_at:  None,
		files_job: None,
		facts:     0,
		tools:     tools::Tools::default(),
	}
}

/// Mounts block `id`'s Schema sheet into `parent`.
pub fn mount_sheet(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> SchemaSheet {
	let r = ui!(ui, parent =>
		<section class="sq-sheet-pane sq-schema" aria-label="Schema">
			<div ref=list class="sq-st-list compact" role="tree" aria-label="Schema" aria-multiselectable="true" tabindex="0"/>
		</section>
	);
	wire(ui, r.list, id, true);
	SchemaSheet { root: r.root, listing: Listing::new(r.list) }
}

/// A chord's tooltip: its label and keys.
fn chord_title(chord: Chord) -> String {
	let caps = keymap::shown_caps(&keymap::Action::Sqlite(SqliteChord::Structure(chord)));
	if caps.is_empty() {
		chord.label().to_owned()
	} else {
		format!("{}  {}", chord.label(), keymap::label(&caps))
	}
}

/// The keycaps a menu row shows for `chord`.
fn caps(chord: SqliteChord) -> String {
	keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(chord)))
}

/// Brings the area up to date with the view's schema.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	start_jobs(view);
	ui.toggle_class(view.structure.head, "off", view.schema.is_empty());
	let facts = view.structure.facts;
	let counts = view.structure.counts.on.then_some(&view.structure.counts);
	let f = Facts { counts, files: &view.structure.files, version: facts };
	let listing = &mut view.structure.listing;
	listing.set_font(ui, settings.structure_font);
	restore_expanded(listing, &view.schema, block);
	fill(ui, listing, &view.schema, view.schema_seq, settings.hide_line_breaks, view.id, false, &f);
	sync_bar(ui, view);
}

/// Brings the Schema sheet up to date with the view's schema.
pub fn sync_sheet(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	_block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	start_jobs(view);
	view
		.schema_tree
		.listing
		.set_font(ui, settings.structure_font);
	let f = Facts { counts: None, files: &view.structure.files, version: view.structure.facts };
	fill(ui, &mut view.schema_tree.listing, &view.schema, view.schema_seq, true, view.id, true, &f);
}

/// Starts the reads the listing shows beside the schema: the databases'
/// files (when anything is attached) and, while shown, the row counts.
fn start_jobs(view: &mut SqliteView) {
	let Some(db) = &view.db else {
		return;
	};
	let s = &mut view.structure;
	if s.files_at != Some(view.schema_seq) && s.files_job.is_none() {
		s.files_at = Some(view.schema_seq);
		if view.schema.schemata.len() > 1 {
			s.files_job = Some(db.call(|c| c.databases().unwrap_or_default()));
		} else if !s.files.is_empty() {
			s.files.clear();
			s.facts += 1;
		}
	}
	let at = (view.schema_seq, view.data_seq);
	if s.counts.on && s.counts.at != Some(at) && s.counts.pending.is_none() {
		s.counts.at = Some(at);
		if let Some(sql) = row_counts_sql(&view.schema) {
			s.counts.pending = Some(db.call(move |c| {
				let rows = c.fetch_all(&sql, None).map_err(|e| e.to_string())?;
				Ok(rows
					.rows
					.into_iter()
					.filter_map(|r| {
						let name = r.first()?.text().into_owned();
						let n = match r.get(2)? {
							stencil_sqlite::Value::Integer(n) => u64::try_from(*n).ok()?,
							_ => return None,
						};
						Some((name, n))
					})
					.collect())
			}));
		} else {
			s.counts.by_name.clear();
			s.facts += 1;
		}
	}
}

/// The toolbar: Modify and Delete name what the selection is (Detach for
/// an attached database), and are off while nothing is selected or the
/// database is read-only.
fn sync_bar(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let item = view.structure.listing.current().map(|r| r.item.clone());
	let key = (item.clone(), view.writable(), view.structure.counts.on);
	if view.structure.bar_shown.as_ref() == Some(&key) {
		return;
	}
	let writable = view.writable();
	let [create, index, modify, delete, counts] = view.structure.buttons;
	let [modify_l, delete_l] = view.structure.labels;
	let enable = |ui: &mut Ui<Tern>, node: NodeId, on: bool| {
		if on {
			ui.remove_attr(node, "disabled");
		} else {
			ui.set_attr(node, "disabled", "");
		}
	};
	enable(ui, create, writable);
	enable(ui, index, writable);
	let object = item.as_ref().and_then(Item::object).map(|(k, _)| k);
	let (m, d, can_m, can_d) = match (&item, object) {
		(Some(Item::Schema(name)), _) => {
			(String::from("Modify"), String::from("Detach database"), false, name != "temp")
		},
		(_, Some(kind)) => {
			(format!("Modify {}", kind.code()), format!("Delete {}", kind.code()), writable, writable)
		},
		_ => (String::from("Modify"), String::from("Delete"), false, false),
	};
	ui.set_text(modify_l, &m);
	ui.set_text(delete_l, &d);
	ui.set_attr(modify, "title", format!("{m}…"));
	ui.set_attr(delete, "title", format!("{d}…  {}", caps(SqliteChord::Structure(Chord::Delete))));
	enable(ui, modify, can_m);
	enable(ui, delete, can_d);
	ui.toggle_class(counts, "on", view.structure.counts.on);
	ui.set_attr(
		counts,
		"aria-checked",
		if view.structure.counts.on {
			"true"
		} else {
			"false"
		},
	);
	view.structure.bar_shown = Some(key);
}

/// What a listing shows beside the schema.
struct Facts<'a> {
	/// Row counts, when shown.
	counts:  Option<&'a Counts>,
	/// Each schema's file.
	files:   &'a HashMap<String, String>,
	/// Their sequence.
	version: u64,
}

/// Opens the objects the block's project lists as expanded (DB4S's
/// `tab_structure`: main's groups by index, then objects by their index in
/// the group), once.
fn restore_expanded(listing: &mut Listing, schema: &Schema, block: &SqliteBlock) {
	if listing.restored || schema.is_empty() {
		return;
	}
	listing.restored = true;
	let expanded = &block.project.structure.expanded;
	if expanded.is_empty() {
		return;
	}
	let Some(main) = schema.schemata.get("main") else {
		return;
	};
	let objects = listed("main", main);
	for (g, kind) in Kind::ALL.into_iter().enumerate() {
		let section = section_key("main", kind);
		let group = i32::try_from(g).unwrap_or(-1);
		if !expanded.iter().any(|e| e.parent == -1 && e.row == group) {
			listing.shut.insert(section);
		}
		let of_kind: Vec<&Object> = objects.iter().filter(|o| o.kind == kind).collect();
		for e in expanded.iter().filter(|e| e.parent == group) {
			if let Some(o) = usize::try_from(e.row).ok().and_then(|r| of_kind.get(r)) {
				listing.open.insert(o.key());
			}
		}
	}
	listing.folds += 1;
}

/// The area's expanded rows as a project stores them (DB4S's
/// `expanded_item`s: main's open groups, then its open objects by index in
/// their group).
pub fn expanded(view: &SqliteView) -> Vec<ExpandedItem> {
	let listing = &view.structure.listing;
	let mut out = Vec::new();
	let Some(main) = view.schema.schemata.get("main") else {
		return out;
	};
	let objects = listed("main", main);
	for (g, kind) in Kind::ALL.into_iter().enumerate() {
		let group = i32::try_from(g).unwrap_or(0);
		if !listing.shut.contains(&section_key("main", kind)) {
			out.push(ExpandedItem { row: group, parent: -1 });
		}
		for (i, o) in objects.iter().filter(|o| o.kind == kind).enumerate() {
			if listing.open.contains(&o.key()) {
				out.push(ExpandedItem { row: i32::try_from(i).unwrap_or(0), parent: group });
			}
		}
	}
	out
}

/// One object of a schema as the listing shows it.
struct Object {
	/// What it is.
	kind:   Kind,
	/// Its id.
	id:     ObjectId,
	/// Its `CREATE` statement.
	sql:    String,
	/// Its fields or columns: name, type (or order), definition, mark
	/// (`key`, `fk`).
	fields: Vec<(String, String, String, &'static str)>,
}

impl Object {
	/// Its key in folds and the selection.
	fn key(&self) -> String {
		object_key(self.kind, &self.id)
	}
}

/// An object's key.
fn object_key(kind: Kind, id: &ObjectId) -> String {
	format!("{}\u{1f}{}\u{1f}{}", id.schema, kind.code(), id.name)
}

/// A section's key.
fn section_key(schema: &str, kind: Kind) -> String {
	format!("{schema}\u{1f}#{}", kind.code())
}

/// The objects of `objects` (schema `schema`), by kind then name.
fn listed(schema: &str, objects: &Objects) -> Vec<Object> {
	let id = |name: &str| ObjectId::new(schema, name);
	let mut out = Vec::new();
	for t in objects.tables.values() {
		let fields = t
			.fields
			.iter()
			.map(|f| {
				let mark = if t.is_pk(&f.name) {
					"key"
				} else if t.foreign_key_for(&f.name).is_some() {
					"fk"
				} else {
					""
				};
				(f.name.clone(), f.ty.clone(), f.sql_with("", " "), mark)
			})
			.collect();
		out.push(Object { kind: Kind::Table, id: id(&t.name), sql: t.original_sql.clone(), fields });
	}
	for i in objects.indices.values() {
		let fields = i
			.columns
			.iter()
			.map(|c| {
				let order = c.order.map(|o| o.as_str().to_owned()).unwrap_or_default();
				(c.name_or_expr.clone(), order, c.sql(), "")
			})
			.collect();
		out.push(Object { kind: Kind::Index, id: id(&i.name), sql: i.original_sql.clone(), fields });
	}
	for v in objects.views.values() {
		let fields = v
			.fields
			.iter()
			.map(|f| (f.name.clone(), f.ty.clone(), f.sql_with("", " "), ""))
			.collect();
		out.push(Object { kind: Kind::View, id: id(&v.name), sql: v.original_sql.clone(), fields });
	}
	for t in objects.triggers.values() {
		out.push(Object {
			kind:   Kind::Trigger,
			id:     id(&t.name),
			sql:    t.original_sql.clone(),
			fields: Vec::new(),
		});
	}
	out
}

/// Every schema's objects: `main` first, then `temp`, then attached ones
/// by name; `temp` only when it holds anything (DB4S's Temporary node).
fn every(schema: &Schema) -> Vec<(String, Vec<Object>)> {
	let mut names: Vec<&String> = schema.schemata.keys().collect();
	names.sort_by_key(|n| (n.as_str() != "main", n.as_str() != "temp", n.to_lowercase()));
	names
		.into_iter()
		.map(|n| (n.clone(), listed(n, &schema.schemata[n])))
		.filter(|(n, objects)| n != "temp" || !objects.is_empty())
		.collect()
}

/// `sql` as the area shows it: on one line when the settings remove line
/// breaks.
fn shown_sql(sql: &str, one_line: bool) -> String {
	if one_line {
		sql.split_whitespace().collect::<Vec<_>>().join(" ")
	} else {
		sql.to_owned()
	}
}

/// Lists `schema` into `listing` when anything it shows changed.
#[expect(clippy::too_many_arguments, reason = "one listing's inputs, from two callers")]
fn fill(
	ui: &mut Ui<Tern>,
	listing: &mut Listing,
	schema: &Schema,
	seq: u64,
	one_line: bool,
	id: u64,
	sheet: bool,
	facts: &Facts<'_>,
) {
	let key = Shown { schema: seq, folds: listing.folds, one: one_line, facts: facts.version };
	if listing.shown.as_ref() == Some(&key) {
		return;
	}
	listing.shown = Some(key);
	let list = listing.list;
	ui.clear_children(list);
	listing.rows.clear();
	let schemata = every(schema);
	if schemata.iter().all(|(_, objects)| objects.is_empty()) {
		let r = ui!(ui, list =>
			<div class="sq-empty">
				<span class="sq-ring"><i:database/></span>
				<div class="sq-empty-t">"No tables yet"</div>
				<div class="sq-empty-s">"Create the first one, write CREATE TABLE in Execute SQL, or import a CSV file from the database menu."</div>
				<button ref=create class="btn sm" on:click={move |app: &mut Tern, _| dialogs::edit_table(app, id, None)}>"Create table…"</button>
			</div>
		);
		ui.toggle_class(r.create, "off", sheet);
		forget_missing(listing);
		return;
	}
	for (name, objects) in &schemata {
		let nested = name != "main";
		if nested {
			let key = name.clone();
			let shut = listing.shut.contains(&key);
			let file = facts.files.get(name).cloned().unwrap_or_default();
			let node = schema_row(ui, list, name, &file, shut, id, sheet);
			listing
				.rows
				.push(Row { key, item: Item::Schema(name.clone()), node, sql: file });
			if shut {
				continue;
			}
		}
		for kind in Kind::ALL {
			let of_kind: Vec<&Object> = objects.iter().filter(|o| o.kind == kind).collect();
			let skey = section_key(name, kind);
			let shut = listing.shut.contains(&skey);
			let k = skey;
			let r = ui!(ui, list =>
				<div class="sq-st-sec" role="presentation"
					on:pointerdown={move |app: &mut Tern, ev| section_press(app, id, sheet, &k, ev)}>
					<span class="sq-st-chev"><i:chev-r/></span>
					<span class="lbl">{kind.plural()}</span>
					<span class="n">{of_kind.len().to_string()}</span>
				</div>
			);
			ui.toggle_class(r.root, "none", of_kind.is_empty());
			ui.toggle_class(r.root, "open", !shut);
			ui.toggle_class(r.root, "nested", nested);
			if shut {
				continue;
			}
			for object in of_kind {
				row(ui, listing, object, one_line, id, sheet, nested, facts.counts);
			}
		}
	}
	forget_missing(listing);
	paint(ui, listing);
}

/// Drops selected and current rows that no longer exist.
fn forget_missing(listing: &mut Listing) {
	let keys: HashSet<&String> = listing.rows.iter().map(|r| &r.key).collect();
	listing.picked.retain(|k| keys.contains(k));
	if listing.current.as_ref().is_some_and(|c| !keys.contains(c)) {
		listing.current = None;
	}
}

/// A schema node (`temp`, an attached database).
fn schema_row(
	ui: &mut Ui<Tern>,
	list: NodeId,
	name: &str,
	file: &str,
	shut: bool,
	id: u64,
	sheet: bool,
) -> NodeId {
	let (k, k2) = (name.to_owned(), name.to_owned());
	let label = if name == "temp" {
		String::from("Temporary")
	} else {
		name.to_owned()
	};
	let r = ui!(ui, list =>
		<div class="sq-st-row db" role="treeitem"
			on:pointerdown={move |app: &mut Tern, ev| press(app, id, sheet, &k, ev)}
			on:dblclick={move |app: &mut Tern, _| fold(app, id, sheet, &k2, None)}>
			<span class="sq-st-c name">
				<span class="sq-st-chev"><i:chev-r/></span>
				<span class="sq-st-ic"><i:database/></span>
				<span class="sq-st-n">{label}</span>
			</span>
			<span class="sq-st-c type">"database"</span>
			<span class="sq-st-c sql mono">{file.to_owned()}</span>
		</div>
	);
	ui.toggle_class(r.root, "open", !shut);
	ui.set_attr(r.root, "aria-expanded", if shut { "false" } else { "true" });
	ui.set_attr(
		r.root,
		"title",
		if file.is_empty() {
			name.to_owned()
		} else {
			file.to_owned()
		},
	);
	r.root
}

/// One object's row, and its fields' when unfolded.
#[expect(clippy::too_many_arguments, reason = "a row's inputs from the listing")]
fn row(
	ui: &mut Ui<Tern>,
	listing: &mut Listing,
	object: &Object,
	one_line: bool,
	id: u64,
	sheet: bool,
	nested: bool,
	counts: Option<&Counts>,
) {
	let key = object.key();
	let open = listing.open.contains(&key);
	let foldable = !object.fields.is_empty();
	let list = listing.list;
	let (k, k2) = (key.clone(), key.clone());
	let r = ui!(ui, list =>
		<div class="sq-st-row obj" role="treeitem"
			on:pointerdown={move |app: &mut Tern, ev| press(app, id, sheet, &k, ev)}
			on:dblclick={move |app: &mut Tern, _| fold(app, id, sheet, &k2, None)}>
			<span class="sq-st-c name">
				<span ref=chev class="sq-st-chev"><i:chev-r/></span>
				<span ref=icon class="sq-st-ic"/>
				<span class="sq-st-n">{object.id.name.clone()}</span>
				<span ref=count class="sq-st-count"/>
			</span>
			<span class="sq-st-c type">{object.kind.code()}</span>
			<span class="sq-st-c sql mono">{shown_sql(&object.sql, one_line)}</span>
		</div>
	);
	Component::<Tern>::mount(object.kind.icon(), ui, r.icon);
	ui.add_class(r.root, object.kind.code());
	ui.toggle_class(r.root, "nested", nested);
	ui.toggle_class(r.chev, "off", !foldable);
	ui.toggle_class(r.root, "open", open);
	if foldable {
		ui.set_attr(r.root, "aria-expanded", if open { "true" } else { "false" });
	}
	ui.set_attr(r.root, "title", object.sql.clone());
	match counts {
		Some(c) if object.kind.browsable() && object.id.schema == "main" => {
			match (c.by_name.get(&object.id.name), &c.error, c.pending.is_some()) {
				(Some(n), ..) => ui.set_text(r.count, &n.to_string()),
				(None, Some(e), _) => {
					ui.set_text(r.count, "!");
					ui.add_class(r.count, "bad");
					ui.set_attr(r.count, "title", e.clone());
				},
				(None, None, true) => ui.add_class(r.count, "sk"),
				_ => {},
			}
		},
		_ => ui.add_class(r.count, "off"),
	}
	listing.rows.push(Row {
		key:  key.clone(),
		item: Item::Object(object.kind, object.id.clone()),
		node: r.root,
		sql:  object.sql.clone(),
	});
	if !open {
		return;
	}
	for (name, ty, sql, mark) in &object.fields {
		let fkey = format!("{key}\u{1f}{name}");
		let k = fkey.clone();
		let f = ui!(ui, list =>
			<div class="sq-st-row field" role="treeitem"
				on:pointerdown={move |app: &mut Tern, ev| press(app, id, sheet, &k, ev)}>
				<span class="sq-st-c name"><span ref=mark class="sq-st-mk"/><span class="sq-st-n">{name.clone()}</span></span>
				<span class="sq-st-c type mono">{ty.clone()}</span>
				<span class="sq-st-c sql mono">{sql.clone()}</span>
			</div>
		);
		ui.toggle_class(f.root, "nested", nested);
		match *mark {
			"key" => {
				Component::<Tern>::mount(Icon::Key, ui, f.mark);
				ui.set_attr(f.mark, "title", "Primary key");
			},
			"fk" => {
				Component::<Tern>::mount(Icon::Link, ui, f.mark);
				ui.set_attr(f.mark, "title", "Foreign key");
			},
			_ => {},
		}
		listing.rows.push(Row {
			key:  fkey,
			item: Item::Field(object.kind, object.id.clone(), name.clone()),
			node: f.root,
			sql:  sql.clone(),
		});
	}
}

/// Marks the selected and current rows.
fn paint(ui: &mut Ui<Tern>, listing: &Listing) {
	for r in &listing.rows {
		let sel = listing.picked.contains(&r.key);
		ui.toggle_class(r.node, "sel", sel);
		ui.toggle_class(r.node, "cur", listing.current.as_ref() == Some(&r.key));
		ui.set_attr(r.node, "aria-selected", if sel { "true" } else { "false" });
	}
}

/// Block `id`'s listing (`sheet`: the Schema sheet's).
fn listing_mut(app: &mut Tern, id: u64, sheet: bool) -> Option<&mut Listing> {
	let view = app.stage.sqlite_mut(id)?;
	Some(if sheet {
		&mut view.schema_tree.listing
	} else {
		&mut view.structure.listing
	})
}

/// Block `id`'s listing to read.
fn listing(app: &Tern, id: u64, sheet: bool) -> Option<&Listing> {
	let view = app.stage.sqlite(id)?;
	Some(if sheet {
		&view.schema_tree.listing
	} else {
		&view.structure.listing
	})
}

/// Repaints block `id`'s listing selection after a change.
fn repaint(app: &mut Tern, id: u64, sheet: bool) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.sqlite_mut(id) {
		let listing = if sheet {
			&view.schema_tree.listing
		} else {
			&view.structure.listing
		};
		paint(ui, listing);
		if let Some(node) = listing.current().map(|r| r.node) {
			ui.scroll_into_view(node, stencil_ui::ScrollBlock::Nearest);
		}
	}
	app.render();
}

/// A press on row `key`: selects it (⌘ toggles, ⇧ extends), on its
/// chevron folds it; the secondary button opens its menu; a primary press
/// arms a drag.
fn press(app: &mut Tern, id: u64, sheet: bool, key: &str, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl);
	if ev.button != PointerButton::Primary && !secondary {
		return;
	}
	let chev = app.ui.closest(ev.target, ".sq-st-chev").is_some();
	let sql = app.ui.closest(ev.target, ".sql").is_some();
	let Some(listing) = listing_mut(app, id, sheet) else {
		return;
	};
	if secondary {
		if listing.picked.contains(key) {
			listing.current = Some(key.to_owned());
		} else {
			listing.select(key);
		}
	} else if ev.mods.meta || (ev.mods.ctrl && !cfg!(target_os = "macos")) {
		listing.toggle(key);
	} else if ev.mods.shift {
		listing.extend(key);
	} else {
		let within = listing.picked.contains(key) && listing.picked.len() > 1;
		if within {
			listing.current = Some(key.to_owned());
		} else {
			listing.select(key);
		}
		listing.press =
			Some(Press { at: (ev.x, ev.y), sql, collapse: within.then(|| key.to_owned()) });
	}
	let list = listing.list;
	app.ui.focus(list);
	app.session.focus(id);
	if secondary {
		ev.prevent();
		ev.stop();
		repaint(app, id, sheet);
		open_menu(app, id, sheet, ev.x, ev.y);
		return;
	}
	ev.stop();
	if chev {
		fold(app, id, sheet, key, None);
	} else {
		repaint(app, id, sheet);
	}
}

/// A press on a section's head folds it.
fn section_press(app: &mut Tern, id: u64, sheet: bool, key: &str, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	if let Some(listing) = listing_mut(app, id, sheet) {
		if !listing.shut.remove(key) {
			listing.shut.insert(key.to_owned());
		}
		listing.folds += 1;
		let list = listing.list;
		app.ui.focus(list);
	}
	app.render();
}

/// Folds (`Some(false)`), unfolds (`Some(true)`) or toggles row `key`: an
/// object, or a schema node.
fn fold(app: &mut Tern, id: u64, sheet: bool, key: &str, open: Option<bool>) {
	let Some(listing) = listing_mut(app, id, sheet) else {
		return;
	};
	let Some(item) = listing
		.rows
		.iter()
		.find(|r| r.key == key)
		.map(|r| r.item.clone())
	else {
		return;
	};
	match item {
		Item::Schema(_) => {
			let now = !listing.shut.contains(key);
			if open.unwrap_or(!now) {
				listing.shut.remove(key);
			} else {
				listing.shut.insert(key.to_owned());
			}
		},
		Item::Object(kind, ref oid) | Item::Field(kind, ref oid, _) => {
			let object = object_key(kind, oid);
			let now = listing.open.contains(&object);
			if open.unwrap_or(!now) {
				listing.open.insert(object);
			} else {
				listing.open.remove(&object);
			}
		},
	}
	listing.folds += 1;
	app.render();
}

/// Keys in a listing: ↑↓ Home End move (⇧ extends), ← folds (or goes to
/// the object), → unfolds.
fn key(app: &mut Tern, id: u64, sheet: bool, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
		return;
	}
	let shift = ev.mods.shift;
	let Some(listing) = listing_mut(app, id, sheet) else {
		return;
	};
	if listing.rows.is_empty() {
		return;
	}
	let at = listing
		.current
		.as_ref()
		.and_then(|s| listing.rows.iter().position(|r| &r.key == s));
	let last = listing.rows.len() - 1;
	let to = match key {
		Key::Down => at.map_or(0, |a| (a + 1).min(last)),
		Key::Up => at.map_or(0, |a| a.saturating_sub(1)),
		Key::Home => 0,
		Key::End => last,
		Key::Left | Key::Right => {
			let Some(row) = listing.current() else {
				return;
			};
			ev.prevent();
			if let (Key::Left, Item::Field(kind, oid, _)) = (&key, &row.item) {
				let object = object_key(*kind, oid);
				listing.select(&object);
				repaint(app, id, sheet);
			} else {
				let k = row.key.clone();
				fold(app, id, sheet, &k, Some(key == Key::Right));
			}
			return;
		},
		_ => return,
	};
	let k = listing.rows[to].key.clone();
	if shift {
		listing.extend(&k);
	} else {
		listing.select(&k);
	}
	ev.prevent();
	repaint(app, id, sheet);
}

/// Which listing of block `id` an action acts on (`true`: the Schema
/// sheet's): the one with keyboard focus; from the palette, the area's
/// while it shows, else the sheet's while it shows. Unless `strict` (plain
/// keys: ⏎, ⌫, ⇧F10, which only a focused listing takes), the area's also
/// while it shows and focus is elsewhere in it, off any text field.
fn target_of(app: &Tern, view: &SqliteView, strict: bool) -> Option<bool> {
	let focused = app.ui.focused();
	let inside =
		|node: NodeId| focused.is_some_and(|f| f == node || app.ui.ancestors(f).any(|a| a == node));
	if inside(view.schema_tree.listing.list) {
		return Some(true);
	}
	if inside(view.structure.listing.list) {
		return Some(false);
	}
	let block = super::block_of(&app.session, view.id);
	let area = block.is_some_and(|b| b.area == Area::Structure);
	if crate::view::palette::is_open(app) {
		let sheet = block.is_some_and(|b| b.sheet == Some(crate::session::sqlite::Sheet::Schema));
		return if area {
			Some(false)
		} else {
			sheet.then_some(true)
		};
	}
	// Keys in the other sheets (Edit Cell, Plot) are theirs.
	if strict || inside(view.sheet) {
		return None;
	}
	let typing = focused.is_some_and(|f| {
		app.ui
			.closest(f, "input,textarea,.cm-editor,.ed,.mdl-layer")
			.is_some()
	});
	(area && !typing).then_some(false)
}

/// [`target_of`] for actions with ⌘ keys.
fn target(app: &Tern, view: &SqliteView) -> Option<bool> {
	target_of(app, view, false)
}

/// The current row of the listing an action acts on.
fn current_of(app: &Tern, view: &SqliteView, strict: bool) -> Option<(bool, Item)> {
	let sheet = target_of(app, view, strict)?;
	let listing = if sheet {
		&view.schema_tree.listing
	} else {
		&view.structure.listing
	};
	listing.current().map(|r| (sheet, r.item.clone()))
}

/// Whether the Structure area's `chord` can run.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	if !view.is_open() {
		return false;
	}
	let area = super::block_of(&app.session, view.id).map(|b| b.area) == Some(Area::Structure);
	let strict = matches!(chord, Chord::Browse | Chord::Delete | Chord::Menu);
	let current = current_of(app, view, strict);
	let picked = target(app, view).is_some_and(|sheet| {
		!if sheet {
			&view.schema_tree.listing
		} else {
			&view.structure.listing
		}
		.picked
		.is_empty()
	});
	match chord {
		Chord::Refresh | Chord::RowCounts | Chord::UnfoldAll | Chord::FoldAll => {
			area && target(app, view).is_some()
		},
		Chord::Browse => current.is_some_and(|(_, item)| item.browsable().is_some()),
		Chord::Modify => {
			view.writable() && current.is_some_and(|(_, item)| matches!(item, Item::Object(..)))
		},
		Chord::Delete => {
			view.writable()
				&& current.is_some_and(|(_, item)| match item {
					Item::Schema(name) => name != "temp",
					Item::Object(..) => true,
					Item::Field(..) => false,
				})
		},
		Chord::CopyCreate | Chord::Menu => current.is_some(),
		Chord::CopyName | Chord::CopyDrop => picked,
	}
}

/// Runs the Structure area's `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let sheet = target(app, view).unwrap_or(false);
	match chord {
		Chord::Refresh => refresh(app, id),
		Chord::Browse => browse_current(app, id, sheet),
		Chord::Modify => modify(app, id, sheet),
		Chord::Delete => delete(app, id, sheet),
		Chord::CopyCreate => {
			copy_create(app, id, sheet);
		},
		Chord::CopyName => copy_names(app, id, sheet),
		Chord::CopyDrop => copy_drop(app, id, sheet),
		Chord::Menu => {
			let at = listing(app, id, sheet)
				.and_then(|l| l.current())
				.map(|r| r.node);
			if let Some(node) = at {
				let r = app.ui.rect(node);
				let z = crate::view::zoom::factor(app);
				open_menu(app, id, sheet, r.x + 24.0 * z, r.y + r.h);
			}
		},
		Chord::RowCounts => toggle_counts(app, id),
		Chord::UnfoldAll => fold_all(app, id, true),
		Chord::FoldAll => fold_all(app, id, false),
	}
}

/// Unfolds every table, view and index of the area (`open`), or folds
/// them.
fn fold_all(app: &mut Tern, id: u64, open: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let keys: Vec<String> = every(&view.schema)
		.iter()
		.flat_map(|(_, objects)| objects)
		.filter(|o| !o.fields.is_empty())
		.map(Object::key)
		.collect();
	let listing = &mut view.structure.listing;
	if open {
		listing.open.extend(keys);
		listing.shut.clear();
	} else {
		listing.open.clear();
	}
	listing.folds += 1;
	app.render();
}

/// The current row of block `id`'s listing.
fn current_item(app: &Tern, id: u64, sheet: bool) -> Option<Item> {
	listing(app, id, sheet)?.current().map(|r| r.item.clone())
}

/// Refresh: reads the schema again (DB4S's F5 in the Structure tab).
pub fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.is_open()) {
		view.exec("", Reload::Schema, |_| Ok(String::new()));
		view.structure.counts.at = None;
	}
	app.render();
}

/// Shows or hides the row counts.
fn toggle_counts(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		let c = &mut view.structure.counts;
		c.on = !c.on;
		c.at = None;
		view.structure.facts += 1;
	}
	app.render();
}

/// Browse Table on the current row's table or view.
fn browse_current(app: &mut Tern, id: u64, sheet: bool) {
	if let Some(table) = current_item(app, id, sheet).and_then(|i| i.browsable().cloned()) {
		browse::show_table(app, id, &table);
	}
}

/// Create index: on the selected table when one is, else a blank Edit
/// Index.
fn create_index(app: &mut Tern, id: u64) {
	let table = current_item(app, id, false).and_then(|i| match i.object() {
		Some((Kind::Table, oid)) => Some(oid.clone()),
		_ => None,
	});
	match table {
		Some(table) => dialogs::create_index_on(app, id, table),
		None => dialogs::edit_index(app, id, None),
	}
}

/// Modify on the current row (DB4S `editObject`): Edit Table, Edit Index,
/// or a view's or trigger's SQL in a new Execute tab.
fn modify(app: &mut Tern, id: u64, sheet: bool) {
	let Some((kind, oid)) =
		current_item(app, id, sheet).and_then(|i| i.object().map(|(k, o)| (k, o.clone())))
	else {
		return;
	};
	modify_object(app, id, kind, &oid);
}

/// Modify object `oid` of `kind`.
fn modify_object(app: &mut Tern, id: u64, kind: Kind, oid: &ObjectId) {
	match kind {
		Kind::Table => dialogs::edit_table(app, id, Some(oid.clone())),
		Kind::Index => dialogs::edit_index(app, id, Some(oid.clone())),
		Kind::View | Kind::Trigger => {
			let Some(sql) = object_sql(app, id, kind, oid) else {
				return;
			};
			let title = format!("Edit {} {}", kind.code(), oid.name);
			execute::open_sql(app, id, &title, edit_sql(kind, oid, &sql), false);
		},
	}
}

/// The stored `CREATE` statement of `oid`.
fn object_sql(app: &Tern, id: u64, kind: Kind, oid: &ObjectId) -> Option<String> {
	let view = app.stage.sqlite(id)?;
	let objects = view.schema.schemata.get(&oid.schema)?;
	let sql = match kind {
		Kind::Table => &objects.tables.get(&oid.name)?.original_sql,
		Kind::Index => &objects.indices.get(&oid.name)?.original_sql,
		Kind::View => &objects.views.get(&oid.name)?.original_sql,
		Kind::Trigger => &objects.triggers.get(&oid.name)?.original_sql,
	};
	Some(sql.clone())
}

/// Delete on the current row: asks about the object (or detaching the
/// database) first.
fn delete(app: &mut Tern, id: u64, sheet: bool) {
	match current_item(app, id, sheet) {
		Some(Item::Schema(name)) if name != "temp" => tools::detach(app, id, &name),
		Some(Item::Object(kind, oid)) => ask_delete(app, id, kind, &oid),
		_ => {},
	}
}

/// Asks before deleting `oid` (DB4S's question, the `DROP` it runs, No
/// the default).
pub fn ask_delete(app: &mut Tern, id: u64, kind: Kind, oid: &ObjectId) {
	if !app.stage.sqlite(id).is_some_and(SqliteView::writable) {
		return;
	}
	let consequence = match kind {
		Kind::Table => "All data associated with the table will be lost. ",
		_ => "",
	};
	let drop = format!("DROP {} {};", kind.object_kind().keyword(), oid.qualified());
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(format!("Delete {} {}?", kind.code(), oid.name)),
		message:  format!("Are you sure you want to delete the {} '{}'?", kind.code(), oid.name),
		detail:   Some(format!("{consequence}Undo takes it back until you write changes.\n\n{drop}")),
		buttons:  vec![format!("Delete {}", kind.code()), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	tools::track(app, dialog, id, tools::Asked::Delete(kind, oid.clone()));
}

/// Deletes `oid` (the question was answered).
pub fn drop_object(app: &mut Tern, id: u64, kind: Kind, oid: &ObjectId) {
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) else {
		return;
	};
	let oid = oid.clone();
	tools::run(
		view,
		format!("Deleted {} {}", kind.code(), oid.name),
		format!("Couldn't delete the {}", kind.code()),
		Reload::Schema,
		move |c| {
			// Undo takes the drop back (DB4S only reverts it).
			c.set_savepoint(stencil_sqlite::conn::RESTOREPOINT)?;
			c.set_undo_savepoint()?;
			if let Err(e) = c.drop_object(kind.object_kind(), &oid) {
				c.undo()?;
				return Err(e);
			}
			Ok(format!("DROP {} {}", kind.object_kind().keyword(), oid.sql()))
		},
		tools::Then::Nothing,
	);
	app.render();
}

/// Copies the current row's `CREATE` statement (DB4S Copy Create
/// statement); whether there was one.
fn copy_create(app: &mut Tern, id: u64, sheet: bool) -> bool {
	let Some(text) = listing(app, id, sheet)
		.and_then(|l| l.current())
		.map(|r| r.sql.clone())
	else {
		return false;
	};
	if text.is_empty() {
		return false;
	}
	app.ui.input.copied = Some(text);
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, "Copied the create statement", "");
	true
}

/// Copies the selected rows' names, one per line.
fn copy_names(app: &mut Tern, id: u64, sheet: bool) {
	let Some(names) = listing(app, id, sheet).map(|l| {
		l.picked()
			.iter()
			.map(|r| r.item.name().to_owned())
			.collect::<Vec<_>>()
	}) else {
		return;
	};
	if names.is_empty() {
		return;
	}
	app.ui.input.copied = Some(names.join("\n"));
	let what = if names.len() == 1 {
		String::from("Copied the name")
	} else {
		format!("Copied {} names", names.len())
	};
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, &what, "");
}

/// Copies the selection as a drop on the SQL editor would insert it (the
/// Schema sheet's Copy, DB4S `DbStructureModel::copy`).
fn copy_drop(app: &mut Tern, id: u64, sheet: bool) {
	let opts = app.session.settings.sqlite.drop;
	let Some(items) = listing(app, id, sheet).map(|l| {
		l.picked()
			.iter()
			.map(|r| r.item.clone())
			.collect::<Vec<_>>()
	}) else {
		return;
	};
	if items.is_empty() {
		return;
	}
	app.ui.input.copied = Some(drop_text(&items, opts));
}

/// ⌘C in block `id`: the Schema sheet copies its selection as a drop
/// would insert it, the area the current `CREATE` statement; whether it
/// copied.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	match target(app, view) {
		Some(true) => {
			copy_drop(app, id, true);
			true
		},
		Some(false) => copy_create(app, id, false),
		None => false,
	}
}

/// Whether the Schema sheet's listing has keyboard focus in block `id`
/// (its ⌘C wins over the shown area's).
pub fn sheet_focused(app: &Tern, id: u64) -> bool {
	app.stage
		.sqlite(id)
		.is_some_and(|view| target(app, view) == Some(true))
}

/// ⌘F in the area: the listing takes focus; whether it took the key.
pub fn find(app: &mut Tern, id: u64) -> bool {
	let Some(list) = app.stage.sqlite(id).map(|v| v.structure.listing.list) else {
		return false;
	};
	app.ui.focus(list);
	true
}

/// The current row's menu at (`x`, `y`).
fn open_menu(app: &mut Tern, id: u64, sheet: bool, x: f32, y: f32) {
	let items = menu_items(app, id, sheet);
	if !items.is_empty() {
		menus::open_at(app, x, y, items);
	}
}

/// A menu row running structure `chord` in block `id`.
fn item(label: impl Into<String>, icon: Option<Icon>, chord: Option<Chord>) -> MenuItem<Tern> {
	let mut item = MenuItem::new(label);
	if let Some(icon) = icon {
		item = item.lead(icon);
	}
	if let Some(chord) = chord {
		item = item.sub(caps(SqliteChord::Structure(chord)));
	}
	item
}

/// The context menu of the current row (DB4S's tree menu; the Schema
/// sheet adds Copy and the Clipboard/Drop options).
fn menu_items(app: &Tern, id: u64, sheet: bool) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.sqlite(id) else {
		return Vec::new();
	};
	let writable = view.writable();
	let current = current_item(app, id, sheet);
	let mut items = Vec::new();
	match &current {
		Some(Item::Schema(name)) => {
			let n = name.clone();
			items.push(
				item("Detach database…", Some(Icon::FolderMinus), Some(Chord::Delete))
					.disabled(name == "temp" || !view.is_open())
					.on_click(move |app: &mut Tern| tools::detach(app, id, &n)),
			);
		},
		Some(Item::Object(kind, oid) | Item::Field(kind, oid, _)) => {
			let (kind, oid) = (*kind, oid.clone());
			if kind.browsable() {
				let o = oid.clone();
				items.push(
					item(format!("Browse {}", kind.code()), Some(Icon::Grid), Some(Chord::Browse))
						.on_click(move |app: &mut Tern| browse::show_table(app, id, &o)),
				);
			}
			let o = oid.clone();
			let modify = match kind {
				Kind::Table => "Modify table…",
				Kind::Index => "Modify index…",
				Kind::View => "Edit view in SQL…",
				Kind::Trigger => "Edit trigger in SQL…",
			};
			items.push(
				item(modify, Some(Icon::Pen), Some(Chord::Modify))
					.disabled(!writable)
					.on_click(move |app: &mut Tern| modify_object(app, id, kind, &o)),
			);
			if kind == Kind::Table {
				let o = oid.clone();
				items.push(
					item("Create index…", Some(Icon::Key), None)
						.disabled(!writable)
						.on_click(move |app: &mut Tern| dialogs::create_index_on(app, id, o.clone())),
				);
			}
			let o = oid;
			items.push(
				item(format!("Delete {}…", kind.code()), Some(Icon::Trash), Some(Chord::Delete))
					.danger()
					.disabled(!writable)
					.on_click(move |app: &mut Tern| ask_delete(app, id, kind, &o)),
			);
		},
		None => {},
	}
	if current.is_some() {
		items.push(MenuItem::separator());
		items.push(
			// In the sheet ⌘C copies as a drop would (its Copy row).
			item("Copy create statement", Some(Icon::Copy), (!sheet).then_some(Chord::CopyCreate))
				.on_click(move |app: &mut Tern| {
					copy_create(app, id, sheet);
				}),
		);
		items.push(
			item("Copy name", None, Some(Chord::CopyName))
				.on_click(move |app: &mut Tern| copy_names(app, id, sheet)),
		);
	}
	if let Some(oid) = current.as_ref().and_then(Item::browsable).cloned() {
		items.push(MenuItem::separator());
		let o = oid.clone();
		items.push(
			MenuItem::new("Export as CSV file…")
				.lead(Icon::Download)
				.on_click(move |app: &mut Tern| {
					dialogs::export_data(app, id, dialogs::DataKind::Csv, vec![o.clone()]);
				}),
		);
		items.push(MenuItem::new("Export as JSON file…").on_click(move |app: &mut Tern| {
			dialogs::export_data(app, id, dialogs::DataKind::Json, vec![oid.clone()]);
		}));
	}
	if sheet {
		if !items.is_empty() {
			items.push(MenuItem::separator());
		}
		if current.is_some() {
			items.push(
				item("Copy", Some(Icon::Clipboard), Some(Chord::CopyCreate))
					.on_click(move |app: &mut Tern| copy_drop(app, id, true)),
			);
		}
		items.push(MenuItem::submenu("Clipboard and drop options", tools::drop_items(app)));
	}
	items
}

/// Past the threshold, an armed press starts a drag of the selection:
/// names (or a `SELECT`/`INSERT`) from the name column, statements (and a
/// table's rows) from the Schema column.
fn drag_move(app: &mut Tern, id: u64, sheet: bool, ev: &Event) {
	let Some(listing) = listing_mut(app, id, sheet) else {
		return;
	};
	let Some(press) = &listing.press else {
		return;
	};
	if (ev.x - press.at.0).hypot(ev.y - press.at.1) < DRAG_THRESHOLD {
		return;
	}
	let sql = press.sql;
	listing.press = None;
	let items: Vec<(Item, String)> = listing
		.picked()
		.iter()
		.map(|r| (r.item.clone(), r.sql.clone()))
		.collect();
	if items.is_empty() {
		return;
	}
	let text = if sql && items.iter().any(|(i, _)| matches!(i, Item::Object(..))) {
		statements(app, id, &items)
	} else {
		let items: Vec<Item> = items.into_iter().map(|(i, _)| i).collect();
		drop_text(&items, app.session.settings.sqlite.drop)
	};
	if let Some(listing) = listing_mut(app, id, sheet) {
		listing.dragging = true;
	}
	app.ui
		.start_drag(DragData { text: Some(text), ..DragData::default() }, None, DragOps::COPY);
}

/// The statements a drag from the Schema column carries (DB4S's SQL-column
/// mime data): each object's `CREATE` statement, and after a table's its
/// rows as `INSERT`s, read now.
fn statements(app: &Tern, id: u64, items: &[(Item, String)]) -> String {
	let Some(db) = app.stage.sqlite(id).and_then(|v| v.db.as_ref()) else {
		return String::new();
	};
	let mut out = String::new();
	for (item, sql) in items {
		let Item::Object(kind, oid) = item else {
			continue;
		};
		out.push_str(sql);
		out.push_str(";\n");
		if *kind != Kind::Table {
			continue;
		}
		let select = format!("SELECT * FROM {};", oid.sql());
		let rows = db
			.call(move |c| c.fetch_all(&select, None))
			.wait()
			.and_then(Result::ok);
		for row in rows.map(|r| r.rows).unwrap_or_default() {
			let values: Vec<String> = row.iter().map(ident::literal).collect();
			writeln!(out, "INSERT INTO {} VALUES({});", oid.sql(), values.join(",")).ok();
		}
	}
	out
}

/// A drag over the listing: text from elsewhere (not this block's own
/// rows, not files) can drop when the database is writable.
fn drop_over(app: &mut Tern, id: u64, sheet: bool, ev: &mut Event) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let own = view.structure.listing.dragging || view.schema_tree.listing.dragging;
	if !ev.kinds.text || ev.kinds.files > 0 || own || !view.writable() {
		return;
	}
	ev.set_drop_operation(Some(DropOp::Copy));
	let list = if sheet {
		view.schema_tree.listing.list
	} else {
		view.structure.listing.list
	};
	app.ui.add_class(list, "drop");
}

/// Text dropped onto the listing runs as SQL in the block's savepoints
/// (DB4S copying tables between databases).
fn dropped(app: &mut Tern, id: u64, sheet: bool, ev: &mut Event) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let list = if sheet {
		view.schema_tree.listing.list
	} else {
		view.structure.listing.list
	};
	app.ui.remove_class(list, "drop");
	let Some(text) = ev
		.data
		.as_ref()
		.and_then(|d| d.text.clone())
		.filter(|t| !t.trim().is_empty())
	else {
		return;
	};
	ev.prevent();
	run_dropped(app, id, text);
}

/// Runs dropped SQL `text` on block `id`.
fn run_dropped(app: &mut Tern, id: u64, text: String) {
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) else {
		return;
	};
	tools::run(
		view,
		String::from("Ran the dropped SQL"),
		String::from("Couldn't run the dropped SQL"),
		Reload::Schema,
		move |c| {
			c.set_savepoint(stencil_sqlite::conn::RESTOREPOINT)?;
			c.set_undo_savepoint()?;
			// A failing statement takes the ones before it back (DB4S rolls
			// a failed multi-statement run back).
			if let Err(e) = c.execute(&text, Source::User) {
				c.undo()?;
				return Err(e);
			}
			Ok(String::new())
		},
		tools::Then::Nothing,
	);
	app.render();
}

/// The area's `state`: the objects by kind, what is unfolded and selected,
/// the toolbar's labels and the row counts.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let objects: Vec<serde_json::Value> = every(&view.schema)
		.iter()
		.flat_map(|(_, objects)| objects)
		.map(|o| {
			serde_json::json!({ "schema": o.id.schema, "kind": o.kind.code(), "name": o.id.name, "fields": o.fields.len() })
		})
		.collect();
	let listed = |l: &Listing| {
		let mut open: Vec<String> = l.open.iter().map(|k| k.replace('\u{1f}', ".")).collect();
		open.sort();
		let mut shut: Vec<String> = l.shut.iter().map(|k| k.replace('\u{1f}', ".")).collect();
		shut.sort();
		serde_json::json!({
			"open": open,
			"shut": shut,
			"selected": l.current().map(|r| r.item.spelled()),
			"picked": l.picked().iter().map(|r| r.item.spelled()).collect::<Vec<_>>(),
			"rows": l.rows.len(),
		})
	};
	let s = &view.structure;
	let mut counts: Vec<(&String, &u64)> = s.counts.by_name.iter().collect();
	counts.sort();
	serde_json::json!({
		"objects": objects,
		"area": listed(&s.listing),
		"sheet": listed(&view.schema_tree.listing),
		"open": listed(&s.listing)["open"],
		"selected": s.listing.current().map(|r| r.item.spelled()),
		"rows": s.listing.rows.len(),
		"counts": { "on": s.counts.on, "error": s.counts.error, "rows": counts.into_iter().map(|(k, v)| serde_json::json!([k, v])).collect::<Vec<_>>() },
		"files": s.files,
		"tools": tools::state(view),
	})
}

/// A `sqlite structure …` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `sqlite structure open NAME`: unfold object `NAME` (any kind, `main`
	/// first) or schema node `NAME`.
	Open(String),
	/// `sqlite structure fold NAME`: fold it.
	Fold(String),
	/// `sqlite structure select NAME[/FIELD]`: select that row alone (in
	/// the area; `sheet select …` in the Schema sheet).
	Select {
		/// The Schema sheet's listing.
		sheet: bool,
		/// The row.
		name:  String,
	},
	/// `sqlite structure pick NAME[/FIELD]`: add the row to the selection
	/// (⌘-press).
	Pick {
		/// The Schema sheet's listing.
		sheet: bool,
		/// The row.
		name:  String,
	},
	/// `sqlite structure menu [sheet]`: the current row's context menu.
	Menu(bool),
	/// `sqlite structure
	/// browse|modify|delete|copy-create|copy-name|copy-drop|refresh|counts|unfold-all|fold-all`:
	/// run that action as its keys would (the area's listing, or the sheet's
	/// after `sheet`).
	Chord(Chord, bool),
	/// `sqlite structure drop-sql "SQL"`: drop text onto the listing (runs
	/// it).
	DropSql(String),
}

/// World spellings of the structure chords.
const CHORDS: [(&str, Chord); 11] = [
	("browse", Chord::Browse),
	("modify", Chord::Modify),
	("delete", Chord::Delete),
	("copy-create", Chord::CopyCreate),
	("copy-name", Chord::CopyName),
	("copy-drop", Chord::CopyDrop),
	("refresh", Chord::Refresh),
	("counts", Chord::RowCounts),
	("unfold-all", Chord::UnfoldAll),
	("fold-all", Chord::FoldAll),
	("menu-key", Chord::Menu),
];

impl Script {
	/// Parses the words after `sqlite structure`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let (sheet, words) = match words.first() {
			Some(&"sheet") => (true, &words[1..]),
			_ => (false, words),
		};
		let rest = || words[1..].join(" ").trim_matches('"').to_owned();
		let named = words.len() > 1;
		match words.first().copied() {
			Some("open") if named => Ok(Self::Open(rest())),
			Some("fold") if named => Ok(Self::Fold(rest())),
			Some("select") if named => Ok(Self::Select { sheet, name: rest() }),
			Some("pick") if named => Ok(Self::Pick { sheet, name: rest() }),
			Some("menu") => Ok(Self::Menu(sheet)),
			Some("drop-sql") if named => Ok(Self::DropSql(rest())),
			Some(word) => CHORDS
				.iter()
				.find(|(w, _)| *w == word)
				.map(|&(_, c)| Self::Chord(c, sheet))
				.ok_or_else(|| format!("unknown command: sqlite structure {}", words.join(" "))),
			None => Err(String::from(
				"sqlite structure takes open|fold|select|pick NAME, menu, drop-sql SQL, or browse, \
				 modify, delete, copy-create, copy-name, copy-drop, refresh, counts, unfold-all, \
				 fold-all, menu-key (after `sheet` for the Schema sheet)",
			)),
		}
	}

	/// Runs it on block `id`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let find = |app: &Tern, sheet: bool, name: &str| -> Result<String, CommandError> {
			let (object, field) = match name.split_once('/') {
				Some((o, f)) => (o, Some(f)),
				None => (name, None),
			};
			listing(app, id, sheet)
				.and_then(|l| {
					l.rows.iter().find(|r| match (&r.item, field) {
						(Item::Schema(s), None) => s == object,
						(Item::Object(_, oid), None) => oid.name == object || oid.to_string() == object,
						(Item::Field(_, oid, f), Some(want)) => {
							(oid.name == object || oid.to_string() == object) && f == want
						},
						_ => false,
					})
				})
				.map(|r| r.key.clone())
				.ok_or_else(|| {
					CommandError::Failed(format!("no row is called {name:?} (unfold its object first)"))
				})
		};
		match self {
			Self::Open(name) | Self::Fold(name) => {
				let key = find(app, false, name)?;
				fold(app, id, false, &key, Some(matches!(self, Self::Open(_))));
			},
			Self::Select { sheet, name } | Self::Pick { sheet, name } => {
				let key = find(app, *sheet, name)?;
				if let Some(l) = listing_mut(app, id, *sheet) {
					if matches!(self, Self::Pick { .. }) {
						l.toggle(&key);
					} else {
						l.select(&key);
					}
					let list = l.list;
					app.ui.focus(list);
				}
				repaint(app, id, *sheet);
			},
			Self::Menu(sheet) => {
				let node = listing(app, id, *sheet)
					.and_then(|l| l.current())
					.map(|r| r.node)
					.ok_or_else(|| CommandError::Failed(String::from("nothing is selected")))?;
				let r = app.ui.rect(node);
				let z = crate::view::zoom::factor(app);
				open_menu(app, id, *sheet, r.x + 120.0 * z, r.y + r.h);
			},
			Self::Chord(chord, sheet) => {
				if *sheet && let Some(list) = listing(app, id, true).map(|l| l.list) {
					app.ui.focus(list);
				}
				let ready = app
					.stage
					.sqlite(id)
					.is_some_and(|v| applies(app, v, *chord));
				if !ready {
					return Err(CommandError::Failed(format!("{} can't run now", chord.label())));
				}
				self::chord(app, id, *chord);
			},
			Self::DropSql(sql) => run_dropped(app, id, sql.clone()),
		}
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let sheet = |s: bool| if s { "sheet " } else { "" };
		match self {
			Self::Open(name) => write!(f, "sqlite structure open {name:?}"),
			Self::Fold(name) => write!(f, "sqlite structure fold {name:?}"),
			Self::Select { sheet: s, name } => {
				write!(f, "sqlite structure {}select {name:?}", sheet(*s))
			},
			Self::Pick { sheet: s, name } => write!(f, "sqlite structure {}pick {name:?}", sheet(*s)),
			Self::Menu(s) => write!(f, "sqlite structure {}menu", sheet(*s)),
			Self::Chord(chord, s) => {
				let word = CHORDS
					.iter()
					.find(|(_, c)| c == chord)
					.map_or("refresh", |(w, _)| w);
				write!(f, "sqlite structure {}{word}", sheet(*s))
			},
			Self::DropSql(sql) => write!(f, "sqlite structure drop-sql {sql:?}"),
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_sqlite::{ident::ObjectId, schema::Schema};

	use super::{Item, Kind, Script, drop_text, edit_sql, row_counts_sql};
	use crate::settings::sqlite::DropSettings;

	fn field(schema: &str, table: &str, name: &str) -> Item {
		Item::Field(Kind::Table, ObjectId::new(schema, table), name.into())
	}

	fn table(schema: &str, name: &str) -> Item {
		Item::Object(Kind::Table, ObjectId::new(schema, name))
	}

	const NAMES: DropSettings = DropSettings {
		select_query: false,
		insert:       false,
		qualified:    false,
		quoted:       true,
	};

	#[test]
	fn fields_of_one_table_drop_as_select_or_insert() {
		let items = [field("main", "t", "a"), field("main", "t", "b")];
		let select = DropSettings { select_query: true, ..NAMES };
		assert_eq!(drop_text(&items, select), "SELECT \"a\", \"b\" FROM \"t\";\n");
		let insert = DropSettings { insert: true, ..NAMES };
		assert_eq!(drop_text(&items, insert), "INSERT INTO \"t\" (\"a\", \"b\") VALUES (?a, ?b);\n");
		assert_eq!(drop_text(&items, NAMES), "\"a\", \"b\"");
	}

	#[test]
	fn a_table_drops_as_select_star_or_default_insert() {
		let items = [table("main", "t")];
		assert_eq!(
			drop_text(&items, DropSettings { select_query: true, ..NAMES }),
			"SELECT * FROM \"t\";"
		);
		assert_eq!(
			drop_text(&items, DropSettings { insert: true, ..NAMES }),
			"INSERT INTO \"t\" DEFAULT VALUES;\n"
		);
		assert_eq!(drop_text(&items, NAMES), "\"t\"");
	}

	#[test]
	fn qualified_names_prefix_attached_schemas_but_not_main() {
		let opts = DropSettings { qualified: true, quoted: false, ..NAMES };
		assert_eq!(
			drop_text(&[field("aux", "t", "a"), field("aux", "t", "b")], opts),
			"aux.t.a, aux.t.b"
		);
		assert_eq!(drop_text(&[field("main", "t", "a")], opts), "t.a");
		let select = DropSettings { select_query: true, ..opts };
		assert_eq!(drop_text(&[field("aux", "t", "a")], select), "SELECT aux.t.a FROM aux.t;\n");
	}

	#[test]
	fn fields_of_two_tables_or_mixed_kinds_drop_as_names() {
		let select = DropSettings { select_query: true, ..NAMES };
		assert_eq!(
			drop_text(&[field("main", "t", "a"), field("main", "u", "b")], select),
			"\"a\", \"b\""
		);
		assert_eq!(drop_text(&[table("main", "t"), field("main", "t", "a")], select), "\"t\".\"a\"");
		let view = Item::Object(Kind::View, ObjectId::main("v"));
		assert_eq!(drop_text(&[view], select), "\"v\"");
	}

	#[test]
	fn a_schema_and_a_table_compose_a_qualified_name() {
		let select = DropSettings { select_query: true, ..NAMES };
		assert_eq!(
			drop_text(&[Item::Schema("aux".into()), table("aux", "t")], select),
			"\"aux\".\"t\""
		);
	}

	#[test]
	fn row_counts_union_every_table_and_view_of_main() {
		assert_eq!(row_counts_sql(&Schema::new()), None);
		let mut c = stencil_sqlite::conn::Conn::new();
		c.open(stencil_sqlite::conn::Target::Memory, &stencil_sqlite::conn::OpenOptions::default())
			.unwrap();
		c.execute(
			"CREATE TABLE b(x); CREATE TABLE \"it's\"(y); CREATE VIEW v AS SELECT 1;",
			stencil_sqlite::conn::Source::User,
		)
		.unwrap();
		let sql = row_counts_sql(c.schema()).unwrap();
		assert_eq!(
			sql,
			"SELECT 'b' AS \"name\", 'table' AS \"type\", COUNT(*) AS \"rows\" FROM \"b\"\nUNION \
			 SELECT 'it''s' AS \"name\", 'table' AS \"type\", COUNT(*) AS \"rows\" FROM \
			 \"it's\"\nUNION SELECT 'v' AS \"name\", 'view' AS \"type\", COUNT(*) AS \"rows\" FROM \
			 \"v\""
		);
		let rows = c.fetch_all(&sql, None).unwrap();
		assert_eq!(rows.rows.len(), 3);
	}

	#[test]
	fn editing_a_view_drops_it_first_and_a_trigger_without_if_exists() {
		let id = ObjectId::main("v");
		assert_eq!(
			edit_sql(Kind::View, &id, "CREATE VIEW v AS SELECT 1"),
			"DROP VIEW IF EXISTS \"main\".\"v\";\nCREATE VIEW v AS SELECT 1;\n"
		);
		assert_eq!(
			edit_sql(
				Kind::Trigger,
				&ObjectId::main("t"),
				"CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END;"
			),
			"DROP TRIGGER \"main\".\"t\";\nCREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END;\n"
		);
	}

	#[test]
	fn scripts_round_trip() {
		for text in [
			"sqlite structure open \"albums\"",
			"sqlite structure sheet select \"albums/title\"",
			"sqlite structure pick \"tracks\"",
			"sqlite structure sheet menu",
			"sqlite structure delete",
			"sqlite structure sheet copy-drop",
			"sqlite structure drop-sql \"CREATE TABLE x(a)\"",
		] {
			let words: Vec<&str> = text.split(' ').skip(2).collect();
			let script = Script::parse(&words).unwrap();
			assert_eq!(script.to_string(), text);
		}
	}
}
