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
//! Each tab owns a kit [`QueryableTable`] keyed `grid::key(block, Browse, uid)`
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
	str::FromStr,
};

use stencil_db::sqlite::{
	Class, ObjectId, Value,
	conn::EditColumn,
	ops::Engine,
	project::{BrowseSettings, BrowseTab, Project},
	query::Query,
	schema::{Relation, Schema},
};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_kit::{
	Empty, MenuItem, PageAction, Pager, Select, SelectHandle, SelectMode, SelectOption, Tabs,
	TextField, ToastLevel, Toolbar,
	grid::{
		Cell, CellKind, CellStyle, EditMode, Grid, GridCtx, GridEvent, GridModel, GridSelection,
		Header, MenuTarget, Pos,
		table::{ColumnDef, CopyMode, QueryableTable, TableSource},
	},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component as _, EventKind, NodeId, Ui, css::Length, ui};
use stencil_window::grammar::{Arg, Grammar};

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
	/// How an edit types its text ([`stencil_db::sqlite::conn::coerce_edit`]).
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
	/// The range, count and locale the record label shows.
	label:   Option<(RecordRange, u64)>,
	/// The statistics line.
	stats:   String,
	/// The state card ("" when the grid shows).
	state:   String,
	/// Buttons' enabled state: new, delete, nav.
	enabled: [bool; 3],
}

/// The persisted query settings and column metadata of a Browse table.
struct BrowseSource<'a> {
	app: &'a mut Tern,
	id:  u64,
}

impl TableSource for BrowseSource<'_> {
	type Clipboard = clipboard::Clip;
	type Query = BrowseSettings;
	type Selection = GridSelection;

	fn query(&self) -> BrowseSettings {
		let Some(tab) = self.app.stage.sqlite(self.id).and_then(tab) else {
			return BrowseSettings::default();
		};
		super::block_of(&self.app.session, self.id)
			.and_then(|block| block.project.settings(&tab.table))
			.cloned()
			.unwrap_or_default()
	}

	fn submit(&mut self, query: BrowseSettings) {
		let Some(table) = self
			.app
			.stage
			.sqlite(self.id)
			.and_then(tab)
			.map(|t| t.table.clone())
		else {
			return;
		};
		self.app.session.update_sqlite_project(self.id, |project| {
			*project.settings_mut(&table) = query;
		});
		requery(self.app, self.id);
	}

	fn header_menu(&mut self, col: usize, at: stencil_math::Vec2) {
		columns::header_menu(self.app, self.id, Some(col), at.x, at.y);
	}

	fn copy(&self, selection: &GridSelection, mode: CopyMode) -> Option<clipboard::Clip> {
		let view = self.app.stage.sqlite(self.id)?;
		let tab = view.browse.tab()?;
		let picked = clipboard::pick(selection, |col| tab.grid.is_hidden(col))?;
		let prefs = &self.app.session.settings.sqlite;
		let source = edit::CopySource {
			tab,
			display: &view.browse.display,
			colors: &view.browse.colors,
			font: (prefs.browse_font.as_str(), prefs.browse_font_size),
		};
		if mode == CopyMode::CsvWithHeaders {
			use clipboard::Source as _;
			let names: Vec<_> = picked.cols.iter().map(|&col| source.name(col)).collect();
			let headers: Vec<_> = names.iter().map(|name| name.as_ref()).collect();
			let rows: Vec<Vec<String>> = picked
				.rows
				.iter()
				.map(|&row| {
					picked
						.cols
						.iter()
						.map(|&col| {
							picked
								.contains(row, col)
								.then(|| source.value(row, col))
								.flatten()
								.filter(|value| !value.is_null() && !source.is_binary(value))
								.map_or_else(String::new, |value| value.text().into_owned())
						})
						.collect()
				})
				.collect();
			let fields: Vec<Vec<&str>> = rows
				.iter()
				.map(|row| row.iter().map(String::as_str).collect())
				.collect();
			let mut clip =
				clipboard::copy(&picked, &source, clipboard::Copy::Headers, Some(&tab.table));
			clip.text = stencil_kit::grid::table::delimited(
				Some(&headers),
				fields.iter().map(Vec::as_slice),
				',',
			);
			return Some(clip);
		}
		let mode = match mode {
			CopyMode::Tsv => clipboard::Copy::Plain,
			CopyMode::TsvWithHeaders => clipboard::Copy::Headers,
			CopyMode::SqlInsert => clipboard::Copy::Sql,
			CopyMode::CsvWithHeaders => unreachable!(),
		};
		Some(clipboard::copy(&picked, &source, mode, Some(&tab.table)))
	}

	fn columns(&self) -> Vec<ColumnDef> {
		let Some(tab) = self.app.stage.sqlite(self.id).and_then(tab) else {
			return Vec::new();
		};
		std::iter::once(tab.query.rowid_header())
			.chain(tab.query.columns.iter().cloned())
			.enumerate()
			.map(|(col, name)| ColumnDef {
				name,
				sortable: true,
				filterable: col != 0 || tab.query.rowid.len() == 1,
				menu: true,
				hidden: tab.grid.is_hidden(col),
				frozen: col < tab.settings.frozen_columns,
				..ColumnDef::default()
			})
			.collect()
	}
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
	pub grid:     QueryableTable,
	/// The browse settings last applied.
	pub settings: BrowseSettings,
	/// The relation's editing shape.
	pub meta:     Meta,
	/// Its conditional and row formats, compiled.
	pub styles:   formats::Styles,
	/// The schema and data versions its rows are from.
	seen:         (u64, u64),
	/// The LIKE escape used by this tab's filters and conditional formats.
	escape:       Option<char>,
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
	pub(crate) body:    NodeId,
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
		chord.label().into_owned()
	} else {
		format!("{}  {}", chord.label(), caps.concat())
	}
}

