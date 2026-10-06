//! Browse Data column tools (DB4S `TableBrowser` header menu, sorting,
//! column search, Save Table As, encodings, view unlocking).
//!
//! Everything here edits the shown table's project settings
//! (`BrowseSettings`) and asks the grid to fetch again
//! ([`super::requery`]); the grid applies the column layout through
//! [`configure`] and draws sort marks with [`header_sort`]:
//!
//! - header click sorts by that column alone (again: flips), ⌘-click adds it to
//!   (or flips it in) a multi-column sort; Clear Sorting.
//! - the header menu: Show rowid column (tables with a rowid), Freeze columns
//!   up to here, Hide column(s), Show all columns, Select column, Unlock view
//!   editing (views: a pseudo primary key), Edit display format…, Set encoding…
//!   / for all tables…, Copy column name; Conditional formats…
//! - resizing stores widths; a table first shown fits its columns.
//! - the column tools: Clear Filters, Clear Sorting, Save table as ▾ (CSV,
//!   JSON, view), the format toolbar toggle, Find column, and the global
//!   filter.
//! - Find column: a bar matching column names (case option), ⏎ / ⇧⏎ or the
//!   arrows step with wrap-around, the match is selected and scrolled to.

use std::fmt;

use stencil_kit::{
	Checkbox, CheckboxHandle, Combo, Dialog, DialogHandle, DialogSize, FieldHandle, MenuItem,
	SearchField, TextField, form,
	grid::{Pos, SelectMode, Sort},
};
use stencil_sqlite::{
	conn::Conn,
	ident::{self, ObjectId},
	project::BrowseSettings,
	query::{self, Additive, Direction, Query},
};
use stencil_ui::{Component, Event, EventKind, Key, Modifiers, NodeId, Ui, ui};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use super::{
	super::{Reload, SqliteView, dialogs},
	condformats, display, filters, formats,
};
use crate::{
	session::sqlite::SqliteBlock,
	settings::sqlite::SqliteSettings,
	view::{
		Tern,
		keymap::{self, sqlite::browse::Key as Chord},
		menus,
	},
};

/// A finished worker job's continuation.
type Then = Box<dyn FnOnce(&mut Tern)>;

/// A worker job in flight: polled until its result turns into a
/// continuation.
type Job = Box<dyn FnMut() -> Option<Then>>;

/// The column tools' state in the Browse area.
pub struct ColumnsView {
	/// Clear Filters.
	clear_filters: NodeId,
	/// Clear Sorting.
	clear_sort:    NodeId,
	/// The format toolbar toggle.
	format_toggle: NodeId,
	/// The Find column toggle.
	find_toggle:   NodeId,
	/// The filter fields and the global filter.
	pub filters:   filters::Filters,
	/// The format toolbar.
	pub toolbar:   formats::Toolbar,
	/// The Find column bar.
	finder:        Finder,
	/// The conditional formats manager, while open.
	pub condfmt:   Option<condformats::Editor>,
	/// The display format dialog, while open.
	pub display:   Option<display::Editor>,
	/// The small prompts (view name, encoding, pseudo primary key).
	prompt:        Option<Prompt>,
	/// Worker jobs in flight.
	jobs:          Vec<Job>,
	/// Continuations of finished jobs, run on the next sync.
	landed:        Vec<Then>,
}

/// An open prompt dialog.
struct Prompt {
	/// The dialog.
	dialog: DialogHandle,
	/// Its text field (name, encoding).
	field:  Option<FieldHandle>,
	/// Its checkboxes (pseudo primary key columns) with their names.
	checks: Vec<(String, CheckboxHandle)>,
}

/// The Find column bar.
struct Finder {
	/// `.sq-findcol`.
	root:  NodeId,
	/// The name field.
	field: FieldHandle,
	/// Case sensitive.
	case:  CheckboxHandle,
	/// The match counter.
	count: NodeId,
	/// Shown.
	open:  bool,
	/// The last match (grid column).
	last:  Option<usize>,
}

/// Mounts the column tools into `tools` (the Browse toolbar's trailing
/// end) and the format toolbar and Find column bar into `bar` (under it),
/// for block `id`.
pub fn mount(ui: &mut Ui<Tern>, tools: NodeId, bar: NodeId, id: u64) -> ColumnsView {
	let r = ui!(ui, tools =>
		<span class="sq-coltools">
			<button ref=clear_filters class="icon-btn sq-hb"
				on:click={move |app: &mut Tern, _| run(app, id, Chord::ClearFilters)}><i:funnel-x/></button>
			<button ref=clear_sort class="icon-btn sq-hb"
				on:click={move |app: &mut Tern, _| run(app, id, Chord::ClearSorting)}><i:sort-x/></button>
			<button ref=save class="icon-btn sq-hb" aria-label="Save table as" title="Save table as"
				aria-haspopup="menu"
				on:click={move |app: &mut Tern, ev| save_menu(app, id, ev)}><i:download/></button>
			<span class="sq-div"/>
			<button ref=format class="icon-btn sq-hb sq-tg" aria-pressed="false"
				on:click={move |app: &mut Tern, _| run(app, id, Chord::FormatToolbar)}><i:palette/></button>
			<button ref=find class="icon-btn sq-hb sq-tg" aria-pressed="false"
				on:click={move |app: &mut Tern, _| run(app, id, Chord::FindColumn)}><i:columns/></button>
			<span ref=global class="sq-gslot"/>
		</span>
	);
	for (node, chord) in [
		(r.clear_filters, Chord::ClearFilters),
		(r.clear_sort, Chord::ClearSorting),
		(r.format, Chord::FormatToolbar),
		(r.find, Chord::FindColumn),
	] {
		ui.set_attr(node, "title", chord_title(chord));
		ui.set_attr(node, "aria-label", chord.label());
	}
	let _ = r.save;
	let filters = filters::Filters::mount(ui, r.global, id);
	let toolbar = formats::Toolbar::mount(ui, bar, id);
	let finder = mount_finder(ui, bar, id);
	ColumnsView {
		clear_filters: r.clear_filters,
		clear_sort: r.clear_sort,
		format_toggle: r.format,
		find_toggle: r.find,
		filters,
		toolbar,
		finder,
		condfmt: None,
		display: None,
		prompt: None,
		jobs: Vec::new(),
		landed: Vec::new(),
	}
}

/// Mounts the Find column bar (hidden).
fn mount_finder(ui: &mut Ui<Tern>, bar: NodeId, id: u64) -> Finder {
	let r = ui!(ui, bar =>
		<div class="sq-findcol" role="search" aria-label="Find column" hidden="">
			<span ref=field class="sq-findcol-field"/>
			<span ref=case class="sq-findcol-case"/>
			<span ref=count class="sq-findcol-n"/>
			<button class="icon-btn sq-hb" aria-label="Previous column" title="Previous column  ⇧⏎"
				on:click={move |app: &mut Tern, _| step(app, id, false)}><i:chev-up/></button>
			<button class="icon-btn sq-hb" aria-label="Next column" title="Next column  ⏎"
				on:click={move |app: &mut Tern, _| step(app, id, true)}><i:arrow-down/></button>
			<span class="sq-sp"/>
			<button class="icon-btn sq-hb" aria-label="Close" title="Close  Esc"
				on:click={move |app: &mut Tern, _| set_finder(app, id, false)}><i:x/></button>
		</div>
	);
	let field = SearchField::<Tern>::default()
		.sm(true)
		.placeholder("Enter column name")
		.label("Column name")
		.on_input(move |app: &mut Tern, _: &str| search(app, id, true, true))
		.on_escape(move |app: &mut Tern| set_finder(app, id, false))
		.mount(ui, r.field);
	ui.set_attr(field.input, "spellcheck", "false");
	let input = field.input;
	ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(Key::Enter) && !ev.mods.meta && !ev.mods.ctrl && !ev.mods.alt {
			ev.prevent();
			step(app, id, !ev.mods.shift);
		}
	});
	let case = Checkbox::<Tern>::default()
		.label("Case sensitive")
		.on_change(move |app: &mut Tern, _| search(app, id, true, true))
		.mount(ui, r.case);
	Finder { root: r.root, field, case, count: r.count, open: false, last: None }
}

