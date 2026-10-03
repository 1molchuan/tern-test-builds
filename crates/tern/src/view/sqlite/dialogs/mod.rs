//! The SQLite block's dialogs: kit dialogs scoped to the block, never windows.
//!
//! DB4S's Edit Table, Edit Index, Add Record, Import CSV, Import SQL,
//! Export CSV/JSON and Export SQL, each a glass card over a dim of the
//! block.
//!
//! One dialog is open per block at a time ([`DialogsView`] holds it, each
//! kind in its module). Their work runs on the block's connection: quick
//! checks and accepts as [`query`]s, long imports and exports as a [`job`]
//! with a progress strip and Stop. Native file dialogs and confirmations
//! they open answer through [`answer`] (the block's `AreaAsk::Dialogs`);
//! [`menu_items`] gives the ⋯ Database menu its rows; [`Script`] is the
//! `sqlite dialogs …` world command.

mod add_record;
mod edit_index;
mod edit_table;
mod export_data;
mod export_sql;
mod import_csv;
mod import_sql;
mod select_items;

use std::{
	fmt::{self, Write as _},
	path::PathBuf,
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU64, Ordering},
	},
};

pub use export_data::DataKind;
use stencil_icons::Icon;
use stencil_kit::{Dialog, DialogHandle, DialogSize, MenuItem};
use stencil_sqlite::{Pending, conn::Conn, ident::ObjectId, worker::Wake};
use stencil_ui::{
	Event, EventKind, NodeId, Ui,
	css::{Length, Property as P},
	ui,
};
use stencil_window::{CommandError, DialogResult, MessageBox, OpenDialog, SaveDialog, Settle};

use super::{AreaAsk, Reload, SqliteView};
use crate::{
	session::{Pane, sqlite::SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{Tern, keymap::sqlite::dialogs::Key as Chord, menus},
};

/// What runs on the UI thread once a dialog's work on the connection is
/// done (it closes the dialog, shows an error, toasts…).
type Landing = Box<dyn FnOnce(&mut Tern, u64) + Send>;

/// The block's dialog host and what it has open.
pub struct DialogsView {
	/// `.sq-dialogs`, over the block's body (the progress strip of a job
	/// without a dialog of its own mounts here).
	pub root:  NodeId,
	/// The open dialog.
	open:      Option<Open>,
	/// The import or export running.
	job:       Option<Job>,
	/// Quick work in flight (data checks, accepts).
	queries:   Vec<Pending<Landing>>,
	/// A clipboard paste was asked for: it goes to Import CSV.
	clipboard: bool,
	/// The open popover (column picker, foreign key editor).
	popover:   Option<select_items::Popover>,
}

impl DialogsView {
	/// Whether a dialog is open (the block's other chords wait).
	pub const fn is_open(&self) -> bool {
		self.open.is_some()
	}

	/// Whether work runs (world commands wait for it).
	pub fn busy(&self) -> bool {
		self.job.is_some() || !self.queries.is_empty()
	}
}

/// An open dialog.
enum Open {
	/// Edit Table / Create Table.
	Table(Box<edit_table::EditTable>),
	/// Edit Index / Create Index.
	Index(Box<edit_index::EditIndex>),
	/// Add Record (Insert Values).
	Record(Box<add_record::AddRecord>),
	/// Import CSV.
	Csv(Box<import_csv::ImportCsv>),
	/// Export CSV / JSON.
	Data(Box<export_data::ExportData>),
	/// Export SQL.
	Sql(Box<export_sql::ExportSql>),
}

impl Open {
	/// The kit dialog.
	fn handle(&self) -> DialogHandle {
		match self {
			Self::Table(d) => d.handle,
			Self::Index(d) => d.handle,
			Self::Record(d) => d.handle,
			Self::Csv(d) => d.handle,
			Self::Data(d) => d.handle,
			Self::Sql(d) => d.handle,
		}
	}

	/// Its name in `state` and world commands.
	const fn code(&self) -> &'static str {
		match self {
			Self::Table(_) => "edit-table",
			Self::Index(_) => "edit-index",
			Self::Record(_) => "add-record",
			Self::Csv(_) => "import-csv",
			Self::Data(_) => "export-data",
			Self::Sql(_) => "export-sql",
		}
	}
}

/// A dialog kind [`with`] and [`get`] reach.
trait Kind: Sized {
	/// It, when `open` is one.
	fn of(open: &Open) -> Option<&Self>;
	/// It, mutably.
	fn of_mut(open: &mut Open) -> Option<&mut Self>;
}

/// Implements [`Kind`] for a dialog type held by `Open::$variant`.
macro_rules! kind {
	($ty:ty, $variant:ident) => {
		impl Kind for $ty {
			fn of(open: &Open) -> Option<&Self> {
				match open {
					Open::$variant(d) => Some(d),
					_ => None,
				}
			}

			fn of_mut(open: &mut Open) -> Option<&mut Self> {
				match open {
					Open::$variant(d) => Some(d),
					_ => None,
				}
			}
		}
	};
}

kind!(edit_table::EditTable, Table);
kind!(edit_index::EditIndex, Index);
kind!(add_record::AddRecord, Record);
kind!(import_csv::ImportCsv, Csv);
kind!(export_data::ExportData, Data);
kind!(export_sql::ExportSql, Sql);

/// Runs `f` on block `id`'s open dialog of kind `D` with the UI.
fn with<D: Kind, R>(
	app: &mut Tern,
	id: u64,
	f: impl FnOnce(&mut Ui<Tern>, &mut D) -> R,
) -> Option<R> {
	let Tern { ui, stage, .. } = app;
	let d = stage
		.sqlite_mut(id)?
		.dialogs
		.open
		.as_mut()
		.and_then(D::of_mut)?;
	Some(f(ui, d))
}

