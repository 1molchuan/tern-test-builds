//! The Browse Data area (DB4S's second tab): one table's or view's rows
//! in a grid, filtered and sorted, edited in place.
//!
//! Layout, top to bottom: the Data Browser tabs (once there are two), the
//! toolbar (table picker with ⌃⇞/⌃⇟ to step through tables, Refresh, New
//! Record ▾, Delete, Find, the column tools), the column bar (format
//! toolbar, find column), the find bar, the grid, and the foot (page
//! buttons, the record label `1 – 50 of 3,201`, Go to row, the selection's
//! statistics).
//!
//! Each tab owns a kit [`Grid`] keyed `grid::key(block, Browse, uid)`
//! over a lazy [`model::QueryModel`]; the table's browse settings in the
//! block's project are the truth: when they change, [`sync`] rebuilds
//! the query (sort, filters, formats, pseudo key, encoding) or the grid's
//! layout (widths, hidden, frozen, rowid column). Grid column 0 is the
//! rowid column (hidden unless shown), column `c ≥ 1` is the query's
//! column `c − 1`, as DB4S numbers them in its settings.
//!
//! Modules: [`model`] (the lazy query model, shared with Execute SQL's
//! results), [`edit`] (inline edits, foreign-key and completion lists,
//! NULL, paste and drop writes), [`records`] (new, insert, delete,
//! duplicate), [`clipboard`] (copy and paste formats), [`find`] (find &
//! replace in the grid).

pub mod clipboard;
pub mod columns;
pub mod condformats;
pub mod display;
pub mod edit;
pub mod filters;
pub mod find;
pub mod formats;
pub mod model;
pub mod records;

use std::{
	fmt::{self, Write as _},
	ops::Range,
};

use stencil_icons::Icon;
use stencil_kit::{
	MenuItem, Select, SelectHandle, SelectOption, TextField, ToastLevel,
	grid::{
		Cell, CellKind, CellStyle, EditMode, Grid, GridCtx, GridEvent, GridModel, GridSelection,
		Header, MenuTarget, Pos, SelectMode,
	},
};
use stencil_sqlite::{
	Class, Db, ObjectId, Value,
	conn::EditColumn,
	project::{BrowseSettings, BrowseTab, Project},
	query::Query,
	schema::{Relation, Schema},
};
use stencil_ui::{Component as _, EventKind, NodeId, Ui, css::Length, ui};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use self::model::{Display, QueryModel, RowCount, Source};
use super::{
	SqliteView, cell, dialogs, font_px,
	grid::{GridArea, key},
	plot,
};
use crate::{
	session::{Pane, sqlite::SqliteBlock},
	settings::sqlite::{CellColors, SqliteSettings},
	view::{
		Tern,
		keymap::{self, sqlite::browse::Key as Chord},
		menus,
	},
};

/// One column of the browsed relation as editing needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColumnMeta {
	/// Its name.
	pub name:      String,
	/// How an edit types its text ([`stencil_sqlite::conn::coerce_edit`]).
	pub edit:      Option<EditColumn>,
	/// Its storage class by affinity (numbers right-align).
	pub affinity:  Option<Class>,
	/// A generated column (never written).
	pub generated: bool,
	/// `NOT NULL`.
	pub not_null:  bool,
	/// Part of the primary key.
	pub pk:        bool,
	/// The table and column it references (the FK dropdown and jump).
	pub fk:        Option<(ObjectId, String)>,
}

/// The browsed relation's shape for editing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
	/// Its columns, in query order.
	pub columns:       Vec<ColumnMeta>,
	/// A view (editable only with a pseudo primary key).
	pub is_view:       bool,
	/// Rows can change through it (a table, or a view with a pseudo key).
	pub editable:      bool,
	/// The view's pseudo primary key (empty for tables).
	pub pseudo_pk:     Vec<String>,
	/// The rowid column may show (tables with a rowid).
	pub rowid_allowed: bool,
	/// The single integer primary key that is the rowid (edits to it move
	/// the row's identity).
	pub rowid_alias:   Option<usize>,
}

impl Meta {
	/// Grid column `col`'s metadata (`None` for the rowid column).
	pub fn column(&self, col: usize) -> Option<&ColumnMeta> {
		col.checked_sub(1).and_then(|c| self.columns.get(c))
	}
}

/// What the area's last sync showed, to skip unchanged work.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
	/// The schema version the table picker lists.
	schema:  u64,
	/// The tab titles and the current one.
	tabs:    (Vec<String>, usize),
	/// The record label.
	label:   String,
	/// The statistics line.
	stats:   String,
	/// The state card ("" when the grid shows).
	state:   String,
	/// Buttons' enabled state: new, delete, nav.
	enabled: [bool; 3],
}

/// One Data Browser tab: a table in its own grid.
pub struct Tab {
	/// Its grid slot (stable while the tab lives).
	pub uid:      u32,
	/// The browsed table or view.
	pub table:    ObjectId,
	/// The query its settings build.
	pub query:    Query,
	/// Its rows.
	pub model:    QueryModel,
	/// Its grid.
	pub grid:     Grid,
	/// The browse settings last applied.
	pub settings: BrowseSettings,
	/// The relation's editing shape.
	pub meta:     Meta,
	/// Its conditional and row formats, compiled.
	pub styles:   formats::Styles,
	/// The schema and data versions its rows are from.
	seen:         (u64, u64),
	/// The model version the grid last showed.
	model_seq:    u64,
	/// Columns were fitted on their first look.
	fitted:       bool,
	/// Select this record once it shows (after an insert or a jump).
	focus:        Option<Value>,
	/// The selection the statistics are of.
	stats_sel:    Option<GridSelection>,
	/// The statistics text.
	stats:        String,
	/// The table is gone from the schema.
	missing:      bool,
	/// The cell font (family, pt) last applied to its grid.
	font:         Option<(String, u8)>,
}

/// The Browse Data area.
pub struct BrowseView {
	/// `.sq-area.sq-browse`.
	pub root:           NodeId,
	/// The Data Browser tab strip.
	tabstrip:           NodeId,
	/// The table picker.
	picker:             SelectHandle<Tern, ObjectId>,
	/// New Record.
	new_btn:            NodeId,
	/// Delete Record(s).
	del_btn:            NodeId,
	/// The column tools' slot (`BrowseColumns`' toolbar part).
	pub col_tools:      NodeId,
	/// The column bar under the toolbar (format toolbar, find column).
	pub col_bar:        NodeId,
	/// The column tools (filters, sorting, columns, formats).
	pub columns:        columns::ColumnsView,
	/// The find & replace bar.
	pub(crate) find:    find::FindBar,
	/// Where the tabs' grids live.
	body:               NodeId,
	/// The state card over the grid (empty, error).
	state:              NodeId,
	/// The record label.
	label:              NodeId,
	/// The page buttons: first, previous, next, last.
	nav:                [NodeId; 4],
	/// Go to row.
	goto:               stencil_kit::FieldHandle,
	/// The selection statistics.
	stats:              NodeId,
	/// The tabs, parallel to the project's browse tabs.
	pub tabs:           Vec<Tab>,
	/// The current tab.
	pub current:        usize,
	/// The next tab uid.
	next_uid:           u32,
	/// How cells read.
	pub display:        Display,
	/// Cell colors from the settings: regular, NULL, binary, formatted.
	colors:             [Option<CellStyle>; 4],
	/// The complete threshold (statistics and completion lists).
	threshold:          usize,
	/// Record jobs in flight.
	pub(crate) jobs:    Vec<records::Job>,
	/// The internal copy buffer: the text written with it, and the values.
	pub(crate) clip:    Option<clipboard::Clip>,
	/// The inline editor's extras (FK list, completion).
	pub(crate) editing: Option<edit::Editing>,
	/// Editor fields whose keys are wired already.
	pub(crate) wired:   Vec<NodeId>,
	/// Rows adjust to their contents (taller, wrapped).
	adjust_rows:        bool,
	/// The rename dialog.
	rename:             Option<(stencil_kit::DialogHandle, stencil_kit::FieldHandle)>,
	/// What the chrome last showed.
	shown:              Shown,
}

impl BrowseView {
	/// Whether it waits for a job of its own (pages, counts, records).
	pub fn busy(&self) -> bool {
		!self.jobs.is_empty()
			|| self.find.busy()
			|| self.columns.busy()
			|| self.tabs.iter().any(|t| t.model.busy() || t.styles.busy())
	}

	/// The current tab.
	pub fn tab(&self) -> Option<&Tab> {
		self.tabs.get(self.current)
	}

	/// The current tab, mutably.
	pub fn tab_mut(&mut self) -> Option<&mut Tab> {
		self.tabs.get_mut(self.current)
	}
}

/// Block view `view`'s current Browse Data tab.
pub fn tab(view: &SqliteView) -> Option<&Tab> {
	view.browse.tab()
}

/// Block view `view`'s current Browse Data tab, mutably.
pub fn tab_mut(view: &mut SqliteView) -> Option<&mut Tab> {
	view.browse.tab_mut()
}

/// A chord's tooltip: its label and keys (`Refresh  F5`).
fn title(chord: Chord) -> String {
	let caps = keymap::shown_caps(&keymap::Action::Sqlite(keymap::SqliteChord::Browse(chord)));
	if caps.is_empty() {
		chord.label().to_owned()
	} else {
		format!("{}  {}", chord.label(), caps.concat())
	}
}

/// A menu row running `chord` on block `id`, with its keys.
fn chord_item(id: u64, chord: Chord, icon: Option<Icon>, disabled: bool) -> MenuItem<Tern> {
	let caps = keymap::shown_caps(&keymap::Action::Sqlite(keymap::SqliteChord::Browse(chord)));
	let mut item = MenuItem::new(chord.label())
		.sub(keymap::label(&caps))
		.disabled(disabled)
		.on_click(move |app: &mut Tern| run(app, id, chord));
	if let Some(icon) = icon {
		item = item.lead(icon);
	}
	item
}