impl ColumnsView {
	/// Whether a job of its own is in flight.
	pub fn busy(&self) -> bool {
		!self.jobs.is_empty() || !self.landed.is_empty()
	}

	/// Takes finished jobs (their continuations run on the next sync);
	/// whether any landed.
	pub fn poll(&mut self) -> bool {
		let mut landed = false;
		self.jobs.retain_mut(|job| match job() {
			Some(then) => {
				self.landed.push(then);
				landed = true;
				false
			},
			None => true,
		});
		landed
	}
}

/// Runs `job` on block `view`'s connection; `then` gets its result on the
/// UI thread.
pub fn spawn<T: Send + 'static>(
	view: &mut SqliteView,
	job: impl FnOnce(&mut Conn) -> T + Send + 'static,
	then: impl FnOnce(&mut Tern, T) + 'static,
) {
	let Some(db) = &view.db else { return };
	let mut pending = db.call(job);
	let mut then = Some(then);
	view.browse.columns.jobs.push(Box::new(move || {
		let value = pending.take()?;
		let then = then.take()?;
		Some(Box::new(move |app: &mut Tern| then(app, value)) as Then)
	}));
}

/// The keycaps of `chord` (empty: no key).
pub fn caps(chord: Chord) -> String {
	keymap::shown_caps(&keymap::Action::Sqlite(keymap::SqliteChord::Browse(chord))).concat()
}

/// `"Label  ⌘K"` for a title.
pub fn chord_title(chord: Chord) -> String {
	let caps = caps(chord);
	if caps.is_empty() {
		chord.label().to_owned()
	} else {
		format!("{}  {caps}", chord.label())
	}
}

/// Whether the shown relation can show its rowid column (DB4S: tables
/// with a rowid; not views nor `WITHOUT ROWID` tables).
pub fn rowid_allowed(query: &Query) -> bool {
	!query.is_view && !query.has_custom_rowid()
}

/// Applies `settings`' column layout to `grid`.
///
/// This is DB4S's `TableBrowser::refresh` part: the rowid column 0 hidden
/// unless shown and allowed, hidden columns, frozen columns, stored widths, and
/// the filter row. The grid calls it before `Grid::refresh`.
pub fn configure(
	_ui: &mut Ui<Tern>,
	grid: &mut stencil_kit::Grid,
	settings: &BrowseSettings,
	query: &Query,
) {
	let mut hidden = Vec::new();
	if !(settings.show_rowid && rowid_allowed(query)) {
		hidden.push(0);
	}
	let cols = query.columns.len() + 1;
	hidden.extend(
		settings
			.hidden_columns
			.iter()
			.filter(|&(&c, &h)| h && c > 0)
			.filter_map(|(&c, _)| usize::try_from(c).ok())
			.filter(|&c| c < cols),
	);
	grid.set_hidden(&hidden);
	grid.set_frozen(settings.frozen_columns.min(cols));
	for (&c, &w) in &settings.column_widths {
		if let (Ok(c), Ok(w)) = (usize::try_from(c), u16::try_from(w)) {
			grid.set_width(c, f32::from(w));
		}
	}
	grid.set_extra_row(true);
}

/// The sort mark of grid column `col` (DB4S's ` ▴`/` ▾` with an ordinal
/// once several columns sort).
pub fn header_sort(query: &Query, col: usize) -> Option<Sort> {
	let name = if col == 0 {
		query::ROWID.to_owned()
	} else {
		query.columns.get(col - 1)?.clone()
	};
	let at = query
		.order
		.iter()
		.position(|o| !o.is_expression && o.expr == name)?;
	let ordinal = (query.order.len() > 1).then(|| u16::try_from(at + 1).unwrap_or(u16::MAX));
	Some(Sort { descending: query.order[at].direction == Direction::Descending, ordinal })
}

/// The sort column name of grid column `col` (`_rowid_` for column 0).
fn sort_name(app: &Tern, id: u64, col: usize) -> Option<String> {
	if col == 0 {
		Some(query::ROWID.to_owned())
	} else {
		filters::column_name(app, id, col)
	}
}

/// The current table of block `id`.
fn table(app: &Tern, id: u64) -> Option<ObjectId> {
	app.stage
		.sqlite(id)
		.and_then(super::tab)
		.map(|t| t.table.clone())
}

/// The current table's settings (defaults when it has none yet).
fn settings(app: &Tern, id: u64) -> BrowseSettings {
	table(app, id)
		.and_then(|t| {
			super::super::block_of(&app.session, id)?
				.project
				.settings(&t)
				.cloned()
		})
		.unwrap_or_default()
}

/// Changes the current table's settings with `f`, then fetches again.
fn update(app: &mut Tern, id: u64, f: impl FnOnce(&mut BrowseSettings)) {
	let Some(table) = table(app, id) else { return };
	app.session
		.update_sqlite_project(id, |p| f(p.settings_mut(&table)));
	super::requery(app, id);
}

/// A header click on grid column `col` (DB4S `headerClicked`): sorts
/// (⌘/⌃ adds to the sort), then selects the column's first cell.
pub fn header_click(app: &mut Tern, id: u64, col: usize, mods: Modifiers) {
	let additive = if mods.meta || mods.ctrl {
		Additive::Yes
	} else {
		Additive::No
	};
	sort(app, id, col, additive);
}

/// Sorts by grid column `col`.
fn sort(app: &mut Tern, id: u64, col: usize, additive: Additive) {
	let Some(name) = sort_name(app, id, col) else {
		return;
	};
	update(app, id, |s| query::click_sort(&mut s.sort, &name, additive));
	if let Some(tab) = app.stage.sqlite_mut(id).and_then(super::tab_mut) {
		tab.grid
			.select(&mut app.ui, Pos::new(0, col), SelectMode::Replace);
	}
}

/// The grid column the header menu acts on: the clicked one, else the
/// current cell's (else the first data column).
fn current_col(app: &Tern, id: u64) -> usize {
	app.stage
		.sqlite(id)
		.and_then(super::tab)
		.and_then(|t| t.grid.current())
		.map_or(1, |p| p.col)
}

/// The header menu of grid column `col` (`None`: the corner) at viewport
/// (`x`, `y`) (DB4S `popupHeaderMenu`).
pub fn header_menu(app: &mut Tern, id: u64, col: Option<usize>, x: f32, y: f32) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = super::tab(view) else { return };
	let s = settings(app, id);
	let query = &tab.query;
	let col = col.unwrap_or(1).min(query.columns.len());
	let name = filters::column_name(app, id, col).unwrap_or_else(|| query.rowid_header());
	let item = |chord: Chord| MenuItem::new(chord.label()).sub(caps(chord));
	let mut items = vec![MenuItem::section(name)];
	if rowid_allowed(query) {
		items.push(
			item(Chord::ShowRowid)
				.checked(s.show_rowid)
				.on_click(move |app: &mut Tern| show_rowid(app, id, None)),
		);
	}
	let frozen = s.frozen_columns != 0;
	items.push(
		item(Chord::FreezeColumns)
			.checked(frozen)
			.on_click(move |app: &mut Tern| freeze(app, id, col)),
	);
	items.push(item(Chord::HideColumns).on_click(move |app: &mut Tern| hide(app, id, Some(col))));
	let any_hidden = s.hidden_columns.iter().any(|(&c, &h)| h && c > 0);
	items.push(
		item(Chord::ShowAllColumns)
			.disabled(!any_hidden)
			.on_click(move |app: &mut Tern| show_all(app, id)),
	);
	items
		.push(item(Chord::SelectColumn).on_click(move |app: &mut Tern| select_column(app, id, col)));
	items.push(MenuItem::separator());
	if query.is_view {
		let unlocked = query.has_custom_rowid();
		items.push(
			item(Chord::UnlockView)
				.checked(unlocked)
				.on_click(move |app: &mut Tern| unlock(app, id)),
		);
	}
	items.push(
		item(Chord::EditDisplayFormat)
			.disabled(col == 0)
			.on_click(move |app: &mut Tern| display::open(app, id, col)),
	);
	items.push(
		item(Chord::EditCondFormats).on_click(move |app: &mut Tern| condformats::open(app, id, col)),
	);
	items.push(MenuItem::separator());
	items
		.push(item(Chord::SetEncoding).on_click(move |app: &mut Tern| ask_encoding(app, id, false)));
	items.push(
		item(Chord::SetEncodingAll).on_click(move |app: &mut Tern| ask_encoding(app, id, true)),
	);
	items.push(MenuItem::separator());
	items.push(item(Chord::CopyColumnName).on_click(move |app: &mut Tern| copy_name(app, id, col)));
	menus::open_at(app, x, y, items);
}