/// A menu row running `chord` on block `id`, with its keys.
fn chord_item(id: u64, chord: Chord, icon: Option<Icon>, disabled: bool) -> MenuItem<Tern> {
	let caps = keymap::shown_caps(&keymap::Action::Sqlite(keymap::SqliteChord::Browse(chord)));
	let mut item = MenuItem::new(chord.label())
		.sub(crate::view::menus::chord(&caps))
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
		<section class="sq-area sq-browse" aria-label={tr!("sqlite.browse.browse_data")}>
			<div ref=tabstrip/>
			<div ref=bar class="sq-br-bar sq-hbs" role="toolbar" aria-label={tr!("sqlite.browse.browse_data")}>
				<span ref=picker class="sq-br-picker"/>
				<button ref=refresh class="icon-btn sq-hb" aria-label={tr!("sqlite.browse.refresh")}
					on:click={move |app: &mut Tern, _| run(app, id, Chord::Refresh)}><i:repeat/></button>
				<button ref=add_tab class="icon-btn sq-hb" aria-label={tr!("sqlite.browse.new_data_browser")}
					on:click={move |app: &mut Tern, _| run(app, id, Chord::NewTab)}><i:plus/></button>
				<span class="sq-div"/>
				<button ref=new_btn class="btn sm quiet sq-br-new"
					on:click={move |app: &mut Tern, _| run(app, id, Chord::NewRecord)}>
					<i:file-plus/><span class="lbl">{tr!("sqlite.browse.new_record")}</span>
				</button>
				<button ref=new_more class="icon-btn sq-hb sq-br-more" aria-label={tr!("sqlite.browse.new_record_options")}
					on:click={move |app: &mut Tern, ev| records::new_menu(app, id, ev.current)}><i:chev/></button>
				<button ref=del_btn class="icon-btn sq-hb" aria-label={tr!("sqlite.browse.delete_records")}
					on:click={move |app: &mut Tern, _| run(app, id, Chord::DeleteRecords)}><i:trash/></button>
				<span class="sq-div"/>
				<button ref=find_btn class="icon-btn sq-hb" aria-label={tr!("sqlite.browse.find")}
					on:click={move |app: &mut Tern, _| find::open(app, id, false)}><i:search/></button>
				<button ref=replace_btn class="icon-btn sq-hb" aria-label={tr!("sqlite.browse.find_and_replace")}
					on:click={move |app: &mut Tern, _| find::open(app, id, true)}><i:swap/></button>
				<span ref=col_tools class="sq-br-coltools"/>
			</div>
			<div ref=col_bar class="sq-br-colbar"/>
			<div ref=find class="sq-br-find" hidden=true/>
			<div ref=body class="sq-br-body">
				<div ref=state class="sq-br-state"/>
			</div>
		</section>
	);
	Toolbar::attach(ui, r.bar);
	let pager = Pager::default()
		.class("sq-br-foot")
		.icons(Icon::Rewind, Icon::Back, Icon::ChevR, Icon::FrameNext)
		.on_page(move |app: &mut Tern, action| {
			let chord = match action {
				PageAction::First => Chord::FirstPage,
				PageAction::Previous => Chord::PreviousPage,
				PageAction::Next => Chord::NextPage,
				PageAction::Last => Chord::LastPage,
				PageAction::Page(index) => {
					if let Some(tab) = app.stage.sqlite(id).and_then(tab) {
						let size = tab.grid.visible_rows().len().saturating_sub(1).max(1);
						goto_row(app, id, index.saturating_mul(size));
					}
					return;
				},
			};
			run(app, id, chord);
		});
	let pager = stencil_kit::grid::table::footer_with(ui, r.root, pager);
	for (node, chord) in [
		(r.refresh, Chord::Refresh),
		(r.add_tab, Chord::NewTab),
		(r.new_btn, Chord::NewRecord),
		(r.del_btn, Chord::DeleteRecords),
		(r.find_btn, Chord::Find),
		(r.replace_btn, Chord::Replace),
		(pager.nav[0], Chord::FirstPage),
		(pager.nav[1], Chord::PreviousPage),
		(pager.nav[2], Chord::NextPage),
		(pager.nav[3], Chord::LastPage),
	] {
		ui.set_attr(node, "title", title(chord));
	}
	ui.set_attr(r.new_more, "title", tr!("sqlite.browse.new_record_insert_values"));
	let picker = Select::<Tern, ObjectId>::default()
		.placeholder(tr!("sqlite.browse.pick_a_table"))
		.label(tr!("sqlite.browse.table"))
		.sm(true)
		.on_change(move |app: &mut Tern, table: &ObjectId| show_table(app, id, table))
		.mount(ui, r.picker);
	ui.set_attr(
		picker.root(),
		"title",
		format!("{}  ⌃⇞ ⌃⇟", tr!("sqlite.browse.table_or_view_to_browse")),
	);
	let goto = TextField::<Tern>::default()
		.placeholder(tr!("sqlite.browse.go_to_row"))
		.sm(true)
		.on_commit(move |app: &mut Tern, text: &str| goto_text(app, id, text))
		.mount(ui, pager.goto);
	ui.set_attr(goto.input, "aria-label", tr!("sqlite.browse.go_to_row"));
	ui.set_attr(goto.input, "spellcheck", "false");
	let find = find::mount(ui, r.find, id);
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
		label: pager.label,
		nav: pager.nav,
		goto,
		stats: pager.stats,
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
	let class_of = |f: &stencil_db::sqlite::schema::Field| {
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
	source.whole = query.whole().cloned();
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
	/// The engine pages load through.
	pub db:       Option<&'a dyn Engine>,
	/// Cells may change (writable, an editable relation, rows counted).
	pub editable: bool,
	/// The phone's tint of cells with unwritten edits.
	pub tint:     Option<&'a super::phone::Tint>,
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
		if cell.loading {
			if formatted {
				cell.kind = CellKind::Formatted;
			}
			return cell;
		}
		let tone = match cell.kind {
			CellKind::Absent => 1,
			CellKind::Binary => 2,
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
			return Header::new(self.query.rowid_header())
				.title(tr!("sqlite.browse.the_row_s_identity"));
		};
		let mut header = Header::new(meta.name.as_str());
		if let Some(sort) = columns::header_sort(self.query, col) {
			header = header.sort(sort);
		}
		if meta.pk {
			header = header.underline();
		}
		if let Some((table, column)) = &meta.fk {
			header = header.italic().title(tr!(
				"sqlite.browse.references_value_column_hold_and_click_to",
				value = stencil_i18n::Arg::display(&(table.name)),
				column = stencil_i18n::Arg::display(&(column))
			));
		}
		header
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		if col == 0 {
			let Some(values) = self.model.row(row) else {
				return Cell::loading(if self.query.is_editable() {
					CellKind::Number
				} else {
					CellKind::Absent
				});
			};
			return match values.first() {
				None | Some(Value::Null) => Cell::new("", CellKind::Absent),
				Some(v) => Cell::new(v.text(), CellKind::Number),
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
		let mut cell = look.cell(row, col);
		if !cell.loading
			&& let Some(tint) = self.tint
			&& let Some(meta) = self.meta.column(col)
			&& let Some(key) = self.model.lead(row, 0)
			&& tint.has(&self.query.table, &meta.name, key)
		{
			cell.style = Some(tint.style.clone());
		}
		cell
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
	let SqliteView { browse, db, inbox, phone, .. } = view;
	let BrowseView { tabs, display, colors, .. } = browse;
	let Some(tab) = tabs.iter_mut().find(|t| t.uid == slot) else {
		return;
	};
	let can =
		writable && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing;
	let Tab { grid, model, query, meta, styles, .. } = tab;
	model.bind_ready(db.as_deref(), inbox);
	let mut cells = Cells {
		model,
		query,
		meta,
		styles,
		display,
		colors,
		db: db.as_deref(),
		editable: can,
		tint: phone.tint.as_ref(),
	};
	f(GridCtx { ui, grid: &mut grid.grid, model: &mut cells });
	// Scrolling can paint cached cells (including newly mounted rows)
	// without an app sync. Submit any conditions their paint couldn't decide.
	if let Some(db) = db.as_deref() {
		styles.resolve(db);
	}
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
	if super::phone::grid_event(app, id, &event) {
		app.render();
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
			MenuTarget::Header(col) => {
				BrowseSource { app, id }.header_menu(col, stencil_math::Vec2::new(x, y));
			},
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
	let phone_on = view.phone.on;
	let tint_changed = super::phone::sync_tint(ui, view);
	let browse = &mut view.browse;
	let display_changed = !browse.display.matches(settings);
	if display_changed {
		browse.display = Display::of(settings);
	}
	let colors = [
		style_of(&settings.regular_colors),
		style_of(&settings.null_colors),
		style_of(&settings.blob_colors),
		style_of(&settings.formatted_colors),
	];
	let look_changed = display_changed || colors != browse.colors || tint_changed;
	browse.colors = colors;
	let threshold = usize::try_from(settings.complete_threshold).unwrap_or(usize::MAX);
	let threshold_changed = browse.threshold != threshold;
	browse.threshold = threshold;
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
		if look_changed {
			tab.model.invalidate_grid();
		}
		if threshold_changed {
			tab.stats_sel = None;
		}
		ui.toggle_class(tab.grid.root(), "on", i == current);
		ui.set_attr(tab.grid.root(), "hidden", i != current);
		if tab.font.as_ref() != Some(&font) {
			apply_font(ui, &tab.grid, &font.0, font.1);
			// New metrics: fit the columns without a stored width again.
			if tab.font.is_some() {
				tab.fitted = false;
				tab.model.invalidate_grid();
			}
			tab.font = Some(font.clone());
		}
	}
	let row_height = row_height(font.1);
	if let (Some(tab), Some(db)) = (browse.tabs.get_mut(current), view.db.as_deref()) {
		let table_settings = block
			.project
			.settings(&tab.table)
			.cloned()
			.unwrap_or_default();
		let schema_changed = tab.seen.0 != seen.0;
		let encoding = encoding_of(&table_settings, &block.project);
		let fresh = !tab.model.is_started()
			|| schema_changed
			|| tab.escape != escape
			|| tab.query.encoding != encoding
			|| query_key(&tab.settings) != query_key(&table_settings);
		if fresh {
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
				tab.model.clear(Some(db));
			}
			tab.seen = seen;
			tab.escape = escape;
			tab.styles = formats::Styles::new(&table_settings, escape);
			columns::configure(ui, &mut tab.grid, &table_settings, &tab.query);
			tab.settings = table_settings;
		} else {
			if tab.seen.1 != seen.1 {
				// Data changed: refetch with the current paging preferences.
				tab.model
					.start(db, source_of(&tab.query, &tab.meta, settings), true);
				tab.seen = seen;
			} else {
				tab.model.sync_paging(db, settings);
			}
			if tab.settings != table_settings {
				if layout_key(&tab.settings) != layout_key(&table_settings) {
					columns::configure(ui, &mut tab.grid, &table_settings, &tab.query);
				}
				tab.styles = formats::Styles::new(&table_settings, escape);
				tab.model.invalidate_grid();
				tab.settings = table_settings;
			}
		}
		tab.model.follow_up(db);
		tab.model.take_thumbs(ui);
		if phone_on {
			super::phone::shape_grid(
				&mut tab.grid.grid,
				&tab.query,
				&tab.meta,
				&tab.settings,
				&view.phone,
			);
		}
		tab.grid.set_row_height(if phone_on {
			super::phone::ROW_PX
		} else if adjust {
			row_height * 3.0
		} else {
			row_height
		});
		tab.grid.set_wrap(ui, adjust && settings.cell_word_wrap);
		let can =
			writable && tab.meta.editable && tab.model.count() != RowCount::Unknown && !tab.missing;
		let Tab { grid, model, query, meta, styles, model_seq, fitted, focus, stats_sel, .. } = tab;
		let mut cells = Cells {
			model,
			query,
			meta,
			styles,
			display: &browse.display,
			colors: &browse.colors,
			db: Some(db),
			editable: can,
			tint: view.phone.tint.as_ref(),
		};
		if cells.model.grid_invalidated()
			|| *model_seq != cells.model.seq()
			|| grid.shape() != (cells.rows(), cells.columns())
		{
			*model_seq = cells.model.seq();
			let damage = cells.model.take_grid_rows();
			if let Some(rows) = damage {
				if stats_sel.as_ref().is_some_and(|sel| {
					sel.ranges().iter().any(|span| {
						rows
							.iter()
							.any(|r| r.start < span.rows.end && r.end > span.rows.start)
					})
				}) {
					*stats_sel = None;
				}
				grid.refresh_rows(ui, &mut cells, &rows);
			} else {
				*stats_sel = None;
				grid.refresh(ui, &mut cells);
			}
			if !*fitted && cells.model.rows() > 0 && cells.model.cache().loaded() > 0 {
				*fitted = true;
				let unset: Vec<usize> = (0..cells.columns())
					.filter(|c| !browse_width_set(&block.project, &cells.query.table, *c))
					.collect();
				let cap = grid.policy().autofit_cap;
				grid.fit(ui, &mut cells, &unset, cap);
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
			// An editor open in it goes with it; so do its extras, whose
			// field and list box the grid frees.
			if tab.grid.editing().is_some() {
				browse.editing = None;
			}
			ui.remove(tab.grid.root());
		}
	}
	for (i, want) in wanted.iter().enumerate() {
		if let Some(tab) = browse.tabs.get_mut(i) {
			if tab.table != want.table {
				tab.table = want.table.clone();
				tab.model.clear(None);
				tab.settings = BrowseSettings::default();
				tab.grid.set_selection(ui, GridSelection::new());
				tab.fitted = false;
			}
			continue;
		}
		let uid = browse.next_uid;
		browse.next_uid += 1;
		let mut grid = QueryableTable::mount(ui, browse.body, key(id, GridArea::Browse, uid));
		grid.set_policy(super::grid::POLICY);
		grid.set_activate(true);
		ui.add_class(grid.root(), "sq-br-grid");
		ui.set_attr(grid.root(), "aria-label", want.table.to_string());
		// Grid::mount registered its scroll listener first: the range, page
		// requests and inline editor already follow the new viewport.
		ui.on(grid.scroller(), EventKind::Scroll, move |app: &mut Tern, _| {
			follow_viewport(app, id, uid);
		});
		ui.observe_size(grid.scroller(), move |app, _, size| {
			if size.w > 0.0 && size.h > 0.0 {
				with_grid(app, id, uid, &mut |ctx| ctx.grid.sync(ctx.ui, ctx.model));
				follow_viewport(app, id, uid);
			}
		});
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
			escape: None,
			model_seq: 0,
			fitted: false,
			focus: None,
			stats_sel: None,
			stats: String::new(),
			missing: false,
			font: None,
		});
	}
}