/// Mounts block `id`'s Browse Data area into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> BrowseView {
	let r = ui!(ui, parent =>
		<section class="sq-area sq-browse" aria-label="Browse Data">
			<div ref=tabstrip class="sq-br-tabs" role="tablist" aria-label="Data browsers"/>
			<div ref=bar class="sq-br-bar" role="toolbar" aria-label="Browse Data">
				<span ref=picker class="sq-br-picker"/>
				<button ref=refresh class="icon-btn sq-hb" aria-label="Refresh"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::Refresh)}><i:repeat/></button>
				<button ref=add_tab class="icon-btn sq-hb" aria-label="New data browser"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::NewTab)}><i:plus/></button>
				<span class="sq-div"/>
				<button ref=new_btn class="btn sm quiet sq-br-new"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::NewRecord)}>
					<i:file-plus/><span class="lbl">"New Record"</span>
				</button>
				<button ref=new_more class="icon-btn sq-hb sq-br-more" aria-label="New record options"
					on:click={move |app: &mut Tern, ev| records::new_menu(app, id, ev.target)}><i:chev/></button>
				<button ref=del_btn class="icon-btn sq-hb" aria-label="Delete records"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::DeleteRecords)}><i:trash/></button>
				<span class="sq-div"/>
				<button ref=find_btn class="icon-btn sq-hb" aria-label="Find"
					on:click={move |app: &mut Tern, _| find::open(app, id, false)}><i:search/></button>
				<button ref=replace_btn class="icon-btn sq-hb" aria-label="Find and replace"
					on:click={move |app: &mut Tern, _| find::open(app, id, true)}><i:swap/></button>
				<span ref=col_tools class="sq-br-coltools"/>
			</div>
			<div ref=col_bar class="sq-br-colbar"/>
			<div ref=find class="sq-br-find" hidden=true/>
			<div ref=body class="sq-br-body">
				<div ref=state class="sq-br-state"/>
			</div>
			<div class="sq-br-foot">
				<button ref=first class="icon-btn sq-hb sm" aria-label="First page"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::FirstPage)}><i:rewind/></button>
				<button ref=prev class="icon-btn sq-hb sm" aria-label="Previous page"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::PreviousPage)}><i:back/></button>
				<span ref=label class="sq-br-label mono" aria-live="polite"/>
				<button ref=next class="icon-btn sq-hb sm" aria-label="Next page"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::NextPage)}><i:chev-r/></button>
				<button ref=last class="icon-btn sq-hb sm" aria-label="Last page"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::LastPage)}><i:frame-next/></button>
				<span ref=goto class="sq-br-goto"/>
				<span class="sq-sp"/>
				<span ref=stats class="sq-br-stats mono"/>
			</div>
		</section>
	);
	for (node, chord) in [
		(r.refresh, Chord::Refresh),
		(r.add_tab, Chord::NewTab),
		(r.new_btn, Chord::NewRecord),
		(r.del_btn, Chord::DeleteRecords),
		(r.find_btn, Chord::Find),
		(r.replace_btn, Chord::Replace),
		(r.first, Chord::FirstPage),
		(r.prev, Chord::PreviousPage),
		(r.next, Chord::NextPage),
		(r.last, Chord::LastPage),
	] {
		ui.set_attr(node, "title", title(chord));
	}
	ui.set_attr(r.new_more, "title", "New Record · Insert Values…");
	let picker = Select::<Tern, ObjectId>::default()
		.placeholder("Pick a table")
		.label("Table")
		.sm(true)
		.on_change(move |app: &mut Tern, table: &ObjectId| show_table(app, id, table))
		.mount(ui, r.picker);
	ui.set_attr(picker.root(), "title", format!("{}  ⌃⇞ ⌃⇟", "Table or view to browse"));
	let goto = TextField::<Tern>::default()
		.placeholder("Go to row")
		.sm(true)
		.mono(true)
		.on_commit(move |app: &mut Tern, text: &str| goto_text(app, id, text))
		.mount(ui, r.goto);
	ui.set_attr(goto.input, "aria-label", "Go to row");
	ui.set_attr(goto.input, "spellcheck", "false");
	let find = find::mount(ui, r.find, id);
	stencil_kit::focus::roving(ui, r.tabstrip, stencil_kit::focus::Axis::Row);
	BrowseView {
		root: r.root,
		tabstrip: r.tabstrip,
		picker,
		new_btn: r.new_btn,
		del_btn: r.del_btn,
		col_tools: r.col_tools,
		col_bar: r.col_bar,
		columns: columns::mount(ui, r.col_tools, r.col_bar, id),
		find,
		body: r.body,
		state: r.state,
		label: r.label,
		nav: [r.first, r.prev, r.next, r.last],
		goto,
		stats: r.stats,
		tabs: Vec::new(),
		current: 0,
		next_uid: 0,
		display: Display::default(),
		colors: [None, None, None, None],
		threshold: 1000,
		jobs: Vec::new(),
		clip: None,
		editing: None,
		wired: Vec::new(),
		adjust_rows: false,
		rename: None,
		shown: Shown::default(),
	}
}

/// The LIKE escape the settings ask for (DB4S `filter_escape`).
pub fn escape(settings: &SqliteSettings) -> Option<char> {
	settings.filter_escape.chars().next()
}

/// A settings color pair as a cell style (`None`: the theme's).
fn style_of(colors: &CellColors) -> Option<CellStyle> {
	let parse = |c: &Option<String>| {
		c.as_deref()
			.and_then(stencil_ui::color::Rgba8::parse_hex)
			.map(stencil_ui::color::Rgba::from)
	};
	let (fg, bg) = (parse(&colors.fg), parse(&colors.bg));
	(fg.is_some() || bg.is_some()).then(|| CellStyle { fg, bg, ..CellStyle::default() })
}

/// The tabs the project asks for: its browse tabs, or one showing the
/// first table (a database opened without a project).
fn wanted(project: &Project, schema: &Schema) -> Vec<BrowseTab> {
	if project.browse_tabs.is_empty() {
		schema
			.browsables()
			.into_iter()
			.next()
			.map(|table| BrowseTab {
				title: table.to_string(),
				custom_title: false,
				dock_id: 1,
				table,
			})
			.into_iter()
			.collect()
	} else {
		project.browse_tabs.clone()
	}
}

/// The query and editing shape of `table` under `settings`; filter
/// operands are encoded through `encoding` (the table's text encoding).
fn build(
	schema: &Schema,
	table: &ObjectId,
	settings: &BrowseSettings,
	escape: Option<char>,
	encoding: Option<&'static encoding_rs::Encoding>,
) -> Option<(Query, Meta)> {
	let relation = schema.relation(table)?;
	let mut query = Query::for_relation(table.clone(), relation);
	query.apply_settings(settings, escape, encoding);
	let meta = meta_of(schema, table, relation, &query);
	Some((query, meta))
}

/// The editing shape of `relation` browsed through `query`.
fn meta_of(schema: &Schema, table: &ObjectId, relation: Relation<'_>, query: &Query) -> Meta {
	let as_table = relation.as_table();
	let class_of = |f: &stencil_sqlite::schema::Field| {
		if f.is_integer() {
			Some(Class::Integer)
		} else if f.is_real() || f.is_numeric() {
			Some(Class::Real)
		} else {
			None
		}
	};
	let columns = relation
		.fields()
		.iter()
		.map(|f| {
			let fk = as_table.and_then(|t| t.foreign_key_for(&f.name)).map(|fk| {
				let target = ObjectId::new(table.schema.clone(), fk.table.clone());
				let column = fk.target_columns.first().cloned().unwrap_or_else(|| {
					schema
						.table(&target)
						.and_then(|t| {
							t.primary_key_columns()
								.first()
								.map(|c| c.name_or_expr.clone())
						})
						.unwrap_or_else(|| String::from("rowid"))
				});
				(target, column)
			});
			ColumnMeta {
				name: f.name.clone(),
				edit: Some(match as_table {
					Some(t) => EditColumn::of(t, f),
					None => {
						EditColumn { class: class_of(f).unwrap_or(Class::Text), integer_pk: false }
					},
				}),
				affinity: class_of(f),
				generated: f.generated.is_some(),
				not_null: f.is_not_null(),
				pk: as_table.is_some_and(|t| t.is_pk(&f.name)),
				fk,
			}
		})
		.collect::<Vec<_>>();
	let rowid_alias =
		as_table
			.filter(|t| !t.without_rowid)
			.and_then(|t| match t.primary_key_columns() {
				[one] if !one.is_expr => {
					let i = t.field_index(&one.name_or_expr)?;
					t.fields[i].is_integer().then_some(i)
				},
				_ => None,
			});
	Meta {
		columns,
		is_view: relation.is_view(),
		// Virtual tables are editable as SQLite lets them be (a read-only
		// module refuses with its own message), as in DB4S.
		editable: query.is_editable(),
		pseudo_pk: if relation.is_view() && query.has_custom_rowid() {
			query.rowid.clone()
		} else {
			Vec::new()
		},
		rowid_allowed: as_table.is_some_and(|t| !t.without_rowid),
		rowid_alias,
	}
}

/// The settings fields that change the query.
fn query_key(s: &BrowseSettings) -> impl PartialEq + '_ {
	(&s.sort, &s.filters, &s.global_filters, &s.display_formats, &s.unlock_view_pk, &s.encoding)
}

/// The settings fields that change the grid's layout.
fn layout_key(s: &BrowseSettings) -> impl PartialEq + '_ {
	(&s.column_widths, &s.hidden_columns, s.show_rowid, s.frozen_columns)
}

/// A table's text encoding (DB4S `setEncoding`): its own setting, else
/// the project's default one (`None`: UTF-8 as SQLite stores it).
fn encoding_of(
	settings: &BrowseSettings,
	project: &Project,
) -> Option<&'static encoding_rs::Encoding> {
	let label = if settings.encoding.trim().is_empty() {
		&project.default_encoding
	} else {
		&settings.encoding
	};
	encoding_rs::Encoding::for_label(label.trim().as_bytes())
}

/// The model source `query` pages through: text decodes through the
/// query's encoding ([`encoding_of`]).
fn source_of(query: &Query, meta: &Meta, prefs: &SqliteSettings) -> Source {
	let mut source = Source::new(query.select_sql(true), prefs);
	source.count_sql = Some(query.count_sql());
	source.offset = 1;
	source.encoding = query.encoding;
	source.affinity = meta
		.columns
		.iter()
		.map(|c| {
			if query.formats.contains_key(&c.name) {
				None
			} else {
				c.affinity
			}
		})
		.collect();
	source
}

/// The grid model of one tab, borrowed for a call.
pub(crate) struct Cells<'a> {
	/// The rows.
	pub model:    &'a mut QueryModel,
	/// The query (columns, formats, sort).
	pub query:    &'a Query,
	/// The editing shape.
	pub meta:     &'a Meta,
	/// Conditional and row formats.
	pub styles:   &'a formats::Styles,
	/// How cells read.
	pub display:  &'a Display,
	/// Settings colors: regular, NULL, binary, formatted.
	pub colors:   &'a [Option<CellStyle>; 4],
	/// The connection pages load through.
	pub db:       Option<&'a Db>,
	/// Cells may change (writable, an editable relation, rows counted).
	pub editable: bool,
}

/// What a data cell's look comes from: its kind's settings colors, then
/// its conditional format (shared by the grid and the HTML copy).
pub(crate) struct Look<'a> {
	/// The rows.
	pub model:   &'a QueryModel,
	/// The query (display formats).
	pub query:   &'a Query,
	/// The editing shape.
	pub meta:    &'a Meta,
	/// Conditional and row formats.
	pub styles:  &'a formats::Styles,
	/// How cells read.
	pub display: &'a Display,
	/// Settings colors: regular, NULL, binary, formatted.
	pub colors:  &'a [Option<CellStyle>; 4],
}

