//! The Execute area's results and message panes (DB4S
//! `SqlExecutionArea`'s results grid and `editErrors`).
//!
//! The grid shows what the current tab's last row-returning statement
//! returned: a query paged lazily through the browse grid's
//! [`QueryModel`] (read-only), or the rows a writing statement returned
//! (`… RETURNING`). Its head counts the rows and offers Save results
//! (Export to CSV, Export to JSON, Save as view); its menu copies (plain,
//! with headers, as SQL). Columns fit their contents (capped at 300px)
//! once per run. The current cell feeds the Edit Cell sheet (read-only)
//! and a double-click opens it there; the Plot sheet plots the rows. The
//! message pane under it reads DB4S's status text in mono, tinted when
//! the run failed.

use std::{borrow::Cow, ops::Range};

use stencil_db::sqlite::{Value, conn::Rows, ops::Engine};
use stencil_i18n::tr;
use stencil_kit::{
	Grid, GridEvent, MenuItem, SelectMode,
	grid::{Cell, CellKind, GridCtx, GridModel, Header, MenuTarget, Pos},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};
use stencil_window::grammar::Grammar;

use super::Chord;
use crate::view::{
	Tern,
	sqlite::{
		SqliteView,
		browse::{
			clipboard,
			model::{Display, Plain, QueryModel, RowCount, Source},
		},
		cell, grid as sqlite_grid, plot,
	},
};

/// What a tab's last run returned.
#[derive(Default)]
pub enum Results {
	/// Nothing (yet).
	#[default]
	None,
	/// A query's rows, paged.
	Query {
		/// The rows.
		model: Box<QueryModel>,
		/// The statement.
		sql:   String,
	},
	/// Rows a writing statement returned.
	Rows(Rows),
}

impl Results {
	/// Whether pages or the count are on their way.
	pub fn busy(&self) -> bool {
		matches!(self, Self::Query { model, .. } if model.busy())
	}

	/// Whether a statement returned rows (even none).
	pub const fn has_rows(&self) -> bool {
		!matches!(self, Self::None)
	}

	/// The query's model.
	pub fn query(&self) -> Option<&QueryModel> {
		match self {
			Self::Query { model, .. } => Some(model),
			_ => None,
		}
	}

	/// The query's SQL.
	pub fn sql(&self) -> Option<&str> {
		match self {
			Self::Query { sql, .. } => Some(sql),
			_ => None,
		}
	}

	/// Shows `sql`'s rows through `source`.
	pub fn start_query(db: &dyn Engine, source: Source, sql: String) -> Self {
		let mut model = Box::new(QueryModel::new());
		model.start(db, source, false);
		Self::Query { model, sql }
	}

	/// The rows shown (the count when known).
	fn count(&self) -> Option<usize> {
		match self {
			Self::None => None,
			Self::Query { model, .. } => match model.count() {
				RowCount::Complete(n) => Some(n),
				RowCount::Partial(_) | RowCount::Unknown => None,
			},
			Self::Rows(rows) => Some(rows.rows.len()),
		}
	}

	/// What changes when the shown rows do.
	fn seq(&self) -> u64 {
		match self {
			Self::Query { model, .. } => model.seq(),
			_ => 0,
		}
	}

	/// The column names.
	fn columns(&self) -> &[String] {
		match self {
			Self::None => &[],
			Self::Query { model, .. } => model.columns(),
			Self::Rows(rows) => &rows.columns,
		}
	}

	/// Cell (`row`, `col`)'s value, when loaded.
	fn value(&self, row: usize, col: usize) -> Option<&Value> {
		match self {
			Self::None => None,
			Self::Query { model, .. } => model.value(row, col),
			Self::Rows(rows) => rows.rows.get(row)?.get(col),
		}
	}

	/// For `state`.
	pub fn state(&self) -> serde_json::Value {
		match self {
			Self::None => serde_json::Value::Null,
			Self::Query { model, sql } => serde_json::json!({
				"sql": sql,
				"columns": model.columns(),
				"rows": model.rows(),
				"complete": matches!(model.count(), RowCount::Complete(_)),
				"first": (0..model.columns().len()).map(|c| model.value(0, c).map(|v| v.text().into_owned())).collect::<Vec<_>>(),
				"error": model.error(),
			}),
			Self::Rows(rows) => serde_json::json!({
				"columns": rows.columns,
				"rows": rows.rows.len(),
				"first": rows.rows.first().map(|r| r.iter().map(|v| v.text().into_owned()).collect::<Vec<_>>()),
			}),
		}
	}
}