/// What the record label names: the first and last records on screen
/// (one-based), and the row count before and after the configured limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecordRange {
	from:  usize,
	to:    usize,
	count: RowCount,
	rows:  usize,
}

impl RecordRange {
	fn of(tab: &Tab) -> Self {
		let visible = tab.grid.visible_rows();
		let rows = tab.model.rows();
		let from = visible.start.saturating_add(1).min(rows);
		Self { from, to: visible.end.min(rows), count: tab.model.count(), rows }
	}

	/// "1 – 50 of 3,201" (DB4S `updateRecordsetLabel`).
	fn label(self) -> String {
		let Self { from, to, count, rows } = self;
		match count {
			RowCount::Unknown => tr!("sqlite.browse.determining_row_count").into_owned(),
			RowCount::Partial(n) => {
				format!("{} – {} of ≥ {}", thousands(from), thousands(to), thousands(n))
			},
			RowCount::Complete(n) => {
				let mut text = tr!(
					"sqlite.browse.value_1_value_2_of_value_3",
					value_1 = stencil_i18n::Arg::display(&(thousands(from))),
					value_2 = stencil_i18n::Arg::display(&(thousands(to))),
					value_3 = stencil_i18n::Arg::display(&(thousands(n)))
				);
				if rows < n {
					write!(text, " (clipped at {} rows)", thousands(rows)).ok();
				}
				text
			},
		}
	}
}