/// Show rowid column (DB4S `showRowidColumn`): toggles, or sets `on`.
fn show_rowid(app: &mut Tern, id: u64, on: Option<bool>) {
	let allowed = app
		.stage
		.sqlite(id)
		.and_then(super::tab)
		.is_some_and(|t| rowid_allowed(&t.query));
	if !allowed {
		return;
	}
	update(app, id, |s| {
		s.show_rowid = on.unwrap_or(!s.show_rowid);
		s.column_widths.remove(&0);
	});
}

/// Freeze columns (DB4S `freezeColumns`): up to grid column `col`, or
/// none when some are frozen.
fn freeze(app: &mut Tern, id: u64, col: usize) {
	update(app, id, |s| s.frozen_columns = if s.frozen_columns == 0 { col + 1 } else { 0 });
}

/// Hide column(s) (DB4S `hideColumns`): the fully selected columns, else
/// `col` (or the current one); if every data column ends hidden, column
/// 1 shows again.
fn hide(app: &mut Tern, id: u64, col: Option<usize>) {
	let Some(tab) = app.stage.sqlite(id).and_then(super::tab) else {
		return;
	};
	let (rows, cols) = tab.grid.shape();
	let mut targets: Vec<usize> = tab
		.grid
		.selection()
		.full_columns(rows)
		.into_iter()
		.flatten()
		.collect();
	if targets.is_empty() || col.is_some_and(|c| !targets.contains(&c)) {
		targets = vec![col.unwrap_or_else(|| current_col(app, id))];
	}
	let count = tab.query.columns.len();
	update(app, id, |s| {
		for c in targets
			.iter()
			.copied()
			.filter(|&c| c >= 1 && c < cols.max(count + 1))
		{
			if let Ok(c) = i32::try_from(c) {
				s.hidden_columns.insert(c, true);
			}
		}
		let all = (1..=count)
			.all(|c| i32::try_from(c).is_ok_and(|c| s.hidden_columns.get(&c) == Some(&true)));
		if all && count > 0 {
			s.hidden_columns.insert(1, false);
		}
	});
}

/// Show all columns.
fn show_all(app: &mut Tern, id: u64) {
	update(app, id, |s| {
		for (&c, hidden) in &mut s.hidden_columns {
			if c > 0 {
				*hidden = false;
			}
		}
	});
}

/// Selects grid column `col` (DB4S ⌃Space).
fn select_column(app: &mut Tern, id: u64, col: usize) {
	if let Some(tab) = app.stage.sqlite_mut(id).and_then(super::tab_mut) {
		tab.grid
			.select_columns(&mut app.ui, col, SelectMode::Replace);
	}
}

/// Copy column name.
fn copy_name(app: &mut Tern, id: u64, col: usize) {
	let Some(name) = filters::column_name(app, id, col) else {
		return;
	};
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		"Copied column name",
		&name,
	);
	app.ui.input.copied = Some(name);
}

/// Stores resized widths (DB4S `updateColumnWidth`).
pub fn resized(app: &mut Tern, id: u64, widths: &[(usize, f32)]) {
	let Some(table) = table(app, id) else { return };
	app.session.update_sqlite_project(id, |p| {
		let s = p.settings_mut(&table);
		for &(c, w) in widths {
			#[expect(
				clippy::cast_possible_truncation,
				reason = "column widths are small positive pixel counts"
			)]
			if let Ok(c) = i32::try_from(c) {
				s.column_widths.insert(c, w.round() as i32);
			}
		}
	});
}

/// Clear Sorting.
fn clear_sort(app: &mut Tern, id: u64) {
	update(app, id, |s| s.sort.clear());
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Success, "Cleared sorting", "");
}

/// The Save Table As menu (DB4S `actionSaveFilterAsPopup`).
fn save_menu(app: &mut Tern, id: u64, ev: &Event) {
	let r = app.ui.rect(ev.current);
	let item = |chord: Chord| MenuItem::new(chord.label()).sub(caps(chord));
	let writable = app.stage.sqlite(id).is_some_and(SqliteView::writable);
	let items = vec![
		item(Chord::ExportCsv)
			.on_click(move |app: &mut Tern| export(app, id, dialogs::DataKind::Csv)),
		item(Chord::ExportJson)
			.on_click(move |app: &mut Tern| export(app, id, dialogs::DataKind::Json)),
		MenuItem::separator(),
		item(Chord::SaveAsView)
			.disabled(!writable)
			.on_click(move |app: &mut Tern| ask_view(app, id)),
	];
	menus::open_at(app, r.x, r.y + r.h + 4.0, items);
}

/// Export the filtered, sorted rows (DB4S `exportCsvFilteredTable`).
fn export(app: &mut Tern, id: u64, kind: dialogs::DataKind) {
	let Some(tab) = app.stage.sqlite(id).and_then(super::tab) else {
		return;
	};
	let (sql, name) = (tab.query.select_sql(false), tab.table.name.clone());
	dialogs::export_query(app, id, sql, name, kind);
}

/// A prompt's controls: its text field and its named checkboxes.
type Controls = (Option<FieldHandle>, Vec<(String, CheckboxHandle)>);

/// Opens a small prompt dialog over block `id`; `build` fills its body.
fn prompt(
	app: &mut Tern,
	id: u64,
	dialog: Dialog<Tern>,
	build: impl FnOnce(&mut Ui<Tern>, NodeId) -> Controls,
) {
	close_prompt(app, id);
	let Some(root) = app.stage.sqlite(id).map(|v| v.root) else {
		return;
	};
	let handle = dialog
		.on_close(move |app: &mut Tern| {
			if let Some(v) = app.stage.sqlite_mut(id) {
				v.browse.columns.prompt = None;
			}
		})
		.open(&mut app.ui, root);
	let (field, checks) = build(&mut app.ui, handle.body);
	handle.focus_first(&mut app.ui);
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.browse.columns.prompt = Some(Prompt { dialog: handle, field, checks });
	}
}

/// Closes the open prompt.
fn close_prompt(app: &mut Tern, id: u64) {
	if let Some(p) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.browse.columns.prompt.take())
	{
		p.dialog.close(&mut app.ui);
	}
}

/// The open prompt's dialog, field and named checkboxes.
type PromptParts = (DialogHandle, Option<FieldHandle>, Vec<(String, CheckboxHandle)>);

/// The open prompt's parts.
fn prompt_parts(app: &Tern, id: u64) -> Option<PromptParts> {
	let p = app.stage.sqlite(id)?.browse.columns.prompt.as_ref()?;
	Some((p.dialog, p.field, p.checks.clone()))
}