/// Block `id`'s open dialog of kind `D`.
fn get<D: Kind>(app: &Tern, id: u64) -> Option<&D> {
	app.stage.sqlite(id)?.dialogs.open.as_ref().and_then(D::of)
}

/// Opens `dialog` (built by its module) as block `id`'s dialog: the one
/// open before closes without its cancel.
fn put(app: &mut Tern, id: u64, open: Open) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		open.handle().close(ui);
		return;
	};
	if let Some(old) = view.dialogs.open.replace(open) {
		old.handle().close(ui);
	}
}

/// The kit dialog for block `id`: `dialog` with the close that drops the
/// block's state (its kind's cancel runs, as Esc, Cancel and × do), over
/// the block's body. `None` while the block isn't open.
fn open_dialog(app: &mut Tern, id: u64, dialog: Dialog<Tern>) -> Option<DialogHandle> {
	let scope = app.stage.sqlite(id).filter(|v| v.is_open())?.root;
	close_popover(app, id);
	let handle = dialog
		.on_close(move |app: &mut Tern| cancelled(app, id))
		.open(&mut app.ui, scope);
	app.ui.add_class(handle.card, "sq-dlg");
	Some(handle)
}

/// Closes block `id`'s dialog after it did its work.
fn close(app: &mut Tern, id: u64) {
	close_popover(app, id);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	if let Some(open) = view.dialogs.open.take() {
		open.handle().close(ui);
	}
	app.render();
}

/// The dialog closed through Esc, Cancel or ×: its kind undoes what it
/// started (Edit Table's savepoint).
fn cancelled(app: &mut Tern, id: u64) {
	close_popover(app, id);
	let open = app.stage.sqlite_mut(id).and_then(|v| v.dialogs.open.take());
	if let Some(Open::Table(d)) = open {
		edit_table::cancelled(app, id, &d);
	} else if let Some(Open::Index(d)) = open {
		edit_index::cancelled(app, id, &d);
	}
	if let Some(job) = app.stage.sqlite(id).and_then(|v| v.dialogs.job.as_ref()) {
		job.meter.cancel.store(true, Ordering::Relaxed);
	}
	app.render();
}

/// Shows `error` (SQLite's message) in block `id`'s dialog, or clears it.
fn error(app: &mut Tern, id: u64, error: Option<&str>) {
	let Tern { ui, stage, .. } = app;
	if let Some(open) = stage.sqlite(id).and_then(|v| v.dialogs.open.as_ref()) {
		let handle = open.handle();
		handle.set_error(ui, error);
		handle.set_busy(ui, false);
		if error.is_some() {
			handle.shake(ui);
		}
	}
}

/// Opens the popover `popover` in block `id` (one at a time).
fn set_popover(app: &mut Tern, id: u64, popover: select_items::Popover) {
	close_popover(app, id);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.dialogs.popover = Some(popover);
	}
}

/// Closes block `id`'s popover.
fn close_popover(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	if let Some(p) = stage.sqlite_mut(id).and_then(|v| v.dialogs.popover.take()) {
		p.close(ui);
	}
}

/// Re-reads block `id`'s status and schema after a dialog changed the
/// database (shown rows fetch again), quietly.
fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.exec("", Reload::Schema, |_| Ok(String::new()));
	}
}

/// Runs `work` on block `id`'s connection; what it returns runs on the UI
/// thread once it lands. Quick work: data checks, accepts.
fn query(app: &mut Tern, id: u64, work: impl FnOnce(&mut Conn) -> Landing + Send + 'static) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = &view.db else {
		return;
	};
	let pending = db.call(work);
	view.dialogs.queries.push(pending);
}

/// A job's progress, shared with the worker.
struct Meter {
	/// Units done.
	done:   AtomicU64,
	/// Units in all; `u64::MAX`: unknown.
	total:  AtomicU64,
	/// Stop was pressed.
	cancel: AtomicBool,
	/// Wakes the UI to show progress.
	wake:   Wake,
	/// The permille last woken for.
	shown:  AtomicU64,
}

impl Meter {
	/// Reports `done` of `total`; false once Stop was pressed (the engine's
	/// progress hooks return it to cancel).
	fn tick(&self, done: u64, total: Option<u64>) -> bool {
		let total = total.unwrap_or(u64::MAX);
		self.done.store(done, Ordering::Relaxed);
		self.total.store(total, Ordering::Relaxed);
		let permille = permille(done, total);
		if self.shown.swap(permille, Ordering::Relaxed) != permille {
			(self.wake)();
		}
		!self.cancel.load(Ordering::Relaxed)
	}
}

/// `done` of `total` in thousandths (unknown totals: 0).
fn permille(done: u64, total: u64) -> u64 {
	if total == 0 || total == u64::MAX {
		return 0;
	}
	(u128::from(done.min(total)) * 1000 / u128::from(total))
		.try_into()
		.unwrap_or(1000)
}

/// An import or export running.
struct Job {
	/// Its progress.
	meter:   Arc<Meter>,
	/// What it hands back.
	pending: Pending<Landing>,
	/// `.sq-job`, the progress strip.
	strip:   NodeId,
	/// The bar's fill.
	fill:    NodeId,
	/// The count.
	count:   NodeId,
	/// Its own small dialog, when no dialog was open to hold the strip.
	own:     Option<DialogHandle>,
	/// The permille shown.
	shown:   u64,
}