impl<'a> Look<'a> {
	/// Grid cell (`row`, `col`) (`col` ≥ 1, a data column) as the grid
	/// paints it.
	pub fn cell(&self, row: usize, col: usize) -> Cell<'a> {
		let mut cell = self.model.cell(self.display, row, col - 1);
		let formatted = self
			.meta
			.column(col)
			.is_some_and(|c| self.query.formats.contains_key(&c.name));
		let tone = match cell.kind {
			CellKind::Loading => return cell,
			CellKind::Null => 1,
			CellKind::Blob => 2,
			_ if formatted => {
				cell.kind = CellKind::Formatted;
				3
			},
			_ => 0,
		};
		if let Some(style) = &self.colors[tone] {
			cell.style = Some(style.clone());
		}
		if !self.styles.is_empty()
			&& let (Some(rowid), Some(value)) =
				(self.model.lead(row, 0), self.model.value(row, col - 1))
			&& let Some(style) = formats::style(self.styles, col, rowid, value, tone == 0 || tone == 3)
		{
			cell.style = Some(style);
		}
		cell
	}
}

impl Cells<'_> {
	/// Whether grid column `col` may be written at all.
	fn column_editable(&self, col: usize) -> bool {
		self.editable
			&& self
				.meta
				.column(col)
				.is_some_and(|c| !c.generated && !self.query.formats.contains_key(&c.name))
	}
}

impl GridModel for Cells<'_> {
	fn rows(&self) -> usize {
		self.model.rows()
	}

	fn columns(&self) -> usize {
		self.meta.columns.len() + 1
	}

	fn header(&self, col: usize) -> Header<'_> {
		let Some(meta) = self.meta.column(col) else {
			return Header::new(self.query.rowid_header()).title("The row's identity");
		};
		let mut header = Header::new(meta.name.as_str());
		if let Some(sort) = columns::header_sort(self.query, col) {
			header = header.sort(sort);
		}
		if meta.pk {
			header = header.underline();
		}
		if let Some((table, column)) = &meta.fk {
			header = header
				.italic()
				.title(format!("References {}({column})\nHold ⌘⇧ and click to jump there", table.name));
		}
		header
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		if col == 0 {
			return match self.model.lead(row, 0) {
				Some(Value::Null) | None if self.model.row(row).is_some() => {
					Cell::new("", CellKind::Null)
				},
				Some(v) => Cell::new(v.text(), CellKind::Number),
				None => Cell::LOADING,
			};
		}
		let look = Look {
			model:   &*self.model,
			query:   self.query,
			meta:    self.meta,
			styles:  self.styles,
			display: self.display,
			colors:  self.colors,
		};
		look.cell(row, col)
	}

	fn need(&mut self, rows: Range<usize>) {
		if let Some(db) = self.db {
			self.model.need(db, rows);
		}
	}

	fn edit_mode(&self, row: usize, col: usize) -> EditMode {
		if !self.column_editable(col) || self.model.row(row).is_none() {
			return EditMode::ReadOnly;
		}
		let data = col - 1;
		let long = self
			.model
			.value(row, data)
			.is_some_and(|v| v.text().chars().nth(self.display.symbol_limit).is_some());
		if self.model.is_binary(row, data) || long {
			EditMode::Custom
		} else {
			EditMode::Text
		}
	}

	fn edit_text(&self, row: usize, col: usize) -> std::borrow::Cow<'_, str> {
		if col == 0 {
			return self
				.model
				.lead(row, 0)
				.map_or(std::borrow::Cow::Borrowed(""), Value::text);
		}
		self.model.edit_text(row, col - 1)
	}

	fn accepts_drop(&self, row: usize, col: usize) -> bool {
		self.column_editable(col) && self.model.row(row).is_some()
	}
}

/// Whether block view `view` lets cells change now (DB4S
/// `enableEditing`): writable, an editable relation, rows counted.
fn editable(view: &SqliteView, tab: &Tab) -> bool {
	view.writable() && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing
}