/// Save current filter as view: asks the name (DB4S `saveAsView`).
fn ask_view(app: &mut Tern, id: u64) {
	let Some(tab) = app.stage.sqlite(id).and_then(super::tab) else {
		return;
	};
	let sub = tab.table.name.clone();
	let dialog = Dialog::<Tern>::new("Save as view")
		.subtitle(format!("The filtered, sorted rows of {sub} as a view"))
		.icon(stencil_icons::Icon::Layers)
		.size(DialogSize::Sm)
		.primary("Create view", move |app: &mut Tern| {
			let name = prompt_parts(app, id)
				.and_then(|(_, f, _)| f)
				.map(|f| f.value(&app.ui))
				.unwrap_or_default();
			create_view(app, id, name.trim());
		});
	prompt(app, id, dialog, |ui, body| {
		let rows = form::section(ui, body, None);
		let row = form::row(ui, rows, "View name");
		let field = TextField::<Tern>::default()
			.mono(true)
			.label("View name")
			.mount(ui, row.control);
		ui.set_attr(field.input, "spellcheck", "false");
		(Some(field), Vec::new())
	});
}

/// Creates view `name` over the current query (DB4S `saveAsView`).
pub fn create_view(app: &mut Tern, id: u64, name: &str) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = super::tab(view) else { return };
	let dialog = view.browse.columns.prompt.as_ref().map(|p| p.dialog);
	let error = if name.is_empty() {
		Some(String::from("Please specify the view name."))
	} else if view.schema.relation(&ObjectId::new("main", name)).is_some() {
		Some(String::from(
			"There is already an object with that name. Please choose a different name.",
		))
	} else {
		None
	};
	if let Some(error) = error {
		match dialog {
			Some(d) => {
				d.set_error(&mut app.ui, Some(&error));
				d.shake(&mut app.ui);
			},
			None => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Couldn't create the view",
				&error,
			),
		}
		return;
	}
	let sql = format!("CREATE VIEW {} AS {};", ident::quote(name), tab.query.select_sql(false));
	let detail = name.to_owned();
	close_prompt(app, id);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.exec("Created view", Reload::Schema, move |c| {
			c.execute(&sql, stencil_sqlite::conn::Source::App)?;
			Ok(detail)
		});
	}
}

/// Encodings the encoding field suggests (WHATWG labels `encoding_rs`
/// knows).
const ENCODINGS: [&str; 24] = [
	"UTF-8",
	"UTF-16LE",
	"UTF-16BE",
	"windows-1252",
	"ISO-8859-1",
	"ISO-8859-2",
	"ISO-8859-5",
	"ISO-8859-7",
	"ISO-8859-15",
	"windows-1250",
	"windows-1251",
	"windows-1253",
	"windows-1254",
	"windows-1256",
	"KOI8-R",
	"KOI8-U",
	"macintosh",
	"IBM866",
	"Shift_JIS",
	"EUC-JP",
	"EUC-KR",
	"GBK",
	"gb18030",
	"Big5",
];

/// Whether `name` is an encoding the grid can decode (empty: the
/// database's own).
pub fn valid_encoding(name: &str) -> bool {
	name.is_empty() || encoding_rs::Encoding::for_label(name.trim().as_bytes()).is_some()
}

/// Set encoding… (DB4S `setTableEncoding`): asks for the table's (or,
/// `all`, every table's) encoding.
fn ask_encoding(app: &mut Tern, id: u64, all: bool) {
	let current = settings(app, id).encoding;
	let lead = if all {
		"Choose a new encoding for all tables."
	} else {
		"Choose a new encoding for this table."
	};
	let dialog = Dialog::<Tern>::new(if all {
		"Set encoding for all tables"
	} else {
		"Set encoding"
	})
	.size(DialogSize::Sm)
	.primary("Set encoding", move |app: &mut Tern| {
		let text = prompt_parts(app, id)
			.and_then(|(_, f, _)| f)
			.map(|f| f.value(&app.ui))
			.unwrap_or_default();
		set_encoding(app, id, text.trim(), all);
	});
	prompt(app, id, dialog, move |ui, body| {
		form::help(ui, body, &format!("{lead} Leave it empty to use the database encoding."));
		let rows = form::section(ui, body, None);
		let row = form::row(ui, rows, "Encoding");
		let combo = Combo::<Tern>::default()
			.mono(true)
			.label("Encoding")
			.placeholder("Database encoding")
			.value(current)
			.suggestions(ENCODINGS.map(String::from).to_vec())
			.mount(ui, row.control);
		(Some(combo.field()), Vec::new())
	});
}

/// Sets the current table's encoding (and, `all`, the project default and
/// every stored table's).
pub fn set_encoding(app: &mut Tern, id: u64, name: &str, all: bool) {
	if !valid_encoding(name) {
		let message = "This encoding is either not valid or not supported.";
		match prompt_parts(app, id) {
			Some((d, ..)) => {
				d.set_error(&mut app.ui, Some(message));
				d.shake(&mut app.ui);
			},
			None => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Couldn't set the encoding",
				message,
			),
		}
		return;
	}
	let Some(table) = table(app, id) else { return };
	close_prompt(app, id);
	let name = name.to_owned();
	app.session.update_sqlite_project(id, |p| {
		p.settings_mut(&table).encoding.clone_from(&name);
		if all {
			p.default_encoding.clone_from(&name);
			for t in &mut p.tables {
				t.settings.encoding.clone_from(&name);
			}
		}
	});
	super::requery(app, id);
	let detail = if name.is_empty() {
		String::from("database encoding")
	} else {
		name
	};
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Success, "Set encoding", &detail);
}

/// Unlock view editing (DB4S `unlockViewEditing`): locks an unlocked
/// view, else asks for the pseudo primary key.
fn unlock(app: &mut Tern, id: u64) {
	let Some(tab) = app.stage.sqlite(id).and_then(super::tab) else {
		return;
	};
	if !tab.query.is_view {
		return;
	}
	if tab.query.has_custom_rowid() {
		set_pseudo_pk(app, id, &[]);
		return;
	}
	let columns = tab.query.columns.clone();
	let dialog = Dialog::<Tern>::new("Unlock view editing")
		.subtitle("Pick a pseudo primary key: columns whose values identify each row")
		.icon(stencil_icons::Icon::Lock)
		.size(DialogSize::Sm)
		.primary("Unlock", move |app: &mut Tern| {
			let Some((_, _, checks)) = prompt_parts(app, id) else {
				return;
			};
			let pk: Vec<String> = checks
				.iter()
				.filter(|(_, c)| c.checked(&app.ui))
				.map(|(n, _)| n.clone())
				.collect();
			check_pseudo_pk(app, id, pk);
		});
	prompt(app, id, dialog, move |ui, body| {
		let rows = form::section(ui, body, Some("Key columns"));
		let mut checks = Vec::new();
		for (i, name) in columns.iter().enumerate() {
			let row = form::bare(ui, rows);
			let c = Checkbox::<Tern>::default()
				.label(name.clone())
				.checked(i == 0)
				.mount(ui, row.control);
			checks.push((name.clone(), c));
		}
		(None, checks)
	});
}

/// Tries `pk` on the view (DB4S's `SELECT pk FROM view LIMIT 1`), then
/// unlocks with it, or shows SQLite's message.
pub fn check_pseudo_pk(app: &mut Tern, id: u64, pk: Vec<String>) {
	if pk.is_empty() {
		if let Some((d, ..)) = prompt_parts(app, id) {
			d.set_error(&mut app.ui, Some("Choose at least one column."));
		}
		return;
	}
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(table) = super::tab(view).map(|t| t.table.clone()) else {
		return;
	};
	let cols: Vec<String> = pk.iter().map(|c| ident::quote(c)).collect();
	let sql = format!("SELECT {} FROM {} LIMIT 1;", cols.join(","), table.qualified());
	spawn(
		view,
		move |c| c.query_value(&sql).map(|_| ()).map_err(|e| e.to_string()),
		move |app: &mut Tern, r| match r {
			Ok(()) => set_pseudo_pk(app, id, &pk),
			Err(message) => match prompt_parts(app, id) {
				Some((d, ..)) => d.set_error(&mut app.ui, Some(&message)),
				None => stencil_kit::toast_level(
					&mut app.ui,
					stencil_kit::ToastLevel::Error,
					"Couldn't unlock the view",
					&message,
				),
			},
		},
	);
}