/// The message pane's text after a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
	/// DB4S's status text.
	pub text:  String,
	/// The run failed.
	pub error: bool,
}

/// A tab and a particular result in it. A page does not change this key.
type ResultKey = (u32, u64);

/// The results and message panes.
pub struct Pane {
	/// `.sq-x-res`.
	pub root:     NodeId,
	/// `.sq-x-msg`.
	pub msg_root: NodeId,
	/// The row count.
	count:        NodeId,
	/// Save results.
	save:         NodeId,
	/// The grid.
	pub grid:     Grid,
	/// The message text.
	msg:          NodeId,
	/// The mounted result, page sequence, and cell format.
	shown:        Option<(ResultKey, u64)>,
	display:      Display,
	/// The message shown, and whether to tint errors.
	message:      Message,
	errors:       bool,
	/// The result whose columns were fitted.
	fitted:       Option<ResultKey>,
}

/// Mounts the results into `top` and the messages into `bottom` for
/// block `id`.
pub fn mount(ui: &mut Ui<Tern>, top: NodeId, bottom: NodeId, id: u64) -> Pane {
	let r = ui!(ui, top =>
		<div class="sq-x-res" aria-label={tr!("sqlite.execute_results.results")}>
			<div class="sq-x-res-head">
				<span class="sq-x-res-t">{tr!("sqlite.execute_results.results")}</span>
				<span ref=count class="sq-x-count"/>
				<span class="sq-sp"/>
				<button ref=save class="btn sm quiet sq-x-save" title={tr!("sqlite.execute_results.save_the_results")}
					on:click={move |app: &mut Tern, ev| save_menu(app, id, ev)}><i:download/>{tr!("sqlite.execute_results.save_results")}<i:chev/></button>
			</div>
			<div ref=grid_box class="sq-x-grid"/>
			<div ref=empty class="sq-x-empty"/>
		</div>
	);
	stencil_kit::Empty::<Tern>::default()
		.title(tr!("sqlite.execute_results.no_results_yet"))
		.body(tr!("sqlite.execute_results.statements_that_return_rows_show_them_here"))
		.skin(stencil_kit::EmptySkin {
			root: "sq-x-empty",
			title: "sq-x-empty-t",
			body: "sq-x-empty-s",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	let m = ui!(ui, bottom =>
		<div class="sq-x-msg" aria-label={tr!("sqlite.execute_results.messages")} title={tr!("sqlite.execute_results.results_of_the_last_executed_statements")}>
			<pre ref=text class="sq-x-msg-t mono" role="status" aria-live="polite"/>
		</div>
	);
	let grid =
		sqlite_grid::mount(ui, r.grid_box, sqlite_grid::key(id, sqlite_grid::GridArea::Execute, 0));
	Pane {
		root: r.root,
		msg_root: m.root,
		count: r.count,
		save: r.save,
		grid,
		msg: m.text,
		shown: None,
		display: Display::default(),
		message: Message::default(),
		errors: false,
		fitted: None,
	}
}

/// A read-only grid model over rows a statement returned.
struct Fixed<'a> {
	/// The rows.
	rows:    &'a Rows,
	/// How cells read.
	display: &'a Display,
}

impl GridModel for Fixed<'_> {
	fn rows(&self) -> usize {
		self.rows.rows.len()
	}

	fn columns(&self) -> usize {
		self.rows.columns.len()
	}

	fn header(&self, col: usize) -> Header<'_> {
		Header::new(self.rows.columns.get(col).map_or_default(String::as_str))
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		let Some(value) = self.rows.rows.get(row).and_then(|r| r.get(col)) else {
			return Cell::new("", CellKind::Plain);
		};
		match value {
			Value::Null => Cell::new(self.display.null_text.clone(), CellKind::Absent),
			Value::Blob(_) => Cell::new(self.display.blob_text.clone(), CellKind::Binary),
			Value::Integer(_) | Value::Real(_) => Cell::new(value.display_text(), CellKind::Number),
			v => Cell::new(
				crate::view::sqlite::browse::model::truncated(v.text(), self.display.symbol_limit),
				CellKind::Plain,
			),
		}
	}

	fn edit_mode(&self, _row: usize, _col: usize) -> stencil_kit::grid::EditMode {
		stencil_kit::grid::EditMode::ReadOnly
	}

	fn edit_text(&self, row: usize, col: usize) -> Cow<'_, str> {
		self
			.rows
			.rows
			.get(row)
			.and_then(|r| r.get(col))
			.map_or(Cow::Borrowed(""), Value::text)
	}
}