/// Lends tab `slot`'s grid and model of block `id` to `f`.
pub fn with_grid(app: &mut Tern, id: u64, slot: u32, f: &mut dyn FnMut(GridCtx<'_, Tern>)) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let writable = view.writable();
	let SqliteView { browse, db, .. } = view;
	let BrowseView { tabs, display, colors, .. } = browse;
	let Some(tab) = tabs.iter_mut().find(|t| t.uid == slot) else {
		return;
	};
	let can =
		writable && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing;
	let Tab { grid, model, query, meta, styles, .. } = tab;
	let mut cells =
		Cells { model, query, meta, styles, display, colors, db: db.as_ref(), editable: can };
	f(GridCtx { ui, grid, model: &mut cells });
}

/// Runs `f` with the current tab's grid and model of block `id`.
pub(crate) fn with_current(app: &mut Tern, id: u64, f: &mut dyn FnMut(GridCtx<'_, Tern>)) {
	let Some(uid) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map(|t| t.uid)
	else {
		return;
	};
	with_grid(app, id, uid, f);
}

/// Grid `slot` of block `id` reported `event`.
pub fn grid_event(app: &mut Tern, id: u64, slot: u32, event: GridEvent) {
	if app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map(|t| t.uid)
		!= Some(slot)
	{
		return;
	}
	match event {
		GridEvent::Selection => selection_changed(app, id),
		GridEvent::Commit { row, col, text } => edit::commit(app, id, row, col, &text),
		GridEvent::EditOpened { row, col, input, slot } => {
			edit::opened(app, id, row, col, input, slot);
		},
		GridEvent::EditClosed { .. } => edit::closed(app, id),
		GridEvent::EditRequested { row, col, .. } | GridEvent::Activated { row, col } => {
			open_cell(app, id, row, col);
		},
		GridEvent::Denied { row, col } => edit::denied(app, id, row, col),
		GridEvent::TabPastEnd => records::insert_after_last(app, id),
		GridEvent::Menu { target, x, y } => match target {
			MenuTarget::Cell(p) => cell_menu(app, id, p, x, y),
			MenuTarget::RowHeader(row) => record_menu(app, id, row, x, y),
			MenuTarget::Header(col) => columns::header_menu(app, id, Some(col), x, y),
			MenuTarget::Corner => columns::header_menu(app, id, None, x, y),
		},
		GridEvent::Drop { row, col, data } => edit::dropped(app, id, row, col, &data),
		GridEvent::ModClick { row, col, .. } => follow_link(app, id, row, col),
		GridEvent::HeaderClick { col, mods } => columns::header_click(app, id, col, mods),
		GridEvent::Resized(widths) => columns::resized(app, id, &widths),
	}
	app.render();
}

/// The current cell of block `id` as Edit Cell takes it.
fn cell_ref(view: &SqliteView) -> Option<cell::CellRef> {
	let tab = view.browse.tab()?;
	let p = tab.grid.current()?;
	let meta = tab.meta.column(p.col)?;
	let row = tab.model.row(p.row)?;
	Some(cell::CellRef {
		source:   cell::Source::Browse,
		table:    Some(tab.table.clone()),
		row:      p.row,
		column:   p.col - 1,
		name:     meta.name.clone(),
		key:      row.first().cloned().unwrap_or_default(),
		value:    tab
			.model
			.value(p.row, p.col - 1)
			.cloned()
			.unwrap_or_default(),
		editable: editable(view, tab)
			&& !meta.generated
			&& !tab.query.formats.contains_key(&meta.name),
	})
}

/// The selection moved: Edit Cell follows the current cell, Plot the
/// selected rows.
fn selection_changed(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let cell = cell_ref(view);
	let rows = view
		.browse
		.tab()
		.and_then(|t| {
			let touched = t.grid.selection().touched_rows();
			Some(touched.first()?.start..touched.last()?.end)
		})
		.unwrap_or(0..0);
	cell::follow(app, id, cell);
	plot::follow_selection(app, id, rows);
}

/// Opens Edit Cell on cell (`row`, `col`) (a double-click, ⌘E, a binary
/// or long value).
fn open_cell(app: &mut Tern, id: u64, row: usize, col: usize) {
	with_current(app, id, &mut |ctx| {
		ctx.grid
			.select(ctx.ui, Pos::new(row, col), SelectMode::Replace);
	});
	if let Some(cell) = app.stage.sqlite(id).and_then(cell_ref) {
		cell::open(app, id, cell);
	}
}

/// Brings the area up to date with the view and its block.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let dark = stencil_kit::Theme::current(ui) == stencil_kit::Theme::Dark;
	let id = view.id;
	let writable = view.writable();
	let browse = &mut view.browse;
	browse.display = Display::of(settings);
	browse.colors = [
		style_of(&settings.regular_colors),
		style_of(&settings.null_colors),
		style_of(&settings.blob_colors),
		style_of(&settings.formatted_colors),
	];
	browse.threshold = usize::try_from(settings.complete_threshold).unwrap_or(usize::MAX);
	let wanted = wanted(&block.project, &view.schema);
	reconcile(ui, browse, &wanted, id);
	browse.current = block
		.project
		.current_browse_tab
		.min(browse.tabs.len().saturating_sub(1));
	let schema = std::sync::Arc::clone(&view.schema);
	let seen = (view.schema_seq, view.data_seq);
	let current = browse.current;
	let escape = escape(settings);
	let adjust = browse.adjust_rows;
	let font = (settings.browse_font.clone(), settings.browse_font_size);
	for (i, tab) in browse.tabs.iter_mut().enumerate() {
		ui.toggle_class(tab.grid.root(), "on", i == current);
		ui.set_attr(tab.grid.root(), "hidden", i != current);
		if tab.font.as_ref() != Some(&font) {
			apply_font(ui, &tab.grid, &font.0, font.1);
			// New metrics: fit the columns without a stored width again.
			if tab.font.is_some() {
				tab.fitted = false;
				tab.model_seq = u64::MAX;
			}
			tab.font = Some(font.clone());
		}
	}
	let row_height = row_height(font.1);
	if let (Some(tab), Some(db)) = (browse.tabs.get_mut(current), view.db.as_ref()) {
		let table_settings = block
			.project
			.settings(&tab.table)
			.cloned()
			.unwrap_or_default();
		let schema_changed = tab.seen.0 != seen.0;
		let fresh = !tab.model.is_started()
			|| schema_changed
			|| query_key(&tab.settings) != query_key(&table_settings);
		if fresh {
			let encoding = encoding_of(&table_settings, &block.project);
			if let Some((query, meta)) = build(&schema, &tab.table, &table_settings, escape, encoding)
			{
				let keep = tab.model.is_started() && tab.query.columns == query.columns;
				let source = source_of(&query, &meta, settings);
				tab.query = query;
				tab.meta = meta;
				tab.missing = false;
				tab.model.start(db, source, keep);
				if !keep {
					tab.fitted = false;
					tab.stats_sel = None;
				}
			} else {
				tab.missing = true;
				tab.model.clear();
			}
			tab.seen = seen;
			tab.styles = formats::Styles::new(&table_settings, escape);
			columns::configure(ui, &mut tab.grid, &table_settings, &tab.query);
			tab.settings = table_settings;
		} else if tab.seen.1 != seen.1 {
			// Data changed (an edit, a script): fetch again, keeping what
			// shows until the new rows land.
			if let Some(source) = tab.model.source().cloned() {
				tab.model.start(db, source, true);
			}
			tab.seen = seen;
		} else if tab.settings != table_settings {
			if layout_key(&tab.settings) != layout_key(&table_settings) {
				columns::configure(ui, &mut tab.grid, &table_settings, &tab.query);
			}
			tab.styles = formats::Styles::new(&table_settings, escape);
			tab.model_seq = u64::MAX;
			tab.settings = table_settings;
		}
		tab.model.follow_up(db);
		tab.model.take_thumbs(ui);
		tab.grid
			.set_row_height(if adjust { row_height * 3.0 } else { row_height });
		tab.grid.set_wrap(ui, adjust && settings.cell_word_wrap);
		let can =
			writable && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing;
		let Tab { grid, model, query, meta, styles, model_seq, fitted, focus, .. } = tab;
		let mut cells = Cells {
			model,
			query,
			meta,
			styles,
			display: &browse.display,
			colors: &browse.colors,
			db: Some(db),
			editable: can,
		};
		if *model_seq != cells.model.seq() || grid.shape() != (cells.rows(), cells.columns()) {
			*model_seq = cells.model.seq();
			grid.refresh(ui, &mut cells);
			if !*fitted && cells.model.rows() > 0 && cells.model.cache().loaded() > 0 {
				*fitted = true;
				let unset: Vec<usize> = (0..cells.columns())
					.filter(|c| !browse_width_set(&block.project, &cells.query.table, *c))
					.collect();
				grid.fit(ui, &mut cells, &unset, Some(stencil_kit::grid::AUTOFIT_CAP));
			}
			if let Some(rowid) = focus.clone()
				&& let Some(row) =
					(0..cells.model.rows()).find(|&r| cells.model.lead(r, 0) == Some(&rowid))
			{
				*focus = None;
				let col = grid.current().map_or(1, |p| p.col.max(1));
				grid.select(ui, Pos::new(row, col), SelectMode::Replace);
				grid.scroll_to(ui, &mut cells, Pos::new(row, col), false);
			}
		} else {
			grid.sync(ui, &mut cells);
		}
		// Conditions painting could not decide go to SQLite.
		styles.resolve(db);
	}
	sync_chrome(ui, view, block);
	columns::sync(ui, view, block, settings, dark);
}

/// Gives `grid`'s cells (text, numbers, blobs alike) the Data Browser font
/// (DB4S `databrowser/font` and `fontsize`): `family` (empty: the kit's
/// own faces, text in the sans and numbers mono) at `points`.
fn apply_font(ui: &mut Ui<Tern>, grid: &Grid, family: &str, points: u8) {
	let family = family.replace(['"', ';', '\\'], "");
	let chosen = !family.trim().is_empty();
	ui.toggle_class(grid.root(), "sq-own-font", chosen);
	if chosen {
		ui.style(grid.root())
			.var("--sq-cell-font", &format!("\"{family}\""));
	}
	ui.style(grid.root())
		.var("--sq-cell-size", Length::Px(font_px(points)));
}

/// The grid's row height for a cell font of `points`: the kit's, or
/// taller when the font needs it.
fn row_height(points: u8) -> f32 {
	stencil_kit::grid::ROW_HEIGHT.max(font_px(points).mul_add(1.3, 8.0).ceil())
}

/// Whether the project stores a width for `table`'s column `col`.
fn browse_width_set(project: &Project, table: &ObjectId, col: usize) -> bool {
	let Ok(col) = i32::try_from(col) else {
		return false;
	};
	project
		.settings(table)
		.is_some_and(|s| s.column_widths.contains_key(&col))
}

/// Makes `browse.tabs` match `wanted` (mounting grids for new tabs,
/// dropping closed ones, following table changes).
fn reconcile(ui: &mut Ui<Tern>, browse: &mut BrowseView, wanted: &[BrowseTab], id: u64) {
	while browse.tabs.len() > wanted.len() {
		if let Some(tab) = browse.tabs.pop() {
			ui.remove(tab.grid.root());
		}
	}
	for (i, want) in wanted.iter().enumerate() {
		if let Some(tab) = browse.tabs.get_mut(i) {
			if tab.table != want.table {
				tab.table = want.table.clone();
				tab.model.clear();
				tab.settings = BrowseSettings::default();
				tab.grid.set_selection(ui, GridSelection::new());
				tab.fitted = false;
			}
			continue;
		}
		let uid = browse.next_uid;
		browse.next_uid += 1;
		let mut grid = Grid::mount::<Tern>(ui, browse.body, key(id, GridArea::Browse, uid));
		grid.set_activate(true);
		ui.add_class(grid.root(), "sq-br-grid");
		ui.set_attr(grid.root(), "aria-label", want.table.to_string());
		ui.on(grid.scroller(), EventKind::Scroll, |app: &mut Tern, _| app.render());
		browse.tabs.push(Tab {
			uid,
			table: want.table.clone(),
			query: Query::default(),
			model: QueryModel::new(),
			grid,
			settings: BrowseSettings::default(),
			meta: Meta::default(),
			styles: formats::Styles::default(),
			seen: (0, 0),
			model_seq: u64::MAX,
			fitted: false,
			focus: None,
			stats_sel: None,
			stats: String::new(),
			missing: false,
			font: None,
		});
	}
}

/// "1 – 50 of 3,201" (DB4S `updateRecordsetLabel`).
fn record_label(tab: &Tab) -> String {
	let visible = tab.grid.visible_rows();
	let rows = tab.model.rows();
	let from = if rows == 0 {
		0
	} else {
		visible.start.min(rows - 1) + 1
	};
	let to = visible.end.min(rows);
	match tab.model.count() {
		RowCount::Unknown => String::from("determining row count…"),
		RowCount::Partial(n) => {
			format!("{} – {} of ≥ {}", thousands(from), thousands(to), thousands(n))
		},
		RowCount::Complete(n) => {
			let mut text = format!("{} – {} of {}", thousands(from), thousands(to), thousands(n));
			if tab.model.clipped() {
				write!(text, " (clipped at {} rows)", thousands(rows)).ok();
			}
			text
		},
	}
}

/// `n` with thousands separators.
pub fn thousands(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// The selection's statistics line (DB4S's status message).
fn stats_text(tab: &Tab, threshold: usize) -> String {
	let sel = tab.grid.selection();
	let hidden = |c: usize| tab.grid.is_hidden(c);
	let Some(picked) = clipboard::pick(sel, hidden) else {
		return String::new();
	};
	let cells = picked.cells();
	if cells <= 1 {
		return String::new();
	}
	let plural = |n: usize, one: &str, many: &str| {
		format!("{} {}", thousands(n), if n == 1 { one } else { many })
	};
	let mut text = format!(
		"{} · {}",
		plural(picked.rows.len(), "row", "rows"),
		plural(picked.cols.len(), "column", "columns")
	);
	if cells < threshold {
		let picked = &picked;
		let values = picked.rows.iter().flat_map(|&r| {
			picked
				.cols
				.iter()
				.filter(move |&&c| picked.contains(r, c))
				.map(move |&c| {
					if c == 0 {
						tab.model.lead(r, 0)
					} else {
						tab.model.value(r, c - 1)
					}
				})
		});
		if let Some(s) = clipboard::stats(values) {
			let n = clipboard::number_text;
			write!(
				text,
				" · Σ {} · avg {} · min {} · max {}",
				n(s.sum),
				n(s.average()),
				n(s.min),
				n(s.max)
			)
			.ok();
		}
	}
	text
}

/// The toolbar, tabs, state card and foot.
fn sync_chrome(ui: &mut Ui<Tern>, view: &mut SqliteView, block: &SqliteBlock) {
	let writable = view.writable();
	let open = view.is_open();
	let schema_seq = view.schema_seq;
	let browse = &mut view.browse;
	if browse.shown.schema != schema_seq || browse.picker.value().is_none() {
		let options: Vec<SelectOption<ObjectId>> = view
			.schema
			.browsables()
			.into_iter()
			.map(|t| {
				let is_view = view.schema.view(&t).is_some();
				let mut option = SelectOption::new(t.clone(), t.name.clone()).icon(if is_view {
					Icon::Eye
				} else {
					Icon::Grid
				});
				if !(t.schema.is_empty() || t.schema == "main") {
					option = option.detail(t.schema);
				}
				option
			})
			.collect();
		browse.picker.set_options(ui, options);
		browse.shown.schema = schema_seq;
	}
	let threshold = browse.threshold;
	let current = browse.current;
	let wanted = wanted(&block.project, &view.schema);
	let titles: Vec<String> = wanted.iter().map(|t| t.title.clone()).collect();
	if browse.shown.tabs != (titles.clone(), current) {
		let had_focus = super::tabs_focused(ui, browse.tabstrip);
		ui.clear_children(browse.tabstrip);
		let id = view.id;
		for (i, title) in titles.iter().enumerate() {
			let r = ui!(ui, browse.tabstrip =>
				<div class="sq-br-tab" role="tab" tabindex="-1"
					on:click={move |app: &mut Tern, _| set_current(app, id, i)}
					on:dblclick={move |app: &mut Tern, _| rename_tab(app, id, i)}
					on:pointerdown={move |app: &mut Tern, ev| {
						if ev.button == stencil_ui::PointerButton::Secondary {
							ev.stop();
							tab_menu(app, id, i, ev.x, ev.y);
						}
					}}>
					<i:grid/><span class="lbl">{title.clone()}</span>
					<button class="sq-br-tab-x" aria-label="Close data browser" title="Close data browser"
						on:click={move |app: &mut Tern, ev| { ev.stop(); close_tab(app, id, i); }}><i:x/></button>
				</div>
			);
			ui.toggle_class(r.root, "on", i == current);
			ui.set_attr(r.root, "aria-selected", if i == current { "true" } else { "false" });
			ui.set_attr(r.root, "title", title.clone());
		}
		super::tabs_rebuilt(ui, browse.tabstrip, had_focus);
		ui.toggle_class(browse.tabstrip, "on", titles.len() > 1);
		browse.shown.tabs = (titles, current);
	}
	let Some(tab) = browse.tabs.get_mut(current) else {
		let state = if view.schema.browsables().is_empty() {
			"empty"
		} else {
			"pick"
		};
		show_state(ui, browse, state, open);
		ui.set_text(browse.label, "");
		return;
	};
	browse.picker.set_value(ui, Some(tab.table.clone()));
	let sel = tab.grid.selection().clone();
	if tab.stats_sel.as_ref() != Some(&sel) || tab.model_seq != tab.model.seq() {
		tab.stats = stats_text(tab, threshold);
		tab.stats_sel = Some(sel);
	}
	let label = record_label(tab);
	let stats = tab.stats.clone();
	let state = if tab.missing {
		"missing"
	} else if let Some(e) = tab.model.error() {
		if e.is_empty() { "" } else { "error" }
	} else if tab.model.count() == RowCount::Complete(0) {
		if tab.settings.filters.is_empty() && tab.settings.global_filters.is_empty() {
			"norows"
		} else {
			"nomatch"
		}
	} else {
		""
	};
	let error = tab.model.error().unwrap_or_default().to_owned();
	let rows_selected = !tab
		.grid
		.selection()
		.full_rows(tab.meta.columns.len() + 1)
		.is_empty();
	let can =
		writable && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing;
	let enabled = [can, can && rows_selected, tab.model.rows() > 0];
	let state_key = format!("{state}\u{1}{error}");
	if browse.shown.state != state_key {
		show_state(ui, browse, state, true);
		if state == "error" {
			ui!(ui, browse.state =>
				<div class="sq-empty sq-br-error">
					<span class="sq-ring bad"><i:warn/></span>
					<div class="sq-empty-t">"SQLite couldn't read the rows"</div>
					<pre class="sq-br-msg mono">{error}</pre>
					<div class="sq-empty-s">"Check the filters and display formats, then refresh (F5)."</div>
				</div>
			);
		}
		browse.shown.state = state_key;
	}
	if browse.shown.label != label {
		ui.set_text(browse.label, &label);
		browse.shown.label = label;
	}
	if browse.shown.stats != stats {
		ui.set_text(browse.stats, &stats);
		ui.toggle_class(browse.stats, "on", !stats.is_empty());
		browse.shown.stats = stats;
	}
	if browse.shown.enabled != enabled {
		set_enabled(ui, browse.new_btn, enabled[0]);
		set_enabled(ui, browse.del_btn, enabled[1]);
		for node in browse.nav {
			set_enabled(ui, node, enabled[2]);
		}
		browse.shown.enabled = enabled;
	}
	find::sync(ui, view);
}

/// Enables or disables a button.
fn set_enabled(ui: &mut Ui<Tern>, node: NodeId, on: bool) {
	if on {
		ui.remove_attr(node, "disabled");
	} else {
		ui.set_attr(node, "disabled", true);
	}
}

/// Fills the state card for `state` ("" hides it).
fn show_state(ui: &mut Ui<Tern>, browse: &BrowseView, state: &str, open: bool) {
	ui.clear_children(browse.state);
	ui.toggle_class(browse.state, "on", !state.is_empty() && open);
	let (icon_title, sub) = match state {
		"empty" => (
			"No tables yet",
			"Create one in Execute SQL with CREATE TABLE, or import a CSV file from the database \
			 menu.",
		),
		"pick" => ("Pick a table to browse", "Its rows show here, ready to filter, sort and edit."),
		"missing" => ("This table is gone", "It was dropped or renamed. Pick another table above."),
		"norows" => ("No rows yet", "Add one with New Record (or press Tab past the last cell)."),
		"nomatch" => ("No rows match the filters", "Clear the filters to see every row."),
		_ => return,
	};
	ui!(ui, browse.state =>
		<div class="sq-empty">
			<span class="sq-ring"><i:grid/></span>
			<div class="sq-empty-t">{icon_title}</div>
			<div class="sq-empty-s">{sub}</div>
		</div>
	);
}

/// Takes block `id`'s landed pages, counts and record jobs; whether any
/// landed.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let mut landed = view.browse.columns.poll();
	let current = view.browse.current;
	let mut follow = false;
	for (i, tab) in view.browse.tabs.iter_mut().enumerate() {
		if tab.model.poll() {
			landed = true;
			follow |= i == current;
		}
		if tab.styles.poll() {
			// SQLite decided conditions: repaint with them.
			tab.model_seq = u64::MAX;
			landed = true;
		}
	}
	landed |= records::poll(app, id);
	landed |= find::poll(app, id);
	if follow {
		let cell = app.stage.sqlite(id).and_then(cell_ref);
		if app
			.stage
			.sqlite(id)
			.is_some_and(|v| v.cell_follows(cell.as_ref()))
		{
			cell::follow(app, id, cell);
		}
	}
	landed
}

impl SqliteView {
	/// Whether Edit Cell shows something other than `cell` (it follows
	/// the grid's current cell after a fetch only when that changed).
	fn cell_follows(&self, cell: Option<&cell::CellRef>) -> bool {
		self.browse.tab().and_then(|t| t.grid.current()).is_some() && cell.is_some()
	}
}

/// Shows `table` in block `id`'s current Data Browser tab (Structure's
/// Browse Table, the table picker).
pub fn show_table(app: &mut Tern, id: u64, table: &ObjectId) {
	ensure_tabs(app, id);
	let table = table.clone();
	app.session.update_sqlite_project(id, |p| {
		let at = p
			.current_browse_tab
			.min(p.browse_tabs.len().saturating_sub(1));
		if let Some(tab) = p.browse_tabs.get_mut(at) {
			tab.table = table.clone();
			if !tab.custom_title {
				tab.title = table.to_string();
			}
		}
	});
	super::show_area(app, id, crate::session::sqlite::Area::Browse);
	focus_grid(app, id);
	app.render();
}

/// Writes the tabs the area shows into the project when it has none yet
/// (the one implied by the first table).
fn ensure_tabs(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let schema = std::sync::Arc::clone(&view.schema);
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite) else {
		return;
	};
	if !block.project.browse_tabs.is_empty() {
		return;
	}
	let tabs = wanted(&block.project, &schema);
	app.session.update_sqlite_project(id, |p| {
		p.browse_tabs = tabs;
		p.current_browse_tab = 0;
	});
}