/// Sets the view's pseudo primary key (empty: locks it again).
fn set_pseudo_pk(app: &mut Tern, id: u64, pk: &[String]) {
	close_prompt(app, id);
	let stored = if pk.is_empty() {
		query::ROWID.to_owned()
	} else {
		pk.join(",")
	};
	update(app, id, |s| s.unlock_view_pk = stored);
	let (text, detail) = if pk.is_empty() {
		("Locked view editing", String::new())
	} else {
		("Unlocked view editing", pk.join(", "))
	};
	stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Success, text, &detail);
}

/// The column names the finder searches: grid columns' headers (the
/// rowid's for column 0).
fn names(query: &Query) -> Vec<String> {
	std::iter::once(query.rowid_header())
		.chain(query.columns.iter().cloned())
		.collect()
}

/// The next column whose name contains `text` (DB4S `findNextColumn`):
/// from `last` forward (or backward) with wrap-around, skipping hidden
/// columns; `check_current` tries `last` itself first (typing).
pub fn find_column(
	names: &[String],
	hidden: &dyn Fn(usize) -> bool,
	text: &str,
	case: bool,
	last: Option<usize>,
	forward: bool,
	check_current: bool,
) -> Option<usize> {
	if text.is_empty() || names.is_empty() {
		return None;
	}
	let needle = if case {
		text.to_owned()
	} else {
		text.to_lowercase()
	};
	let hit = |i: usize| {
		!hidden(i) && {
			let n = &names[i];
			if case {
				n.contains(&needle)
			} else {
				n.to_lowercase().contains(&needle)
			}
		}
	};
	let n = names.len();
	let last = last.filter(|&l| l < n);
	if let Some(l) = last
		&& check_current
		&& hit(l)
	{
		return Some(l);
	}
	let order: Vec<usize> = match (last, forward) {
		(Some(l), true) => (l + 1..n).chain(0..l).collect(),
		(Some(l), false) => (0..l).rev().chain((l + 1..n).rev()).collect(),
		(None, true) => (0..n).collect(),
		(None, false) => (0..n).rev().collect(),
	};
	order.into_iter().find(|&i| hit(i))
}

/// Shows or hides the Find column bar.
fn set_finder(app: &mut Tern, id: u64, open: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let f = &mut view.browse.columns.finder;
	f.open = open;
	let (root, input, toggle) = (f.root, f.field.input, view.browse.columns.find_toggle);
	if open {
		app.ui.remove_attr(root, "hidden");
		app.ui.focus(input);
		app.ui.select_input(input);
	} else {
		app.ui.set_attr(root, "hidden", "");
		super::focus_grid(app, id);
	}
	press(&mut app.ui, toggle, open);
}

/// Searches with the finder's text (typing: from the last match itself).
fn search(app: &mut Tern, id: u64, forward: bool, check_current: bool) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = super::tab(view) else { return };
	let f = &view.browse.columns.finder;
	let text = f.field.value(&app.ui);
	let case = f.case.checked(&app.ui);
	let names = names(&tab.query);
	let grid = &tab.grid;
	let found =
		find_column(&names, &|c| grid.is_hidden(c), &text, case, f.last, forward, check_current);
	let total = (0..names.len())
		.filter(|&c| {
			!grid.is_hidden(c)
				&& if case {
					names[c].contains(&text)
				} else {
					names[c].to_lowercase().contains(&text.to_lowercase())
				}
		})
		.count();
	let (count, field) = (f.count, f.field);
	let missing = !text.is_empty() && found.is_none();
	field.set_invalid(&mut app.ui, missing);
	let label = match (text.is_empty(), found) {
		(true, _) => String::new(),
		(false, None) => String::from("No column"),
		(false, Some(_)) => format!("{total} found"),
	};
	app.ui.set_text(count, &label);
	let Some(col) = found else { return };
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.columns.finder.last = Some(col);
	}
	reveal_column(app, id, col);
}

/// Selects grid column `col` and scrolls it into view.
fn reveal_column(app: &mut Tern, id: u64, col: usize) {
	select_column(app, id, col);
	let row = app
		.stage
		.sqlite(id)
		.and_then(super::tab)
		.and_then(|t| t.grid.visible_rows().next())
		.unwrap_or(0);
	super::with_current(app, id, &mut |ctx| {
		ctx.grid
			.scroll_to(ctx.ui, ctx.model, Pos::new(row, col), false);
	});
}

/// Next or previous match.
fn step(app: &mut Tern, id: u64, forward: bool) {
	search(app, id, forward, false);
}

/// Sets a toggle's pressed state.
fn press(ui: &mut Ui<Tern>, node: NodeId, on: bool) {
	ui.set_attr(node, "aria-pressed", if on { "true" } else { "false" });
	ui.toggle_class(node, "on", on);
}

/// Shows or hides the format toolbar.
fn set_toolbar(app: &mut Tern, id: u64, open: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let toggle = view.browse.columns.format_toggle;
	view.browse.columns.toolbar.set_open(&mut app.ui, open);
	press(&mut app.ui, toggle, open);
	app.render();
}

/// Brings the column tools of block `view`'s Browse area up to date
/// (after the grid's own sync): filter fields, enabled tools, the format
/// toolbar and finished jobs.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
	dark: bool,
) {
	for then in view.browse.columns.landed.drain(..) {
		ui.after(0.0, then);
	}
	let id = view.id;
	let Some(tab) = super::tab(view) else { return };
	let stored = block
		.project
		.settings(&tab.table)
		.cloned()
		.unwrap_or_default();
	let sorted = !tab.query.order.is_empty();
	filters::sync(ui, view, id, &stored.filters, &stored.global_filters);
	let c = &view.browse.columns;
	let filtered = !stored.filters.is_empty() || !stored.global_filters.is_empty();
	set_enabled(ui, c.clear_filters, filtered);
	set_enabled(ui, c.clear_sort, sorted);
	formats::sync(ui, view, settings, dark);
}

/// Enables or disables a tool button.
fn set_enabled(ui: &mut Ui<Tern>, node: NodeId, on: bool) {
	if on {
		ui.remove_attr(node, "disabled");
	} else {
		ui.set_attr(node, "disabled", "");
	}
}

/// Whether `chord` can run now.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	let in_sheet = app
		.ui
		.focused()
		.is_some_and(|f| f == view.sheet || app.ui.ancestors(f).any(|a| a == view.sheet));
	if in_sheet {
		return false;
	}
	let Some(tab) = super::tab(view) else {
		return false;
	};
	let s = super::super::block_of(&app.session, view.id)
		.and_then(|b| b.project.settings(&tab.table).cloned())
		.unwrap_or_default();
	match chord {
		Chord::ClearFilters => !s.filters.is_empty() || !s.global_filters.is_empty(),
		Chord::ClearSorting => !s.sort.is_empty(),
		Chord::ShowRowid => rowid_allowed(&tab.query),
		Chord::ShowAllColumns => s.hidden_columns.iter().any(|(&c, &h)| h && c > 0),
		Chord::UnlockView => tab.query.is_view,
		Chord::EditDisplayFormat => tab.grid.current().is_none_or(|p| p.col > 0),
		Chord::SaveAsView => view.writable(),
		Chord::Bold
		| Chord::Italic
		| Chord::Underline
		| Chord::AlignLeft
		| Chord::AlignCenter
		| Chord::AlignRight
		| Chord::AlignJustify
		| Chord::ClearFormat => !tab.grid.selection().is_empty(),
		_ => chord.is_columns(),
	}
}