/// A model with nothing in it.
struct Empty;

impl GridModel for Empty {
	fn rows(&self) -> usize {
		0
	}

	fn columns(&self) -> usize {
		0
	}

	fn header(&self, _col: usize) -> Header<'_> {
		Header::new("")
	}

	fn cell(&self, _row: usize, _col: usize) -> Cell<'_> {
		Cell::new("", CellKind::Plain)
	}
}

/// Calls `f` with the results grid of block `id` and a model over the
/// current tab's results (the grid host's routing).
pub fn with_grid(app: &mut Tern, id: u64, _slot: u32, f: &mut dyn FnMut(GridCtx<'_, Tern>)) {
	let display = Display::of(&app.session.settings.sqlite);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let SqliteView { db, execute, inbox, .. } = view;
	let super::ExecuteView { res, tabs, current, .. } = execute;
	let results = tabs.get_mut(*current).map(|t| &mut t.results);
	match results {
		Some(Results::Query { model, .. }) => {
			model.bind_ready(db.as_deref(), inbox);
			let mut m = Plain { model, db: db.as_deref(), display: &display };
			f(GridCtx { ui, grid: &mut res.grid, model: &mut m });
		},
		Some(Results::Rows(rows)) => {
			let mut m = Fixed { rows, display: &display };
			f(GridCtx { ui, grid: &mut res.grid, model: &mut m });
		},
		_ => f(GridCtx { ui, grid: &mut res.grid, model: &mut Empty }),
	}
}

/// What the results grid reports.
pub fn grid_event(app: &mut Tern, id: u64, _slot: u32, event: GridEvent) {
	match event {
		// Clicking a header selects its column (DB4S's results).
		GridEvent::HeaderClick { col, mods } => {
			let mode = SelectMode::of(mods);
			let Tern { ui, stage, .. } = app;
			if let Some(view) = stage.sqlite_mut(id) {
				view.execute.res.grid.select_columns(ui, col, mode);
			}
			follow_cell(app, id);
		},
		GridEvent::Selection => {
			follow_cell(app, id);
			follow_plot(app, id);
		},
		GridEvent::Denied { row, col } | GridEvent::EditRequested { row, col, .. } => {
			if let Some(c) = cell_ref(app, id, Pos { row, col }) {
				cell::open(app, id, c);
			}
		},
		GridEvent::Menu { target, x, y } => {
			let _ = target;
			grid_menu(app, id, x, y);
		},
		_ => {},
	}
}

/// The Edit Cell sheet follows the results' current cell.
fn follow_cell(app: &mut Tern, id: u64) {
	let pos = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.res.grid.current());
	let c = pos.and_then(|p| cell_ref(app, id, p));
	cell::follow(app, id, c);
}

/// The Plot sheet lights up the selected rows.
fn follow_plot(app: &mut Tern, id: u64) {
	let rows = app.stage.sqlite(id).and_then(|v| {
		let b = v.execute.res.grid.selection().touched_rows();
		let start = b.first().map(|r| r.start)?;
		let end = b.last().map(|r| r.end)?;
		Some(start..end)
	});
	if let Some(rows) = rows {
		plot::follow_selection(app, id, rows);
	}
}