/// Rebuilds block `id`'s current tab's query from its settings now and
/// fetches again (after a settings change outside the project's notice).
pub fn requery(app: &mut Tern, id: u64) {
	if let Some(tab) = app.stage.sqlite_mut(id).and_then(tab_mut) {
		// As if the schema changed: the next sync builds the query again.
		tab.seen.0 = u64::MAX;
	}
	app.render();
}

/// Makes tab `i` of block `id` current.
pub fn set_current(app: &mut Tern, id: u64, i: usize) {
	ensure_tabs(app, id);
	app.session.update_sqlite_project(id, |p| {
		p.current_browse_tab = i.min(p.browse_tabs.len().saturating_sub(1));
	});
	focus_grid(app, id);
	app.render();
}

/// Opens a new Data Browser tab on `table` (the current tab's table when
/// `None`) in block `id`, with `filter` on a column (a foreign-key jump).
pub fn new_tab(app: &mut Tern, id: u64, table: Option<ObjectId>) {
	ensure_tabs(app, id);
	let current = app.stage.sqlite(id).and_then(tab).map(|t| t.table.clone());
	let first = app
		.stage
		.sqlite(id)
		.and_then(|v| v.schema.browsables().into_iter().next());
	let Some(table) = table.or(current).or(first) else {
		return;
	};
	app.session.update_sqlite_project(id, |p| {
		let dock_id = p.browse_tabs.iter().map(|t| t.dock_id).max().unwrap_or(0) + 1;
		p.browse_tabs.push(BrowseTab {
			title: table.to_string(),
			custom_title: false,
			dock_id,
			table,
		});
		p.current_browse_tab = p.browse_tabs.len() - 1;
	});
	super::show_area(app, id, crate::session::sqlite::Area::Browse);
	focus_grid(app, id);
	app.render();
}

/// Closes Data Browser tab `i` of block `id`; the last one comes back
/// on the first table (DB4S recreates a blank dock).
pub fn close_tab(app: &mut Tern, id: u64, i: usize) {
	ensure_tabs(app, id);
	app.session.update_sqlite_project(id, |p| {
		if i < p.browse_tabs.len() {
			p.browse_tabs.remove(i);
		}
		if p.current_browse_tab >= i && p.current_browse_tab > 0 {
			p.current_browse_tab -= 1;
		}
	});
	app.render();
}

/// Asks for a new title for tab `i` of block `id` (DB4S "Rename Data
/// Browser"); an empty title follows the table again.
pub fn rename_tab(app: &mut Tern, id: u64, i: usize) {
	ensure_tabs(app, id);
	let Some(title) = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project.browse_tabs.get(i))
		.map(|t| t.title.clone())
	else {
		return;
	};
	let Some(scope) = app.stage.sqlite(id).map(|v| v.root) else {
		return;
	};
	let field = std::rc::Rc::new(std::cell::Cell::new(None));
	let slot = std::rc::Rc::clone(&field);
	let handle = stencil_kit::Dialog::<Tern>::new("Rename data browser")
		.subtitle("Leave it empty to follow the table's name.")
		.icon(Icon::Pen)
		.size(stencil_kit::DialogSize::Sm)
		.body(move |ui, body| {
			let f = TextField::<Tern>::default()
				.value(title)
				.label("Title")
				.mount(ui, body);
			ui.set_attr(f.input, "spellcheck", "false");
			slot.set(Some(f));
		})
		.primary("Rename", move |app: &mut Tern| finish_rename(app, id, i))
		.on_close(move |app: &mut Tern| {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.browse.rename = None;
			}
		})
		.open(&mut app.ui, scope);
	if let Some(f) = field.get() {
		f.focus(&mut app.ui);
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.browse.rename = Some((handle, f));
		}
	}
}

/// The rename dialog's Rename.
fn finish_rename(app: &mut Tern, id: u64, i: usize) {
	let Some((handle, field)) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.browse.rename.take())
	else {
		return;
	};
	let text = field.value(&app.ui).trim().to_owned();
	handle.close(&mut app.ui);
	app.session.update_sqlite_project(id, |p| {
		if let Some(tab) = p.browse_tabs.get_mut(i) {
			tab.custom_title = !text.is_empty();
			tab.title = if text.is_empty() {
				tab.table.to_string()
			} else {
				text
			};
		}
	});
	app.render();
}

/// A tab's context menu: New, Rename, Close.
fn tab_menu(app: &mut Tern, id: u64, i: usize, x: f32, y: f32) {
	let items = vec![
		chord_item(id, Chord::NewTab, Some(Icon::Plus), false),
		MenuItem::new("Rename data browser…")
			.lead(Icon::Pen)
			.on_click(move |app: &mut Tern| rename_tab(app, id, i)),
		MenuItem::new("Close data browser")
			.lead(Icon::X)
			.on_click(move |app: &mut Tern| close_tab(app, id, i)),
	];
	menus::open_at(app, x, y, items);
}

/// Steps block `id`'s current tab to the previous (`back`) or next table,
/// wrapping (DB4S ⌃⇞/⌃⇟).
pub fn step_table(app: &mut Tern, id: u64, back: bool) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let all = view.schema.browsables();
	if all.is_empty() {
		return;
	}
	let at = tab(view).and_then(|t| all.iter().position(|o| *o == t.table));
	let next = match (at, back) {
		(None, _) => 0,
		(Some(i), true) => (i + all.len() - 1) % all.len(),
		(Some(i), false) => (i + 1) % all.len(),
	};
	let table = all[next].clone();
	show_table(app, id, &table);
}

/// The kit grid key of block view `view`'s current tab.
pub fn grid_key(view: &SqliteView) -> Option<u64> {
	view
		.browse
		.tab()
		.map(|t| key(view.id, GridArea::Browse, t.uid))
}

/// Focuses block `id`'s current grid.
pub fn focus_grid(app: &mut Tern, id: u64) {
	with_current(app, id, &mut |ctx| ctx.grid.focus(ctx.ui));
}

/// Moves to row `row` (0-based, clamped), selecting it and revealing it.
fn goto_row(app: &mut Tern, id: u64, row: usize) {
	with_current(app, id, &mut |ctx| {
		let rows = ctx.model.rows();
		if rows == 0 {
			return;
		}
		let row = row.min(rows - 1);
		let col = ctx.grid.current().map_or(1, |p| p.col);
		ctx.grid
			.select(ctx.ui, Pos::new(row, col), SelectMode::Replace);
		ctx.grid.select_rows(ctx.ui, row, SelectMode::Replace);
		ctx.grid
			.scroll_to(ctx.ui, ctx.model, Pos::new(row, col), true);
		ctx.grid.focus(ctx.ui);
	});
	selection_changed(app, id);
	app.render();
}