/// Runs `chord` in block `id`'s Browse area.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	let col = current_col(app, id);
	match chord {
		Chord::ClearFilters => filters::clear(app, id),
		Chord::ClearSorting => clear_sort(app, id),
		Chord::FocusFilter => {
			filters::focus(app, id, col);
		},
		Chord::GlobalFilter => filters::focus_global(app, id),
		Chord::FindColumn => {
			let open = app
				.stage
				.sqlite(id)
				.is_some_and(|v| v.browse.columns.finder.open);
			set_finder(app, id, !open);
		},
		Chord::ShowRowid => show_rowid(app, id, None),
		Chord::FreezeColumns => freeze(app, id, col),
		Chord::HideColumns => hide(app, id, None),
		Chord::ShowAllColumns => show_all(app, id),
		Chord::SelectColumn => select_column(app, id, col),
		Chord::UnlockView => unlock(app, id),
		Chord::EditDisplayFormat => display::open(app, id, col.max(1)),
		Chord::SetEncoding => ask_encoding(app, id, false),
		Chord::SetEncodingAll => ask_encoding(app, id, true),
		Chord::CopyColumnName => copy_name(app, id, col),
		Chord::EditCondFormats => condformats::open(app, id, col),
		Chord::FormatToolbar => {
			let open = app
				.stage
				.sqlite(id)
				.is_some_and(|v| v.browse.columns.toolbar.open);
			set_toolbar(app, id, !open);
		},
		Chord::SaveAsView => ask_view(app, id),
		Chord::ExportCsv => export(app, id, dialogs::DataKind::Csv),
		Chord::ExportJson => export(app, id, dialogs::DataKind::Json),
		Chord::Bold
		| Chord::Italic
		| Chord::Underline
		| Chord::AlignLeft
		| Chord::AlignCenter
		| Chord::AlignRight
		| Chord::AlignJustify
		| Chord::ClearFormat => formats::chord(app, id, chord),
		_ => {},
	}
}

/// Runs `chord` from a button when it applies.
pub fn run(app: &mut Tern, id: u64, chord: Chord) {
	app.session.focus(id);
	let ready = app.stage.sqlite(id).is_some_and(|v| applies(app, v, chord));
	if ready {
		self::chord(app, id, chord);
	}
}

/// The column tools' part of `state.sqlite_blocks.blocks[].browse`: the shown
/// table's settings as the user set them, plus what the tools show.
pub fn state(view: &SqliteView, block: &SqliteBlock) -> serde_json::Value {
	let Some(tab) = super::tab(view) else {
		return serde_json::json!({});
	};
	let s = block
		.project
		.settings(&tab.table)
		.cloned()
		.unwrap_or_default();
	let c = &view.browse.columns;
	let fmt = |f: &stencil_sqlite::format::CondFormat| {
		serde_json::json!({
			"filter": f.filter, "fg": f.fg, "bg": f.bg, "font": f.font, "size": f.size,
			"bold": f.bold, "italic": f.italic, "underline": f.underline, "align": f.align.label(),
		})
	};
	let map = |m: &std::collections::BTreeMap<usize, Vec<stencil_sqlite::format::CondFormat>>| {
		m.iter()
			.map(|(k, v)| (k.to_string(), serde_json::Value::Array(v.iter().map(fmt).collect())))
			.collect::<serde_json::Map<_, _>>()
	};
	serde_json::json!({
		"filters": s.filters,
		"global": s.global_filters,
		"where": tab.query.where_sql(),
		"sort": tab.query.order.iter().map(query::OrderBy::sql).collect::<Vec<_>>(),
		"hidden": (0..=tab.query.columns.len()).filter(|&c| tab.grid.is_hidden(c)).collect::<Vec<_>>(),
		"frozen": tab.grid.frozen(),
		"show_rowid": s.show_rowid,
		"widths": s.column_widths,
		"display_formats": s.display_formats,
		"cond_formats": map(&s.cond_formats),
		"row_id_formats": map(&s.row_id_formats),
		"encoding": s.encoding,
		"pseudo_pk": s.unlock_view_pk,
		"editable": tab.query.is_editable(),
		"toolbar": c.toolbar.open,
		"find_column": c.finder.open.then_some(c.finder.last),
		"dialog": if c.condfmt.is_some() { "condformats" } else if c.display.is_some() { "display" } else if c.prompt.is_some() { "prompt" } else { "" },
		"cond_editor": c.condfmt.as_ref().map(|e| serde_json::json!({"column": e.column(), "formats": e.formats().iter().map(fmt).collect::<Vec<_>>()})),
	})
}

/// A column reference in a script, as the grid's commands spell it: a
/// column name, `rowid`, or a 1-based column number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Col(pub String);

impl Col {
	/// The grid column it names in block `id`'s current tab.
	fn resolve(&self, app: &Tern, id: u64) -> Result<usize, String> {
		let tab = app
			.stage
			.sqlite(id)
			.and_then(super::tab)
			.ok_or("no table is browsed")?;
		if self.0 == "rowid" {
			return Ok(0);
		}
		let count = tab.query.columns.len();
		tab.query
			.columns
			.iter()
			.position(|c| c == &self.0)
			.map(|i| i + 1)
			.or_else(|| {
				self
					.0
					.parse::<usize>()
					.ok()
					.filter(|&n| n >= 1 && n <= count)
			})
			.ok_or_else(|| format!("no column {:?}", self.0))
	}
}

impl fmt::Display for Col {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		if !self.0.contains(char::is_whitespace) && !self.0.is_empty() {
			f.write_str(&self.0)
		} else {
			write!(f, "{:?}", self.0)
		}
	}
}

/// A format toolbar action in a script.
#[derive(Clone, Debug, PartialEq)]
pub enum Fmt {
	/// A chord (bold, italic, underline, alignments, clear).
	Chord(Chord),
	/// A change with a value (fg, bg, font, size).
	Change(formats::Change),
}

/// A `sqlite browse …` command of the column tools.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// `filter COL [TEXT…]`: set (or clear) a column filter.
	Filter(Col, String),
	/// `global [TEXT…]`: the global filter.
	Global(String),
	/// `sort COL [add]`: a header click (⌘-click with `add`).
	Sort(Col, bool),
	/// `hide COL`.
	Hide(Col),
	/// `show-all`.
	ShowAll,
	/// `rowid on|off`.
	Rowid(bool),
	/// `freeze COL|off`.
	Freeze(Option<Col>),
	/// `width COL PX`.
	Width(Col, u16),
	/// `format COL KEY|EXPR…`: a display format (preset key, `default`,
	/// or a custom expression, vetted).
	Format(Col, String),
	/// `format-dialog COL`.
	FormatDialog(Col),
	/// `condformat COL FILTER…`: add a format from a filter text.
	CondFormat(Col, String),
	/// `condformats COL`: the manager.
	CondFormats(Col),
	/// `condformats-add` / `condformats-save`: the manager's buttons.
	ManagerAdd,
	/// Save in the manager.
	ManagerSave,
	/// `fmt bold|italic|underline|left|center|right|justify|clear|fg HEX|bg
	/// HEX|font NAME|size N`.
	Fmt(Fmt),
	/// `select-col COL`.
	SelectCol(Col),
	/// `findcol TEXT…` (opens the bar), `findcol-next`, `findcol-prev`.
	FindCol(String),
	/// Next match.
	FindNext(bool),
	/// `unlock COL[,COL…]` or `lock`.
	Unlock(Vec<String>),
	/// `encoding [all] NAME`.
	Encoding(bool, String),
	/// `saveview NAME`.
	SaveView(String),
	/// `header-menu COL`.
	HeaderMenu(Col),
	/// `filter-menu COL`.
	FilterMenu(Col),
	/// `filter-help`.
	FilterHelp,
	/// A chord by its id (`clear_filters`, `format_toolbar`, …).
	Chord(Chord),
}