/// Starts long `work` (`title`: `Importing albums.csv…`) on block `id`'s
/// connection with a progress strip and Stop in the open dialog (or a
/// small dialog of its own); `work` reports through the [`Meter`]. What it
/// returns runs once it lands. False when another job runs.
fn job(
	app: &mut Tern,
	id: u64,
	title: &str,
	work: impl FnOnce(&mut Conn, &Meter) -> Landing + Send + 'static,
) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	if view.dialogs.job.is_some() {
		stencil_kit::toast(
			&mut app.ui,
			"Another import or export runs",
			"Wait for it or stop it first.",
		);
		return false;
	}
	let Some(db) = &view.db else {
		return false;
	};
	let meter = Arc::new(Meter {
		done:   AtomicU64::new(0),
		total:  AtomicU64::new(u64::MAX),
		cancel: AtomicBool::new(false),
		wake:   db.wake(),
		shown:  AtomicU64::new(0),
	});
	let worker = Arc::clone(&meter);
	let pending = db.call(move |c| work(c, &worker));
	let holder = view.dialogs.open.as_ref().map(Open::handle);
	let (parent, own) = if let Some(handle) = holder {
		(handle.card, None)
	} else {
		let stop = Arc::clone(&meter);
		let Some(handle) = open_dialog(
			app,
			id,
			Dialog::new(title)
				.icon(Icon::Database)
				.size(DialogSize::Sm)
				.cancel("Stop")
				.on_close(move |_: &mut Tern| stop.cancel.store(true, Ordering::Relaxed)),
		) else {
			return false;
		};
		(handle.body, Some(handle))
	};
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="sq-job" role="status" aria-live="polite">
			<span ref=label class="sq-job-t">{title.to_owned()}</span>
			<div class="sq-job-bar" role="progressbar" aria-label={title.to_owned()}><div ref=fill class="sq-job-fill"/></div>
			<span ref=count class="sq-job-n mono"/>
			<button ref=stop class="btn sm ghost sq-job-stop">"Stop"</button>
		</div>
	);
	let _ = r.label;
	let stop = Arc::clone(&meter);
	ui.on(r.stop, EventKind::Click, move |_: &mut Tern, _: &mut Event| {
		stop.cancel.store(true, Ordering::Relaxed);
	});
	if own.is_some() {
		ui.set_attr(r.stop, "hidden", "");
	}
	if let Some(handle) = holder {
		// The strip sits above the footer.
		ui.insert_before(handle.card, r.root, Some(handle.foot));
		handle.set_busy(ui, true);
	}
	let job =
		Job { meter, pending, strip: r.root, fill: r.fill, count: r.count, own, shown: u64::MAX };
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.dialogs.job = Some(job);
	}
	app.render();
	true
}

/// Lands block `id`'s finished work and moves its progress; whether
/// anything changed (the caller renders).
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let mut landed: Vec<Landing> = Vec::new();
	let mut i = 0;
	while i < view.dialogs.queries.len() {
		match view.dialogs.queries[i].take() {
			Some(landing) => {
				view.dialogs.queries.remove(i);
				landed.push(landing);
			},
			None => i += 1,
		}
	}
	let mut moved = false;
	if let Some(job) = &mut view.dialogs.job {
		if let Some(landing) = job.pending.take() {
			let job = view.dialogs.job.take();
			if let Some(job) = job {
				let holder = view.dialogs.open.as_ref().map(Open::handle);
				app.ui.remove(job.strip);
				if let Some(own) = job.own.filter(|h| h.is_open(&app.ui)) {
					own.close(&mut app.ui);
				}
				if let Some(handle) = holder {
					handle.set_busy(&mut app.ui, false);
				}
			}
			landed.push(landing);
		} else {
			let total = job.meter.total.load(Ordering::Relaxed);
			let done = job.meter.done.load(Ordering::Relaxed);
			let p = permille(done, total);
			if p != job.shown {
				job.shown = p;
				let ui = &mut app.ui;
				ui.style(job.fill)
					.set(P::Width, Length::Percent((p / 10) as f32));
				ui.toggle_class(job.strip, "unknown", total == u64::MAX);
				let text = if total == u64::MAX {
					String::new()
				} else {
					format!("{}%", p / 10)
				};
				ui.set_text(job.count, &text);
				moved = true;
			}
		}
	}
	let started = import_sql::pending(app, id);
	let any = !landed.is_empty() || started;
	for landing in landed {
		landing(app, id);
	}
	any || moved
}

/// Mounts block `id`'s dialog host into the block's `root` (`.tn-sql`),
/// which also takes files dropped on the block (DB4S's main-window drop:
/// open, attach or import).
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, id: u64) -> DialogsView {
	let r = ui!(ui, root => <div class="sq-dialogs"/>);
	for kind in [EventKind::DragEnter, EventKind::DragOver] {
		ui.on(root, kind, move |app: &mut Tern, ev: &mut Event| {
			if ev.kinds.files > 0 && app.stage.sqlite(id).is_some_and(SqliteView::is_open) {
				ev.prevent();
				ev.stop();
			}
		});
	}
	ui.on(root, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		let files: Vec<PathBuf> = ev
			.data
			.as_ref()
			.map(|d| d.files.clone())
			.unwrap_or_default();
		if files.is_empty() || !app.stage.sqlite(id).is_some_and(SqliteView::is_open) {
			return;
		}
		ev.prevent();
		ev.stop();
		dropped(app, id, files);
	});
	DialogsView {
		root:      r.root,
		open:      None,
		job:       None,
		queries:   Vec::new(),
		clipboard: false,
		popover:   None,
	}
}