/// Go to row's ⏎: the 1-based row typed.
fn goto_text(app: &mut Tern, id: u64, text: &str) {
	match text.trim().replace(',', "").parse::<usize>() {
		Ok(n) => goto_row(app, id, n.saturating_sub(1)),
		Err(_) => stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Type a row number", text),
	}
}

/// A page step: first, previous, next, last (DB4S navigate*; a page is
/// the rows in view less one).
fn page(app: &mut Tern, id: u64, chord: Chord) {
	let Some(tab) = app.stage.sqlite(id).and_then(tab) else {
		return;
	};
	let visible = tab.grid.visible_rows();
	let page = visible.len().saturating_sub(1).max(1);
	let at = tab.grid.current().map_or(visible.start, |p| p.row);
	let rows = tab.model.rows();
	let row = match chord {
		Chord::FirstPage => 0,
		Chord::PreviousPage => at.saturating_sub(page),
		Chord::NextPage => at + page,
		_ => rows.saturating_sub(1),
	};
	goto_row(app, id, row);
}

/// ⌘⇧-click on cell (`row`, `col`): follows its foreign key into a new
/// tab filtered to the referenced row, or opens its value as a URL or
/// file (DB4S `cellClicked`).
fn follow_link(app: &mut Tern, id: u64, row: usize, col: usize) {
	let Some(tab) = app.stage.sqlite(id).and_then(tab) else {
		return;
	};
	let Some(meta) = tab.meta.column(col) else {
		return;
	};
	let Some(value) = tab.model.value(row, col - 1).cloned() else {
		return;
	};
	if let Some((table, column)) = meta.fk.clone() {
		let filter = match &value {
			Value::Null => String::from("=NULL"),
			v => format!("={}", v.text()),
		};
		app.session.update_sqlite_project(id, |p| {
			p.settings_mut(&table)
				.filters
				.insert(column.clone(), filter.clone());
		});
		new_tab(app, id, Some(table.clone()));
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&format!("Opened {}", table.name),
			&format!("{column} {filter}"),
		);
	} else {
		let text = value.text().trim().to_owned();
		if text.is_empty() {
			return;
		}
		if text.contains("://") || text.starts_with("mailto:") {
			app.system.open_url(text);
		} else {
			let path = std::path::PathBuf::from(&text);
			if path.exists() {
				app.system.open_path(path);
			} else {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Not a link or a file", &text);
			}
		}
	}
}

/// The context menu of cell `p` (DB4S's grid menu).
fn cell_menu(app: &mut Tern, id: u64, p: Pos, x: f32, y: f32) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = tab(view) else {
		return;
	};
	let can = editable(view, tab);
	let data = p.col.checked_sub(1);
	let filterable = data.is_some()
		&& tab.model.value(p.row, p.col - 1).is_some()
		&& !tab.model.is_binary(p.row, p.col.saturating_sub(1));
	let mut items = Vec::new();
	if filterable {
		items.extend(edit::filter_items(id, p));
	}
	items.extend([
		MenuItem::new("Edit cell…")
			.lead(Icon::Pen)
			.sub("⌘E")
			.on_click(move |app: &mut Tern| open_cell(app, id, p.row, p.col)),
		MenuItem::separator(),
		chord_item(id, Chord::SetNull, Some(Icon::SlashCircle), !can),
		chord_item(id, Chord::Cut, None, !can),
		MenuItem::new("Copy")
			.lead(Icon::Copy)
			.sub("⌘C")
			.on_click(move |app: &mut Tern| {
				copy_as(app, id, clipboard::Copy::Plain);
			}),
		chord_item(id, Chord::CopyHeaders, None, false),
		chord_item(id, Chord::CopySql, None, false),
		MenuItem::new("Paste")
			.lead(Icon::Clipboard)
			.sub("⌘V")
			.disabled(!can)
			.on_click(move |app: &mut Tern| {
				app.paste = Some(crate::view::Paste::Pane);
				app.render();
			}),
	]);
	menus::open_at(app, x, y, items);
}

/// The record header's menu (row `row`'s number): Duplicate, Delete,
/// Adjust rows to contents.
fn record_menu(app: &mut Tern, id: u64, _row: usize, x: f32, y: f32) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = tab(view) else {
		return;
	};
	let can = editable(view, tab);
	let n = tab
		.grid
		.selection()
		.touched_rows()
		.iter()
		.map(ExactSizeIterator::len)
		.sum::<usize>();
	let adjust = view.browse.adjust_rows;
	let items = vec![
		MenuItem::new(if n > 1 {
			"Duplicate records"
		} else {
			"Duplicate record"
		})
		.sub(keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(
			keymap::SqliteChord::Browse(Chord::DuplicateRecord),
		))))
		.disabled(!can)
		.on_click(move |app: &mut Tern| run(app, id, Chord::DuplicateRecord)),
		MenuItem::new(if n > 1 {
			"Delete records"
		} else {
			"Delete record"
		})
		.lead(Icon::Trash)
		.sub(keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(
			keymap::SqliteChord::Browse(Chord::DeleteRecords),
		))))
		.disabled(!can)
		.danger()
		.on_click(move |app: &mut Tern| run(app, id, Chord::DeleteRecords)),
		MenuItem::separator(),
		MenuItem::new(Chord::AdjustRows.label())
			.checked(adjust)
			.on_click(move |app: &mut Tern| run(app, id, Chord::AdjustRows)),
	];
	menus::open_at(app, x, y, items);
}

/// Whether the grid (not a field in the area) has focus in block view
/// `view`.
fn grid_focused(app: &Tern, view: &SqliteView) -> bool {
	let Some(tab) = view.browse.tab() else {
		return false;
	};
	app.ui
		.focused()
		.is_some_and(|f| f == tab.grid.root() || app.ui.ancestors(f).any(|a| a == tab.grid.root()))
		&& tab.grid.editing().is_none()
}

/// Whether `chord` can run (never while focus is in the right sheet,
/// whose own keys come first there).
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	if chord.is_columns() {
		return columns::applies(app, view, chord);
	}
	if app
		.ui
		.focused()
		.is_some_and(|f| f == view.sheet || app.ui.ancestors(f).any(|a| a == view.sheet))
	{
		return false;
	}
	let Some(tab) = view.browse.tab() else {
		return matches!(
			chord,
			Chord::NewTab | Chord::Refresh | Chord::PreviousTable | Chord::NextTable
		);
	};
	let can = editable(view, tab);
	let in_grid = grid_focused(app, view);
	let has_sel = !tab.grid.selection().is_empty();
	match chord {
		Chord::Refresh
		| Chord::PreviousTable
		| Chord::NextTable
		| Chord::NewTab
		| Chord::RenameTab => true,
		Chord::CloseTab => !view.browse.tabs.is_empty(),
		Chord::NewRecord | Chord::InsertValues => can,
		Chord::DeleteRecords => can && has_sel,
		Chord::DuplicateRecord => can && has_sel,
		Chord::CopyAbove => {
			can && in_grid && tab.grid.current().is_some_and(|p| p.row > 0 && p.col > 0)
		},
		Chord::SetNull | Chord::ClearCells | Chord::Delete | Chord::Cut => can && in_grid && has_sel,
		Chord::CopyHeaders | Chord::CopySql => in_grid && has_sel,
		Chord::SelectAll => in_grid,
		Chord::EditCell => tab.grid.current().is_some_and(|p| p.col > 0),
		Chord::Find | Chord::Replace => true,
		Chord::FindNext | Chord::FindPrevious => !view.browse.find.query(&app.ui).is_empty(),
		Chord::ReplaceNext | Chord::ReplaceAll => can && !view.browse.find.query(&app.ui).is_empty(),
		Chord::AdjustRows => true,
		Chord::FirstPage | Chord::PreviousPage | Chord::NextPage | Chord::LastPage => {
			tab.model.rows() > 0
		},
		Chord::GotoRow => true,
		_ => false,
	}
}

/// Runs `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	run(app, id, chord);
}

/// Runs `chord` on block `id` (keys, buttons, menus).
fn run(app: &mut Tern, id: u64, chord: Chord) {
	match chord {
		k if k.is_columns() => columns::chord(app, id, k),
		Chord::Refresh => refresh(app, id),
		Chord::PreviousTable => step_table(app, id, true),
		Chord::NextTable => step_table(app, id, false),
		Chord::NewTab => new_tab(app, id, None),
		Chord::RenameTab => {
			let i = app.stage.sqlite(id).map_or(0, |v| v.browse.current);
			rename_tab(app, id, i);
		},
		Chord::CloseTab => {
			let i = app.stage.sqlite(id).map_or(0, |v| v.browse.current);
			close_tab(app, id, i);
		},
		Chord::NewRecord => records::new_record(app, id),
		Chord::InsertValues => records::insert_values(app, id),
		Chord::DeleteRecords => records::delete(app, id),
		Chord::DuplicateRecord => records::duplicate(app, id),
		Chord::CopyAbove => edit::copy_above(app, id),
		Chord::SetNull => edit::set_null(app, id),
		Chord::ClearCells => edit::clear(app, id),
		Chord::Delete => edit::clear_or_delete(app, id),
		Chord::Cut => edit::cut(app, id),
		Chord::CopyHeaders => {
			copy_as(app, id, clipboard::Copy::Headers);
		},
		Chord::CopySql => {
			copy_as(app, id, clipboard::Copy::Sql);
		},
		Chord::SelectAll => select_all(app, id),
		Chord::EditCell => {
			if let Some(p) = app
				.stage
				.sqlite(id)
				.and_then(tab)
				.and_then(|t| t.grid.current())
			{
				open_cell(app, id, p.row, p.col);
			}
		},
		Chord::Find => find::open(app, id, false),
		Chord::Replace => find::open(app, id, true),
		Chord::FindNext => find::step(app, id, false),
		Chord::FindPrevious => find::step(app, id, true),
		Chord::ReplaceNext => find::replace(app, id),
		Chord::ReplaceAll => find::replace_all(app, id),
		Chord::AdjustRows => {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.browse.adjust_rows = !view.browse.adjust_rows;
			}
		},
		Chord::FirstPage | Chord::PreviousPage | Chord::NextPage | Chord::LastPage => {
			page(app, id, chord);
		},
		Chord::GotoRow => {
			if let Some(view) = app.stage.sqlite(id) {
				let field = view.browse.goto;
				field.focus(&mut app.ui);
			}
		},
		_ => {},
	}
	app.render();
}

/// Refresh (F5, ⌘R): reads the schema's rows again from the database.
pub fn refresh(app: &mut Tern, id: u64) {
	if let Some(tab) = app.stage.sqlite_mut(id).and_then(tab_mut) {
		tab.model.clear();
		tab.fitted = false;
	}
	app.render();
}