/// Cell `pos` of block `id`'s results for the Edit Cell sheet
/// (read-only, like DB4S's query results).
fn cell_ref(app: &Tern, id: u64, pos: Pos) -> Option<cell::CellRef> {
	let x = &app.stage.sqlite(id)?.execute;
	let results = &x.tab()?.results;
	let name = results.columns().get(pos.col)?.clone();
	let value = results.value(pos.row, pos.col)?.clone();
	Some(cell::CellRef {
		source: cell::Source::Execute,
		table: None,
		row: pos.row,
		column: pos.col,
		name,
		key: Value::Null,
		value,
		editable: false,
	})
}

/// Brings the results and the message pane up to date with the current
/// tab.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	settings: &crate::settings::sqlite::SqliteSettings,
) {
	let SqliteView { db, execute, .. } = view;
	let super::ExecuteView { res, tabs, current, .. } = execute;
	let Some(tab) = tabs.get_mut(*current) else {
		return;
	};
	if let Results::Query { model, .. } = &mut tab.results {
		if let Some(db) = db.as_deref() {
			model.sync_paging(db, settings);
		}
		model.take_thumbs(ui);
	}
	if res.message != tab.message || res.errors != settings.error_indicators {
		res.message.clone_from(&tab.message);
		res.errors = settings.error_indicators;
		ui.set_text(res.msg, &res.message.text);
		ui.toggle_class(res.msg_root, "error", res.message.error && res.errors);
		ui.toggle_class(res.msg_root, "ok", !res.message.text.is_empty() && !res.message.error);
	}
	let result = (tab.key, tab.result_version);
	let shown = (result, tab.results.seq());
	let format_changed = !res.display.matches(settings);
	if !format_changed
		&& res.shown == Some(shown)
		&& !tab
			.results
			.query()
			.is_some_and(QueryModel::grid_invalidated)
	{
		return;
	}
	let same_grid = !format_changed && res.shown.is_some_and(|(key, _)| key == result);
	if format_changed {
		res.display = Display::of(settings);
	}
	let _span = tracing::trace_span!("execute_results_sync").entered();
	let has = tab.results.has_rows();
	ui.toggle_class(res.root, "has", has);
	ui.set_text(res.count, &count_text(&tab.results));
	if has {
		ui.remove_attr(res.save, "disabled");
	} else {
		ui.set_attr(res.save, "disabled", "");
	}
	ui.toggle_class(res.save, "dis", !has);
	let fit = has && res.fitted != Some(result) && !tab.results.columns().is_empty();
	match &mut tab.results {
		Results::Query { model, .. } => {
			let damage = model.take_grid_rows();
			let mut m = Plain { model, db: db.as_deref(), display: &res.display };
			if same_grid && let Some(rows) = damage {
				res.grid.refresh_rows(ui, &mut m, &rows);
			} else {
				res.grid.refresh(ui, &mut m);
			}
			if fit && m.model.first_page().is_some() {
				res.grid.fit_all(ui, &mut m);
				res.fitted = Some(result);
			}
		},
		Results::Rows(rows) => {
			let mut m = Fixed { rows, display: &res.display };
			res.grid.refresh(ui, &mut m);
			if fit {
				res.grid.fit_all(ui, &mut m);
				res.fitted = Some(result);
			}
		},
		Results::None => {
			res.grid.refresh(ui, &mut Empty);
		},
	}
	res.shown = Some(shown);
}

/// The results' head count: `25 rows`, a partial count while counting,
/// nothing before a run.
pub fn count_text(results: &Results) -> String {
	match (results, results.count()) {
		(Results::None, _) => String::new(),
		(_, Some(1)) => String::from("1 row"),
		(_, Some(n)) => tr!("sqlite.execute_results.n_rows", n = stencil_i18n::Arg::display(&n)),
		(Results::Query { model, .. }, None) => match model.count() {
			RowCount::Partial(n) => {
				tr!("sqlite.execute_results.n_rows_counting", n = stencil_i18n::Arg::display(&n))
			},
			_ => tr!("sqlite.execute_results.determining_row_count").into_owned(),
		},
		(Results::Rows(_), None) => String::new(),
	}
}