/// Files dropped on block `id`: DB4S asks whether to open the first as the
/// database (or project), attach it, or import them all as CSV.
pub fn dropped(app: &mut Tern, id: u64, files: Vec<PathBuf>) {
	let n = files.len();
	let message = MessageBox {
		kind:     stencil_window::MessageKind::Question,
		title:    Some(String::from("Dropped files")),
		message:  if n == 1 {
			String::from("What should happen with the dropped file?")
		} else {
			format!("What should happen with the {n} dropped files?")
		},
		detail:   Some(String::from("Only Import takes more than one file.")),
		buttons:  ["Import CSV file(s)…", "Open Database or Project", "Attach Database…", "Cancel"]
			.map(String::from)
			.to_vec(),
		default:  0,
		cancel:   Some(3),
		checkbox: None,
	};
	ask_message(app, id, message, Asked::Drop(files));
}

/// Brings the open dialog up to date with the view and its block (a new
/// schema re-lists tables).
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let _ = (block, settings);
	// A database that closed (or failed to reopen) takes its dialog along.
	if !view.is_open() {
		if let Some(open) = view.dialogs.open.take() {
			open.handle().close(ui);
		}
		if let Some(p) = view.dialogs.popover.take() {
			p.close(ui);
		}
		return;
	}
	let seq = view.schema_seq;
	let schema = Arc::clone(&view.schema);
	match view.dialogs.open.as_mut() {
		Some(Open::Data(d)) => export_data::sync(ui, d, &schema, seq),
		Some(Open::Sql(d)) => export_sql::sync(ui, d, &schema, seq),
		_ => {},
	}
}

/// What a native dialog a block's dialog opened asks (a file to import, a
/// path to export to, a confirmation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// Edit Table's.
	Table(edit_table::Asked),
	/// Add Record's.
	Record(add_record::Asked),
	/// Import CSV's.
	Csv(import_csv::Asked),
	/// Import SQL's.
	Sql(import_sql::Asked),
	/// Export CSV/JSON's.
	Data(export_data::Asked),
	/// Export SQL's.
	Dump(export_sql::Asked),
	/// What to do with files dropped on the block.
	Drop(Vec<PathBuf>),
}

/// Opens native open dialog `dialog` for block `id`; `asked` routes the
/// answer back.
fn ask_open(app: &mut Tern, id: u64, mut dialog: OpenDialog, asked: Asked) {
	if dialog.directory.is_none() {
		dialog.directory = super::dialog_dir(app);
	}
	let d = app.system.open_dialog(dialog);
	super::track(app, d, id, AreaAsk::Dialogs(asked));
}

/// Opens native save dialog `dialog` for block `id`.
fn ask_save(app: &mut Tern, id: u64, mut dialog: SaveDialog, asked: Asked) {
	if dialog.directory.is_none() {
		dialog.directory = super::dialog_dir(app);
	}
	let d = app.system.save_dialog(dialog);
	super::track(app, d, id, AreaAsk::Dialogs(asked));
}

/// Opens native message box `message` for block `id`.
fn ask_message(app: &mut Tern, id: u64, message: MessageBox, asked: Asked) {
	let d = app.system.message_box(message);
	super::track(app, d, id, AreaAsk::Dialogs(asked));
}

/// Remembers `path`'s folder for the next file dialog.
fn note_dir(app: &mut Tern, path: &std::path::Path) {
	super::note_dir(app, path);
}

/// A native dialog answered for block `id`.
pub fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	match asked {
		Asked::Table(a) => edit_table::answer(app, id, a, result),
		Asked::Record(a) => add_record::answer(app, id, a, result),
		Asked::Csv(a) => import_csv::answer(app, id, a, result),
		Asked::Sql(a) => import_sql::answer(app, id, a, result),
		Asked::Data(a) => export_data::answer(app, id, a, result),
		Asked::Dump(a) => export_sql::answer(app, id, a, result),
		Asked::Drop(files) => {
			let DialogResult::Message { button, .. } = result else {
				return;
			};
			match button {
				0 => import_csv::open_files(app, id, files),
				1 => {
					if let Some(path) = files.first() {
						super::open_path(app, path, false, crate::session::file::Where::Default);
					}
				},
				2 => {
					if let Some(path) = files.first() {
						super::tools::attach_path(app, id, path);
					}
				},
				_ => {},
			}
		},
	}
}

// Entry points other areas call.

/// Create Table… (`None`) or Modify Table… on `table` in block `id`
/// (DB4S `EditTableDialog`).
pub fn edit_table(app: &mut Tern, id: u64, table: Option<ObjectId>) {
	edit_table::open(app, id, table);
}

/// Create Index… (`None`) or Edit Index… on `index` in block `id`
/// (DB4S `EditIndexDialog`).
pub fn edit_index(app: &mut Tern, id: u64, index: Option<ObjectId>) {
	edit_index::open(app, id, index, None);
}

/// Create Index… on `table` (its context menu).
pub fn create_index_on(app: &mut Tern, id: u64, table: ObjectId) {
	edit_index::open(app, id, None, Some(table));
}

/// Insert Values… into `table` in block `id` (DB4S `AddRecordDialog`).
pub fn add_record(app: &mut Tern, id: u64, table: &ObjectId) {
	add_record::open(app, id, table);
}

/// Import ▸ Table from CSV file…: asks for the files.
pub fn import_csv_files(app: &mut Tern, id: u64) {
	import_csv::ask_files(app, id);
}

/// Import ▸ Table from CSV data in Clipboard…: the clipboard's text, once
/// the host hands it over ([`paste`]).
pub fn import_csv_clipboard(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.dialogs.clipboard = true;
		app.paste = Some(crate::view::Paste::Pane);
	}
}