/// Updates only the controls that move with the grid. A late event from
/// the previously shown tab must not move this tab's controls.
fn follow_viewport(app: &mut Tern, id: u64, uid: u32) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if !view.browse.tab().is_some_and(|t| t.uid == uid) {
		return;
	}
	sync_record_label(&mut app.ui, &mut view.browse);
	if view.phone.on {
		super::phone::follow_idx(app, id);
	}
}

fn sync_record_label(ui: &mut Ui<Tern>, browse: &mut BrowseView) {
	let label = browse
		.tab()
		.map(|tab| (RecordRange::of(tab), stencil_i18n::revision()));
	if browse.shown.label != label {
		ui.set_text(browse.label, &label.map_or_else(String::new, |(range, _)| range.label()));
		browse.shown.label = label;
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
	if browse.shown.schema != schema_seq || browse.picker.value(ui).is_none() {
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
		let tabs = Tabs::<Tern>::default()
			.class("sq-br-tabs")
			.tab_class("sq-br-tab")
			.label(tr!("sqlite.browse.data_browsers"))
			.tabs(
				titles
					.iter()
					.enumerate()
					.map(|(i, title)| {
						stencil_kit::Tab::new(i.to_string(), title)
							.icon(Icon::Grid)
							.closable()
					})
					.collect(),
			)
			.selected(current.to_string())
			.on_select(move |app, value| {
				if let Ok(i) = value.parse() {
					set_current(app, id, i);
				}
			})
			.on_close(move |app, value| {
				if let Ok(i) = value.parse() {
					close_tab(app, id, i);
				}
			})
			.mount(ui, browse.tabstrip);
		for (i, (&button, title)) in tabs.tabs.iter().zip(&titles).enumerate() {
			ui.set_attr(button, "title", title.clone());
			ui.on(button, EventKind::DblClick, move |app: &mut Tern, _| rename_tab(app, id, i));
			ui.on(button, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button == stencil_ui::PointerButton::Secondary {
					ev.stop();
					tab_menu(app, id, i, ev.x, ev.y);
				}
			});
		}
		super::tabs_rebuilt(ui, tabs.root, had_focus);
		ui.toggle_class(tabs.root, "on", titles.len() > 1);
		browse.shown.tabs = (titles, current);
	}
	sync_record_label(ui, browse);
	let Some(tab) = browse.tabs.get_mut(current) else {
		let state = if view.schema.browsables().is_empty() {
			"empty"
		} else {
			"pick"
		};
		show_state(ui, browse, state, open);
		return;
	};
	browse.picker.set_value(ui, Some(tab.table.clone()));
	if tab.stats_sel.as_ref() != Some(tab.grid.selection()) {
		tab.stats = stats_text(tab, threshold);
		tab.stats_sel = Some(tab.grid.selection().clone());
	}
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
			let empty = Empty::<Tern>::default()
				.icon(Icon::Warn)
				.title(tr!("sqlite.browse.sqlite_couldn_t_read_the_rows"))
				.kind(stencil_kit::EmptyKind::Error)
				.skin(stencil_kit::EmptySkin {
					root: "sq-empty",
					icon: "sq-ring",
					title: "sq-empty-t",
					..Default::default()
				})
				.mount(ui, browse.state);
			ui.add_class(empty.root, "sq-br-error");
			ui!(ui, empty.actions =>
				<div>
					<pre class="sq-br-msg">{error}</pre>
					<div class="sq-empty-s">{tr!("sqlite.browse.check_the_filters_and_display_formats_then")}</div>
				</div>
			);
		}
		browse.shown.state = state_key;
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
			tr!("sqlite.browse.no_tables_yet"),
			tr!("sqlite.browse.create_one_in_execute_sql_with_create"),
		),
		"pick" => (
			tr!("sqlite.browse.pick_a_table_to_browse"),
			tr!("sqlite.browse.its_rows_show_here_ready_to_filter"),
		),
		"missing" => (
			tr!("sqlite.browse.this_table_is_gone"),
			tr!("sqlite.browse.it_was_dropped_or_renamed_pick_another"),
		),
		"norows" => {
			(tr!("sqlite.browse.no_rows_yet"), tr!("sqlite.browse.add_one_with_new_record_or_press"))
		},
		"nomatch" => (
			tr!("sqlite.browse.no_rows_match_the_filters"),
			tr!("sqlite.browse.clear_the_filters_to_see_every_row"),
		),
		_ => return,
	};
	Empty::<Tern>::default()
		.icon(Icon::Grid)
		.title(icon_title)
		.body(sub)
		.skin(stencil_kit::EmptySkin {
			root: "sq-empty",
			icon: "sq-ring",
			title: "sq-empty-t",
			body: "sq-empty-s",
			..Default::default()
		})
		.mount(ui, browse.state);
}