/// Takes landed result pages of every tab of block `id`; whether any did.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let visible = view
		.shown
		.as_ref()
		.is_some_and(|s| s.area == super::super::Area::Execute);
	let SqliteView { db, execute, inbox, .. } = view;
	let mut landed = false;
	for (i, tab) in execute.tabs.iter_mut().enumerate() {
		let Results::Query { model, .. } = &mut tab.results else {
			continue;
		};
		if !visible || i != execute.current {
			model.invalidate_grid();
		}
		if model.poll(inbox) {
			landed = true;
			if let Some(db) = db.as_deref() {
				model.follow_up(db);
			}
		}
	}
	if landed {
		tracing::trace!(block = id, "execute result pages landed");
	}
	landed
}

/// Whether keyboard focus is in `view`'s results grid.
pub fn focused(app: &Tern, view: &SqliteView) -> bool {
	let root = view.execute.res.grid.root();
	app.ui
		.focused()
		.is_some_and(|f| f == root || app.ui.ancestors(f).any(|a| a == root))
}

/// Gives block `id`'s results grid keyboard focus.
pub fn focus(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.sqlite(id) {
		view.execute.res.grid.focus(ui);
	}
}

/// What a copy writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum CopyMode {
	/// The values.
	#[op("plain")]
	Plain,
	/// With the column names.
	#[op("headers")]
	Headers,
	/// As `INSERT` statements.
	#[op("sql")]
	Sql,
}

/// The results as a clipboard source.
struct Copied<'a>(&'a Results);

impl clipboard::Source for Copied<'_> {
	fn name(&self, col: usize) -> Cow<'_, str> {
		Cow::Borrowed(self.0.columns().get(col).map_or_default(String::as_str))
	}

	fn value(&self, row: usize, col: usize) -> Option<&Value> {
		self.0.value(row, col)
	}

	fn is_binary(&self, value: &Value) -> bool {
		stencil_db::sqlite::data::value_is_binary(value, None)
	}
}

/// Copies the selected results of block `id` (`mode`); whether anything
/// was selected.
pub fn copy(app: &mut Tern, id: u64, mode: CopyMode) -> bool {
	let Some(clip) = app.stage.sqlite(id).and_then(|v| {
		let x = &v.execute;
		let picked = clipboard::pick(x.res.grid.selection(), |c| x.res.grid.is_hidden(c))?;
		let results = &x.tab()?.results;
		let mode = match mode {
			CopyMode::Plain => clipboard::Copy::Plain,
			CopyMode::Headers => clipboard::Copy::Headers,
			CopyMode::Sql => clipboard::Copy::Sql,
		};
		Some(clipboard::copy(&picked, &Copied(results), mode, None))
	}) else {
		return false;
	};
	app.system.set_clipboard(stencil_window::ClipboardData {
		text: Some(clip.text),
		html: clip.html,
		..stencil_window::ClipboardData::default()
	});
	true
}

/// What Save results exports: the query (run again by the writer) or the
/// rows a writing statement returned (written as they are, never run
/// again: DB4S saves `… RETURNING` results without repeating the change).
enum Exported {
	/// The query's SQL.
	Query(String),
	/// The returned rows.
	Rows(Rows),
}

/// Export the results to a CSV (or, with `json`, a JSON) file: a query
/// through its SQL, `… RETURNING` rows as captured.
pub fn export(app: &mut Tern, id: u64, json: bool) {
	let Some((what, title)) = app.stage.sqlite(id).and_then(|v| {
		let tab = v.execute.tab()?;
		let what = match &tab.results {
			Results::None => return None,
			Results::Query { sql, .. } => Exported::Query(sql.clone()),
			Results::Rows(rows) => Exported::Rows(rows.clone()),
		};
		Some((what, tab.title.clone()))
	}) else {
		return;
	};
	let kind = if json {
		crate::view::sqlite::dialogs::DataKind::Json
	} else {
		crate::view::sqlite::dialogs::DataKind::Csv
	};
	match what {
		Exported::Query(sql) => {
			tracing::debug!(block = id, json, "export the results' query");
			crate::view::sqlite::dialogs::export_query(app, id, sql, title, kind);
		},
		Exported::Rows(rows) => {
			tracing::debug!(block = id, json, rows = rows.rows.len(), "export returned rows");
			crate::view::sqlite::dialogs::export_rows(app, id, rows.columns, rows.rows, title, kind);
		},
	}
}

/// Save as view: asks the view's name (again while an object of that
/// name exists).
pub fn ask_view_name(app: &mut Tern, id: u64) {
	view_name_dialog(app, id, String::new(), None);
}