/// Import CSV with `paths` (a drop on the grid, a world command).
pub fn import_csv_paths(app: &mut Tern, id: u64, paths: Vec<PathBuf>) {
	import_csv::open_files(app, id, paths);
}

/// Import ▸ Database from SQL file…
pub fn import_sql(app: &mut Tern, id: u64) {
	import_sql::ask_file(app, id);
}

/// Export ▸ Table(s) as CSV file… / to JSON… with `tables` preselected.
pub fn export_data(app: &mut Tern, id: u64, kind: DataKind, tables: Vec<ObjectId>) {
	export_data::open(app, id, kind, export_data::Source::Tables(tables));
}

/// Export a query's result (Browse's filtered view, Execute's results) as
/// CSV or JSON: the options, then where to.
pub fn export_query(app: &mut Tern, id: u64, sql: String, suggested_name: String, kind: DataKind) {
	export_data::open(app, id, kind, export_data::Source::Query { sql, name: suggested_name });
}

/// Export result rows already fetched (Execute's `RETURNING` results) as
/// CSV or JSON without running anything again: the options, then where
/// to. `name` is the suggested file name without extension.
pub fn export_rows(
	app: &mut Tern,
	id: u64,
	columns: Vec<String>,
	rows: Vec<Vec<stencil_sqlite::Value>>,
	name: String,
	kind: DataKind,
) {
	export_data::open(app, id, kind, export_data::Source::Rows { columns, rows, name });
}

/// Export ▸ Database to SQL file… with `tables` preselected (empty: all).
pub fn export_sql(app: &mut Tern, id: u64, tables: Vec<String>) {
	export_sql::open(app, id, tables);
}

/// The open dialog's grid (Import CSV's preview), for the kit grid's host.
pub fn with_grid(app: &mut Tern, id: u64, f: &mut dyn FnMut(stencil_kit::grid::GridCtx<'_, Tern>)) {
	import_csv::with_grid(app, id, f);
}

/// Input on the open dialog's grid.
pub fn grid_event(app: &mut Tern, id: u64, event: stencil_kit::grid::GridEvent) {
	import_csv::grid_event(app, id, event);
}

/// Clipboard text for block `id`; whether Import CSV asked for it.
pub fn paste(app: &mut Tern, id: u64, text: &str) -> bool {
	let asked = app
		.stage
		.sqlite_mut(id)
		.is_some_and(|v| std::mem::take(&mut v.dialogs.clipboard));
	if asked {
		import_csv::open_text(app, id, text.to_owned());
	}
	asked
}

/// The tables of block `id` as a submenu of `label` whose rows run `f`.
fn tables_menu(
	app: &Tern,
	id: u64,
	label: &str,
	f: fn(&mut Tern, u64, ObjectId),
) -> MenuItem<Tern> {
	let rows = table_rows(app, id, f);
	let empty = rows.is_empty();
	MenuItem::submenu(label, rows).disabled(empty)
}

/// Block `id`'s tables (not views or virtual tables) as menu rows that
/// run `f`.
fn table_rows(app: &Tern, id: u64, f: fn(&mut Tern, u64, ObjectId)) -> Vec<MenuItem<Tern>> {
	let tables: Vec<ObjectId> = app
		.stage
		.sqlite(id)
		.map(|v| {
			v.schema
				.browsables()
				.into_iter()
				.filter(|o| v.schema.table(o).is_some_and(|t| !t.is_virtual()))
				.collect()
		})
		.unwrap_or_default();
	tables
		.into_iter()
		.map(|t| MenuItem::new(t.to_string()).on_click(move |app: &mut Tern| f(app, id, t.clone())))
		.collect()
}

/// A chord's menu row: its label, keycaps and action.
fn chord_item(app: &Tern, id: u64, label: &str, chord: Chord) -> MenuItem<Tern> {
	let caps = crate::view::keymap::shown_caps(&crate::view::keymap::Action::Sqlite(
		crate::view::keymap::SqliteChord::Dialogs(chord),
	))
	.concat();
	let enabled = app.stage.sqlite(id).is_some_and(|v| ready(v, chord));
	let item = MenuItem::new(label)
		.disabled(!enabled)
		.on_click(move |app: &mut Tern| run(app, id, chord));
	if caps.is_empty() {
		item
	} else {
		item.sub(caps)
	}
}

/// The ⋯ Database menu's rows for block `id`: Create Table, Modify
/// Table ▸, Create Index; Attach, Detach ▸; Import ▸, Export ▸, Tools ▸,
/// Project ▸.
pub fn menu_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let writable = app.stage.sqlite(id).is_some_and(SqliteView::writable);
	vec![
		chord_item(app, id, "Create Table…", Chord::CreateTable).lead(Icon::Plus),
		tables_menu(app, id, "Modify Table", |app, id, t| edit_table::open(app, id, Some(t)))
			.disabled(!writable),
		chord_item(app, id, "Create Index…", Chord::CreateIndex),
		MenuItem::separator(),
		super::tools::attach_item(app, id),
		super::tools::detach_item(app, id),
		MenuItem::separator(),
		MenuItem::submenu("Import", vec![
			chord_item(app, id, "Database from SQL file…", Chord::ImportSql),
			chord_item(app, id, "Table from CSV file…", Chord::ImportCsv),
			chord_item(app, id, "Table from CSV data in Clipboard…", Chord::ImportCsvClipboard),
		]),
		MenuItem::submenu("Export", vec![
			chord_item(app, id, "Database to SQL file…", Chord::ExportSql),
			chord_item(app, id, "Table(s) as CSV file…", Chord::ExportCsv),
			chord_item(app, id, "Table(s) to JSON…", Chord::ExportJson),
		]),
		super::tools::tools_menu(app, id),
		super::project::project_menu(app, id),
	]
}