/// The words [`Script::parse`] takes first.
const WORDS: [&str; 24] = [
	"filter",
	"global",
	"sort",
	"hide",
	"show-all",
	"rowid",
	"freeze",
	"width",
	"format",
	"format-dialog",
	"condformat",
	"condformats",
	"condformats-add",
	"condformats-save",
	"fmt",
	"select-col",
	"findcol",
	"findcol-next",
	"findcol-prev",
	"unlock",
	"lock",
	"encoding",
	"saveview",
	"header-menu",
];

impl Script {
	/// Whether `word` starts one of its commands (or names a column chord).
	pub fn handles(word: &str) -> bool {
		WORDS.contains(&word)
			|| matches!(word, "filter-menu" | "filter-help")
			|| Chord::ALL.iter().any(|c| c.is_columns() && c.id() == word)
	}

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
		let col = |at: usize| {
			words
				.get(at)
				.map(|w| Col(w.trim_matches('"').to_owned()))
				.ok_or_else(|| String::from("missing column"))
		};
		Ok(match words.first().copied() {
			Some("filter") => Self::Filter(col(1)?, rest(2)),
			Some("global") => Self::Global(rest(1)),
			Some("sort") => Self::Sort(col(1)?, words.get(2) == Some(&"add")),
			Some("hide") => Self::Hide(col(1)?),
			Some("show-all") => Self::ShowAll,
			Some("rowid") => Self::Rowid(words.get(1) != Some(&"off")),
			Some("freeze") => Self::Freeze(if words.get(1) == Some(&"off") {
				None
			} else {
				Some(col(1)?)
			}),
			Some("width") => Self::Width(
				col(1)?,
				words
					.get(2)
					.and_then(|w| w.parse().ok())
					.ok_or("width COL PX")?,
			),
			Some("format") => Self::Format(col(1)?, rest(2)),
			Some("format-dialog") => Self::FormatDialog(col(1)?),
			Some("condformat") => Self::CondFormat(col(1)?, rest(2)),
			Some("condformats") => Self::CondFormats(col(1)?),
			Some("condformats-add") => Self::ManagerAdd,
			Some("condformats-save") => Self::ManagerSave,
			Some("fmt") => Self::Fmt(parse_fmt(&words[1..])?),
			Some("select-col") => Self::SelectCol(col(1)?),
			Some("findcol") => Self::FindCol(rest(1)),
			Some("findcol-next") => Self::FindNext(true),
			Some("findcol-prev") => Self::FindNext(false),
			Some("unlock") => Self::Unlock(
				rest(1)
					.split(',')
					.map(str::trim)
					.filter(|s| !s.is_empty())
					.map(String::from)
					.collect(),
			),
			Some("lock") => Self::Unlock(Vec::new()),
			Some("encoding") if words.get(1) == Some(&"all") => Self::Encoding(true, rest(2)),
			Some("encoding") => Self::Encoding(false, rest(1)),
			Some("saveview") => Self::SaveView(rest(1)),
			Some("header-menu") => Self::HeaderMenu(col(1)?),
			Some("filter-menu") => Self::FilterMenu(col(1)?),
			Some("filter-help") => Self::FilterHelp,
			Some(word) => Self::Chord(
				Chord::ALL
					.into_iter()
					.find(|c| c.is_columns() && c.id() == word)
					.ok_or_else(|| format!("unknown command: sqlite browse {}", words.join(" ")))?,
			),
			None => return Err(String::from("missing command")),
		})
	}

	/// Runs it on block `id`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let fail = |e: String| CommandError::Failed(e);
		let at = |app: &Tern, c: &Col| c.resolve(app, id).map_err(fail);
		let point = |app: &mut Tern, col: usize| -> (f32, f32) {
			let tab = app.stage.sqlite(id).and_then(super::tab);
			let root = tab.map(|t| t.grid.root());
			let x = tab
				.and_then(|t| {
					t.grid
						.columns()
						.pos(col)
						.and_then(|p| t.grid.columns().x.get(p).copied())
				})
				.unwrap_or(0.0);
			// The grid's px are window px over the block's zoom.
			let z = crate::view::zoom::factor(app);
			root
				.map(|root| app.ui.rect(root))
				.map_or((0.0, 0.0), |r| (r.x + (x + 40.0) * z, r.y + 24.0 * z))
		};
		match self {
			Self::Filter(c, text) => {
				let col = at(app, c)?;
				filters::set_filter(app, id, col, text);
			},
			Self::Global(text) => filters::set_global(app, id, text),
			Self::Sort(c, add) => {
				let col = at(app, c)?;
				sort(app, id, col, if *add { Additive::Yes } else { Additive::No });
			},
			Self::Hide(c) => {
				let col = at(app, c)?;
				hide(app, id, Some(col));
			},
			Self::ShowAll => show_all(app, id),
			Self::Rowid(on) => show_rowid(app, id, Some(*on)),
			Self::Freeze(c) => match c {
				Some(c) => {
					let col = at(app, c)?;
					update(app, id, |s| s.frozen_columns = col + 1);
				},
				None => update(app, id, |s| s.frozen_columns = 0),
			},
			Self::Width(c, px) => {
				let col = at(app, c)?;
				resized(app, id, &[(col, f32::from(*px))]);
				super::requery(app, id);
			},
			Self::Format(c, key) => {
				let col = at(app, c)?;
				let name = filters::column_name(app, id, col)
					.ok_or_else(|| fail(String::from("not a data column")))?;
				if let Some(expr) = stencil_sqlite::format::expr_for(key, &name) {
					let stored = if key == stencil_sqlite::format::DEFAULT {
						String::new()
					} else {
						expr
					};
					update(app, id, |s| {
						if stored.is_empty() {
							s.display_formats.remove(&col);
						} else {
							s.display_formats.insert(col, stored);
						}
					});
				} else {
					display::open(app, id, col);
					display::type_custom(app, id, key);
				}
			},
			Self::FormatDialog(c) => {
				let col = at(app, c)?;
				display::open(app, id, col);
			},
			Self::CondFormat(c, filter) => {
				let col = at(app, c)?;
				condformats::add_from_filter(app, id, col, filter);
			},
			Self::CondFormats(c) => {
				let col = at(app, c)?;
				condformats::open(app, id, col);
			},
			Self::ManagerAdd | Self::ManagerSave => {
				let primary = matches!(self, Self::ManagerSave);
				condformats::press(app, id, primary);
			},
			Self::Fmt(Fmt::Chord(c)) => formats::chord(app, id, *c),
			Self::Fmt(Fmt::Change(c)) => formats::change(app, id, c),
			Self::SelectCol(c) => {
				let col = at(app, c)?;
				select_column(app, id, col);
			},
			Self::FindCol(text) => {
				set_finder(app, id, true);
				if let Some(field) = app.stage.sqlite(id).map(|v| v.browse.columns.finder.field) {
					field.set_value(&mut app.ui, text);
				}
				search(app, id, true, true);
			},
			Self::FindNext(forward) => step(app, id, *forward),
			Self::Unlock(pk) if pk.is_empty() => set_pseudo_pk(app, id, &[]),
			Self::Unlock(pk) => check_pseudo_pk(app, id, pk.clone()),
			Self::Encoding(all, name) => set_encoding(app, id, name, *all),
			Self::SaveView(name) => create_view(app, id, name),
			Self::HeaderMenu(c) => {
				let col = at(app, c)?;
				let (x, y) = point(app, col);
				header_menu(app, id, Some(col), x, y);
			},
			Self::FilterMenu(c) => {
				let col = at(app, c)?;
				let (x, y) = point(app, col);
				filters::menu(app, id, Some(col), x, y + 32.0);
			},
			Self::FilterHelp => {
				let (x, y) = point(app, 1);
				filters::help(app, id, x, y + 32.0);
			},
			Self::Chord(c) => {
				let ready = app.stage.sqlite(id).is_some_and(|v| applies(app, v, *c));
				if !ready {
					return Err(fail(format!("{} can't run now", c.label())));
				}
				chord(app, id, *c);
			},
		}
		app.render();
		Ok(Settle::Until { done: super::super::settled, then: super::super::world::SETTLE_MS })
	}
}