/// The view-name dialog, prefilled with `name`, showing `error`.
fn view_name_dialog(app: &mut Tern, id: u64, name: String, error: Option<&str>) {
	let Some(scope) = app.stage.sqlite(id).map(|v| v.root) else {
		return;
	};
	let field = std::rc::Rc::new(std::cell::Cell::new(None::<stencil_kit::FieldHandle>));
	let f = std::rc::Rc::clone(&field);
	let handle = stencil_kit::Dialog::<Tern>::new(tr!("sqlite.execute_results.save_as_view"))
		.subtitle(tr!("sqlite.execute_results.please_specify_the_view_name"))
		.size(stencil_kit::DialogSize::Sm)
		.primary(tr!("sqlite.execute_results.save_view"), move |app: &mut Tern| {
			let Some(h) = f.get() else { return };
			let name = h.value(&app.ui).trim().to_owned();
			save_view(app, id, &name);
		})
		.body(move |ui, body| {
			let h = stencil_kit::TextField::<Tern>::default()
				.value(name.clone())
				.placeholder(tr!("sqlite.execute_results.view_name"))
				.spellcheck(false)
				.mount(ui, body);
			field.set(Some(h));
			h.focus(ui);
		})
		.open(&mut app.ui, scope);
	if let Some(error) = error {
		handle.set_error(&mut app.ui, Some(error));
	}
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.execute.view_dialog = Some(handle);
	}
}

/// Saves the results as view `name` without asking (world commands); an
/// existing name opens the dialog with DB4S's error.
#[cfg(native)]
pub fn save_view_named(app: &mut Tern, id: u64, name: &str) {
	let taken = app.stage.sqlite(id).is_some_and(|v| {
		v.schema.objects("main").is_some_and(|o| {
			o.tables
				.keys()
				.chain(o.views.keys())
				.chain(o.indices.keys())
				.chain(o.triggers.keys())
				.any(|k| k.eq_ignore_ascii_case(name))
		})
	});
	if taken {
		view_name_dialog(
			app,
			id,
			name.to_owned(),
			Some(&tr!("sqlite.execute_results.there_is_already_an_object_with_that")),
		);
	} else {
		save_view(app, id, name);
	}
}

/// Selects results cell (`row`, `col`) of block `id`.
#[cfg(native)]
pub fn select_cell(app: &mut Tern, id: u64, row: usize, col: usize) {
	{
		let Tern { ui, stage, .. } = &mut *app;
		let Some(view) = stage.sqlite_mut(id) else {
			return;
		};
		view
			.execute
			.res
			.grid
			.select(ui, Pos { row, col }, SelectMode::Replace);
		view.execute.res.grid.focus(ui);
	}
	follow_cell(app, id);
}

/// Creates view `name` from the results' query (DB4S `saveAsView`).
fn save_view(app: &mut Tern, id: u64, name: &str) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(sql) = view
		.execute
		.tab()
		.and_then(|t| t.results.sql())
		.map(str::to_owned)
	else {
		return;
	};
	let dialog = view.execute.view_dialog;
	if name.is_empty() {
		return;
	}
	let taken = view.schema.objects("main").is_some_and(|o| {
		o.tables
			.keys()
			.chain(o.views.keys())
			.chain(o.indices.keys())
			.chain(o.triggers.keys())
			.any(|k| k.eq_ignore_ascii_case(name))
	});
	if taken {
		if let Some(d) = dialog {
			d.set_error(
				&mut app.ui,
				Some(&tr!("sqlite.execute_results.there_is_already_an_object_with_that")),
			);
			d.shake(&mut app.ui);
		}
		return;
	}
	if let Some(d) = dialog {
		d.close(&mut app.ui);
	}
	let name = name.to_owned();
	tracing::debug!(block = id, "save the results as a view");
	let create = format!(
		"CREATE VIEW {} AS {};",
		stencil_db::sqlite::ident::quote(&name),
		sql.trim().trim_end_matches(';')
	);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.execute.view_dialog = None;
		view.submit(
			tr!("sqlite.execute_results.view_successfully_created"),
			true,
			stencil_db::sqlite::ops::Op::Exec {
				sql:    create,
				source: stencil_db::sqlite::conn::Source::App,
				points: stencil_db::sqlite::ops::Points::Undo,
				detail: name,
			},
		);
	}
	app.render();
}