/// Select All (⌘A from the menu): with rows not loaded yet, asks to load
/// them first (DB4S warns about memory).
fn select_all(app: &mut Tern, id: u64) {
	let complete = app
		.stage
		.sqlite(id)
		.and_then(tab)
		.is_none_or(|t| t.model.complete());
	if complete {
		with_current(app, id, &mut |ctx| ctx.grid.select_all(ctx.ui));
		selection_changed(app, id);
		return;
	}
	let dialog = app.system.message_box(stencil_window::MessageBox {
		kind:     stencil_window::MessageKind::Question,
		title:    Some(String::from("Load every row first?")),
		message:  String::from("Not all rows are loaded. Load them all before selecting everything?"),
		detail:   Some(String::from("Loading a big table can take a while and a lot of memory.")),
		buttons:  vec![String::from("Load and Select All"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	super::track(app, dialog, id, super::AreaAsk::Browse(Asked::SelectAll));
}

/// What one of the area's native questions asked.
pub enum Asked {
	/// Load every row, then select all.
	SelectAll,
	/// Paste the clipboard although its shape differs from the selection.
	Paste(clipboard::Plan),
}

/// The answer to `asked` for block `id`.
pub fn answer(app: &mut Tern, id: u64, asked: Asked, result: &stencil_window::DialogResult) {
	let yes = matches!(result, stencil_window::DialogResult::Message { button: 0, .. });
	if !yes {
		return;
	}
	match asked {
		Asked::SelectAll => {
			load_all(app, id);
			if let Some(tab) = app.stage.sqlite_mut(id).and_then(tab_mut) {
				tab.focus = None;
			}
			with_current(app, id, &mut |ctx| ctx.grid.select_all(ctx.ui));
			selection_changed(app, id);
		},
		Asked::Paste(plan) => edit::write_plan(app, id, plan),
	}
	app.render();
}

/// Loads every row of block `id`'s current tab (DB4S `completeCache`).
pub fn load_all(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let SqliteView { browse, db, .. } = view;
	if let (Some(tab), Some(db)) = (browse.tab_mut(), db.as_ref()) {
		tab.model.load_all(db);
	}
}

/// Selects rows `rows` of block `id`'s grid, revealing the first (Plot's
/// selection; DB4S `selectTableLines`).
pub fn select_rows(app: &mut Tern, id: u64, rows: Range<usize>) {
	if rows.is_empty() {
		return;
	}
	with_current(app, id, &mut |ctx| {
		let total = ctx.model.rows();
		if rows.start >= total {
			return;
		}
		ctx.grid
			.select_rows(ctx.ui, rows.start, SelectMode::Replace);
		ctx.grid
			.select_rows(ctx.ui, (rows.end - 1).min(total - 1), SelectMode::Extend);
		let col = ctx.grid.current().map_or(1, |p| p.col);
		ctx.grid
			.scroll_to(ctx.ui, ctx.model, Pos::new(rows.start, col), false);
	});
	app.render();
}

/// What block `view`'s current tab gives Plot: its columns and rows.
pub fn plot_feed(view: &SqliteView) -> Option<plot::Feed<'_>> {
	let tab = view.browse.tab()?;
	let total = match tab.model.count() {
		RowCount::Complete(_) => Some(tab.model.rows()),
		_ => None,
	};
	Some(plot::Feed {
		table: Some(&tab.table),
		columns: &tab.query.columns,
		rows: plot::Rows::Cache(tab.model.cache()),
		offset: 1,
		total,
		seq: tab.model.seq(),
	})
}

/// Edit Cell's Apply: writes `value` into `cell` (typed like an inline
/// edit when it is text), then Edit Cell follows the new value.
pub fn apply_cell(app: &mut Tern, id: u64, cell: &cell::CellRef, value: Value) {
	let Some(table) = cell.table.as_ref() else {
		return;
	};
	edit::write_to(app, id, table, &cell.name, cell.row, &cell.key, value.clone());
	// Edit Cell follows the cell it wrote (the value as typed for the
	// column), whichever tab is current.
	let mut followed = cell.clone();
	followed.value = app
		.stage
		.sqlite(id)
		.and_then(|v| {
			let t = v.browse.tabs.iter().find(|t| t.table == *table)?;
			(t.model.lead(cell.row, 0) == Some(&cell.key))
				.then(|| t.model.value(cell.row, cell.column).cloned())
				.flatten()
		})
		.unwrap_or(value);
	cell::follow(app, id, Some(followed));
}

/// Copies block `id`'s selection as `mode`; whether anything was copied.
fn copy_as(app: &mut Tern, id: u64, mode: clipboard::Copy) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let Some(tab) = view.browse.tab() else {
		return false;
	};
	let Some(picked) = clipboard::pick(tab.grid.selection(), |c| tab.grid.is_hidden(c)) else {
		return false;
	};
	let prefs = &app.session.settings.sqlite;
	let source = edit::CopySource {
		tab,
		display: &view.browse.display,
		colors: &view.browse.colors,
		font: (prefs.browse_font.as_str(), prefs.browse_font_size),
	};
	if mode == clipboard::Copy::Plain
		&& let Some(bytes) = clipboard::single_image(&picked, &source)
		&& let Some(image) = edit::clipboard_image(bytes)
	{
		app.system
			.set_clipboard(stencil_window::ClipboardData { image: Some(image), ..Default::default() });
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.browse.clip = None;
		}
		return true;
	}
	let clip = clipboard::copy(&picked, &source, mode, Some(&tab.table));
	app.system.set_clipboard(stencil_window::ClipboardData {
		text: Some(clip.text.clone()),
		html: clip.html.clone(),
		..Default::default()
	});
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.clip = Some(clip);
	}
	true
}

/// Copies the grid's selection (⌘C); whether it did.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	if !grid_focused(app, view) {
		return false;
	}
	copy_as(app, id, clipboard::Copy::Plain)
}

/// Pastes clipboard `text` into the selection (⌘V); whether it took it.
pub fn paste(app: &mut Tern, id: u64, text: &str) -> bool {
	edit::paste(app, id, stencil_window::ClipboardData {
		text: Some(text.to_owned()),
		..Default::default()
	})
}

/// Pastes the whole clipboard (text, our HTML stamp, an image) into the
/// selection; whether it took it.
pub fn paste_data(app: &mut Tern, id: u64, data: stencil_window::ClipboardData) -> bool {
	edit::paste(app, id, data)
}

/// ⌘F in the area: opens the find bar; whether it took the key.
pub fn find(app: &mut Tern, id: u64) -> bool {
	find::open(app, id, false);
	true
}

/// The area's `state`: tabs, the current table, the row count's state,
/// the selection, the current cell, editing, find and the column tools.
pub fn state(view: &SqliteView, block: &SqliteBlock) -> serde_json::Value {
	let browse = &view.browse;
	let tabs: Vec<serde_json::Value> = browse
		.tabs
		.iter()
		.map(|t| serde_json::json!({ "uid": t.uid, "table": t.table.to_string() }))
		.collect();
	let columns = columns::state(view, block);
	let Some(tab) = browse.tab() else {
		return serde_json::json!({ "tabs": tabs, "current": browse.current, "columns": columns });
	};
	let count = match tab.model.count() {
		RowCount::Unknown => serde_json::json!({ "state": "unknown" }),
		RowCount::Partial(n) => serde_json::json!({ "state": "partial", "rows": n }),
		RowCount::Complete(n) => {
			serde_json::json!({ "state": "complete", "rows": n, "clipped": tab.model.clipped() })
		},
	};
	let ranges: Vec<serde_json::Value> = tab
		.grid
		.selection()
		.ranges()
		.iter()
		.map(|r| serde_json::json!({ "rows": [r.rows.start, r.rows.end], "cols": [r.cols.start, r.cols.end] }))
		.collect();
	let current = tab.grid.current().map(|p| {
		serde_json::json!({
			"row": p.row,
			"col": p.col,
			"column": tab.meta.column(p.col).map(|c| c.name.clone()),
			"value": if p.col == 0 { tab.model.lead(p.row, 0) } else { tab.model.value(p.row, p.col - 1) }.map(|v| v.text().into_owned()),
		})
	});
	let editing = tab.grid.editing().map(|p| {
		serde_json::json!({
			"row": p.row,
			"col": p.col,
			"choices": browse.editing.as_ref().map(edit::Editing::choices),
		})
	});
	serde_json::json!({
		"tabs": tabs,
		"current": browse.current,
		"table": tab.table.to_string(),
		"sql": tab.query.select_sql(true),
		"count": count,
		"loaded": tab.model.cache().loaded(),
		"label": record_label(tab),
		"stats": tab.stats,
		"editable": editable(view, tab),
		"selection": ranges,
		"cell": current,
		"editing": editing,
		"error": tab.model.error(),
		"find": browse.find.state(),
		"adjust_rows": browse.adjust_rows,
		"columns": columns,
	})
}

/// Parses a cell position `ROW:COL` (1-based row, column name or 1-based
/// column number; `rowid` for the rowid column).
fn parse_pos(word: &str) -> Result<(usize, String), String> {
	let (row, col) = word
		.split_once(':')
		.ok_or_else(|| format!("expected ROW:COLUMN, got {word:?}"))?;
	let row: usize = row.parse().map_err(|_| format!("bad row {row:?}"))?;
	Ok((row.max(1) - 1, col.trim_matches('"').to_owned()))
}

/// The grid column `name` names in `tab` (a column name, `rowid`, or a
/// 1-based number).
fn column_index(tab: &Tab, name: &str) -> Option<usize> {
	if name == "rowid" {
		return Some(0);
	}
	tab.meta
		.columns
		.iter()
		.position(|c| c.name == name)
		.map(|i| i + 1)
		.or_else(|| {
			name
				.parse::<usize>()
				.ok()
				.filter(|&n| n >= 1 && n <= tab.meta.columns.len())
		})
}

/// A `sqlite browse …` world command.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// A column tools command (filter, sort, hide, format, …; see
	/// [`columns::Script`]).
	Columns(columns::Script),
	/// `sqlite browse table NAME`: show table or view `NAME`.
	Table(String),
	/// `sqlite browse select ROW:COL [ROW:COL]`: select a cell or a range.
	Select(String, Option<String>),
	/// `sqlite browse rows A B`: select rows `A`..=`B` (1-based).
	Rows(usize, usize),
	/// `sqlite browse edit ROW:COL [TEXT]`: open the inline editor (and
	/// type `TEXT` into it).
	Edit(String, Option<String>),
	/// `sqlite browse commit`: commit the inline editor.
	Commit,
	/// `sqlite browse set ROW:COL TEXT`: edit a cell to `TEXT` at once.
	Set(String, String),
	/// `sqlite browse key CHORD`: run a Browse Data chord by its id.
	Key(String),
	/// `sqlite browse copy [headers|sql]`: copy the selection.
	Copy(clipboard::Copy),
	/// `sqlite browse paste TEXT`: paste text (`\t`, `\n` escapes).
	Paste(String),
	/// `sqlite browse find TEXT [case] [whole] [regex]`: open the find bar
	/// and find.
	Find(String, find::Options),
	/// `sqlite browse replace TEXT WITH [all]`: replace the match (or all).
	Replace(String, bool),
	/// `sqlite browse menu ROW:COL|row N`: open a cell's or a record
	/// header's context menu.
	Menu(String),
	/// `sqlite browse tab new|close|N`: tabs.
	Tab(String),
	/// `sqlite browse goto N`: go to row `N`.
	Goto(usize),
	/// `sqlite browse jump ROW:COL`: ⌘⇧-click the cell (FK jump).
	Jump(String),
}