/// Whether `chord` can run in `view` now.
fn ready(view: &SqliteView, chord: Chord) -> bool {
	let open = view.dialogs.open.as_ref();
	match chord {
		Chord::CreateTable
		| Chord::ModifyTable
		| Chord::CreateIndex
		| Chord::ImportCsv
		| Chord::ImportCsvClipboard => view.writable() && open.is_none(),
		Chord::ImportSql => view.is_open() && open.is_none() && view.dialogs.job.is_none(),
		Chord::ExportCsv | Chord::ExportJson | Chord::ExportSql => view.is_open() && open.is_none(),
		Chord::SetNull => matches!(open, Some(Open::Record(_))),
	}
}

/// Whether `chord` can run.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	ready(view, chord) && (chord != Chord::SetNull || add_record::value_focused(app, view.id))
}

/// Runs `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	run(app, id, chord);
}

/// Runs `chord` in block `id`.
fn run(app: &mut Tern, id: u64, chord: Chord) {
	match chord {
		Chord::CreateTable => edit_table::open(app, id, None),
		Chord::ModifyTable => {
			let rows = table_rows(app, id, |app, id, t| edit_table::open(app, id, Some(t)));
			pick_menu(app, id, rows);
		},
		Chord::CreateIndex => edit_index::open(app, id, None, None),
		Chord::ImportCsv => import_csv::ask_files(app, id),
		Chord::ImportCsvClipboard => import_csv_clipboard(app, id),
		Chord::ImportSql => import_sql::ask_file(app, id),
		Chord::ExportCsv => {
			export_data::open(app, id, DataKind::Csv, export_data::Source::Tables(Vec::new()));
		},
		Chord::ExportJson => {
			export_data::open(app, id, DataKind::Json, export_data::Source::Tables(Vec::new()));
		},
		Chord::ExportSql => export_sql::open(app, id, Vec::new()),
		Chord::SetNull => add_record::set_null_focused(app, id),
	}
}

/// Opens `rows` as a menu over block `id` (a chord that picks a table).
fn pick_menu(app: &mut Tern, id: u64, rows: Vec<MenuItem<Tern>>) {
	let Some(root) = app.stage.sqlite(id).map(|v| v.root) else {
		return;
	};
	let r = app.ui.rect(root);
	let z = crate::view::zoom::factor(app);
	menus::open_at(app, r.x + r.w / 2.0 - 120.0 * z, r.y + 48.0 * z, rows);
}

/// The open dialog's `state`.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let job = view.dialogs.job.as_ref().map(|j| {
		serde_json::json!({
			"done": j.meter.done.load(Ordering::Relaxed),
			"total": j.meter.total.load(Ordering::Relaxed),
		})
	});
	let Some(open) = &view.dialogs.open else {
		return serde_json::json!({ "open": null, "job": job });
	};
	let detail = match open {
		Open::Table(d) => edit_table::state(d),
		Open::Index(d) => edit_index::state(d),
		Open::Record(d) => add_record::state(d),
		Open::Csv(d) => import_csv::state(d),
		Open::Data(d) => export_data::state(d),
		Open::Sql(d) => export_sql::state(d),
	};
	serde_json::json!({ "open": open.code(), "dialog": detail, "job": job, "popover": view.dialogs.popover.as_ref().map(select_items::Popover::state) })
}

// World commands.

/// A `sqlite dialogs …` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `create-table`.
	CreateTable,
	/// `edit-table NAME`.
	EditTable(String),
	/// `create-index [TABLE]`.
	CreateIndex(Option<String>),
	/// `edit-index NAME`.
	EditIndex(String),
	/// `add-record TABLE`.
	AddRecord(String),
	/// `import-csv PATH…`.
	ImportCsv(Vec<String>),
	/// `import-csv-text TEXT`: as from the clipboard.
	ImportCsvText(String),
	/// `import-sql PATH [new DB]`: into the open database, or a new one.
	ImportSql {
		/// The script.
		path: String,
		/// A new database file to import into.
		new:  Option<String>,
	},
	/// `export-csv|export-json [TABLE…]`.
	Export(DataKind, Vec<String>),
	/// `export-query csv|json SQL`.
	ExportQuery(DataKind, String),
	/// `export-sql [TABLE…]`.
	ExportSql(Vec<String>),
	/// `accept [PATH]`: the primary action (exports write to PATH instead
	/// of asking).
	Accept(Option<String>),
	/// `cancel`: Esc.
	Cancel,
	/// Anything else: words for the open dialog (`field 2 name "x"`).
	Do(Vec<String>),
}

/// `word` as the DSL writes it: bare when it is plain, else quoted.
fn spell(word: &str) -> String {
	let plain = !word.is_empty()
		&& word
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ',' | '/' | '+'))
		&& !word.starts_with('-');
	if plain {
		word.to_owned()
	} else {
		format!("{word:?}")
	}
}