/// The Save results menu under its button.
pub(super) fn save_menu(app: &mut Tern, id: u64, ev: &stencil_ui::Event) {
	let items = save_items(app, id);
	crate::view::menus::toggle_below(app, ev.current, items);
}

/// Save results' rows: export to CSV, to JSON, save as view.
fn save_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.sqlite(id) else {
		return Vec::new();
	};
	let row = |k: Chord, label: &str| {
		MenuItem::new(label)
			.sub(super::chord_sub(k))
			.disabled(!super::applies(app, view, k))
			.on_click(move |app: &mut Tern| super::chord(app, id, k))
	};
	vec![
		row(Chord::ExportCsv, &tr!("sqlite.execute_results.export_to_csv")),
		row(Chord::ExportJson, &tr!("sqlite.execute_results.export_to_json")),
		row(Chord::SaveView, &tr!("sqlite.execute_results.save_as_view_2")),
	]
}

/// The results grid's menu: copy (plain, with headers, as SQL), then
/// Save results.
fn grid_menu(app: &mut Tern, id: u64, x: f32, y: f32) {
	let any = app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.execute.tab().is_some_and(|t| t.results.has_rows()));
	let copy_row = |label: &str, keys: stencil_ui::Fragment<Tern>, mode: CopyMode| {
		MenuItem::new(label)
			.sub(keys)
			.disabled(!any)
			.on_click(move |app: &mut Tern| {
				copy(app, id, mode);
			})
	};
	let mut items = vec![
		copy_row(
			&tr!("sqlite.execute_results.copy"),
			crate::view::menus::glyphs("⌘C"),
			CopyMode::Plain,
		),
		copy_row(
			&tr!("sqlite.execute_results.copy_with_headers"),
			super::chord_sub(Chord::CopyHeaders),
			CopyMode::Headers,
		),
		copy_row(
			&tr!("sqlite.execute_results.copy_as_sql"),
			super::chord_sub(Chord::CopySql),
			CopyMode::Sql,
		),
		MenuItem::separator(),
	];
	items.push(MenuItem::submenu(tr!("sqlite.execute_results.save_results"), save_items(app, id)));
	crate::view::menus::open_at(app, x, y, items);
}

/// The current tab's result rows for the Plot sheet.
pub fn plot_feed(view: &SqliteView) -> Option<plot::Feed<'_>> {
	let tab = view.execute.tab()?;
	match &tab.results {
		Results::None => None,
		Results::Query { model, .. } => Some(plot::Feed {
			table:   None,
			columns: model.columns(),
			rows:    plot::Rows::Cache(model.cache()),
			offset:  model.offset(),
			total:   match model.count() {
				RowCount::Complete(n) => Some(n),
				_ => None,
			},
			seq:     model.seq(),
		}),
		Results::Rows(rows) => Some(plot::Feed {
			table:   None,
			columns: &rows.columns,
			rows:    plot::Rows::Dense(&rows.rows),
			offset:  0,
			total:   Some(rows.rows.len()),
			seq:     0,
		}),
	}
}

/// Loads every result row of block `id`'s current tab (DB4S
/// `completeCache`: the Plot sheet's Load all data).
pub fn load_all(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let SqliteView { db, execute, .. } = view;
	let current = execute.current;
	if let (Some(db), Some(Results::Query { model, .. })) =
		(db.as_deref(), execute.tabs.get_mut(current).map(|t| &mut t.results))
	{
		model.load_all(db);
	}
}

/// Selects result rows `rows` of block `id` (a click or span in the Plot
/// sheet).
pub fn select_rows(app: &mut Tern, id: u64, rows: Range<usize>) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let grid = &mut view.execute.res.grid;
	if rows.is_empty() {
		return;
	}
	grid.select_rows(ui, rows.start, SelectMode::Replace);
	if rows.len() > 1 {
		grid.select_rows(ui, rows.end - 1, SelectMode::Extend);
	}
	app.render();
	let _ = MenuTarget::Corner;
}