impl Script {
	/// Parses the words after `sqlite browse`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let rest = |from: usize| {
			words
				.get(from..)
				.map(|w| w.join(" "))
				.unwrap_or_default()
				.trim_matches('"')
				.to_owned()
		};
		let unescape = |s: String| s.replace("\\t", "\t").replace("\\n", "\n");
		match words {
			[first, ..] if columns::Script::handles(first) => {
				columns::Script::parse(words).map(Self::Columns)
			},
			["table", _, ..] => Ok(Self::Table(rest(1))),
			["select", a] => Ok(Self::Select((*a).to_owned(), None)),
			["select", a, b] => Ok(Self::Select((*a).to_owned(), Some((*b).to_owned()))),
			["rows", a, b] => {
				Ok(Self::Rows(a.parse().map_err(|_| "bad row")?, b.parse().map_err(|_| "bad row")?))
			},
			["edit", p] => Ok(Self::Edit((*p).to_owned(), None)),
			["edit", p, ..] => Ok(Self::Edit((*p).to_owned(), Some(unescape(rest(2))))),
			["commit"] => Ok(Self::Commit),
			["set", p, ..] => Ok(Self::Set((*p).to_owned(), unescape(rest(2)))),
			["key", k] => Ok(Self::Key((*k).to_owned())),
			["copy"] => Ok(Self::Copy(clipboard::Copy::Plain)),
			["copy", "headers"] => Ok(Self::Copy(clipboard::Copy::Headers)),
			["copy", "sql"] => Ok(Self::Copy(clipboard::Copy::Sql)),
			["paste", ..] => Ok(Self::Paste(unescape(rest(1)))),
			["find", text, flags @ ..] => {
				let options = find::Options {
					case:  flags.contains(&"case"),
					whole: flags.contains(&"whole"),
					regex: flags.contains(&"regex"),
				};
				Ok(Self::Find(text.trim_matches('"').to_owned(), options))
			},
			["replace", with, "all"] => Ok(Self::Replace(with.trim_matches('"').to_owned(), true)),
			["replace", with] => Ok(Self::Replace(with.trim_matches('"').to_owned(), false)),
			["menu", "row", n] => Ok(Self::Menu(format!("row {n}"))),
			["menu", p] => Ok(Self::Menu((*p).to_owned())),
			["tab", what] => Ok(Self::Tab((*what).to_owned())),
			["goto", n] => Ok(Self::Goto(n.parse().map_err(|_| "bad row")?)),
			["jump", p] => Ok(Self::Jump((*p).to_owned())),
			_ => Err(format!(
				"unknown command: sqlite browse {} (table, select, rows, edit, commit, set, key, \
				 copy, paste, find, replace, menu, tab, goto, jump)",
				words.join(" ")
			)),
		}
	}

	/// Runs it on block `id`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let fail = |m: String| CommandError::Failed(m);
		let pos = |app: &Tern, word: &str| -> Result<Pos, CommandError> {
			let (row, col) = parse_pos(word).map_err(fail)?;
			let tab = app
				.stage
				.sqlite(id)
				.and_then(tab)
				.ok_or_else(|| fail(String::from("no table shows")))?;
			let col = column_index(tab, &col).ok_or_else(|| fail(format!("no column {col:?}")))?;
			Ok(Pos::new(row, col))
		};
		match self {
			Self::Columns(script) => return script.run(app, id),
			Self::Table(name) => {
				let table = app
					.stage
					.sqlite(id)
					.and_then(|v| {
						v.schema
							.browsables()
							.into_iter()
							.find(|t| t.name == *name || t.to_string() == *name)
					})
					.ok_or_else(|| fail(format!("no table or view is called {name:?}")))?;
				show_table(app, id, &table);
			},
			Self::Select(a, b) => {
				let a = pos(app, a)?;
				let b = b.as_deref().map(|b| pos(app, b)).transpose()?;
				with_current(app, id, &mut |ctx| {
					ctx.grid.select(ctx.ui, a, SelectMode::Replace);
					if let Some(b) = b {
						ctx.grid.select(ctx.ui, b, SelectMode::Extend);
					}
					ctx.grid.scroll_to(ctx.ui, ctx.model, a, false);
					ctx.grid.focus(ctx.ui);
				});
				selection_changed(app, id);
			},
			Self::Rows(a, b) => select_rows(app, id, a.saturating_sub(1)..*b),
			Self::Edit(p, text) => {
				let p = pos(app, p)?;
				with_current(app, id, &mut |ctx| {
					ctx.grid.select(ctx.ui, p, SelectMode::Replace);
					ctx.grid.focus(ctx.ui);
				});
				edit::start(app, id, p, text.as_deref());
			},
			Self::Commit => edit::commit_open(app, id),
			Self::Set(p, text) => {
				let p = pos(app, p)?;
				edit::commit(app, id, p.row, p.col, text);
			},
			Self::Key(k) => {
				let chord = Chord::ALL
					.into_iter()
					.find(|c| c.id() == k)
					.ok_or_else(|| fail(format!("no browse chord {k:?}")))?;
				focus_grid(app, id);
				run(app, id, chord);
			},
			Self::Copy(mode) => {
				focus_grid(app, id);
				if !copy_as(app, id, *mode) {
					return Err(fail(String::from("nothing selected to copy")));
				}
			},
			Self::Paste(text) => {
				focus_grid(app, id);
				paste(app, id, text);
			},
			Self::Find(text, options) => find::run(app, id, text, *options),
			Self::Replace(with, all) => find::run_replace(app, id, with, *all),
			Self::Menu(target) => {
				let (row, col, header) = if let Some(n) = target.strip_prefix("row ") {
					(
						n.parse::<usize>()
							.map_err(|_| fail(format!("bad row {n:?}")))?
							.max(1)
							- 1,
						1,
						true,
					)
				} else {
					let p = pos(app, target)?;
					(p.row, p.col, false)
				};
				let at = app
					.stage
					.sqlite(id)
					.and_then(tab)
					.map(|t| app.ui.rect(t.grid.root()));
				let z = crate::view::zoom::factor(app);
				let (x, y) = at.map_or((200.0, 200.0), |r| (r.x + 160.0 * z, r.y + 80.0 * z));
				// As a secondary click does: the grid takes focus and selects.
				with_current(app, id, &mut |ctx| {
					ctx.grid.focus(ctx.ui);
					if header {
						ctx.grid.select_rows(ctx.ui, row, SelectMode::Replace);
					} else {
						ctx.grid
							.select(ctx.ui, Pos::new(row, col), SelectMode::Replace);
					}
				});
				app.ui.flush();
				if header {
					record_menu(app, id, row, x, y);
				} else {
					cell_menu(app, id, Pos::new(row, col), x, y);
				}
			},
			Self::Tab(what) => match what.as_str() {
				"new" => new_tab(app, id, None),
				"close" => {
					let i = app.stage.sqlite(id).map_or(0, |v| v.browse.current);
					close_tab(app, id, i);
				},
				n => set_current(
					app,
					id,
					n.parse::<usize>()
						.map_err(|_| fail(format!("bad tab {n:?}")))?
						.max(1)
						- 1,
				),
			},
			Self::Goto(n) => goto_row(app, id, n.saturating_sub(1)),
			Self::Jump(p) => {
				let p = pos(app, p)?;
				follow_link(app, id, p.row, p.col);
			},
		}
		app.render();
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let escape = |s: &str| s.replace('\t', "\\t").replace('\n', "\\n");
		match self {
			Self::Columns(script) => script.fmt(f),
			Self::Table(name) => write!(f, "sqlite browse table {name:?}"),
			Self::Select(a, None) => write!(f, "sqlite browse select {a}"),
			Self::Select(a, Some(b)) => write!(f, "sqlite browse select {a} {b}"),
			Self::Rows(a, b) => write!(f, "sqlite browse rows {a} {b}"),
			Self::Edit(p, None) => write!(f, "sqlite browse edit {p}"),
			Self::Edit(p, Some(t)) => write!(f, "sqlite browse edit {p} {}", escape(t)),
			Self::Commit => f.write_str("sqlite browse commit"),
			Self::Set(p, t) => write!(f, "sqlite browse set {p} {}", escape(t)),
			Self::Key(k) => write!(f, "sqlite browse key {k}"),
			Self::Copy(clipboard::Copy::Plain) => f.write_str("sqlite browse copy"),
			Self::Copy(clipboard::Copy::Headers) => f.write_str("sqlite browse copy headers"),
			Self::Copy(clipboard::Copy::Sql) => f.write_str("sqlite browse copy sql"),
			Self::Paste(t) => write!(f, "sqlite browse paste {}", escape(t)),
			Self::Find(t, o) => {
				write!(f, "sqlite browse find {t:?}")?;
				for (on, word) in [(o.case, "case"), (o.whole, "whole"), (o.regex, "regex")] {
					if on {
						write!(f, " {word}")?;
					}
				}
				Ok(())
			},
			Self::Replace(w, false) => write!(f, "sqlite browse replace {w:?}"),
			Self::Replace(w, true) => write!(f, "sqlite browse replace {w:?} all"),
			Self::Menu(t) => write!(f, "sqlite browse menu {t}"),
			Self::Tab(t) => write!(f, "sqlite browse tab {t}"),
			Self::Goto(n) => write!(f, "sqlite browse goto {n}"),
			Self::Jump(p) => write!(f, "sqlite browse jump {p}"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{Script, thousands};

	#[test]
	fn scripts_round_trip() {
		for line in [
			"table \"albums\"",
			"select 2:title 4:notes",
			"rows 1 3",
			"edit 1:title New\\tname",
			"set 3:released 1999",
			"key set_null",
			"copy sql",
			"paste a\\tb\\nc\\td",
			"find \"Rock\" case whole",
			"replace \"Pop\" all",
			"menu row 2",
			"tab new",
			"goto 40",
			"jump 1:artist_id",
		] {
			let words: Vec<&str> = line.split(' ').collect();
			let script = Script::parse(&words).unwrap();
			let shown = script.to_string();
			let again: Vec<&str> = shown
				.strip_prefix("sqlite browse ")
				.unwrap()
				.split(' ')
				.collect();
			assert_eq!(Script::parse(&again).unwrap(), script, "{line}");
		}
	}

	#[test]
	fn thousands_group_digits() {
		assert_eq!(thousands(0), "0");
		assert_eq!(thousands(999), "999");
		assert_eq!(thousands(3201), "3,201");
		assert_eq!(thousands(10_000_000), "10,000,000");
	}

	#[test]
	fn rows_grow_only_for_fonts_that_need_it() {
		assert_eq!(super::row_height(10), stencil_kit::grid::ROW_HEIGHT);
		assert_eq!(super::row_height(0), stencil_kit::grid::ROW_HEIGHT);
		assert!(super::row_height(24) > stencil_kit::grid::ROW_HEIGHT);
	}
}