impl Script {
	/// Parses the words after `sqlite dialogs`.
	pub fn parse(raw: &[&str]) -> Result<Self, String> {
		let w: Vec<String> = raw.iter().map(|w| (*w).to_owned()).collect();
		let rest = || w[1..].to_vec();
		let one = |what: &str| {
			w.get(1)
				.cloned()
				.ok_or_else(|| format!("sqlite dialogs {what} takes a name"))
		};
		let kind = |word: Option<&String>| match word.map(String::as_str) {
			Some("csv") => Ok(DataKind::Csv),
			Some("json") => Ok(DataKind::Json),
			_ => Err(String::from("sqlite dialogs export-query takes csv or json, then the SQL")),
		};
		match w.first().map(String::as_str) {
			Some("create-table") => Ok(Self::CreateTable),
			Some("edit-table") => one("edit-table").map(Self::EditTable),
			Some("create-index") => Ok(Self::CreateIndex(w.get(1).cloned())),
			Some("edit-index") => one("edit-index").map(Self::EditIndex),
			Some("add-record") => one("add-record").map(Self::AddRecord),
			Some("import-csv") if w.len() > 1 => Ok(Self::ImportCsv(rest())),
			Some("import-csv-text") => one("import-csv-text").map(Self::ImportCsvText),
			Some("import-sql") => match (w.get(1), w.get(2).map(String::as_str), w.get(3)) {
				(Some(path), None, _) => Ok(Self::ImportSql { path: path.clone(), new: None }),
				(Some(path), Some("new"), Some(db)) => {
					Ok(Self::ImportSql { path: path.clone(), new: Some(db.clone()) })
				},
				_ => Err(String::from("sqlite dialogs import-sql takes PATH [new DB]")),
			},
			Some("export-csv") => Ok(Self::Export(DataKind::Csv, rest())),
			Some("export-json") => Ok(Self::Export(DataKind::Json, rest())),
			Some("export-query") => {
				let k = kind(w.get(1))?;
				let sql = w
					.get(2)
					.cloned()
					.ok_or_else(|| String::from("sqlite dialogs export-query takes the SQL"))?;
				Ok(Self::ExportQuery(k, sql))
			},
			Some("export-sql") => Ok(Self::ExportSql(rest())),
			Some("accept") => Ok(Self::Accept(w.get(1).cloned())),
			Some("cancel") => Ok(Self::Cancel),
			Some(_) => Ok(Self::Do(w)),
			None => Err(String::from(
				"sqlite dialogs takes create-table, edit-table, create-index, edit-index, add-record, \
				 import-csv, import-csv-text, import-sql, export-csv, export-json, export-query, \
				 export-sql, accept, cancel, or words for the open dialog",
			)),
		}
	}

	/// Runs it on block `id`.
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let failed = |e: String| CommandError::Failed(e);
		let object = |app: &Tern, name: &str| -> Result<ObjectId, CommandError> {
			let view = app
				.stage
				.sqlite(id)
				.ok_or_else(|| failed(String::from("no SQLite block")))?;
			view
				.schema
				.browsables()
				.into_iter()
				.find(|o| o.to_string() == name)
				.ok_or_else(|| failed(format!("no table or view is called {name:?}")))
		};
		match self {
			Self::CreateTable => edit_table::open(app, id, None),
			Self::EditTable(name) => {
				let t = object(app, name)?;
				edit_table::open(app, id, Some(t));
			},
			Self::CreateIndex(table) => {
				let t = table.as_deref().map(|n| object(app, n)).transpose()?;
				edit_index::open(app, id, None, t);
			},
			Self::EditIndex(name) => {
				let view = app
					.stage
					.sqlite(id)
					.ok_or_else(|| failed(String::from("no SQLite block")))?;
				let found = view
					.schema
					.schemata
					.iter()
					.find_map(|(s, o)| {
						o.indices
							.contains_key(name)
							.then(|| ObjectId::new(s.clone(), name.clone()))
					})
					.ok_or_else(|| failed(format!("no index is called {name:?}")))?;
				edit_index::open(app, id, Some(found), None);
			},
			Self::AddRecord(name) => {
				let t = object(app, name)?;
				add_record::open(app, id, &t);
			},
			Self::ImportCsv(paths) => {
				import_csv::open_files(app, id, paths.iter().map(PathBuf::from).collect());
			},
			Self::ImportCsvText(text) => import_csv::open_text(app, id, text.clone()),
			Self::ImportSql { path, new } => {
				import_sql::start(app, id, PathBuf::from(path), new.as_ref().map(PathBuf::from));
			},
			Self::Export(kind, tables) => {
				let tables = tables
					.iter()
					.map(|t| object(app, t))
					.collect::<Result<Vec<_>, _>>()?;
				export_data::open(app, id, *kind, export_data::Source::Tables(tables));
			},
			Self::ExportQuery(kind, sql) => {
				export_data::open(app, id, *kind, export_data::Source::Query {
					sql:  sql.clone(),
					name: String::from("query"),
				});
			},
			Self::ExportSql(tables) => export_sql::open(app, id, tables.clone()),
			Self::Accept(path) => {
				let path = path.as_ref().map(PathBuf::from);
				let open = app
					.stage
					.sqlite(id)
					.and_then(|v| v.dialogs.open.as_ref())
					.map(Open::code);
				match open {
					Some("edit-table") => edit_table::accept(app, id),
					Some("edit-index") => edit_index::accept(app, id),
					Some("add-record") => add_record::accept(app, id),
					Some("import-csv") => import_csv::accept(app, id),
					Some("export-data") => export_data::accept(app, id, path),
					Some("export-sql") => export_sql::accept(app, id, path),
					_ => return Err(failed(String::from("no dialog is open"))),
				}
			},
			Self::Cancel => {
				let handle = app
					.stage
					.sqlite(id)
					.and_then(|v| v.dialogs.open.as_ref())
					.map(Open::handle);
				let handle = handle.ok_or_else(|| failed(String::from("no dialog is open")))?;
				handle.close(&mut app.ui);
				cancelled(app, id);
			},
			Self::Do(words) => {
				let open = app
					.stage
					.sqlite(id)
					.and_then(|v| v.dialogs.open.as_ref())
					.map(Open::code);
				let words: Vec<&str> = words.iter().map(String::as_str).collect();
				match open {
					Some("edit-table") => edit_table::command(app, id, &words),
					Some("edit-index") => edit_index::command(app, id, &words),
					Some("add-record") => add_record::command(app, id, &words),
					Some("import-csv") => import_csv::command(app, id, &words),
					Some("export-data") => export_data::command(app, id, &words),
					Some("export-sql") => export_sql::command(app, id, &words),
					_ => Err(String::from("no dialog is open")),
				}
				.map_err(failed)?;
			},
		}
		app.render();
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let list = |words: &[String]| {
			words.iter().fold(String::new(), |mut s, w| {
				write!(s, " {}", spell(w)).ok();
				s
			})
		};
		let kind = |k: DataKind| match k {
			DataKind::Csv => "csv",
			DataKind::Json => "json",
		};
		match self {
			Self::CreateTable => write!(f, "sqlite dialogs create-table"),
			Self::EditTable(t) => write!(f, "sqlite dialogs edit-table {}", spell(t)),
			Self::CreateIndex(None) => write!(f, "sqlite dialogs create-index"),
			Self::CreateIndex(Some(t)) => write!(f, "sqlite dialogs create-index {}", spell(t)),
			Self::EditIndex(i) => write!(f, "sqlite dialogs edit-index {}", spell(i)),
			Self::AddRecord(t) => write!(f, "sqlite dialogs add-record {}", spell(t)),
			Self::ImportCsv(paths) => write!(f, "sqlite dialogs import-csv{}", list(paths)),
			Self::ImportCsvText(text) => write!(f, "sqlite dialogs import-csv-text {}", spell(text)),
			Self::ImportSql { path, new: None } => {
				write!(f, "sqlite dialogs import-sql {}", spell(path))
			},
			Self::ImportSql { path, new: Some(db) } => {
				write!(f, "sqlite dialogs import-sql {} new {}", spell(path), spell(db))
			},
			Self::Export(k, tables) => write!(f, "sqlite dialogs export-{}{}", kind(*k), list(tables)),
			Self::ExportQuery(k, sql) => {
				write!(f, "sqlite dialogs export-query {} {}", kind(*k), spell(sql))
			},
			Self::ExportSql(tables) => write!(f, "sqlite dialogs export-sql{}", list(tables)),
			Self::Accept(None) => write!(f, "sqlite dialogs accept"),
			Self::Accept(Some(p)) => write!(f, "sqlite dialogs accept {}", spell(p)),
			Self::Cancel => write!(f, "sqlite dialogs cancel"),
			Self::Do(words) => write!(f, "sqlite dialogs{}", list(words)),
		}
	}
}