/// Parses `fmt …` words.
fn parse_fmt(words: &[&str]) -> Result<Fmt, String> {
	use formats::Change;
	let arg = || {
		words
			.get(1..)
			.map(|w| w.join(" "))
			.unwrap_or_default()
			.trim_matches('"')
			.to_owned()
	};
	Ok(match words.first().copied() {
		Some("bold") => Fmt::Chord(Chord::Bold),
		Some("italic") => Fmt::Chord(Chord::Italic),
		Some("underline") => Fmt::Chord(Chord::Underline),
		Some("left") => Fmt::Chord(Chord::AlignLeft),
		Some("center") => Fmt::Chord(Chord::AlignCenter),
		Some("right") => Fmt::Chord(Chord::AlignRight),
		Some("justify") => Fmt::Chord(Chord::AlignJustify),
		Some("clear") => Fmt::Chord(Chord::ClearFormat),
		Some("fg") => Fmt::Change(Change::Fg(arg())),
		Some("bg") => Fmt::Change(Change::Bg(arg())),
		Some("font") => Fmt::Change(Change::Font(arg())),
		Some("size") => Fmt::Change(Change::Size(arg().parse().map_err(|_| "fmt size N")?)),
		_ => {
			return Err(String::from(
				"fmt takes bold, italic, underline, left, center, right, justify, clear, fg HEX, bg \
				 HEX, font NAME, size N",
			));
		},
	})
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		use formats::Change;
		let tail = |s: &str| {
			if s.is_empty() {
				String::new()
			} else {
				format!(" {s}")
			}
		};
		match self {
			Self::Filter(c, t) => write!(f, "sqlite browse filter {c}{}", tail(t)),
			Self::Global(t) => write!(f, "sqlite browse global{}", tail(t)),
			Self::Sort(c, add) => {
				write!(f, "sqlite browse sort {c}{}", if *add { " add" } else { "" })
			},
			Self::Hide(c) => write!(f, "sqlite browse hide {c}"),
			Self::ShowAll => f.write_str("sqlite browse show-all"),
			Self::Rowid(on) => write!(f, "sqlite browse rowid {}", if *on { "on" } else { "off" }),
			Self::Freeze(Some(c)) => write!(f, "sqlite browse freeze {c}"),
			Self::Freeze(None) => f.write_str("sqlite browse freeze off"),
			Self::Width(c, px) => write!(f, "sqlite browse width {c} {px}"),
			Self::Format(c, k) => write!(f, "sqlite browse format {c}{}", tail(k)),
			Self::FormatDialog(c) => write!(f, "sqlite browse format-dialog {c}"),
			Self::CondFormat(c, t) => write!(f, "sqlite browse condformat {c}{}", tail(t)),
			Self::CondFormats(c) => write!(f, "sqlite browse condformats {c}"),
			Self::ManagerAdd => f.write_str("sqlite browse condformats-add"),
			Self::ManagerSave => f.write_str("sqlite browse condformats-save"),
			Self::Fmt(Fmt::Chord(c)) => {
				let word = match c {
					Chord::Bold => "bold",
					Chord::Italic => "italic",
					Chord::Underline => "underline",
					Chord::AlignLeft => "left",
					Chord::AlignCenter => "center",
					Chord::AlignRight => "right",
					Chord::AlignJustify => "justify",
					_ => "clear",
				};
				write!(f, "sqlite browse fmt {word}")
			},
			Self::Fmt(Fmt::Change(c)) => match c {
				Change::Fg(v) => write!(f, "sqlite browse fmt fg {v}"),
				Change::Bg(v) => write!(f, "sqlite browse fmt bg {v}"),
				Change::Font(v) => write!(f, "sqlite browse fmt font {v}"),
				Change::Size(v) => write!(f, "sqlite browse fmt size {v}"),
				Change::Bold(_) => f.write_str("sqlite browse fmt bold"),
				Change::Italic(_) => f.write_str("sqlite browse fmt italic"),
				Change::Underline(_) => f.write_str("sqlite browse fmt underline"),
				Change::Align(a) => write!(f, "sqlite browse fmt {}", a.label().to_lowercase()),
			},
			Self::SelectCol(c) => write!(f, "sqlite browse select-col {c}"),
			Self::FindCol(t) => write!(f, "sqlite browse findcol{}", tail(t)),
			Self::FindNext(true) => f.write_str("sqlite browse findcol-next"),
			Self::FindNext(false) => f.write_str("sqlite browse findcol-prev"),
			Self::Unlock(pk) if pk.is_empty() => f.write_str("sqlite browse lock"),
			Self::Unlock(pk) => write!(f, "sqlite browse unlock {}", pk.join(",")),
			Self::Encoding(all, n) => {
				write!(f, "sqlite browse encoding{}{}", if *all { " all" } else { "" }, tail(n))
			},
			Self::SaveView(n) => write!(f, "sqlite browse saveview {n}"),
			Self::HeaderMenu(c) => write!(f, "sqlite browse header-menu {c}"),
			Self::FilterMenu(c) => write!(f, "sqlite browse filter-menu {c}"),
			Self::FilterHelp => f.write_str("sqlite browse filter-help"),
			Self::Chord(c) => write!(f, "sqlite browse {}", c.id()),
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_sqlite::{ObjectId, query::Query};

	use super::{Script, find_column, header_sort};

	fn names() -> Vec<String> {
		["_rowid_", "id", "title", "Artist_ID", "year"]
			.map(String::from)
			.to_vec()
	}

	#[test]
	fn column_search_wraps_skips_hidden_and_respects_case() {
		let n = names();
		let none = |_| false;
		assert_eq!(find_column(&n, &none, "i", false, None, true, false), Some(0));
		assert_eq!(find_column(&n, &none, "i", false, Some(2), true, false), Some(3));
		assert_eq!(find_column(&n, &none, "i", false, Some(3), true, false), Some(0), "wraps");
		assert_eq!(find_column(&n, &none, "i", false, Some(1), false, false), Some(0));
		assert_eq!(find_column(&n, &none, "ID", true, None, true, false), Some(3));
		assert_eq!(
			find_column(&n, &none, "id", false, Some(3), true, true),
			Some(3),
			"typing keeps the match"
		);
		assert_eq!(find_column(&n, &|c| c == 0, "_rowid_", false, None, true, false), None);
		assert_eq!(find_column(&n, &none, "", false, None, true, false), None);
	}

	#[test]
	fn sort_marks_number_columns_only_when_several_sort() {
		let mut q = Query::new(ObjectId::new("main", "t"), vec!["a".into(), "b".into()]);
		stencil_sqlite::query::click_sort(&mut q.order, "b", stencil_sqlite::query::Additive::No);
		let s = header_sort(&q, 2).unwrap();
		assert_eq!((s.descending, s.ordinal), (false, None));
		stencil_sqlite::query::click_sort(&mut q.order, "a", stencil_sqlite::query::Additive::Yes);
		stencil_sqlite::query::click_sort(&mut q.order, "a", stencil_sqlite::query::Additive::Yes);
		let a = header_sort(&q, 1).unwrap();
		assert_eq!((a.descending, a.ordinal), (true, Some(2)));
		assert!(header_sort(&q, 0).is_none());
	}

	#[test]
	fn scripts_round_trip() {
		for line in [
			"filter title >5",
			"filter 2",
			"global rock 19",
			"sort year add",
			"freeze off",
			"width title 180",
			"format year epoch",
			"condformat year >1990",
			"fmt bg #ff0000",
			"fmt bold",
			"unlock id,title",
			"lock",
			"encoding all windows-1252",
			"clear_filters",
			"format_toolbar",
		] {
			let words: Vec<&str> = line.split(' ').collect();
			let script = Script::parse(&words).unwrap();
			assert_eq!(script.to_string(), format!("sqlite browse {line}"));
		}
	}
}