/// Takes block `id`'s landed pages, counts and record jobs; whether any
/// landed.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let mut landed = view.browse.columns.poll(&mut view.inbox);
	let current = view.browse.current;
	let visible = view
		.shown
		.as_ref()
		.is_some_and(|s| s.area == super::Area::Browse);
	let mut follow = false;
	for (i, tab) in view.browse.tabs.iter_mut().enumerate() {
		if !visible || i != current {
			tab.model.invalidate_grid();
		}
		if tab.model.poll(&mut view.inbox) {
			landed = true;
			follow |= i == current;
		}
		if tab.styles.poll(&mut view.inbox) {
			// SQLite decided conditions: repaint with them.
			tab.model.invalidate_grid();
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
	let handle = stencil_kit::Dialog::<Tern>::new(tr!("sqlite.browse.rename_data_browser"))
		.subtitle(tr!("sqlite.browse.leave_it_empty_to_follow_the_table"))
		.icon(Icon::Pen)
		.size(stencil_kit::DialogSize::Sm)
		.body(move |ui, body| {
			let f = TextField::<Tern>::default()
				.value(title)
				.label(tr!("sqlite.browse.title"))
				.mount(ui, body);
			ui.set_attr(f.input, "spellcheck", "false");
			slot.set(Some(f));
		})
		.primary(tr!("sqlite.browse.rename"), move |app: &mut Tern| finish_rename(app, id, i))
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
		MenuItem::new(tr!("sqlite.browse.rename_data_browser_2"))
			.lead(Icon::Pen)
			.on_click(move |app: &mut Tern| rename_tab(app, id, i)),
		MenuItem::new(tr!("sqlite.browse.close_data_browser"))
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
		Err(_) => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.browse.type_a_row_number"),
			text,
		),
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
			&tr!("sqlite.browse.opened_value", value = stencil_i18n::Arg::display(&(table.name))),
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
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Info,
					&tr!("sqlite.browse.not_a_link_or_a_file"),
					&text,
				);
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
		MenuItem::new(tr!("sqlite.browse.edit_cell"))
			.lead(Icon::Pen)
			.sub(crate::view::menus::glyphs("⌘E"))
			.on_click(move |app: &mut Tern| open_cell(app, id, p.row, p.col)),
		MenuItem::separator(),
		chord_item(id, Chord::SetNull, Some(Icon::SlashCircle), !can),
		chord_item(id, Chord::Cut, Some(Icon::Scissors), !can),
		MenuItem::new(tr!("sqlite.browse.copy"))
			.lead(Icon::Copy)
			.sub(crate::view::menus::glyphs("⌘C"))
			.on_click(move |app: &mut Tern| {
				copy_as(app, id, clipboard::Copy::Plain);
			}),
		chord_item(id, Chord::CopyHeaders, Some(Icon::Table), false),
		chord_item(id, Chord::CopySql, Some(Icon::Code), false),
		MenuItem::new(tr!("sqlite.browse.paste"))
			.lead(Icon::Clipboard)
			.sub(crate::view::menus::glyphs("⌘V"))
			.disabled(!can)
			.on_click(move |app: &mut Tern| {
				app.input.paste = Some(crate::view::Paste::Pane);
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
		MenuItem::new(tr!("sqlite.browse.duplicate_record", count = n))
			.sub(crate::view::menus::chord(&keymap::shown_caps(&keymap::Action::Sqlite(
				keymap::SqliteChord::Browse(Chord::DuplicateRecord),
			))))
			.disabled(!can)
			.on_click(move |app: &mut Tern| run(app, id, Chord::DuplicateRecord)),
		MenuItem::new(tr!("sqlite.browse.delete_record", count = n))
			.lead(Icon::Trash)
			.sub(crate::view::menus::chord(&keymap::shown_caps(&keymap::Action::Sqlite(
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
			let i = app.stage.sqlite(id).map_or_default(|v| v.browse.current);
			rename_tab(app, id, i);
		},
		Chord::CloseTab => {
			let i = app.stage.sqlite(id).map_or_default(|v| v.browse.current);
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
		tab.model.clear(None);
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
	let message = stencil_system::MessageBox {
		kind:     stencil_system::MessageKind::Question,
		title:    Some(tr!("sqlite.browse.load_every_row_first").into_owned()),
		message:  tr!("sqlite.browse.not_all_rows_are_loaded_load_them").into_owned(),
		detail:   Some(tr!("sqlite.browse.loading_a_big_table_can_take_a").into_owned()),
		buttons:  vec![
			tr!("sqlite.browse.load_and_select_all").into_owned(),
			tr!("sqlite.browse.cancel").into_owned(),
		],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	};
	ask(app, message, move |app| {
		load_all(app, id);
		if let Some(tab) = app.stage.sqlite_mut(id).and_then(tab_mut) {
			tab.focus = None;
		}
		with_current(app, id, &mut |ctx| ctx.grid.select_all(ctx.ui));
		selection_changed(app, id);
	});
}

/// Asks the area's native question `message` (load every row, paste
/// anyway); its button 0 runs `yes`.
fn ask(app: &mut Tern, message: stencil_system::MessageBox, yes: impl FnOnce(&mut Tern) + 'static) {
	super::message_box_then(app, message, move |app, result| {
		if matches!(result, stencil_system::DialogResult::Message { button: 0, .. }) {
			yes(app);
		}
	});
}

/// Loads every row of block `id`'s current tab (DB4S `completeCache`).
pub fn load_all(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let SqliteView { browse, db, .. } = view;
	if let (Some(tab), Some(db)) = (browse.tab_mut(), db.as_deref()) {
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
	// A new record's field on the phone: the value waits for Insert.
	if super::phone::take_draft(app, id, cell, &value) {
		let mut followed = cell.clone();
		followed.value = value;
		cell::follow(app, id, Some(followed));
		return;
	}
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
	let selection = tab.grid.selection().clone();
	let mode = match mode {
		clipboard::Copy::Plain => CopyMode::Tsv,
		clipboard::Copy::Headers => CopyMode::TsvWithHeaders,
		clipboard::Copy::Sql => CopyMode::SqlInsert,
	};
	let Some(clip) = (BrowseSource { app, id }).copy(&selection, mode) else {
		return false;
	};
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
		"label": RecordRange::of(tab).label(),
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

/// A cell a script names, written `ROW:COL`: a 1-based row and a column
/// name, `rowid` for the rowid column, or a 1-based column number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellAt {
	/// The row, from 0.
	pub row: usize,
	/// The column as written.
	pub col: String,
}

impl FromStr for CellAt {
	type Err = String;

	fn from_str(s: &str) -> Result<Self, String> {
		let (row, col) = s
			.split_once(':')
			.ok_or_else(|| tr!("sqlite.browse.expected_row_column").into_owned())?;
		let row: usize = row
			.parse()
			.map_err(|_| tr!("sqlite.browse.bad_row_row", row = format!("{:?}", row)))?;
		Ok(Self { row: row.max(1) - 1, col: col.to_owned() })
	}
}

impl fmt::Display for CellAt {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}:{}", self.row + 1, self.col)
	}
}

impl Arg for CellAt {}

/// Which Data Browser tab `sqlite browse tab` works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum TabOp {
	/// Opens a new tab.
	#[op("new")]
	New,
	/// Closes the current tab.
	#[op("close")]
	Close,
	/// Switches to the `n`th tab (from 1).
	#[op("{n}")]
	Nth(usize),
}

/// The grid column `name` names in `tab` (a column name, `rowid`, or a
/// 1-based number).
#[cfg(native)]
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
#[derive(Clone, Debug, PartialEq, Grammar)]
pub enum Script {
	/// Runs a column tools command (filter, sort, hide, format, …).
	#[op(flatten)]
	Columns(columns::Script),
	/// Shows a table or view, by its name or its schema-qualified name.
	#[op("sqlite browse table {name}")]
	Table(String),
	/// Selects a cell, or the range from one cell to another.
	#[op("sqlite browse select {from} [{to}]")]
	Select(CellAt, Option<CellAt>),
	/// Selects rows `from` through `to` (from 1).
	#[op("sqlite browse rows {from} {to}")]
	Rows(usize, usize),
	/// Opens the inline editor on a cell, typing the text when one is given.
	#[op("sqlite browse edit {cell} [{text}]")]
	Edit(CellAt, Option<String>),
	/// Commits the inline editor.
	#[op("sqlite browse commit")]
	Commit,
	/// Edits a cell to the text at once.
	#[op("sqlite browse set {cell} {text...}")]
	Set(CellAt, String),
	/// Runs a Browse Data chord by its id.
	#[op("sqlite browse key {chord}")]
	Key(String),
	/// Copies the selection.
	#[op("sqlite browse copy")]
	Copy,
	/// Copies the selection under a row of column names.
	#[op("sqlite browse copy headers")]
	CopyHeaders,
	/// Copies the selection as `INSERT` statements.
	#[op("sqlite browse copy sql")]
	CopySql,
	/// Pastes text (rows split by newlines, cells by tabs).
	#[op("sqlite browse paste {text...}")]
	Paste(String),
	/// Opens the find bar and finds the text.
	#[op("sqlite browse find {text} [case] [whole] [regex]")]
	Find {
		/// What to find.
		text:  String,
		/// Match case.
		case:  bool,
		/// The whole cell must match.
		whole: bool,
		/// The text is a regular expression.
		regex: bool,
	},
	/// Replaces the current match with the text, or every match with `all`.
	#[op("sqlite browse replace {with} [all]")]
	Replace(String, bool),
	/// Opens a record header's context menu (rows from 1).
	#[op("sqlite browse menu row {row}")]
	MenuRow(usize),
	/// Opens a cell's context menu.
	#[op("sqlite browse menu {cell}")]
	Menu(CellAt),
	/// Opens a new tab, closes the current one or switches to one.
	#[op("sqlite browse tab {tab}")]
	Tab(TabOp),
	/// Goes to a row (from 1).
	#[op("sqlite browse goto {row}")]
	Goto(usize),
	/// Follows a cell's foreign key, as a ⌘⇧-click does.
	#[op("sqlite browse jump {cell}")]
	Jump(CellAt),
	/// Runs a column tools chord by its id (`clear_filters`, …).
	///
	/// Last: its form takes any word after `sqlite browse`.
	#[op("sqlite browse {chord}")]
	ColumnChord(columns::ColumnChord),
}

impl Script {
	/// Runs it on block `id`.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let fail = |m: String| CommandError::Failed(m);
		let pos = |app: &Tern, at: &CellAt| -> Result<Pos, CommandError> {
			let tab = app
				.stage
				.sqlite(id)
				.and_then(tab)
				.ok_or_else(|| fail(tr!("sqlite.browse.no_table_shows").into_owned()))?;
			let col = column_index(tab, &at.col).ok_or_else(|| {
				fail(tr!("sqlite.browse.no_column_value", value = format!("{:?}", at.col)))
			})?;
			Ok(Pos::new(at.row, col))
		};
		match self {
			Self::Columns(script) => return script.run(app, id),
			Self::ColumnChord(c) => return c.run(app, id),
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
					.ok_or_else(|| {
						fail(tr!(
							"sqlite.browse.no_table_or_view_is_called_name",
							name = format!("{:?}", name)
						))
					})?;
				show_table(app, id, &table);
			},
			Self::Select(a, b) => {
				let a = pos(app, a)?;
				let b = b.as_ref().map(|b| pos(app, b)).transpose()?;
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
					.ok_or_else(|| {
						fail(tr!("sqlite.browse.no_browse_chord_k", k = format!("{:?}", k)))
					})?;
				focus_grid(app, id);
				run(app, id, chord);
			},
			Self::Copy | Self::CopyHeaders | Self::CopySql => {
				let mode = match self {
					Self::CopyHeaders => clipboard::Copy::Headers,
					Self::CopySql => clipboard::Copy::Sql,
					_ => clipboard::Copy::Plain,
				};
				focus_grid(app, id);
				if !copy_as(app, id, mode) {
					return Err(fail(tr!("sqlite.browse.nothing_selected_to_copy").into_owned()));
				}
			},
			Self::Paste(text) => {
				focus_grid(app, id);
				paste(app, id, text);
			},
			Self::Find { text, case, whole, regex } => {
				let options =
					stencil_db::sqlite::find::Options { case: *case, whole: *whole, regex: *regex };
				find::run(app, id, text, options);
			},
			Self::Replace(with, all) => find::run_replace(app, id, with, *all),
			Self::MenuRow(n) => script_menu(app, id, n.saturating_sub(1), 1, true),
			Self::Menu(at) => {
				let p = pos(app, at)?;
				script_menu(app, id, p.row, p.col, false);
			},
			Self::Tab(TabOp::New) => new_tab(app, id, None),
			Self::Tab(TabOp::Close) => {
				let i = app.stage.sqlite(id).map_or_default(|v| v.browse.current);
				close_tab(app, id, i);
			},
			Self::Tab(TabOp::Nth(n)) => set_current(app, id, n.saturating_sub(1)),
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

/// Opens the context menu of record `row` (`header`) or of cell
/// (`row`, `col`) of block `id` as a secondary click there does: the grid
/// takes focus and selects first.
#[cfg(native)]
fn script_menu(app: &mut Tern, id: u64, row: usize, col: usize, header: bool) {
	let at = app
		.stage
		.sqlite(id)
		.and_then(tab)
		.map(|t| app.ui.rect(t.grid.root()));
	let z = crate::view::zoom::factor(app);
	let (x, y) = at.map_or((200.0, 200.0), |r| (r.x + 160.0 * z, r.y + 80.0 * z));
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
}

#[cfg(test)]
mod tests {
	use super::{Script, thousands};

	#[test]
	fn scripts_round_trip() {
		for (line, spelled) in [
			("sqlite browse table \"albums\"", "sqlite browse table albums"),
			("sqlite browse select 2:title 4:notes", "sqlite browse select 2:title 4:notes"),
			("sqlite browse select 2:5", "sqlite browse select 2:5"),
			("sqlite browse rows 1 3", "sqlite browse rows 1 3"),
			("sqlite browse edit 2:artist_id", "sqlite browse edit 2:artist_id"),
			("sqlite browse edit 1:title \"New\\tname\"", "sqlite browse edit 1:title \"New\\tname\""),
			("sqlite browse commit", "sqlite browse commit"),
			("sqlite browse set 3:released 1999", "sqlite browse set 3:released 1999"),
			(
				"sqlite browse set 1:title Blue Train (Remastered)",
				"sqlite browse set 1:title \"Blue Train (Remastered)\"",
			),
			("sqlite browse key set_null", "sqlite browse key set_null"),
			("sqlite browse copy", "sqlite browse copy"),
			("sqlite browse copy sql", "sqlite browse copy sql"),
			("sqlite browse paste \"a\\tb\\nc\\td\"", "sqlite browse paste \"a\\tb\\nc\\td\""),
			("sqlite browse find \"Rock\" case whole", "sqlite browse find Rock case whole"),
			("sqlite browse replace \"Pop\" all", "sqlite browse replace Pop all"),
			("sqlite browse menu row 2", "sqlite browse menu row 2"),
			("sqlite browse menu 2:released", "sqlite browse menu 2:released"),
			("sqlite browse tab new", "sqlite browse tab new"),
			("sqlite browse tab 2", "sqlite browse tab 2"),
			("sqlite browse goto 40", "sqlite browse goto 40"),
			("sqlite browse jump 1:artist_id", "sqlite browse jump 1:artist_id"),
			("sqlite browse filter name e", "sqlite browse filter name e"),
			("sqlite browse clear_filters", "sqlite browse clear_filters"),
			("sqlite browse format_toolbar", "sqlite browse format_toolbar"),
			// `#` starts a comment: the color never reaches the command.
			("sqlite browse fmt bg #ffd320", "sqlite browse fmt bg"),
		] {
			let script: Script = line.parse().unwrap_or_else(|e| panic!("{line}: {e}"));
			assert_eq!(script.to_string(), spelled, "{line}");
			assert_eq!(spelled.parse::<Script>(), Ok(script), "{spelled}");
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