/// Parses `word` as on/off for world commands.
fn on_off(word: Option<&&str>) -> Result<bool, String> {
	match word.copied() {
		Some("on" | "yes" | "true") => Ok(true),
		Some("off" | "no" | "false") => Ok(false),
		_ => Err(String::from("takes on or off")),
	}
}

/// Parses `word` as a row number (from 1) for world commands.
fn row_number(word: Option<&&str>, rows: usize) -> Result<usize, String> {
	let n: usize = word
		.and_then(|w| w.parse().ok())
		.ok_or_else(|| String::from("takes a row number"))?;
	(1..=rows)
		.contains(&n)
		.then(|| n - 1)
		.ok_or_else(|| format!("row {n} isn't there (1–{rows})"))
}

/// The pane's block, for dialogs that read the block (its project).
fn block(app: &Tern, id: u64) -> Option<&SqliteBlock> {
	app.session.pane(id).and_then(Pane::sqlite)
}

#[cfg(test)]
mod tests {
	use super::Script;

	/// The words of `text` as the world harness hands them: `"…"` quoted
	/// ones unescaped.
	fn words(text: &str) -> Result<Vec<String>, String> {
		let mut out = Vec::new();
		let mut chars = text.chars().peekable();
		while let Some(&c) = chars.peek() {
			if c == ' ' {
				chars.next();
				continue;
			}
			if c != '"' {
				let mut word = String::new();
				while let Some(&c) = chars.peek().filter(|c| **c != ' ') {
					word.push(c);
					chars.next();
				}
				out.push(word);
				continue;
			}
			chars.next();
			let mut word = String::new();
			loop {
				match chars.next() {
					None => return Err(String::from("unterminated quote")),
					Some('"') => break,
					Some('\\') => match chars.next() {
						Some('n') => word.push('\n'),
						Some('t') => word.push('\t'),
						Some('r') => word.push('\r'),
						Some(c) => word.push(c),
						None => return Err(String::from("unterminated quote")),
					},
					Some(c) => word.push(c),
				}
			}
			out.push(word);
		}
		Ok(out)
	}

	#[test]
	fn dialog_world_commands_print_back_as_they_parse() {
		for text in [
			"sqlite dialogs create-table",
			"sqlite dialogs edit-table albums",
			"sqlite dialogs create-index tracks",
			"sqlite dialogs edit-index tracks_album",
			"sqlite dialogs add-record \"my table\"",
			"sqlite dialogs import-csv /tmp/a.csv /tmp/b.csv",
			"sqlite dialogs import-csv-text \"a,b\\n1,2\"",
			"sqlite dialogs import-sql /tmp/x.sql new /tmp/y.db",
			"sqlite dialogs export-csv albums artists",
			"sqlite dialogs export-query json \"SELECT 1\"",
			"sqlite dialogs export-sql",
			"sqlite dialogs accept /tmp/out.csv",
			"sqlite dialogs cancel",
			"sqlite dialogs field 2 name \"new name\"",
		] {
			let words = words(text).expect(text);
			let words: Vec<&str> = words.iter().skip(2).map(String::as_str).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
	}
}
