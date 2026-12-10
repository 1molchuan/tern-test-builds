//! SQLite blocks: a pane holding a SQLite database — its structure, its
//! data, SQL against it and its pragmas — among the terminals.
//!
//! The session keeps what each block holds and how it is arranged
//! ([`SqliteBlock`]); every window mounting one owns its connection: an
//! engine on the block's host (`stencil_db::sqlite`'s `Db` on its own thread on
//! this machine, a [`SqliteSession`] with the host's daemon elsewhere), the
//! open job, the schema it last read, and the views of the areas. Every
//! edit happens inside the
//! engine's savepoints, so a block is dirty until Write Changes (⌘S)
//! commits them; Revert drops them (asking first) and Undo goes back one
//! change. Closing a dirty block, its tab, session or window, or quitting,
//! asks Write / Discard / Cancel first ([`guard_close`]); an in-memory
//! database with anything in it asks too, its data being lost on close.
//!
//! ```text
//! .tn-pane.sqlite
//!   .tn-head  [db] dir/name ● read-only  [Structure|Browse|Execute|Pragmas]  ⟲ ↶ Write ⌘S │ ✎ ▦ ⧉ ≡ [▦|<>] ⋯
//!   .tn-body
//!     .tn-sql
//!       .sq-main
//!         .sq-areas      one area shown (structure, browse, execute, pragmas)
//!         .sq-sheet      Edit Cell | Plot | Schema, resizable (its width persists)
//!       .sq-drawer       the SQL Log
//!       .sq-state        opening, closed and error cards over the rest
//! ```
//!
//! Areas live in their modules ([`structure`], [`browse`], [`execute`],
//! [`pragmas`], [`cell`], [`plot`], [`dialogs`]): each mounts into the
//! container this module gives it (`mount`), brings itself up to date in
//! `sync(ui, view, block, settings)` (reading [`SqliteView::schema`], the
//! sequence numbers that say the schema or the data changed, and starting
//! jobs on [`SqliteView::db`]), takes its keymap chords
//! (`crate::view::keymap::sqlite`), its world commands (a `Script`) and
//! reports its `state`. Mutations go through [`SqliteView::submit`], which
//! toasts what happened, refreshes dirty/undo and, when asked, the schema.
//!
//! Opening: the palette's New database…, New in-memory database, Open
//! database…, Open database read-only… and Open recent database (also in
//! the File menu); database and data files (`.db .sqlite .sqlite3 .db3`,
//! Parquet, CSV and TSV, the configured file types, or anything starting
//! with SQLite's or Parquet's header) opened from Finder, `tern open`, the
//! Files pane or a drop open in a SQLite block ([`opens`], called by
//! `view::file::open`), and DB4S project files (`.sqbpro`) open their
//! database with the project applied. A CSV file's block offers its text:
//! the bar's Table / Text switch puts a file block on it in the block's
//! place ([`show_text`]), whose own switch brings the table back
//! (`view::file::show_table`).
//!
//! Keyboard: the area switch and the sheet switch are one Tab stop each
//! (←→ choose); switching areas with focus in one moves it to the shown
//! area's list, grid or editor. ⌘E / ⌥⌘D / ⌘I and ⌘L (or their toolbar
//! buttons) show a sheet or the log with focus in it; Esc there (a key its
//! controls leave alone) or hiding it again puts focus back where it was.
//! The Browse and Execute tab strips are one Tab stop with ←→ between tabs.

pub mod browse;
pub mod cell;
pub mod dialogs;
pub mod execute;
pub mod grid;
pub mod phone;
pub mod phone_query;
pub mod plot;
pub mod pragmas;
pub mod project;
pub mod structure;
pub mod tools;
pub mod world;

use std::{
	collections::HashMap,
	path::{Path, PathBuf},
	sync::Arc,
};

#[cfg(native)]
use stencil_db::sqlite::Db;
use stencil_db::sqlite::{
	ObjectId,
	conn::OpenOptions,
	ident::Quotes,
	ops::{self, Engine, Op, Reply, Status, Ticket},
	project::Project,
	schema::Schema,
};
use stencil_i18n::tr;
use stencil_kit::{Chip, Kbds, MenuItem, Segmented, SegmentedHandle, ToastLevel, Toolbar};
use stencil_math::Vec2;
use stencil_system::{
	Contents, DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, SaveDialog,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, PointerButton, Ui, css::Length, ui};

use super::{
	Tern, guard,
	keymap::{SqliteChord, sqlite::tools::Key as ToolsKey},
	menus,
	pathask::{self, PathAsk, PathKind},
};
use crate::{
	daemon::client::SqliteSession,
	session::{
		Pane, Session,
		file::{FileRef, Where},
		hosts,
		sqlite::{
			Area, MAX_SHEET_WIDTH, MEMORY_TITLE, MIN_SHEET_WIDTH, Sheet, SqliteBlock, Start, Target,
		},
	},
	settings::sqlite::{self as prefs, SqliteSettings},
};

/// Below this width (px at the default font size: the toolbar follows the
/// font size) the header drops its labels (`narrow`).
const NARROW: f32 = 720.0;

/// Below this width the header drops the file name too (`tight`): it
/// would show a few letters or a bare ellipsis, and the tab names it.
const TIGHT: f32 = 680.0;

/// The window's side of every SQLite block: the wake new connections
/// report through and how many native dialogs wait for answers.
#[derive(Default)]
pub struct Sqlite {
	/// The window's wake (`Doc::waker`), for in-process engines (a
	/// daemon session wakes through its connection).
	#[cfg(native)]
	wake:        stencil_thread::Wake,
	/// The folder dialogs used last while Tern runs (the Session location
	/// policy).
	session_dir: Option<String>,
	/// Dialogs and message boxes open, not answered yet (their answers run
	/// continuations: [`message_box_then`] and its siblings).
	asking:      usize,
	/// Project files waiting for their block to mount: block id → the
	/// project's path and XML.
	projects:    HashMap<u64, (PathBuf, String)>,
	/// SQL scripts waiting for the new database block they go into to open.
	pending:     dialogs::Pending,
	/// The identifier quotes last handed to the engines.
	quotes:      Option<Quotes>,
	/// A close goes on after a question it asked was answered: the guard
	/// keeps what the sequence settled so far ([`guard_close`]).
	continuing:  bool,
	/// Shift was held at the last key or pointer event (DB4S inverts a
	/// recent entry's read-only mode with Shift).
	shift:       bool,
	/// The listener tracking [`Sqlite::shift`] is on the document.
	listening:   bool,
	/// Another host opened a database without the extensions Preferences
	/// name (this machine's files): said once.
	warned:      bool,
}

#[cfg(native)]
impl Sqlite {
	/// Hands new connections the window's wake (`Doc::waker`).
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.wake = wake;
	}

	/// The wake a new connection reports through (none yet: a no-op, the
	/// next frame polls).
	pub(crate) fn wake(&self) -> stencil_thread::Wake {
		self.wake.clone()
	}
}

/// A step of a block's close sequence before its database's own question
/// (DB4S `closeFiles`: SQL tabs, then the project, then the database).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
	/// The Edit Cell sheet's unapplied edit.
	Cell,
	/// Unsaved SQL tabs and running statements.
	Tabs,
	/// A changed project file.
	Project,
}

/// The steps of a close sequence a block has settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cleared {
	/// The cell edit.
	cell:    bool,
	/// The SQL tabs.
	tabs:    bool,
	/// The project.
	project: bool,
}

/// What a close question lets go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
	/// Closing this (through the regular guard, which may ask about
	/// running programs).
	Close(guard::Target),
	/// Quitting Tern.
	Quit,
	/// Showing this block's file as text in its place ([`show_text`]).
	Text(u64),
}

/// Where a block's database stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
	/// Nothing open: a restored block waiting for Open, or closed.
	Closed,
	/// Opening (or creating) the file.
	Opening,
	/// Open.
	Open,
	/// Opening failed with SQLite's message.
	Failed(String),
	/// The block's host can't open it now (not connected, or its Tern
	/// predates databases): why, and what to do (title, detail). It opens
	/// once the host can.
	Unhosted(String, String),
}

/// What reloads after a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reload {
	/// Only dirty and undo (data edits).
	Status,
	/// The schema too (structure changes, revert, undo).
	Schema,
}

/// How long a data file's read must go on before its chip shows (a short
/// one never flashes), in ms.
const READ_SHOW_MS: f64 = 200.0;

/// How long the chip stays at least once shown, in ms.
const READ_HOLD_MS: f64 = 400.0;

/// The toolbar chip saying the block's data file is being read whole
/// ([`Op::Loaded`]): a bar and a percentage, shown once the read outlasts
/// [`READ_SHOW_MS`] and then for at least [`READ_HOLD_MS`].
struct ReadChip {
	/// `.sq-read`.
	root:   NodeId,
	/// The bar's fill.
	fill:   NodeId,
	/// The percentage.
	count:  NodeId,
	/// The [`Op::Loaded`] waiting for the read, while it goes on.
	ticket: Option<Ticket>,
	/// When the chip showed (document ms), while it shows.
	shown:  Option<f64>,
}

/// A lifecycle or area job in flight.
struct Job {
	/// The toast once it worked (`Wrote changes`); empty: none.
	done:    String,
	/// Whether it changed data the areas show (all but writes).
	changes: bool,
	/// Its op.
	ticket:  Ticket,
}

/// The replies of a block's engine since the last poll, by ticket: each
/// area takes its own while the poll lasts, and what nobody took then is
/// dropped (its asker gave up on it).
#[derive(Default)]
pub struct Inbox {
	/// Each finished op's reply.
	replies:  HashMap<Ticket, Reply>,
	/// The Execute SQL statements that ran, oldest first.
	ran:      Vec<(Ticket, stencil_db::sqlite::run::Statement)>,
	/// Each long op's latest progress: units done and in all.
	progress: HashMap<Ticket, (u64, Option<u64>)>,
	/// The pages' rows sent ahead of their replies, oldest first.
	parts:    Vec<(Ticket, ops::Page)>,
}

impl Inbox {
	/// Takes in what `engine` produced since the last fill.
	pub fn fill(&mut self, engine: &dyn Engine) {
		for (ticket, event) in engine.drain() {
			match event {
				ops::Event::Done(reply) => {
					self.replies.insert(ticket, *reply);
				},
				ops::Event::Ran(statement) => self.ran.push((ticket, statement)),
				ops::Event::Progress { done, total } => {
					self.progress.insert(ticket, (done, total));
				},
				ops::Event::Part(page) => self.parts.push((ticket, *page)),
			}
		}
	}

	/// The reply to `ticket` when it landed; clears `ticket` then.
	pub fn take(&mut self, ticket: &mut Option<Ticket>) -> Option<Reply> {
		let reply = self.replies.remove(ticket.as_ref()?)?;
		*ticket = None;
		Some(reply)
	}

	/// The reply to `ticket` when it landed.
	pub fn take_ticket(&mut self, ticket: Ticket) -> Option<Reply> {
		self.replies.remove(&ticket)
	}

	/// The statements `ticket` ran since the last take, oldest first.
	pub fn take_ran(&mut self, ticket: Ticket) -> Vec<stencil_db::sqlite::run::Statement> {
		self
			.ran
			.extract_if(.., |(t, _)| *t == ticket)
			.map(|(_, statement)| statement)
			.collect()
	}

	/// The rows page `ticket` sent ahead since the last take, oldest first.
	pub fn take_parts(&mut self, ticket: Ticket) -> Vec<ops::Page> {
		self
			.parts
			.extract_if(.., |(t, _)| *t == ticket)
			.map(|(_, page)| page)
			.collect()
	}

	/// `ticket`'s latest progress since the last fill: units done and in
	/// all (when known).
	pub fn progress(&self, ticket: Ticket) -> Option<(u64, Option<u64>)> {
		self.progress.get(&ticket).copied()
	}

	/// Drops what nobody took.
	pub fn clear(&mut self) {
		self.replies.clear();
		self.ran.clear();
		self.progress.clear();
		self.parts.clear();
	}
}

/// One SQLite block's mounted view.
pub struct SqliteView {
	/// The block.
	pub id:           u64,
	/// `.tn-sql`, in the pane body.
	pub root:         NodeId,
	/// `.sq-bar`, the block's toolbar (its body's top row).
	pub bar:          NodeId,
	/// The location (`dir/` + name).
	loc:              NodeId,
	/// The directory part.
	dir:              NodeId,
	/// The name part.
	name:             NodeId,
	/// The unwritten-changes dot.
	dirty_dot:        NodeId,
	/// The read-only chip.
	ro_chip:          NodeId,
	/// The in-memory chip.
	mem_chip:         NodeId,
	/// The chip following the data file's read.
	read:             ReadChip,
	/// The area switch.
	modes:            SegmentedHandle,
	/// The Table / Text switch (a block on a CSV file).
	view_switch:      Option<SegmentedHandle>,
	/// Undo, Revert, Write Changes.
	undo:             NodeId,
	/// Revert.
	revert:           NodeId,
	/// Write Changes.
	write:            NodeId,
	/// The sheet toggles, by [`Sheet::ALL`].
	sheet_toggles:    [NodeId; 3],
	/// The log toggle.
	log_toggle:       NodeId,
	/// The areas' container.
	pub areas:        NodeId,
	/// `.sq-sheet`.
	pub sheet:        NodeId,
	/// The sheet's switch.
	sheet_modes:      SegmentedHandle,
	/// The sheet's body.
	pub sheet_body:   NodeId,
	/// `.sq-drawer`.
	pub drawer:       NodeId,
	/// The drawer's body (the log).
	pub drawer_body:  NodeId,
	/// The state card.
	state_card:       NodeId,
	/// The connection, once a database opened (or is opening).
	pub db:           Option<Box<dyn Engine>>,
	/// The daemon session [`SqliteView::db`] is, on another host: kept on
	/// the host's current connection, and asked whether the host lost it.
	hosted:           Option<Arc<SqliteSession>>,
	/// Where the database stands.
	pub phase:        Phase,
	/// The connection's last status.
	pub status:       Status,
	/// The schema last read.
	pub schema:       Arc<Schema>,
	/// Bumped whenever the schema was read again.
	pub schema_seq:   u64,
	/// Bumped whenever a job changed data (edits, revert, undo, scripts):
	/// shown rows fetch again.
	pub data_seq:     u64,
	/// Opened just now rather than restored: its first open picks the area
	/// ([`land`]).
	fresh:            bool,
	/// The open op.
	opening:          Option<Ticket>,
	/// The engine's replies since the last poll.
	pub inbox:        Inbox,
	/// Jobs in flight.
	jobs:             Vec<Job>,
	/// The project to apply once the database opened (a `.sqbpro`): its
	/// path and XML.
	project:          Option<(PathBuf, String)>,
	/// The project file read or written as the block's document, if one
	/// is.
	project_io:       Option<project::Io>,
	/// The command-line startup going on: what is left, and the document
	/// of the SQL file being read.
	startup:          Option<(crate::session::sqlite::Startup, Option<super::file::DocHandle>)>,
	/// The project file's path and XML as last read or written (what
	/// [`project::modified`] compares with).
	project_disk:     Option<(PathBuf, String)>,
	/// Closing it was settled (written, or its loss accepted): the guard
	/// lets it go.
	settled:          bool,
	/// Close questions waiting for this block's write to land.
	then:             Option<Then>,
	/// The close its sequence waits on while a step's question is open.
	closing:          Option<Then>,
	/// The close sequence's steps settled since the close began.
	cleared:          Cleared,
	/// A collation question is open.
	asking_collation: bool,
	/// Collations the user refused (asked no more on this connection).
	refused:          Vec<String>,
	/// The watch on a read-only database's file (the Databases preference
	/// "Refresh read-only databases").
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	watch:            Option<stencil_os::watch::FileWatch>,
	/// Set by the watch when the file changed; the next poll refreshes.
	file_changed:     Arc<std::sync::atomic::AtomicBool>,
	/// The database's path as the log names it, once it opened.
	log_path:         Option<String>,
	/// The Database Structure area.
	pub structure:    structure::StructureView,
	/// The Browse Data area.
	pub browse:       browse::BrowseView,
	/// The Execute SQL area.
	pub execute:      execute::ExecuteView,
	/// The Edit Pragmas area.
	pub pragmas:      pragmas::PragmasView,
	/// The Edit Cell sheet.
	pub cell:         cell::CellView,
	/// The Plot sheet.
	pub plot:         plot::PlotView,
	/// The Schema sheet.
	pub schema_tree:  structure::SchemaSheet,
	/// The SQL Log drawer.
	pub log:          execute::LogView,
	/// The block's dialogs.
	pub dialogs:      dialogs::DialogsView,
	/// The phone's pages (database, table, row) and pending changes.
	pub phone:        phone::PhoneView,
	/// Where focus was before the keyboard opened the sheet or log (it
	/// returns there when they close).
	panel_return:     Option<NodeId>,
	/// What the chrome last showed.
	shown:            Option<Shown>,
	/// The width the header last fitted (px).
	width:            f32,
	/// The sheet grip's drag: pointer x and width at the press.
	grip:             Option<Vec2>,
}

/// What the chrome shows, to skip unchanged syncs.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The target.
	target: Target,
	/// The area.
	area:   Area,
	/// The sheet.
	sheet:  Option<Sheet>,
	/// Its width.
	width:  u16,
	/// The log.
	log:    bool,
	/// The phase.
	phase:  Phase,
	/// The status.
	status: Status,
	/// Jobs running.
	busy:   bool,
}

impl Drop for SqliteView {
	/// The connection goes with the view: its database closes.
	fn drop(&mut self) {
		if let Some(path) = &self.log_path {
			tracing::info!(id = self.id, path = %path, "database closed");
		}
	}
}

impl SqliteView {
	/// Whether keyboard focus is inside the block (its body or its bar).
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused().is_some_and(|f| {
			[self.root, self.bar]
				.iter()
				.any(|&r| f == r || ui.ancestors(f).any(|a| a == r))
		})
	}

	/// Gives the shown area keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.root);
	}

	/// Whether its database is open.
	pub fn is_open(&self) -> bool {
		self.phase == Phase::Open
	}

	/// Whether jobs run (the open, edits, an area's queries).
	pub fn busy(&self) -> bool {
		self.opening.is_some()
			|| !self.jobs.is_empty()
			|| self.db.as_deref().is_some_and(Engine::busy)
			|| self.browse.busy()
			|| self.execute.busy()
			|| self.pragmas.busy()
			|| self.structure.busy()
			|| self.cell.busy()
			|| self.dialogs.busy()
	}

	/// Whether its database may change (open, not read-only).
	pub fn writable(&self) -> bool {
		self.is_open() && !self.status.read_only
	}

	/// Sends `op` (one answered with [`Reply::Landed`]) to the engine.
	///
	/// Once it lands, toasts `done` (with the detail the op returns) or
	/// SQLite's message, refreshes the status (and the schema when it came
	/// back) and, with `changes`, bumps [`SqliteView::data_seq`]. Areas
	/// run every mutation through it. Its ticket, unless no engine runs.
	pub fn submit(&mut self, done: impl Into<String>, changes: bool, op: Op) -> Option<Ticket> {
		let db = self.db.as_ref()?;
		let done = done.into();
		tracing::debug!(id = self.id, job = %done, "op queued");
		let ticket = db.submit(op);
		self.jobs.push(Job { done, changes, ticket });
		Some(ticket)
	}

	/// Puts a schema read just now in place.
	fn set_schema(&mut self, schema: Schema) {
		self.schema = Arc::new(schema);
		self.schema_seq += 1;
	}
}

/// A daemon session as a view's engine, shared with [`SqliteView::hosted`].
struct Hosted(Arc<SqliteSession>);

impl Engine for Hosted {
	fn submit(&self, op: Op) -> Ticket {
		self.0.submit(op)
	}

	fn drain(&self) -> Vec<(Ticket, ops::Event)> {
		self.0.drain()
	}

	fn interrupt(&self) {
		self.0.interrupt();
	}

	fn cancel(&self, ticket: Ticket) {
		self.0.cancel(ticket);
	}

	fn stale(&self, model: u32, generation: u64) {
		self.0.stale(model, generation);
	}

	fn log(&self) -> &stencil_db::sqlite::conn::Log {
		self.0.log()
	}

	fn chunk(&self, preferred: usize) -> usize {
		self.0.chunk(preferred)
	}

	fn busy(&self) -> bool {
		self.0.busy()
	}
}

/// The connection settings `settings` ask for (DB4S's preferences).
pub fn open_options(settings: &SqliteSettings) -> OpenOptions {
	OpenOptions {
		foreign_keys:            settings.foreign_keys,
		regex:                   !settings.disable_regex,
		load_extension_from_sql: settings.load_extension,
		extensions:              settings.extensions.iter().map(PathBuf::from).collect(),
		startup_sql:             settings.startup_sql.clone(),
		encoding:                encoding(&settings.encoding),
		collations:              if settings.dont_ask_collation {
			stencil_db::sqlite::conn::Collations::Fallback
		} else {
			stencil_db::sqlite::conn::Collations::Ask
		},
	}
}

/// The engine's encoding for new databases named `name`.
fn encoding(name: &str) -> stencil_db::sqlite::conn::NewEncoding {
	use stencil_db::sqlite::conn::NewEncoding;
	match name.to_ascii_lowercase().as_str() {
		"utf-16" => NewEncoding::Utf16,
		"utf-16le" => NewEncoding::Utf16le,
		"utf-16be" => NewEncoding::Utf16be,
		_ => NewEncoding::Utf8,
	}
}

/// The engine's target for `block`.
fn conn_target(block: &SqliteBlock) -> stencil_db::sqlite::conn::Target {
	use stencil_db::sqlite::conn::Target as T;
	match (&block.target, block.start) {
		(Target::File { path, .. }, Start::Create) => T::Create(path.clone()),
		(Target::File { path, read_only }, _) => {
			T::File { path: path.clone(), read_only: *read_only }
		},
		(Target::Memory, _) => T::Memory,
	}
}

/// Mounts SQLite block `id`'s view into its pane body: its toolbar, then
/// the areas, the sheet, the log drawer and the state card.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &SqliteBlock) -> SqliteView {
	let bar = ui!(ui, body =>
		<div class="sq-bar" role="toolbar" aria-label={tr!("sqlite.database.database")}>
			<span class="sq-ic" aria-hidden="true"><i:database/></span>
			<span ref=loc class="sq-loc"><span ref=dir class="sq-dir"/><span ref=name class="sq-name"/></span>
			<span ref=dot class="sq-dot" role="img" aria-label={tr!("sqlite.database.unwritten_changes")} title={tr!("sqlite.database.unwritten_changes_s")}/>
			<span ref=ro/>
			<span ref=mem/>
			<span ref=modes class="sq-modes" on:pointerdown={|_app: &mut Tern, ev| ev.stop()}/>
			<span class="sq-sp"/>
			<span ref=read class="sq-chip sq-read" role="progressbar" aria-valuemin="0" aria-valuemax="100"
				aria-valuenow="0" aria-label={tr!("sqlite.database.reading")}
				title={tr!("sqlite.database.reading_the_whole_file")}>
				<span class="sq-read-t">{tr!("sqlite.database.reading")}</span>
				<span class="sq-read-bar"><span ref=read_fill class="sq-read-fill"/></span>
				<span ref=read_n class="sq-read-n"/>
			</span>
			<span class="sq-acts sq-hbs" on:pointerdown={|_app: &mut Tern, ev| ev.stop()}>
				<button ref=undo class="icon-btn sq-hb sq-undo" aria-label={tr!("sqlite.database.undo_last_change")}
					on:click={move |app: &mut Tern, _| undo(app, id)}><i:undo/></button>
				<button ref=revert class="icon-btn sq-hb sq-revert" aria-label={tr!("sqlite.database.revert_changes")}
					on:click={move |app: &mut Tern, _| ask_revert(app, id)}><i:revert/></button>
				<button ref=write class="btn sm sq-write"
					on:click={move |app: &mut Tern, _| write(app, id)}>
					<span class="lbl">{tr!("sqlite.database.write_changes")}</span><Kbds keys={&["⌘", "S"]}/>
				</button>
				<span class="sq-div"/>
				<button ref=cell class="icon-btn sq-hb sq-tg" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Cell)}><i:pen/></button>
				<button ref=plot class="icon-btn sq-hb sq-tg" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Plot)}><i:chart/></button>
				<button ref=schema class="icon-btn sq-hb sq-tg" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Schema)}><i:tree/></button>
				<button ref=log class="icon-btn sq-hb sq-tg" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_log(app, id)}><i:history/></button>
				<span ref=view class="sq-view"/>
				<button class="icon-btn sq-hb" aria-label={tr!("sqlite.database.database_menu")} title={tr!("sqlite.database.database")}
					on:click={move |app: &mut Tern, ev| more_menu(app, id, ev)}><i:more/></button>
			</span>
		</div>
	);
	Toolbar::attach(ui, bar.root);
	let ro = Chip::default()
		.class("sq-chip")
		.label(tr!("sqlite.database.read_only"))
		.title(tr!("sqlite.database.opened_read_only_changes_can_t_be"))
		.mount(ui, bar.root)
		.root;
	ui.add_class(ro, "ro");
	ui.insert_before(bar.root, ro, Some(bar.ro));
	ui.remove(bar.ro);
	let mem = Chip::default()
		.class("sq-chip")
		.label(tr!("sqlite.database.in_memory"))
		.title(tr!("sqlite.database.an_in_memory_database_closing_it_loses"))
		.mount(ui, bar.root)
		.root;
	ui.add_class(mem, "mem");
	ui.insert_before(bar.root, mem, Some(bar.mem));
	ui.remove(bar.mem);
	for (node, chord) in [
		(bar.undo, SqliteChord::Undo),
		(bar.revert, SqliteChord::Revert),
		(bar.write, SqliteChord::Write),
		(bar.cell, SqliteChord::Sheet(Sheet::Cell)),
		(bar.plot, SqliteChord::Sheet(Sheet::Plot)),
		(bar.schema, SqliteChord::Sheet(Sheet::Schema)),
		(bar.log, SqliteChord::Log),
	] {
		ui.set_attr(node, "title", chord_title(chord));
		if ui.attr(node, "aria-label").is_none() {
			ui.set_attr(node, "aria-label", chord.label());
		}
	}
	let modes = mount_modes(ui, bar.modes, id, &Area::ALL, block.area);
	let view_switch = block
		.target
		.path()
		.is_some_and(prefs::is_text_table)
		.then(|| mount_view_switch(ui, bar.view, id));
	let r = ui!(ui, body =>
		<div class="tn-sql" role="region" aria-label={tr!("sqlite.database.sqlite_database")} tabindex="-1"
			on:pointerdown={move |app: &mut Tern, ev| pressed(app, id, ev)}>
			<div ref=main class="sq-main">
				<div ref=areas class="sq-areas"/>
				<aside ref=sheet class="sq-sheet" aria-label={tr!("sqlite.database.sheet")}
					on:keydown={move |app: &mut Tern, ev| panel_key(app, id, ev, false)}>
					<div class="sq-grip" title={tr!("sqlite.database.drag_to_resize")}
						on:pointerdown={move |app: &mut Tern, ev| grip_down(app, id, ev)}
						on:pointermove={move |app: &mut Tern, ev| grip_move(app, id, ev)}
						on:pointerup={move |app: &mut Tern, ev| grip_up(app, id, ev)}/>
					<div class="sq-sheet-head">
						<span ref=sheet_modes class="sq-sheet-modes"/>
						<span class="sq-sp"/>
						<button class="icon-btn sq-hb" aria-label={tr!("sqlite.database.close_sheet")}
							on:click={move |app: &mut Tern, _| close_sheet(app, id)}><i:x/></button>
					</div>
					<div ref=sheet_body class="sq-sheet-body"/>
				</aside>
			</div>
			<section ref=drawer class="sq-drawer" aria-label={tr!("sqlite.database.sql_log")}
				on:keydown={move |app: &mut Tern, ev| panel_key(app, id, ev, true)}>
				<div ref=drawer_body class="sq-drawer-body"/>
			</section>
			<div ref=state class="sq-state"/>
		</div>
	);
	// The toolbar is the block's top row (block chrome, like a git or file
	// block's), over the areas.
	ui.insert_before(r.root, bar.root, Some(r.main));
	let sheet_modes = Segmented::default()
		.options(
			Sheet::ALL
				.iter()
				.map(|s| (s.code().to_owned(), s.label().to_owned()))
				.collect(),
		)
		.value(block.sheet.unwrap_or(Sheet::Cell).code())
		.on_change(move |app: &mut Tern, value| {
			if let Some(sheet) = Sheet::from_code(value) {
				set_sheet(app, id, Some(sheet));
			}
		})
		.mount(ui, r.sheet_modes);
	ui.add_class(sheet_modes.root, "mode-seg");
	ui.set_attr(sheet_modes.root, "aria-label", tr!("sqlite.database.sheet"));
	let structure = structure::mount(ui, r.areas, id);
	let browse = browse::mount(ui, r.areas, id);
	let execute = execute::mount(ui, r.areas, id);
	let pragmas = pragmas::mount(ui, r.areas, id);
	let cell = cell::mount(ui, r.sheet_body, id);
	let plot = plot::mount(ui, r.sheet_body, id);
	let schema_tree = structure::mount_sheet(ui, r.sheet_body, id);
	let log = execute::mount_log(ui, r.drawer_body, id);
	let dialogs = dialogs::mount(ui, r.root, id);
	let phone = phone::mount(ui, &structure, &browse, id);
	ui.observe_size(r.root, resized);
	SqliteView {
		id,
		root: r.root,
		bar: bar.root,
		loc: bar.loc,
		dir: bar.dir,
		name: bar.name,
		dirty_dot: bar.dot,
		ro_chip: ro,
		mem_chip: mem,
		read: ReadChip {
			root:   bar.read,
			fill:   bar.read_fill,
			count:  bar.read_n,
			ticket: None,
			shown:  None,
		},
		modes,
		view_switch,
		undo: bar.undo,
		revert: bar.revert,
		write: bar.write,
		sheet_toggles: [bar.cell, bar.plot, bar.schema],
		log_toggle: bar.log,
		areas: r.areas,
		sheet: r.sheet,
		sheet_modes,
		sheet_body: r.sheet_body,
		drawer: r.drawer,
		drawer_body: r.drawer_body,
		state_card: r.state,
		db: None,
		hosted: None,
		phase: Phase::Closed,
		status: Status::default(),
		schema: Arc::new(Schema::new()),
		schema_seq: 0,
		data_seq: 0,
		fresh: false,
		opening: None,
		inbox: Inbox::default(),
		jobs: Vec::new(),
		project: None,
		project_io: None,
		project_disk: None,
		startup: None,
		settled: false,
		then: None,
		closing: None,
		cleared: Cleared::default(),
		asking_collation: false,
		refused: Vec::new(),
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		watch: None,
		file_changed: Arc::default(),
		log_path: None,
		structure,
		browse,
		execute,
		pragmas,
		cell,
		plot,
		schema_tree,
		log,
		dialogs,
		phone,
		panel_return: None,
		shown: None,
		width: 0.0,
		grip: None,
	}
}

/// A chord's tooltip: its label and keys (`Write changes  ⌘S`).
fn chord_title(chord: SqliteChord) -> String {
	let caps = super::keymap::shown_caps(&super::keymap::Action::Sqlite(chord));
	let label = chord.label();
	if caps.is_empty() {
		label.into_owned()
	} else {
		format!("{label}  {}", caps.concat())
	}
}

/// Starts block `id`'s database as its block says.
///
/// A new or opened block,
/// or one the command line opened ([`SqliteBlock::startup`]), opens at
/// once; a restored one when the settings reopen restored blocks (else it
/// waits for Open). Called once the view mounted.
pub fn start(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() else {
		return;
	};
	let project = app.sqlite.projects.remove(&id);
	if let Some((path, xml)) = &project
		&& let Some(view) = app.stage.sqlite_mut(id)
	{
		view.project_disk = Some((path.clone(), xml.clone()));
	}
	// A project opened from the command line or on another host: its file,
	// read through the block's document first; the open waits for it.
	if project.is_none()
		&& block.startup.as_ref().is_some_and(|s| s.project)
		&& let Some(file) = &block.project_file
	{
		project::read(app, id, file.clone());
		app.session.sqlite_started(id);
		return;
	}
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.project = project;
		view.fresh = block.start != Start::Restored;
	}
	let reopen = app.session.settings.sqlite.reopen_on_restore;
	if block.start != Start::Restored || reopen || block.startup.is_some() {
		begin_open(app, id);
	}
	app.session.sqlite_started(id);
}

/// Block `id`'s project file `path` was read for its open ([`start`]):
/// the database opens with it applied (a block still holding the project
/// file itself as its database, an open on another host, takes the
/// project's database first), or without it when it didn't read.
pub(crate) fn project_read(app: &mut Tern, id: u64, path: &Path, read: Result<String, String>) {
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() else {
		return;
	};
	let placeholder = block.target.path() == Some(path);
	let head = read.and_then(|xml| {
		stencil_db::sqlite::project::head(&xml, path)
			.map(|head| (head, xml))
			.map_err(|e| e.to_string())
	});
	match head {
		Ok((head, xml)) => {
			if placeholder {
				let read_only = head.read_only || block.target.read_only();
				app.session
					.set_sqlite_target(id, Target::File { path: head.db, read_only });
			}
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.project = Some((path.to_path_buf(), xml));
			}
		},
		Err(e) => {
			tracing::warn!(id, path = %path.display(), error = %e, "couldn't read the project");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.database.couldn_t_read_the_project"),
				&e,
			);
			if placeholder {
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.phase = Phase::Failed(tr!(
						"sqlite.database.couldn_t_read_the_project_e",
						e = stencil_i18n::Arg::display(&(e))
					));
				}
				return;
			}
		},
	}
	begin_open(app, id);
}

/// Opens (or creates) block `id`'s database on its connection (one is
/// made first: [`connect`]).
fn begin_open(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() else {
		return;
	};
	sync_quotes(app);
	if !connect(app, id) {
		return;
	}
	let mut options = open_options(&app.session.settings.sqlite);
	let host = hosts::host_of(id);
	if !hosts::on_this_machine(host) && !options.extensions.is_empty() {
		// Preferences name this machine's files: other hosts open without.
		options.extensions.clear();
		warn_extensions(app, host);
	}
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = &view.db else {
		return;
	};
	let target = conn_target(&block);
	let project = view.project.clone();
	tracing::debug!(
		id,
		read_only = block.target.read_only(),
		project = project.is_some(),
		"opening database"
	);
	let quotes = app.session.settings.sqlite.quotes;
	view.opening = Some(db.submit(Op::Open { target, options, quotes, project }));
	view.phase = Phase::Opening;
	view.settled = false;
}

/// Gives block `id` its engine on the block's host unless it has one: in
/// process on this machine, else a session with the host's daemon. Without
/// one (the host not connected, or running an older Tern) the card says
/// why; whether the block has an engine.
fn connect(app: &mut Tern, id: u64) -> bool {
	let host = hosts::host_of(id);
	match app.stage.sqlite(id) {
		Some(view) if view.db.is_some() => return true,
		Some(_) => {},
		None => return false,
	}
	#[cfg(native)]
	if hosts::on_this_machine(host) {
		let db = Db::spawn(app.sqlite.wake());
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.db = Some(Box::new(db));
		}
		return true;
	}
	let Tern { session, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return false;
	};
	let name = session.host(host).map_or_else(
		|| tr!("sqlite.database.the_host"),
		|h| std::borrow::Cow::Borrowed(h.name.as_str()),
	);
	match session.screen_client(host) {
		Some(client) if client.runs_sqlite() => {
			tracing::debug!(id, host, "database session opening");
			let hosted = Arc::new(client.sqlite_session(id));
			view.db = Some(Box::new(Hosted(Arc::clone(&hosted))));
			view.hosted = Some(hosted);
			true
		},
		Some(_) => {
			let old = super::hosts::too_old(&name, &tr!("sqlite.database.open_databases_there"));
			view.phase = Phase::Unhosted(old.title, old.detail);
			false
		},
		None => {
			let state = session.host(host).map_or_else(
				|| tr!("sqlite.database.not_connected").into_owned(),
				|h| h.link.state.describe(),
			);
			view.phase = Phase::Unhosted(
				tr!("sqlite.database.name_isn_t_connected", name = stencil_i18n::Arg::display(&(name))),
				tr!(
					"sqlite.database.state_the_database_opens_once_name_is",
					state = stencil_i18n::Arg::display(&(state)),
					name = stencil_i18n::Arg::display(&(name))
				),
			);
			false
		},
	}
}

/// Says once that another host (`host`) opens databases without the
/// extensions Preferences › Databases names (files on this machine).
fn warn_extensions(app: &mut Tern, host: hosts::HostId) {
	if std::mem::replace(&mut app.sqlite.warned, true) {
		return;
	}
	let name = app.session.host(host).map_or_else(
		|| tr!("sqlite.database.the_host"),
		|h| std::borrow::Cow::Borrowed(h.name.as_str()),
	);
	let detail = tr!(
		"sqlite.database.name_opens_databases_without_the_extensions_preferences",
		name = stencil_i18n::Arg::display(&(name))
	);
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("sqlite.database.extensions_load_only_on_this_machine"),
		&detail,
	);
}

/// Open (again) on block `id`'s card: opens its database and shows it.
fn reopen(app: &mut Tern, id: u64) {
	begin_open(app, id);
	app.render();
}

/// Hands the UI thread and every open engine the identifier quotes the
/// settings name, when they changed (one choice for every block, like
/// DB4S's; each engine quotes on its own thread).
fn sync_quotes(app: &mut Tern) {
	let quotes = app.session.settings.sqlite.quotes;
	if app.sqlite.quotes == Some(quotes) {
		return;
	}
	let first = app.sqlite.quotes.is_none();
	app.sqlite.quotes = Some(quotes);
	stencil_db::sqlite::ident::set_quotes(quotes);
	if first {
		return;
	}
	for view in app.stage.sqlite_views() {
		if let Some(db) = &view.db {
			db.submit(Op::Configure { quotes });
		}
	}
}

/// Applies what landed since the last poll (the connections' wake): opens,
/// jobs and the areas' own results; re-renders when anything did.
pub fn poll(app: &mut Tern) {
	let ids: Vec<u64> = app.stage.sqlite_views_ref().map(|v| v.id).collect();
	let mut landed = false;
	for id in ids {
		if let Some(view) = app.stage.sqlite_mut(id)
			&& let Some(db) = view.db.as_deref()
		{
			view.inbox.fill(db);
		}
		landed |= project::poll(app, id);
		landed |= poll_startup(app, id);
		landed |= poll_open(app, id);
		landed |= poll_jobs(app, id);
		landed |= poll_read(app, id);
		landed |= area_poll(app, id);
		landed |= dialogs::poll(app, id);
		landed |= cell::poll(app, id);
		landed |= poll_file(app, id);
		ask_collation(app, id);
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.inbox.clear();
		}
		landed |= poll_host(app, id);
	}
	if landed {
		app.render();
	}
}

/// Moves every SQLite block on `host` onto its freshly attached daemon
/// `client` (the reconnect path, `view::reconnect`), so their sessions talk
/// over the live connection.
pub(crate) fn reattach(app: &Tern, host: hosts::HostId, client: &crate::daemon::client::Client) {
	for view in app.stage.sqlite_views_ref() {
		if hosts::host_of(view.id) == host
			&& let Some(hosted) = &view.hosted
		{
			hosted.reattach(client);
		}
	}
}

/// Opens a block waiting for its host once the host can. A host that lost
/// the engine, and its unwritten changes with it, is said, and the block
/// opens again. Whether anything changed.
fn poll_host(app: &mut Tern, id: u64) -> bool {
	let host = hosts::host_of(id);
	let client = app.session.screen_client(host);
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let Some(hosted) = &view.hosted else {
		let ready = matches!(view.phase, Phase::Unhosted(..))
			&& client.is_some_and(crate::daemon::client::Client::runs_sqlite);
		if ready {
			begin_open(app, id);
		}
		return ready;
	};
	let Some(why) = hosted.take_lost() else {
		return false;
	};
	tracing::warn!(id, host, why = %why, "the host lost the database's unwritten changes");
	let name = app.session.host(host).map_or_else(
		|| tr!("sqlite.database.the_host"),
		|h| std::borrow::Cow::Borrowed(h.name.as_str()),
	);
	let title = tr!(
		"sqlite.database.name_lost_this_database_s_unwritten_changes",
		name = stencil_i18n::Arg::display(&(name))
	);
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, &title, &why);
	begin_open(app, id);
	true
}

/// Refreshes block `id` when its watched file changed on disk (a
/// read-only database another program writes, DB4S's watcher): the
/// schema again and every shown row; whether it did.
fn poll_file(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let on_host = view.hosted.as_ref().is_some_and(|h| h.take_changed());
	let here = view
		.file_changed
		.swap(false, std::sync::atomic::Ordering::Relaxed);
	if !(here || on_host) || !view.is_open() {
		return false;
	}
	tracing::debug!(id, "database file changed on disk, refreshing");
	view.submit("", true, Op::Refresh { schema: true });
	true
}

/// Keeps a watch on each read-only database's file while the Databases
/// preference "Refresh read-only databases" is on (DB4S `db/watcher`),
/// and none otherwise: here on this machine, by the host's daemon on
/// another host ([`SqliteSession::watch`]).
fn sync_watches(app: &mut Tern) {
	let on = app.session.settings.sqlite.watch_read_only;
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	let wake = app.sqlite.wake();
	let Tern { session, stage, .. } = app;
	for view in stage.sqlite_views() {
		let want = on && view.is_open() && view.status.read_only;
		if let Some(hosted) = &view.hosted {
			hosted.watch(want);
			continue;
		}
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		watch_here(view, session, want, &wake);
		#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
		let _ = (&session, want);
	}
}

/// Keeps `view`'s watch on its file on this machine while `want`.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn watch_here(view: &mut SqliteView, session: &Session, want: bool, wake: &stencil_thread::Wake) {
	let path = session
		.pane(view.id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.target.path().map(Path::to_path_buf));
	match (want, path, view.watch.is_some()) {
		(true, Some(path), false) => {
			let changed = Arc::clone(&view.file_changed);
			let wake = wake.clone();
			let sink = move |_events| {
				changed.store(true, std::sync::atomic::Ordering::Relaxed);
				wake.wake();
			};
			match stencil_os::watch::files(WATCH_LATENCY, sink) {
				Ok(watch) => {
					watch.add(&path);
					tracing::debug!(id = view.id, path = %path.display(), "watching database file");
					view.watch = Some(watch);
				},
				Err(e) => {
					tracing::warn!(id = view.id, path = %path.display(), error = %e, "can't watch database file");
				},
			}
		},
		(false, _, true) | (_, None, true) => {
			tracing::debug!(id = view.id, "stopped watching database file");
			view.watch = None;
		},
		_ => {},
	}
}

/// How long the database watch gathers changes before it reports (a
/// writer's burst refreshes once).
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const WATCH_LATENCY: std::time::Duration = std::time::Duration::from_millis(250);

/// Asks about the first collation block `id`'s database needs that SQLite
/// doesn't know (DB4S `requestCollation`), unless the preference says not
/// to ask: then the stand-in is allowed for every collation at once.
fn ask_collation(app: &mut Tern, id: u64) {
	let dont_ask = app.session.settings.sqlite.dont_ask_collation;
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	// Asked already, or a job (an allowed stand-in) may still answer it.
	if view.asking_collation || !view.is_open() || view.opening.is_some() || !view.jobs.is_empty() {
		return;
	}
	let Some(name) = view
		.status
		.collations
		.iter()
		.find(|c| !view.refused.contains(c))
		.cloned()
	else {
		return;
	};
	if dont_ask {
		allow_collation(view, None);
		return;
	}
	view.asking_collation = true;
	tracing::debug!(id, "asking about an unknown collation");
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(tr!("sqlite.database.collation_needed_proceed").into_owned()),
		message:  format!(
			"A table in this database requires a special collation function “{name}” that this \
			 application can't provide without further knowledge."
		),
		detail:   Some(tr!("sqlite.database.if_you_choose_to_proceed_be_aware").into_owned()),
		buttons:  vec![
			tr!("sqlite.database.yes_don_t_ask_again").into_owned(),
			tr!("sqlite.database.yes").into_owned(),
			tr!("sqlite.database.no").into_owned(),
		],
		default:  2,
		cancel:   Some(2),
		checkbox: None,
	};
	message_box_then(app, message, move |app, result| {
		let button = match result {
			DialogResult::Message { button, .. } => button,
			_ => 2,
		};
		answer_collation(app, id, name, button);
	});
}

/// Registers DB4S's stand-in for collation `name` (every one asked for
/// with `None`, the policy then standing in from now on) on `view`'s
/// connection; the schema and the shown rows read again, so what failed
/// for want of it runs again.
fn allow_collation(view: &mut SqliteView, name: Option<String>) {
	view.submit("", true, Op::AllowCollation(name));
}

/// The collation question answered with `button`.
fn answer_collation(app: &mut Tern, id: u64, name: String, button: usize) {
	if button == 0 {
		app.session.settings.sqlite.dont_ask_collation = true;
		app.session.save_settings();
	}
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	view.asking_collation = false;
	match button {
		0 => allow_collation(view, None),
		1 => allow_collation(view, Some(name)),
		_ => {
			tracing::debug!(id, "unknown collation refused");
			view.refused.push(name);
		},
	}
}

/// Runs what the command line asked of block `id` once its database
/// opened (DB4S `Application`): each SQL file as it comes (read on the
/// block's host as its document, in order), then Browse Data on the
/// table, then Import CSV with the files (the host's: the engine reads
/// them).
fn run_startup(app: &mut Tern, id: u64) {
	let Some(startup) = app.session.take_sqlite_startup(id) else {
		return;
	};
	tracing::debug!(id, sql = startup.sql.len(), csv = startup.import_csv.len(), "startup");
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.startup = Some((startup, None));
	}
	poll_startup(app, id);
}

/// Goes on with block `id`'s command-line startup: the next SQL file once
/// it read, then the rest; whether anything happened.
fn poll_startup(app: &mut Tern, id: u64) -> bool {
	let mut moved = false;
	loop {
		let Some((startup, reading)) = app.stage.sqlite_mut(id).and_then(|v| v.startup.take()) else {
			return moved;
		};
		let Some(path) = startup.sql.first().cloned() else {
			if let Some(table) = &startup.table {
				browse::show_table(app, id, &stencil_db::sqlite::ObjectId::main(table.clone()));
				show_area(app, id, Area::Browse);
			}
			if !startup.import_csv.is_empty() {
				dialogs::import_csv_host(app, id, startup.import_csv);
			}
			return true;
		};
		let Some(handle) = reading else {
			let file = FileRef { host: hosts::host_of(id), path };
			let handle = super::file::open_document(app, id, &file, false);
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.startup = Some((startup, Some(handle)));
			}
			moved = true;
			continue;
		};
		let read = match super::file::document(app, handle) {
			None => Err(tr!("sqlite.database.the_file_closed").into_owned()),
			Some(state) => match (&state.load, &state.text) {
				(stencil_editor::Load::Opening | stencil_editor::Load::Loading { .. }, _) => {
					if let Some(view) = app.stage.sqlite_mut(id) {
						view.startup = Some((startup, Some(handle)));
					}
					return moved;
				},
				(stencil_editor::Load::Failed(failure), _) => Err(
					state
						.failed
						.as_ref()
						.map_or_else(|| failure.detail.clone(), ToString::to_string),
				),
				(_, None) => Err(tr!("sqlite.database.the_file_isn_t_text").into_owned()),
				(_, Some(text)) => Ok(text.to_string()),
			},
		};
		super::file::close_document(app, handle);
		let mut startup = startup;
		startup.sql.remove(0);
		let name = path
			.file_name()
			.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
		match read {
			Ok(sql) => {
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.submit(
						tr!("sqlite.database.ran_name", name = stencil_i18n::Arg::display(&(name))),
						true,
						Op::Batch { sql, mode: stencil_db::sqlite::run::Batch::Clean, undo_point: false },
					);
				}
			},
			Err(e) => {
				tracing::warn!(id, path = %path.display(), error = %e, "couldn't read startup SQL");
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&tr!(
						"sqlite.database.couldn_t_read_name",
						name = stencil_i18n::Arg::display(&(name))
					),
					&e,
				);
			},
		}
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.startup = Some((startup, None));
		}
		moved = true;
	}
}

/// Follows Shift on the document, so a recent entry chosen with it held
/// opens with read-only inverted (DB4S's `keyboardModifiers`): the native
/// menu's choice carries no modifiers.
fn listen_shift(app: &mut Tern) {
	if app.sqlite.listening {
		return;
	}
	app.sqlite.listening = true;
	let root = app.ui.body();
	for kind in [
		stencil_ui::EventKind::KeyDown,
		stencil_ui::EventKind::KeyUp,
		stencil_ui::EventKind::PointerMove,
		stencil_ui::EventKind::PointerDown,
	] {
		app.ui.on(root, kind, |app: &mut Tern, ev: &mut Event| {
			app.sqlite.shift = ev.mods.shift;
		});
	}
}

/// The areas of a data file's block: no Structure, a data file having no
/// indices, triggers or columns to edit.
const DATA_FILE_AREAS: [Area; 3] = [Area::Browse, Area::Execute, Area::Pragmas];

/// The areas `view` offers.
const fn areas(view: &SqliteView) -> &'static [Area] {
	if view.status.data_file {
		&DATA_FILE_AREAS
	} else {
		&Area::ALL
	}
}

/// The area switch: `areas` in `host`, `current` selected.
fn mount_modes(
	ui: &mut Ui<Tern>,
	host: NodeId,
	id: u64,
	areas: &[Area],
	current: Area,
) -> SegmentedHandle {
	let modes = Segmented::default()
		.options(
			areas
				.iter()
				.map(|a| (a.code().to_owned(), a.label().to_owned()))
				.collect(),
		)
		.value(current.code())
		.on_change(move |app: &mut Tern, value| {
			if let Some(area) = Area::from_code(value) {
				show_area(app, id, area);
			}
		})
		.mount(ui, host);
	ui.add_class(modes.root, "mode-seg");
	ui.set_attr(modes.root, "aria-label", tr!("sqlite.database.area"));
	modes
}

/// The Table / Text switch of a block on a CSV file, as a file block's
/// mode control shows it: Text puts the file's text in the block's place
/// ([`show_text`]).
fn mount_view_switch(ui: &mut Ui<Tern>, host: NodeId, id: u64) -> SegmentedHandle {
	let switch = Segmented::default()
		.icon_option("table", Icon::Table, "Table")
		.icon_option("text", Icon::Code, "Text")
		.value("table")
		.on_change(move |app: &mut Tern, value| {
			if value != "text" {
				return;
			}
			show_text(app, id);
			// Still here: a question waits (or was cancelled) and the table
			// shows meanwhile.
			if let Some(switch) = app.stage.sqlite(id).and_then(|v| v.view_switch) {
				switch.set_value(&mut app.ui, "table");
			}
		})
		.mount(ui, host);
	ui.add_class(switch.root, "mode-seg");
	ui.set_attr(switch.root, "aria-label", tr!("sqlite.database.view"));
	switch
}

/// Where block `id` stands once a database opened, unless a project chose
/// its tab: a block opened just now on a database whose main schema holds
/// one table (as a data file's does) shows that table's rows; one on an
/// area the database doesn't offer (a data file's Structure) moves to
/// Browse. The area switch offers what the database does.
fn land(app: &mut Tern, id: u64, project_tab: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let fresh = std::mem::take(&mut view.fresh);
	let offered = areas(view);
	let table = single_table(&view.schema);
	let area = app.session.pane(id).and_then(Pane::sqlite).map(|b| b.area);
	if let Some(host) = app.ui.parent(view.modes.root) {
		app.ui.clear_children(host);
		view.modes = mount_modes(&mut app.ui, host, id, offered, area.unwrap_or_default());
	}
	if project_tab {
		return;
	}
	if fresh && let Some(table) = table {
		browse::show_table(app, id, &table);
	} else if area.is_some_and(|a| !offered.contains(&a)) {
		show_area(app, id, Area::Browse);
	}
}

/// The main schema's one table besides SQLite's own (`sqlite_…`), when it
/// has exactly one.
fn single_table(schema: &Schema) -> Option<ObjectId> {
	let mut tables = schema
		.objects("main")?
		.tables
		.keys()
		.filter(|name| !name.starts_with("sqlite_"));
	match (tables.next(), tables.next()) {
		(Some(name), None) => Some(ObjectId::main(name.clone())),
		_ => None,
	}
}

/// Follows the read of `view`'s data file under [`Op::Loaded`] `ticket`:
/// its chip shows from 0% once the read outlasts [`READ_SHOW_MS`].
fn start_read(ui: &mut Ui<Tern>, view: &mut SqliteView, ticket: Ticket) {
	let read = &mut view.read;
	read.ticket = Some(ticket);
	set_read(ui, read, 0);
	let id = view.id;
	ui.after(READ_SHOW_MS, move |app: &mut Tern| {
		let Some(view) = app.stage.sqlite_mut(id) else {
			return;
		};
		if view.read.ticket == Some(ticket) && view.read.shown.is_none() {
			view.read.shown = Some(app.ui.now);
			app.ui.add_class(view.read.root, "on");
			app.render();
		}
	});
}

/// Shows `permille` of the read on its chip.
fn set_read(ui: &mut Ui<Tern>, read: &ReadChip, permille: u64) {
	#[expect(clippy::cast_precision_loss, reason = "a permille")]
	let share = permille as f64 / 1000.0;
	ui.style(read.fill).var("--v", share);
	let percent = permille / 10;
	ui.set_text(read.count, &format!("{percent}%"));
	ui.set_attr(read.root, "aria-valuenow", percent.to_string());
}

/// Moves block `id`'s read chip with the read's progress, and lets it go
/// once [`Op::Loaded`] landed (after [`READ_HOLD_MS`] on screen); whether
/// anything changed.
fn poll_read(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let Some(ticket) = view.read.ticket else {
		return false;
	};
	if view.jobs.iter().any(|job| job.ticket == ticket) {
		let Some((done, total)) = view.inbox.progress(ticket) else {
			return false;
		};
		set_read(&mut app.ui, &view.read, dialogs::permille(done, total));
		return true;
	}
	view.read.ticket = None;
	let Some(shown) = view.read.shown else {
		return false;
	};
	set_read(&mut app.ui, &view.read, 1000);
	let left = (shown + READ_HOLD_MS - app.ui.now).max(0.0);
	app.ui.after(left, move |app: &mut Tern| {
		let Some(view) = app.stage.sqlite_mut(id) else {
			return;
		};
		// A read that started since keeps its chip.
		if view.read.ticket.is_none() {
			view.read.shown = None;
			app.ui.remove_class(view.read.root, "on");
			app.render();
		}
	});
	true
}

/// Takes block `id`'s open result; whether one landed.
fn poll_open(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let Some(reply) = view.inbox.take(&mut view.opening) else {
		return false;
	};
	let Reply::Opened(result) = reply else {
		tracing::warn!(id, "the open got an unexpected reply");
		return false;
	};
	match result {
		Ok(opened) => {
			view.phase = Phase::Open;
			view.status = opened.status;
			view.set_schema(opened.schema);
			view.data_seq += 1;
			if opened.loading {
				// The table shows the file's leading rows; once it holds them
				// all, the schema and every shown row are read again.
				if let Some(ticket) = view.submit("", true, Op::Loaded) {
					start_read(&mut app.ui, view, ticket);
				}
			}
			let from_project = view.project.take().map(|(path, _)| path);
			let warnings = opened.warnings;
			let mut project_tab = false;
			if let Some(project) = opened.project {
				// The project's main tab shows (DB4S `current_tab`).
				let area = project
					.main_tabs
					.get(project.current_main_tab)
					.and_then(|name| Area::from_db4s(name));
				app.session.update_sqlite_project(id, |p| *p = project);
				if let Some(area) = area {
					app.session.set_sqlite_area(id, area);
					project_tab = true;
				}
			}
			land(app, id, project_tab);
			if let Some(path) = &from_project {
				app.session.set_sqlite_project_file(id, Some(path.clone()));
			}
			let block = app.session.pane(id).and_then(Pane::sqlite).cloned();
			if let Some(block) = block {
				// A created file opens as itself from now on.
				if block.start == Start::Create {
					app.session.sqlite_started(id);
				}
				let path = block
					.target
					.path()
					.map_or_else(|| String::from(":memory:"), |p| p.display().to_string());
				if let Some(view) = app.stage.sqlite_mut(id) {
					tracing::info!(id, path = %path, read_only = view.status.read_only, "database opened");
					view.log_path = Some(path);
				}
				// The recent list holds this machine's files.
				if hosts::on_this_machine(hosts::host_of(id)) {
					remember(app, &block, from_project.as_deref());
				}
			}
			if let Some(first) = warnings.first() {
				let more = match warnings.len() {
					1 => String::new(),
					n => tr!(
						"sqlite.database.and_value_more",
						value = stencil_i18n::Arg::display(&(n - 1))
					),
				};
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Info,
					&tr!("sqlite.database.opened_with_problems"),
					&format!("{first}{more}"),
				);
			}
		},
		Err(message) => {
			tracing::warn!(id, "database didn't open");
			view.phase = Phase::Failed(message);
			return true;
		},
	}
	run_startup(app, id);
	true
}

/// Adds the block's file (or the project it came from) to the recent
/// list.
fn remember(app: &mut Tern, block: &SqliteBlock, project: Option<&Path>) {
	let path = project.or_else(|| block.target.path());
	let Some(path) = path else {
		return;
	};
	let read_only = project.is_none() && block.target.read_only();
	let s = &mut app.session.settings.sqlite;
	let before = s.recent.clone();
	s.remember(&path.to_string_lossy(), read_only);
	if s.recent != before {
		recent_changed(app);
	}
}

/// Saves the settings after the recent list changed and rebuilds the menu
/// bar's Open Recent Database.
fn recent_changed(app: &mut Tern) {
	app.session.save_settings();
	app.bar.set_bar(super::window::menu_bar(app));
}

/// Takes block `id`'s finished jobs; whether any landed.
fn poll_jobs(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let mut toasts = Vec::new();
	let mut landed = false;
	let mut i = 0;
	while i < view.jobs.len() {
		let done = match view.inbox.take_ticket(view.jobs[i].ticket) {
			Some(Reply::Landed(landed)) => Some(landed),
			Some(other) => {
				tracing::warn!(id, ?other, "a job got an unexpected reply");
				view.jobs.remove(i);
				continue;
			},
			None => None,
		};
		let Some(done) = done else {
			i += 1;
			continue;
		};
		let job = view.jobs.remove(i);
		landed = true;
		view.status = done.status;
		if let Some(schema) = done.schema {
			view.set_schema(schema);
		}
		if job.changes {
			view.data_seq += 1;
		}
		match done.result {
			Ok(detail) if !job.done.is_empty() => {
				let text = match job.done.as_str() {
					WROTE => tr!("sqlite.database.wrote_changes").into_owned(),
					REVERTED => tr!("sqlite.database.reverted_changes").into_owned(),
					UNDID => tr!("sqlite.database.undid_the_last_change").into_owned(),
					_ => job.done.clone(),
				};
				toasts.push((ToastLevel::Success, text, detail, job.done, None));
			},
			Ok(_) => {},
			Err(message) => {
				tracing::warn!(id, job = %job.done, "job failed");
				let text = failed(&job.done);
				toasts.push((ToastLevel::Error, text, message.clone(), job.done, Some(message)));
			},
		}
	}
	let then = view
		.then
		.filter(|_| view.jobs.is_empty() && !view.status.dirty);
	if then.is_some() {
		view.then = None;
		view.settled = true;
	}
	let failed_write = view.then.is_some() && view.jobs.is_empty() && view.status.dirty;
	if failed_write {
		// The write failed: the close it was for stops here.
		view.then = None;
	}
	for (level, text, sub, done, failure) in toasts {
		// The phone's capsule and pages show what these say.
		if phone::landed(app, id, &done, failure.as_deref()) {
			continue;
		}
		stencil_kit::toast_level(&mut app.ui, level, &text, &sub);
	}
	if let Some(then) = then {
		continue_close(app, then);
	}
	landed
}

/// The failure toast for a job announced as `done` (`Wrote changes` →
/// `Couldn't write changes`).
fn failed(done: &str) -> String {
	match done {
		WROTE => tr!("sqlite.database.couldn_t_write_changes").into_owned(),
		REVERTED => tr!("sqlite.database.couldn_t_revert_changes").into_owned(),
		UNDID => tr!("sqlite.database.couldn_t_undo").into_owned(),
		"" => tr!("sqlite.database.sqlite_refused").into_owned(),
		other => tr!("sqlite.database.failed_action", action = other.to_lowercase()),
	}
}

/// Toasts of the lifecycle jobs.
const WROTE: &str = "Wrote changes";
/// Revert's toast.
const REVERTED: &str = "Reverted changes";
/// Undo's toast.
const UNDID: &str = "Undid the last change";

/// The areas' own results (their queries), through their modules.
fn area_poll(app: &mut Tern, id: u64) -> bool {
	let tools = tools::poll(app, id);
	let tools = execute::poll(app, id) || tools;
	let tools = browse::poll(app, id) || tools;
	let Some(view) = app.stage.sqlite_mut(id) else {
		return tools;
	};
	let SqliteView { pragmas, structure, schema_tree, log, db, inbox, phone, .. } = view;
	let mut landed = pragmas.poll(inbox);
	landed |= phone.poll(inbox);
	landed |= structure.poll(inbox);
	landed |= schema_tree.poll(inbox);
	landed |= log.poll(db.as_deref());
	landed || tools
}

/// Brings every SQLite block's view up to date with its block, the
/// settings and its connection.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("sqlite_sync").entered();
	sync_quotes(app);
	listen_shift(app);
	sync_watches(app);
	execute::prepare(app);
	let starting: Vec<u64> = app
		.stage
		.sqlite_views_ref()
		.filter(|v| v.shown.is_none())
		.map(|v| v.id)
		.collect();
	for id in starting {
		start(app, id);
	}
	// A command line asking more of a block already open (`tern db` on a
	// database a block shows): it runs now.
	let asked: Vec<u64> = app
		.stage
		.sqlite_views_ref()
		.filter(|v| v.is_open() && v.opening.is_none())
		.filter(|v| block_of(&app.session, v.id).is_some_and(|b| b.startup.is_some()))
		.map(|v| v.id)
		.collect();
	for id in asked {
		run_startup(app, id);
	}
	let phone_on = super::phone::on(app);
	let Tern { ui, session, stage, .. } = app;
	let settings = &session.settings.sqlite;
	for view in stage.sqlite_views() {
		let Some(block) = session.pane(view.id).and_then(Pane::sqlite) else {
			continue;
		};
		view.phone.on = phone_on;
		sync_view(ui, view, block, settings);
	}
}

/// Brings `view` up to date with `block`.
fn sync_view(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let busy = !view.jobs.is_empty() || view.opening.is_some();
	let shown = Shown {
		target: block.target.clone(),
		area: block.area,
		sheet: block.sheet,
		width: block.sheet_width,
		log: block.log_open,
		phase: view.phase.clone(),
		status: view.status.clone(),
		busy,
	};
	if view.shown.as_ref() != Some(&shown) {
		sync_chrome(ui, view, block, &shown);
		view.shown = Some(shown);
	}
	if view.is_open() {
		match block.area {
			Area::Structure => structure::sync(ui, view, block, settings),
			Area::Browse => browse::sync(ui, view, block, settings),
			Area::Execute => execute::sync(ui, view, block, settings),
			Area::Pragmas => pragmas::sync(ui, view, block, settings),
		}
		match block.sheet {
			Some(Sheet::Cell) => cell::sync(ui, view, block, settings),
			Some(Sheet::Plot) => plot::sync(ui, view, block, settings),
			Some(Sheet::Schema) => structure::sync_sheet(ui, view, block, settings),
			None => {},
		}
		if block.log_open {
			execute::sync_log(ui, view, block, settings);
		}
		// The phone's cell editor sheet holds the Edit Cell pane.
		if view.phone.on && view.phone.cell_open() && block.sheet != Some(Sheet::Cell) {
			cell::sync(ui, view, block, settings);
		}
	}
	if view.phone.on {
		phone::sync(ui, view, block, settings);
	}
	dialogs::sync(ui, view, block, settings);
}

/// The header, the containers and the state card.
fn sync_chrome(ui: &mut Ui<Tern>, view: &SqliteView, block: &SqliteBlock, shown: &Shown) {
	// Location: dim folder, strong name; the full path on hover.
	let (dir, name, title) = match block.target.path() {
		Some(path) => {
			let dir = path
				.parent()
				.map_or_default(|p| format!("{}/", crate::session::display_path(p)));
			(dir, block.name().to_owned(), path.to_string_lossy().into_owned())
		},
		None => (String::new(), String::from(MEMORY_TITLE), String::from(MEMORY_TITLE)),
	};
	ui.set_text(view.dir, &dir);
	ui.set_text(view.name, &name);
	ui.set_attr(view.loc, "title", title);
	let open = shown.phase == Phase::Open;
	let status = &shown.status;
	ui.toggle_class(view.dirty_dot, "on", open && status.dirty);
	ui.toggle_class(view.ro_chip, "on", open && status.read_only);
	ui.toggle_class(view.mem_chip, "on", matches!(block.target, Target::Memory));
	view.modes.set_value(ui, block.area.code());
	let can = |ui: &mut Ui<Tern>, node: NodeId, on: bool| {
		if on {
			ui.remove_attr(node, "disabled");
			ui.remove_attr(node, "aria-disabled");
		} else {
			ui.set_attr(node, "disabled", "");
			ui.set_attr(node, "aria-disabled", "true");
		}
		ui.toggle_class(node, "dis", !on);
	};
	can(ui, view.write, open && status.dirty && !status.read_only && !shown.busy);
	can(ui, view.revert, open && status.dirty && !shown.busy);
	can(ui, view.undo, open && status.can_undo && !shown.busy);
	ui.toggle_class(view.write, "busy", shown.busy && status.dirty);
	// A data file is its read-only table: nothing to undo or write.
	ui.toggle_class(view.bar, "data", status.data_file);
	for (node, sheet) in view.sheet_toggles.iter().zip(Sheet::ALL) {
		let on = block.sheet == Some(sheet);
		ui.toggle_class(*node, "on", on);
		ui.set_attr(*node, "aria-pressed", if on { "true" } else { "false" });
	}
	ui.toggle_class(view.log_toggle, "on", block.log_open);
	ui.set_attr(view.log_toggle, "aria-pressed", if block.log_open { "true" } else { "false" });
	// Containers.
	let area_roots = [
		(Area::Structure, view.structure.root),
		(Area::Browse, view.browse.root),
		(Area::Execute, view.execute.root),
		(Area::Pragmas, view.pragmas.root),
	];
	for (area, root) in area_roots {
		ui.toggle_class(root, "on", area == block.area);
	}
	let sheet_roots = [
		(Sheet::Cell, view.cell.root),
		(Sheet::Plot, view.plot.root),
		(Sheet::Schema, view.schema_tree.root),
	];
	for (sheet, root) in sheet_roots {
		ui.toggle_class(root, "on", block.sheet == Some(sheet));
	}
	if let Some(sheet) = block.sheet {
		view.sheet_modes.set_value(ui, sheet.code());
	}
	ui.toggle_class(view.root, "sheeted", block.sheet.is_some());
	ui.style(view.root)
		.var("--sq-sheet-w", Length::Px(f32::from(block.sheet_width)));
	ui.toggle_class(view.root, "logged", block.log_open);
	ui.toggle_class(view.root, "ro", open && status.read_only);
	ui.set_attr(
		view.root,
		"aria-label",
		tr!("sqlite.database.sqlite_database_name", name = stencil_i18n::Arg::display(&(name))),
	);
	sync_state(ui, view, block, &shown.phase);
}

/// The card over the body while the database isn't open: opening
/// (skeleton), closed (Open), failed (SQLite's message, Try again).
fn sync_state(ui: &mut Ui<Tern>, view: &SqliteView, block: &SqliteBlock, phase: &Phase) {
	let card = view.state_card;
	ui.clear_children(card);
	ui.toggle_class(view.root, "noted", *phase != Phase::Open);
	let id = view.id;
	let name = block.name().to_owned();
	match phase {
		Phase::Open => {},
		Phase::Opening => {
			let verb = if block.start == Start::Create {
				"Creating"
			} else {
				"Opening"
			};
			ui!(ui, card =>
				<div class="sq-card loading" role="status">
					<span class="sq-ring"><i:database/></span>
					<div class="sq-card-t">{format!("{verb} {name}…")}</div>
					<div class="sq-skel"><i/><i/><i/></div>
				</div>
			);
		},
		Phase::Closed => {
			let path = block
				.target
				.path()
				.map_or_default(|p| p.to_string_lossy().into_owned());
			ui!(ui, card =>
				<div class="sq-card">
					<span class="sq-ring"><i:database/></span>
					<div class="sq-card-t">{name}</div>
					<div class="sq-card-s">{path}</div>
					<button class="btn accent" on:click={move |app: &mut Tern, _| reopen(app, id)}>
						<i:open/>{tr!("sqlite.database.open_database")}
					</button>
				</div>
			);
		},
		Phase::Failed(message) => {
			let message = message.clone();
			let r = ui!(ui, card =>
				<div class="sq-card error" role="alert">
					<span class="sq-ring bad"><i:warn/></span>
					<div class="sq-card-t">{tr!("sqlite.database.couldn_t_open_name", name = stencil_i18n::Arg::display(&(name)))}</div>
					<pre class="sq-card-err">{message}</pre>
					<div class="sq-card-acts">
						<button class="btn" on:click={move |app: &mut Tern, _| reopen(app, id)}>
							<i:repeat/>{tr!("sqlite.database.try_again")}
						</button>
						<button ref=another class="btn quiet" on:click={move |app: &mut Tern, _| open_dialog(app, false)}>
							{tr!("sqlite.database.open_another")}
						</button>
					</div>
				</div>
			);
			// Its dialog picks this machine's files.
			if !hosts::on_this_machine(hosts::host_of(id)) {
				ui.set_attr(r.another, "hidden", "");
			}
		},
		Phase::Unhosted(title, detail) => {
			let (title, detail) = (title.clone(), detail.clone());
			ui!(ui, card =>
				<div class="sq-card" role="status">
					<span class="sq-ring"><i:database/></span>
					<div class="sq-card-t">{title}</div>
					<div class="sq-card-s">{detail}</div>
				</div>
			);
		},
	}
}

/// Fits the header of the SQLite block whose root is `root` to its width
/// (`narrow` drops labels) as its pane resizes or the font size changes
/// (its size observer, [`Ui::observe_size`]).
fn resized(app: &mut Tern, root: NodeId, size: stencil_ui::gfx::Size) {
	let zoom = super::zoom::factor(app);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_views().find(|v| v.root == root) else {
		return;
	};
	let width = size.w / zoom;
	if width <= 0.0 || (width - view.width).abs() < 1.0 {
		return;
	}
	view.width = width;
	ui.toggle_class(view.bar, "narrow", width < NARROW);
	ui.toggle_class(view.bar, "tight", width < TIGHT);
	ui.toggle_class(view.root, "narrow", width < NARROW);
}

/// The focused pane, when it is a SQLite block.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.sqlite().is_some())
		.map(|p| p.id)
}

/// A press anywhere in block `id`: the secondary button off the areas' own
/// menus opens the pane menu.
fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary && app.ui.closest(ev.target, "input,textarea").is_none() {
		ev.prevent();
		ev.stop();
		menus::pane_menu(app, id, stencil_termview::GridMenu {
			x: ev.x,
			y: ev.y,
			..Default::default()
		});
	}
}

/// Shows `area` in block `id`; the project keeps it as its current main
/// tab (DB4S `current_tab`).
pub fn show_area(app: &mut Tern, id: u64, area: Area) {
	if app
		.stage
		.sqlite(id)
		.is_some_and(|v| !areas(v).contains(&area))
	{
		return;
	}
	// Focus in the area that hides (its grid, list or editor) moves into the
	// shown one rather than falling to nothing.
	let areas = app.stage.sqlite(id).map(|v| v.areas);
	let was_in = areas.is_some_and(|a| within(&app.ui, a));
	app.session.set_sqlite_area(id, area);
	app.session
		.update_sqlite_project(id, |p| set_main_tab(p, area));
	app.render();
	let Some(areas) = areas.filter(|_| was_in) else {
		return;
	};
	match area {
		Area::Browse => browse::focus_grid(app, id),
		Area::Execute => execute::focus_editor(app, id),
		Area::Structure => {
			if let Some(list) = app.stage.sqlite(id).map(|v| v.structure.list()) {
				stencil_kit::focus::focus(&mut app.ui, list);
			}
		},
		Area::Pragmas => focus_first(&mut app.ui, areas),
	}
}

/// Records `area` as `project`'s current main tab, every area open as
/// DB4S's main tabs are when the project has none listed.
pub fn set_main_tab(project: &mut Project, area: Area) {
	if project.main_tabs.is_empty() {
		project.main_tabs = Area::ALL.iter().map(|a| a.db4s().to_owned()).collect();
	}
	let name = area.db4s();
	let at = if let Some(at) = project.main_tabs.iter().position(|t| t == name) {
		at
	} else {
		project.main_tabs.push(name.to_owned());
		project.main_tabs.len() - 1
	};
	project.current_main_tab = at;
}

/// The controls under `root` focus can sit on (buttons, fields, anything
/// with a `tabindex`), in tree order.
fn controls(ui: &Ui<Tern>, root: NodeId) -> Vec<NodeId> {
	let mut out = Vec::new();
	let mut stack: Vec<NodeId> = ui.children(root).iter().rev().copied().collect();
	while let Some(n) = stack.pop() {
		if ui.matches(n, "button,input,textarea,[tabindex]") {
			out.push(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	out
}

/// Where focus sits among the controls of `strip` (a tab strip or list
/// about to rebuild), if inside it.
fn tabs_focused(ui: &Ui<Tern>, strip: NodeId) -> Option<usize> {
	let f = ui.focused()?;
	controls(ui, strip).iter().position(|&n| n == f)
}

/// `strip`'s items were rebuilt: its chosen tab or radio is its Tab stop
/// (arrows move between them), and the control at the place focus had
/// (`had_focus`, from [`tabs_focused`]) takes it back.
fn tabs_rebuilt(ui: &mut Ui<Tern>, strip: NodeId, had_focus: Option<usize>) {
	stencil_kit::focus::rove(ui, strip);
	if let Some(at) = had_focus {
		let items = controls(ui, strip);
		if let Some(&n) = items.get(at).or_else(|| items.last()) {
			stencil_kit::focus::focus(ui, n);
		}
	}
}

/// Shows `sheet` (or none) in block `id`.
pub fn set_sheet(app: &mut Tern, id: u64, sheet: Option<Sheet>) {
	app.session.set_sqlite_sheet(id, sheet);
	app.render();
}

/// Shows `sheet` in block `id`, or hides it when it shows. Focus goes
/// into the shown sheet and back to where it was when it hides.
pub fn toggle_sheet(app: &mut Tern, id: u64, sheet: Sheet) {
	let now = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.sheet);
	if now == Some(sheet) {
		close_sheet(app, id);
		return;
	}
	let Some(view) = app.stage.sqlite(id) else {
		return set_sheet(app, id, Some(sheet));
	};
	let (panel, drawer) = (view.sheet, view.drawer);
	if !within(&app.ui, panel) && !within(&app.ui, drawer) {
		let back = app.ui.focused();
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.panel_return = back;
		}
	}
	set_sheet(app, id, Some(sheet));
	if sheet == Sheet::Cell {
		cell::focus_editor(app, id);
	}
	// Edit Cell with no cell loaded hides its editor: its first control.
	if let Some(view) = app.stage.sqlite(id) {
		let (panel, body) = (view.sheet, view.sheet_body);
		let ui = &mut app.ui;
		let shown = within(ui, panel) && ui.focused().is_some_and(|f| ui.rect(f).w > 0.0);
		if !shown {
			focus_first(ui, body);
		}
	}
}

/// Hides block `id`'s sheet; focus inside it goes back to where it was.
fn close_sheet(app: &mut Tern, id: u64) {
	let inside = app
		.stage
		.sqlite(id)
		.is_some_and(|v| within(&app.ui, v.sheet));
	set_sheet(app, id, None);
	if inside {
		focus_back(app, id);
	}
}

/// Shows or hides block `id`'s SQL Log: focus goes into the shown log
/// and back to where it was when it hides.
pub fn toggle_log(app: &mut Tern, id: u64) {
	let open = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.log_open);
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let (panel, drawer, body) = (view.sheet, view.drawer, view.drawer_body);
	let inside = within(&app.ui, drawer);
	if !open && !inside && !within(&app.ui, panel) {
		let back = app.ui.focused();
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.panel_return = back;
		}
	}
	app.session.set_sqlite_log(id, !open);
	app.render();
	if !open {
		focus_first(&mut app.ui, body);
	} else if inside {
		focus_back(app, id);
	}
}

/// Esc in block `id`'s sheet (`log` false) or log (a key their controls
/// left alone) hides it.
fn panel_key(app: &mut Tern, id: u64, ev: &mut Event, log: bool) {
	let m = ev.mods;
	let held = m.primary || m.secondary || m.alt || m.shift;
	if ev.key != Some(Key::Escape) || ev.is_prevented() || held {
		return;
	}
	ev.prevent();
	ev.stop();
	if log {
		toggle_log(app, id);
	} else {
		close_sheet(app, id);
	}
}

/// Whether keyboard focus is inside `root`.
fn within(ui: &Ui<Tern>, root: NodeId) -> bool {
	ui.focused()
		.is_some_and(|f| ui.inclusive_ancestors(f).any(|n| n == root))
}

/// Focuses the first control in `root`, if any.
fn focus_first(ui: &mut Ui<Tern>, root: NodeId) {
	ui.update(0.0);
	if let Some(&first) = stencil_kit::focus::focusables(ui, root).first() {
		stencil_kit::focus::focus(ui, first);
	}
}

/// Focus goes back to where it was before block `id`'s sheet or log
/// took it, else to the block.
fn focus_back(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let back = view.panel_return.take();
	let (sheet, drawer, root) = (view.sheet, view.drawer, view.root);
	let ui = &mut app.ui;
	match back {
		Some(n)
			if ui.contains(n) && !ui.inclusive_ancestors(n).any(|a| a == sheet || a == drawer) =>
		{
			stencil_kit::focus::focus(ui, n);
		},
		_ => ui.focus(root),
	}
}

/// Starts dragging block `id`'s sheet edge.
fn grip_down(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let width = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.map_or_default(|b| b.sheet_width);
	app.ui.add_class(ev.current, "dragging");
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.grip = Some(Vec2::new(ev.x, f32::from(width)));
	}
}

/// Follows the pointer with block `id`'s sheet edge (dragging left widens
/// the sheet), within the block.
fn grip_move(app: &mut Tern, id: u64, ev: &Event) {
	// The width, like the 240px the areas keep, is px at the default font
	// size (the sheet follows the font size): window px over the zoom.
	let zoom = super::zoom::factor(app);
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(grip) = view.grip else {
		return;
	};
	let room = (app.ui.box_size(view.root).w / zoom - 240.0).max(f32::from(MIN_SHEET_WIDTH));
	let raw = (grip.y + (grip.x - ev.x) / zoom)
		.clamp(f32::from(MIN_SHEET_WIDTH), room.min(f32::from(MAX_SHEET_WIDTH)));
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to the sheet's px range"
	)]
	let width = raw.round() as u16;
	let root = view.root;
	app.ui
		.style(root)
		.var("--sq-sheet-w", Length::Px(f32::from(width)));
	app.session.set_sqlite_sheet_width(id, width);
}

/// Ends block `id`'s sheet drag; the width stays with the block.
fn grip_up(app: &mut Tern, id: u64, ev: &Event) {
	app.ui.remove_class(ev.current, "dragging");
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.grip = None;
	}
	app.render();
}

/// Write Changes on block `id` (⌘S): commits every edit.
pub fn write(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if !view.writable() || !view.status.dirty {
		return;
	}
	view.submit(WROTE, false, Op::Write);
	app.render();
}

/// Save Database As… on block `id` (DB4S `fileSaveAs`).
///
/// Asks where, then
/// copies the database there through SQLite's backup and goes on with
/// the copy. Refused while changes wait for Write Changes, as DB4S
/// disables it then.
pub fn ask_save_as(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.is_open()) else {
		return;
	};
	if view.status.dirty {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.database.write_or_revert_the_changes_first"),
			&tr!("sqlite.database.save_database_as_copies_the_database_as"),
		);
		return;
	}
	let block = app.session.pane(id).and_then(Pane::sqlite);
	let name = block
		.and_then(|b| b.target.path())
		.and_then(Path::file_name)
		.map_or_else(|| String::from("database.db"), |n| n.to_string_lossy().into_owned());
	let host = hosts::host_of(id);
	let ask = PathAsk {
		host,
		dir: host_dialog_dir(app, host),
		title: tr!("sqlite.database.save_database_as").into_owned(),
		kind: PathKind::Save { name, exts: database_exts(&app.session.settings.sqlite) },
		button: Some(tr!("sqlite.database.save").into_owned()),
		filters: database_filters(&app.session.settings.sqlite),
	};
	pathask::ask(app, ask, move |app: &mut Tern, file: Option<FileRef>| {
		if let Some(file) = file {
			note_host_dir(app, &file);
			save_as(app, id, &file.path);
			app.render();
		}
	});
}

/// Copies block `id`'s database to `path` (replacing a file there, which
/// the save dialog confirmed) and continues on the copy.
pub fn save_as(app: &mut Tern, id: u64, path: &Path) {
	let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
	let Some(view) = app
		.stage
		.sqlite_mut(id)
		.filter(|v| v.is_open() && !v.status.dirty)
	else {
		return;
	};
	tracing::debug!(id, path = %path.display(), "saving database as");
	let shown = crate::session::display_path(&path);
	tools::run_shown(
		view,
		tr!("sqlite.database.saved_the_database").into_owned(),
		tr!("sqlite.database.couldn_t_save_the_database").into_owned(),
		Reload::Schema,
		Op::SaveAs { path: path.clone() },
		shown,
		tools::Then::SavedAs { path },
	);
	app.render();
}

/// Save Database As… worked: block `id` holds `path` now (writable, as
/// the connection reopened it), the recent list names it (DB4S
/// `setCurrentFile`, `addToRecentFilesMenu`).
pub fn saved_as(app: &mut Tern, id: u64, path: PathBuf) {
	tracing::info!(id, path = %path.display(), "database saved as");
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.log_path = Some(path.display().to_string());
	}
	app.session
		.set_sqlite_target(id, Target::File { path, read_only: false });
	if let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() {
		remember(app, &block, None);
	}
	app.render();
}

/// Revert Changes on block `id`: asks first (its edits since the last
/// write go), then reverts.
pub fn ask_revert(app: &mut Tern, id: u64) {
	let Some(view) = app
		.stage
		.sqlite(id)
		.filter(|v| v.is_open() && v.status.dirty)
	else {
		return;
	};
	let _ = view;
	let name = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.map_or_default(|b| b.name().to_owned());
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(tr!("sqlite.database.revert_changes_2").into_owned()),
		message:  tr!(
			"sqlite.database.revert_the_changes_to_name",
			name = stencil_i18n::Arg::display(&(name))
		),
		detail:   Some(tr!("sqlite.database.everything_since_the_last_write_goes_back").into_owned()),
		buttons:  vec![
			tr!("sqlite.database.revert").into_owned(),
			tr!("sqlite.database.cancel").into_owned(),
		],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	message_box_then(app, message, move |app, result| {
		if matches!(result, DialogResult::Message { button: 0, .. }) {
			revert(app, id);
		}
	});
}

/// Reverts block `id`'s changes without asking.
pub fn revert(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.is_open()) {
		view.submit(REVERTED, true, Op::Revert);
	}
	app.render();
}

/// Undo on block `id`: back to before the last change.
pub fn undo(app: &mut Tern, id: u64) {
	if let Some(view) = app
		.stage
		.sqlite_mut(id)
		.filter(|v| v.is_open() && v.status.can_undo)
	{
		view.submit(UNDID, true, Op::Undo);
	}
	app.render();
}

/// Reopens block `id`'s file read-only, or writable again; refuses while
/// it has unwritten changes.
pub fn toggle_read_only(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() else {
		return;
	};
	let Target::File { path, read_only } = block.target else {
		return;
	};
	if app.stage.sqlite(id).is_some_and(|v| v.status.dirty) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.database.write_or_revert_the_changes_first"),
			&tr!("sqlite.database.reopening_drops_unwritten_changes"),
		);
		return;
	}
	app.session
		.set_sqlite_target(id, Target::File { path, read_only: !read_only });
	reopen(app, id);
}

/// Whether block `id` needs asking before it closes: unwritten changes,
/// or an in-memory database with something in it.
fn needs_asking(view: &SqliteView, block: &SqliteBlock) -> bool {
	if view.settled || !view.is_open() {
		return false;
	}
	view.status.dirty || (matches!(block.target, Target::Memory) && !view.schema.is_empty())
}

/// The guard's SQLite part: asks before closing `target` drops anything.
///
/// One cancellable sequence per close, block by block in DB4S's order
/// (`closeFiles`): the Edit Cell sheet's unapplied edit, unsaved SQL tabs
/// and running statements (`execute::guard_close`, honoring "Ask about SQL
/// tabs"), a changed project file (Save / Don't Save / Cancel), then
/// every block's unwritten changes or in-memory data at once (Write /
/// Discard / Cancel). Returns true while a question is open (its answer
/// goes on with the close, each settled step kept); false lets the guard
/// go on. Cancelling any step keeps everything open, a project
/// association included.
pub fn guard_close(app: &mut Tern, target: guard::Target) -> bool {
	let blocks = blocks_of(app, target);
	sequence(app, &blocks, Then::Close(target))
}

/// [`guard_close`] for quitting: true while it asks (the answer quits).
pub fn guard_quit(app: &mut Tern) -> bool {
	let blocks: Vec<u64> = app.stage.sqlite_views_ref().map(|v| v.id).collect();
	sequence(app, &blocks, Then::Quit)
}

/// The close sequence over `blocks` toward `then`: a fresh close starts
/// every block's steps over, one going on after an answer keeps them.
fn sequence(app: &mut Tern, blocks: &[u64], then: Then) -> bool {
	let continuing = std::mem::take(&mut app.sqlite.continuing);
	let _span = tracing::debug_span!("close_sequence", blocks = blocks.len(), continuing).entered();
	if !continuing {
		for &id in blocks {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.cleared = Cleared::default();
				view.closing = None;
				view.settled = false;
			}
		}
	}
	for &id in blocks {
		if ask_steps(app, id, then) {
			return true;
		}
	}
	ask_close(app, blocks, then)
}

/// Block `id`'s steps before its database's question; whether one asks
/// now (its answer goes on with `then`).
fn ask_steps(app: &mut Tern, id: u64, then: Then) -> bool {
	let Some(done) = app.stage.sqlite(id).map(|v| v.cleared) else {
		return false;
	};
	// Each guard runs its `then` at once when it has nothing to ask.
	if !done.cell && cell::resolve_then(app, id, move |app: &mut Tern| cleared(app, id, Stage::Cell))
	{
		wait_on(app, id, then);
		return true;
	}
	if !done.tabs
		&& execute::guard_close(app, id, move |app: &mut Tern| cleared(app, id, Stage::Tabs))
	{
		wait_on(app, id, then);
		return true;
	}
	if !done.project {
		if project::modified(app, id)
			&& project::ask_close(app, id, move |app, result| {
				let button = match result {
					DialogResult::Message { button, .. } => button,
					_ => 2,
				};
				answer_project(app, id, button);
			}) {
			wait_on(app, id, then);
			return true;
		}
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.cleared.project = true;
		}
	}
	false
}

/// Block `id`'s close sequence waits on a question toward `then`.
fn wait_on(app: &mut Tern, id: u64, then: Then) {
	tracing::debug!(id, "close waits on a question");
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.closing = Some(then);
	}
}

/// Step `stage` of block `id`'s close sequence is settled (answered, or
/// nothing to ask); a close waiting on it goes on.
pub fn cleared(app: &mut Tern, id: u64, stage: Stage) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	match stage {
		Stage::Cell => view.cleared.cell = true,
		Stage::Tabs => view.cleared.tabs = true,
		Stage::Project => view.cleared.project = true,
	}
	if let Some(then) = view.closing.take() {
		tracing::debug!(id, ?stage, "close step answered, going on");
		continue_close(app, then);
	}
}

/// The close sequence's project question answered with `button`.
fn answer_project(app: &mut Tern, id: u64, button: usize) {
	match button {
		// The save lands in `project::saved`, which goes on.
		0 => project::save(app, id, true),
		1 => cleared(app, id, Stage::Project),
		_ => {
			tracing::debug!(id, "close cancelled at the project");
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.closing = None;
			}
		},
	}
}

/// The SQLite blocks closing `target` closes.
fn blocks_of(app: &Tern, target: guard::Target) -> Vec<u64> {
	let s = &app.session;
	let in_tabs = |pred: &dyn Fn(&crate::session::Tab) -> bool| -> Vec<u64> {
		s.tabs
			.iter()
			.filter(|t| pred(t))
			.flat_map(crate::session::Tab::blocks)
			.collect()
	};
	let ids = match target {
		guard::Target::Pane(id) => vec![id],
		guard::Target::Tab(id) => in_tabs(&|t| t.id == id),
		guard::Target::Space(id) => in_tabs(&|t| t.space == id),
		guard::Target::Window => in_tabs(&|_| true),
	};
	ids.into_iter()
		.filter(|id| app.stage.sqlite(*id).is_some())
		.collect()
}

/// Asks about closing `blocks` when any needs it; whether it asked.
fn ask_close(app: &mut Tern, blocks: &[u64], then: Then) -> bool {
	let asking: Vec<(u64, String, bool)> = blocks
		.iter()
		.filter_map(|&id| {
			let view = app.stage.sqlite(id)?;
			let block = app.session.pane(id)?.sqlite()?;
			needs_asking(view, block).then(|| (id, block.name().to_owned(), view.status.dirty))
		})
		.collect();
	if asking.is_empty() {
		return false;
	}
	let writes = asking.iter().any(|(_, _, dirty)| *dirty);
	let ids: Vec<u64> = asking.iter().map(|(id, ..)| *id).collect();
	let (message, detail, buttons) = match asking.as_slice() {
		[(_, name, true)] => (
			tr!(
				"sqlite.database.write_the_changes_to_name_before_closing",
				name = stencil_i18n::Arg::display(&(name))
			),
			tr!("sqlite.database.discarding_them_leaves_the_file_as_it"),
			vec![
				tr!("sqlite.database.write_changes"),
				tr!("sqlite.database.discard"),
				tr!("sqlite.database.cancel"),
			],
		),
		[(_, _, false)] => (
			tr!("sqlite.database.close_this_in_memory_database").into_owned(),
			tr!("sqlite.database.all_of_its_data_is_lost"),
			vec![tr!("sqlite.database.close"), tr!("sqlite.database.cancel")],
		),
		many if writes => (
			tr!(
				"sqlite.database.value_databases_have_unwritten_changes_write_them",
				value = stencil_i18n::Arg::display(&(many.len()))
			),
			tr!("sqlite.database.discarding_leaves_each_file_as_it_was"),
			vec![
				tr!("sqlite.database.write_changes"),
				tr!("sqlite.database.discard"),
				tr!("sqlite.database.cancel"),
			],
		),
		many => (
			tr!(
				"sqlite.database.close_value_in_memory_databases",
				value = stencil_i18n::Arg::display(&(many.len()))
			),
			tr!("sqlite.database.all_of_their_data_is_lost"),
			vec![tr!("sqlite.database.close"), tr!("sqlite.database.cancel")],
		),
	};
	let cancel = buttons.len() - 1;
	let message = MessageBox {
		kind: MessageKind::Warning,
		title: Some(
			(if writes {
				tr!("sqlite.database.unwritten_changes")
			} else {
				tr!("sqlite.database.close_database_2")
			})
			.into_owned(),
		),
		message,
		detail: Some(detail.into_owned()),
		buttons: buttons
			.into_iter()
			.map(std::borrow::Cow::into_owned)
			.collect(),
		default: 0,
		cancel: Some(cancel),
		checkbox: None,
	};
	message_box_then(app, message, move |app, result| {
		if let DialogResult::Message { button, .. } = result {
			answer_close(app, &ids, writes, then, button);
		}
	});
	true
}

/// The close question answered with `button`.
fn answer_close(app: &mut Tern, blocks: &[u64], writes: bool, then: Then, button: usize) {
	let write_all = writes && button == 0;
	let discard = (writes && button == 1) || (!writes && button == 0);
	if !write_all && !discard {
		return;
	}
	let mut waiting = false;
	for &id in blocks {
		let Some(view) = app.stage.sqlite_mut(id) else {
			continue;
		};
		if write_all && view.status.dirty && view.writable() {
			view.then = Some(then);
			waiting = true;
			continue;
		}
		view.settled = true;
	}
	if write_all {
		for &id in blocks {
			if app.stage.sqlite(id).is_some_and(|v| v.then.is_some()) {
				write(app, id);
			}
		}
	}
	if !waiting {
		continue_close(app, then);
	}
}

/// Goes on with a close once every block it waited for settled; the
/// guard it runs again keeps the steps settled so far.
fn continue_close(app: &mut Tern, then: Then) {
	let waiting = app.stage.sqlite_views_ref().any(|v| v.then == Some(then));
	if waiting {
		return;
	}
	app.sqlite.continuing = true;
	match then {
		Then::Close(guard::Target::Window) => {
			if !guard::window_requested(app) {
				app.close_window = true;
			}
		},
		Then::Close(target) => {
			guard::close(app, target);
		},
		Then::Quit => super::commands::Command::Quit.run(app),
		Then::Text(id) => swap_to_text(app, id),
	}
	// A guard that returned before reaching the sequence (a locked
	// session) leaves no flag behind.
	app.sqlite.continuing = false;
	app.render();
}

/// Opens native message box `message`; its answer runs `then`, after
/// which the window renders.
pub fn message_box_then(
	app: &mut Tern,
	message: MessageBox,
	then: impl FnOnce(&mut Tern, DialogResult) + 'static,
) {
	app.sqlite.asking += 1;
	app.system
		.message_box_then(message, move |app: &mut Tern, result| answered(app, result, then));
}

/// Opens native open dialog `dialog`; its answer runs `then`, after which
/// the window renders.
pub fn open_dialog_then(
	app: &mut Tern,
	dialog: OpenDialog,
	then: impl FnOnce(&mut Tern, DialogResult) + 'static,
) {
	app.sqlite.asking += 1;
	app.system
		.open_dialog_then(dialog, move |app: &mut Tern, result| answered(app, result, then));
}

/// Opens native save dialog `dialog`; its answer runs `then`, after which
/// the window renders.
pub fn save_dialog_then(
	app: &mut Tern,
	dialog: SaveDialog,
	then: impl FnOnce(&mut Tern, DialogResult) + 'static,
) {
	app.sqlite.asking += 1;
	app.system
		.save_dialog_then(dialog, move |app: &mut Tern, result| answered(app, result, then));
}

/// Opens native save dialog `dialog` writing `contents` to the chosen
/// file; whether it was written runs `then`, after which the window
/// renders.
pub fn save_file_then(
	app: &mut Tern,
	dialog: SaveDialog,
	contents: Contents,
	then: impl FnOnce(&mut Tern, DialogResult) + 'static,
) {
	app.sqlite.asking += 1;
	app.system
		.save_file_then(dialog, contents, move |app: &mut Tern, result| {
			answered(app, result, then);
		});
}

/// One of the dialogs [`message_box_then`] and its siblings opened answered
/// with `result`: `then` runs.
fn answered(app: &mut Tern, result: DialogResult, then: impl FnOnce(&mut Tern, DialogResult)) {
	app.sqlite.asking -= 1;
	then(app, result);
	app.render();
}

/// Remembers the folder of `path` for the next dialog (the location
/// policy).
fn note_dir(app: &mut Tern, path: &Path) {
	let Some(dir) = path.parent().map(|d| d.to_string_lossy().into_owned()) else {
		return;
	};
	app.sqlite.session_dir = Some(dir.clone());
	let s = &mut app.session.settings.sqlite;
	if s.location == prefs::Location::Remember && s.last_dir != dir {
		s.last_dir = dir;
		app.session.save_settings();
	}
}

/// The folder a dialog starts in.
fn dialog_dir(app: &Tern) -> Option<PathBuf> {
	app.session
		.settings
		.sqlite
		.dialog_dir(app.sqlite.session_dir.as_deref())
		.map(PathBuf::from)
}

/// The folder a path ask on `host` starts in: [`dialog_dir`] on this
/// machine (the location policy names its folders), the picker's own
/// elsewhere.
pub(crate) fn host_dialog_dir(app: &Tern, host: hosts::HostId) -> Option<PathBuf> {
	if hosts::on_this_machine(host) {
		dialog_dir(app)
	} else {
		None
	}
}

/// Remembers the folder of `file` for the next dialog when it is on this
/// machine ([`note_dir`]).
pub(crate) fn note_host_dir(app: &mut Tern, file: &FileRef) {
	if hosts::on_this_machine(file.host) {
		note_dir(app, &file.path);
	}
}

/// The database file extensions the settings name (without dots, no
/// wildcard), for a host path ask.
fn database_exts(settings: &SqliteSettings) -> Vec<String> {
	settings
		.file_types
		.iter()
		.flat_map(|t| t.extensions())
		.filter(|e| *e != "*")
		.map(str::to_owned)
		.collect()
}

/// The formats that open as a table rather than as a database
/// ([`stencil_db::format`]).
fn table_formats() -> impl Iterator<Item = &'static stencil_db::format::Format> {
	stencil_db::format::FORMATS
		.iter()
		.copied()
		.filter(|f| f.table().is_some())
}

/// The settings' database file types, then all files: where a database is
/// written or attached.
fn database_filters(settings: &SqliteSettings) -> Vec<FileFilter> {
	let mut filters = settings_filters(settings);
	filters.push(all_files());
	filters
}

/// The settings' database file types as dialog filters.
fn settings_filters(settings: &SqliteSettings) -> Vec<FileFilter> {
	settings
		.file_types
		.iter()
		.map(|t| FileFilter {
			name:       t.filter(),
			extensions: t.extensions().map(str::to_owned).collect(),
		})
		.filter(|f| !f.extensions.is_empty())
		.collect()
}

fn all_files() -> FileFilter {
	FileFilter {
		name:       tr!("sqlite.database.all_files").into_owned(),
		extensions: vec![String::from("*")],
	}
}

/// What Open database… offers: the settings' database file types, each
/// table format, projects, then all files.
fn filters(settings: &SqliteSettings) -> Vec<FileFilter> {
	let mut filters = settings_filters(settings);
	filters.extend(table_formats().map(|f| {
		let patterns = f
			.extensions
			.iter()
			.map(|e| format!("*.{e}"))
			.collect::<Vec<_>>();
		FileFilter {
			name:       format!("{}s ({})", f.name(), patterns.join(" ")),
			extensions: f.extensions.iter().map(|&e| e.to_owned()).collect(),
		}
	}));
	filters.push(FileFilter {
		name:       tr!(
			"sqlite.database.sqlite_project_files_value",
			value = stencil_i18n::Arg::display(&(prefs::PROJECT_EXTENSION))
		),
		extensions: vec![String::from(prefs::PROJECT_EXTENSION)],
	});
	filters.push(all_files());
	filters
}

/// New database…: asks where to create it on the current host (DB4S's
/// Ctrl+N).
pub fn new_database(app: &mut Tern) {
	let host = app.session.current_host();
	let ask = PathAsk {
		host,
		dir: host_dialog_dir(app, host),
		title: tr!("sqlite.database.new_database").into_owned(),
		kind: PathKind::Save {
			name: String::from("database.db"),
			exts: database_exts(&app.session.settings.sqlite),
		},
		button: Some(tr!("sqlite.database.create").into_owned()),
		filters: database_filters(&app.session.settings.sqlite),
	};
	pathask::ask(app, ask, created);
}

/// New database's answer: a block creating `file` (replacing a file there,
/// which the ask confirmed), in its host.
fn created(app: &mut Tern, file: Option<FileRef>) {
	let Some(file) = file else {
		return;
	};
	note_host_dir(app, &file);
	// The engine creates the file; on this machine an old one goes first
	// (another host's engine opens over it).
	if hosts::on_this_machine(file.host) {
		let _ = std::fs::remove_file(&file.path);
	}
	app.session.switch_host(file.host);
	app.session.new_sqlite(
		Target::File { path: file.path, read_only: false },
		Start::Create,
		Where::Beside,
	);
	app.render();
}

/// New in-memory database: a block holding `:memory:`.
pub fn new_memory(app: &mut Tern) {
	app.session
		.new_sqlite(Target::Memory, Start::Open, Where::Beside);
	app.render();
}

/// Open database… (read-only with `read_only`, DB4S's ⇧⌘O): asks which
/// file.
pub fn open_dialog(app: &mut Tern, read_only: bool) {
	let host = app.session.current_host();
	let settings = &app.session.settings.sqlite;
	let mut exts = database_exts(settings);
	exts.extend(table_formats().flat_map(|f| f.extensions.iter().map(|&e| e.to_owned())));
	exts.push(String::from(prefs::PROJECT_EXTENSION));
	let ask = PathAsk {
		host,
		dir: host_dialog_dir(app, host),
		title: String::from(if read_only {
			"Open database read-only"
		} else {
			"Open database"
		}),
		kind: PathKind::Open { exts },
		button: Some(tr!("sqlite.database.open").into_owned()),
		filters: filters(settings),
	};
	pathask::ask(app, ask, move |app: &mut Tern, file: Option<FileRef>| {
		let Some(file) = file else {
			return;
		};
		note_host_dir(app, &file);
		app.session.switch_host(file.host);
		open_path(app, &file.path, read_only, Where::Default);
	});
}

/// The recent databases as menu items (newest first).
///
/// DB4S's Open Recent: missing files left out, read-only ones marked, the first
/// nine with their keys; Shift held while choosing one inverts its read-only
/// mode), then Clear.
pub fn recent_items(app: &Tern) -> Vec<MenuItem<Tern>> {
	let mut items: Vec<MenuItem<Tern>> = app
		.session
		.settings
		.sqlite
		.recent_existing()
		.enumerate()
		.map(|(n, r)| {
			let path = PathBuf::from(&r.path);
			let read_only = r.read_only;
			let label = path
				.file_name()
				.map_or_else(|| r.path.clone(), |n| n.to_string_lossy().into_owned());
			let keys = u8::try_from(n).ok().filter(|_| n < 9).map_or_default(|n| {
				super::keymap::shown_caps(&super::keymap::Action::Sqlite(SqliteChord::Tools(
					ToolsKey::Recent(n),
				)))
			});
			let dir = short_dir(&path);
			let note = if read_only {
				format!("{dir} · read-only")
			} else {
				dir
			};
			// The note, then the chord as the menus' keycaps.
			let sub = stencil_ui::Fragment::new(move |ui: &mut Ui<Tern>, slot: NodeId| {
				if !note.is_empty() {
					ui.append_text(slot, &note);
				}
				super::menus::chord(&keys).mount(ui, slot);
			});
			MenuItem::new(label)
				.lead(Icon::Database)
				.sub(sub)
				.on_click(move |app: &mut Tern| {
					let flip = app.sqlite.shift;
					open_recent_path(app, &path, read_only != flip);
				})
		})
		.collect();
	if items.is_empty() {
		items.push(MenuItem::new(tr!("sqlite.database.no_recent_databases")).disabled(true));
	} else {
		items.push(MenuItem::separator());
		items.push(MenuItem::new(tr!("sqlite.database.clear_list")).on_click(|app: &mut Tern| {
			app.session.settings.sqlite.recent.clear();
			recent_changed(app);
			app.render();
		}));
	}
	items
}

/// Recent entry `n` (0-based, among those that exist), as DB4S's
/// numbered Open Recent actions count them.
pub fn recent_entry(app: &Tern, n: u8) -> Option<prefs::Recent> {
	app.session
		.settings
		.sqlite
		.recent_existing()
		.nth(usize::from(n))
		.cloned()
}

/// Opens recent entry `n` (DB4S's ⌃1…⌃9), with read-only inverted when
/// `flip` (⌃⇧1…⌃⇧9).
pub fn open_recent_entry(app: &mut Tern, n: u8, flip: bool) {
	if let Some(r) = recent_entry(app, n) {
		open_recent_path(app, Path::new(&r.path), r.read_only != flip);
	}
}

/// Opens recent file `path` read-only or not, saying so (DB4S "Opened
/// '%1' in read-only mode from recent file list").
fn open_recent_path(app: &mut Tern, path: &Path, read_only: bool) {
	tracing::debug!(read_only, "opening a recent database");
	if open_path(app, path, read_only, Where::Default).is_some() && read_only {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.database.opened_read_only_from_the_recent_list"),
			&crate::session::display_path(path),
		);
	}
}

/// `path`'s folder as a menu row says it (`~/data`).
fn short_dir(path: &Path) -> String {
	path.parent().map_or_default(crate::session::display_path)
}

/// Open recent database: the recent list as a menu over the stage.
pub fn open_recent(app: &mut Tern) {
	app.session.settings.sqlite.forget_missing();
	let items = recent_items(app);
	let stage = app.ui.rect(app.stage.root());
	let z = super::zoom::factor(app);
	menus::open_at(app, stage.center().x - 140.0 * z, stage.y + 60.0 * z, items);
}

/// Whether `path` (a local file) is a database, data file or project a
/// plain open puts in a SQLite block ([`SqliteSettings::opens`], which the
/// daemon's `tern open` asks too).
pub fn opens(settings: &SqliteSettings, path: &Path) -> bool {
	settings.opens(path)
}

/// Text (a CSV file's Table / Text switch): a file block in SQLite block
/// `id`'s place.
///
/// The block's close steps come first (the Edit Cell sheet's edit, unsaved
/// SQL tabs), as when it closes.
pub fn show_text(app: &mut Tern, id: u64) {
	if !sequence(app, &[id], Then::Text(id)) {
		swap_to_text(app, id);
	}
}

/// Puts SQLite block `id`'s file's text in its place now.
fn swap_to_text(app: &mut Tern, id: u64) {
	if let Some(text) = app.session.swap_to_text(id) {
		tracing::debug!(id, text, "table shown as text");
	}
	app.render();
}

/// Whether `file` opens in a SQLite block: on this machine as [`opens`]
/// says (its header sniffed too); on another host by its name, a database
/// extension or a project.
pub fn opens_on(app: &Tern, file: &FileRef) -> bool {
	let settings = &app.session.settings.sqlite;
	if hosts::on_this_machine(file.host) {
		opens(settings, &file.path)
	} else {
		prefs::is_project(&file.path) || settings.is_database_name(&file.path)
	}
}

/// Opens database (or project) `path` in a SQLite block where `how`
/// says (read-only with `read_only`; a project's own read-only flag adds
/// to it); returns the block.
pub fn open_path(app: &mut Tern, path: &Path, read_only: bool, how: Where) -> Option<u64> {
	open_with(app, path, read_only, None, how)
}

/// [`open_path`] for the command line (`tern db`): once the database
/// opened, the block runs `startup` (its SQL files, table and imports). A
/// block already showing the database the same way runs it now.
pub fn open_with(
	app: &mut Tern,
	path: &Path,
	read_only: bool,
	startup: Option<crate::session::sqlite::Startup>,
	how: Where,
) -> Option<u64> {
	// Another host's paths are its own to resolve.
	let path = if hosts::on_this_machine(app.session.current_host()) {
		std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
	} else {
		path.to_path_buf()
	};
	let _span =
		tracing::debug_span!("open_database_path", read_only, startup = startup.is_some()).entered();
	let id = if prefs::is_project(&path) {
		open_project(app, &path, read_only, how)?
	} else {
		app.session
			.new_sqlite(Target::File { path, read_only }, Start::Open, how)
	};
	if let Some(mut startup) = startup {
		// Another host's project waits to be read with the block's open.
		startup.project |= block_of(&app.session, id)
			.and_then(|b| b.startup.as_ref())
			.is_some_and(|s| s.project);
		app.session.set_sqlite_startup(id, startup);
		// A block already open (reused) runs it at once; a new one once
		// its database opened.
		if app.stage.sqlite(id).is_some_and(SqliteView::is_open) {
			run_startup(app, id);
		}
	}
	app.render();
	Some(id)
}

/// Opens DB4S project `path`: its database in a new block (read-only
/// when the project or `read_only` says), then the project's pragmas,
/// attachments and settings.
fn open_project(app: &mut Tern, path: &Path, read_only: bool, how: Where) -> Option<u64> {
	if !hosts::on_this_machine(app.session.current_host()) {
		// Another host's project is read through the block's document: the
		// block holds the project file until it names its database
		// ([`project_read`]).
		let target = Target::File { path: path.to_path_buf(), read_only };
		let id = app.session.new_sqlite(target, Start::Open, how);
		app.session
			.set_sqlite_project_file(id, Some(path.to_path_buf()));
		app.session
			.set_sqlite_startup(id, crate::session::sqlite::Startup {
				project: true,
				..crate::session::sqlite::Startup::default()
			});
		app.render();
		return Some(id);
	}
	let xml = match std::fs::read_to_string(path) {
		Ok(xml) => xml,
		Err(e) => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.database.couldn_t_read_the_project"),
				&e.to_string(),
			);
			return None;
		},
	};
	let head = match stencil_db::sqlite::project::head(&xml, path) {
		Ok(head) => head,
		Err(e) => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.database.not_a_project_file"),
				&e.to_string(),
			);
			return None;
		},
	};
	let target = Target::File { path: head.db, read_only: head.read_only || read_only };
	let id = app.session.new_sqlite(target.clone(), Start::Open, how);
	let project = (path.to_path_buf(), xml);
	match app.stage.sqlite_mut(id) {
		// The database shows in a block already: it reopens with the
		// project applied, unless it has changes to settle first.
		Some(view) if view.status.dirty => {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&tr!("sqlite.database.write_or_revert_the_changes_first"),
				&tr!("sqlite.database.opening_the_project_reopens_its_database"),
			);
		},
		Some(view) => {
			view.project = Some(project);
			app.session.set_sqlite_target(id, target);
			begin_open(app, id);
		},
		None => {
			app.sqlite.projects.insert(id, project);
		},
	}
	app.render();
	Some(id)
}

/// `menu` with the File menu's database items after it, their ids routed
/// back through [`menu_action`].
pub fn file_menu(app: &Tern, menu: stencil_window::Menu) -> stencil_window::Menu {
	use stencil_window::{Action, Menu};
	let mut recent = Menu::new();
	for (i, r) in app.session.settings.sqlite.recent_existing().enumerate() {
		let label = if r.read_only {
			format!("{} (read-only)", r.path)
		} else {
			r.path.clone()
		};
		recent = recent.item(Action::new(format!("{RECENT_ITEM}{i}"), label));
	}
	recent = recent
		.separator()
		.item(Action::new(CLEAR_RECENT_ITEM, tr!("sqlite.database.clear_list_2")));
	// The menu bar isn't rebuilt as blocks change: Save Database As says
	// why when the focused block can't save now.
	menu
		.item(Action::new(NEW_ITEM, tr!("sqlite.database.new_database_2")))
		.item(Action::new(MEMORY_ITEM, tr!("sqlite.database.new_in_memory_database")))
		.item(Action::new(OPEN_ITEM, tr!("sqlite.database.open_database_3")))
		.item(Action::new(OPEN_RO_ITEM, tr!("sqlite.database.open_database_read_only_2")))
		.submenu(tr!("sqlite.database.open_recent_database"), recent)
		.item(Action::new(SAVE_AS_ITEM, tr!("sqlite.database.save_database_as_2")))
}

/// File menu item ids.
const NEW_ITEM: &str = "sqlite.new";
/// New In-Memory Database.
const MEMORY_ITEM: &str = "sqlite.memory";
/// Open Database….
const OPEN_ITEM: &str = "sqlite.open";
/// Open Database Read-Only….
const OPEN_RO_ITEM: &str = "sqlite.open_ro";
/// Open Recent Database ▸ entry N (`sqlite.recent.N`).
const RECENT_ITEM: &str = "sqlite.recent.";
/// Open Recent Database ▸ Clear List.
const CLEAR_RECENT_ITEM: &str = "sqlite.clear_recent";
/// Save Database As… (the focused block's).
const SAVE_AS_ITEM: &str = "sqlite.save_as";

/// A File menu item chosen; whether it was one of these.
pub fn menu_action(app: &mut Tern, id: &str) -> bool {
	match id {
		NEW_ITEM => new_database(app),
		MEMORY_ITEM => new_memory(app),
		OPEN_ITEM => open_dialog(app, false),
		OPEN_RO_ITEM => open_dialog(app, true),
		SAVE_AS_ITEM => {
			if let Some(id) = focused(app) {
				ask_save_as(app, id);
			}
		},
		CLEAR_RECENT_ITEM => {
			app.session.settings.sqlite.recent.clear();
			recent_changed(app);
			app.render();
		},
		_ => {
			let Some(n) = id
				.strip_prefix(RECENT_ITEM)
				.and_then(|n| n.parse::<usize>().ok())
			else {
				return false;
			};
			let entry = app
				.session
				.settings
				.sqlite
				.recent_existing()
				.nth(n)
				.cloned();
			if let Some(r) = entry {
				// Shift held while choosing inverts read-only (DB4S).
				let flip = app.sqlite.shift;
				open_recent_path(app, Path::new(&r.path), r.read_only != flip);
			}
		},
	}
	true
}

/// Whether `chord`'s keys run it now in the focused block: when it can
/// run ([`ready`]), except ⌘Z while a text field or editor has focus,
/// which keeps it for its own undo.
pub fn applies(app: &Tern, chord: SqliteChord) -> bool {
	let typing = app.ui.focused().is_some_and(|n| {
		app.ui.closest(n, "input,textarea").is_some() || app.ui.edit_context(n).is_some()
	});
	ready(app, chord) && !(chord == SqliteChord::Undo && typing)
}

/// Whether `chord` can run now in the focused block (the palette lists
/// those).
fn ready(app: &Tern, chord: SqliteChord) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let block = app.session.pane(id).and_then(Pane::sqlite);
	// An open dialog owns the block: only its own chords run.
	if view.dialogs.is_open() && !matches!(chord, SqliteChord::Dialogs(_)) {
		return false;
	}
	match chord {
		SqliteChord::Write => view.writable() && view.status.dirty,
		SqliteChord::Revert => view.is_open() && view.status.dirty,
		SqliteChord::Undo => view.is_open() && view.status.can_undo,
		SqliteChord::Area(area) => areas(view).contains(&area),
		SqliteChord::Sheet(_) | SqliteChord::Log | SqliteChord::Close => true,
		SqliteChord::ReadOnly => block.is_some_and(|b| b.target.path().is_some()),
		SqliteChord::Structure(k) => structure::applies(app, view, k),
		SqliteChord::Browse(k) => browse::applies(app, view, k),
		SqliteChord::Execute(k) => execute::applies(app, view, k),
		SqliteChord::Pragmas(k) => pragmas::applies(app, view, k),
		SqliteChord::Cell(k) => cell::applies(app, view, k),
		SqliteChord::Plot(k) => plot::applies(app, view, k),
		SqliteChord::Dialogs(k) => dialogs::applies(app, view, k),
		SqliteChord::Tools(k) => tools::applies(app, view, k),
	}
}

/// Runs `chord` in the focused block.
pub fn run_chord(app: &mut Tern, chord: SqliteChord) {
	let Some(id) = focused(app) else {
		return;
	};
	match chord {
		SqliteChord::Write => write(app, id),
		SqliteChord::Revert => ask_revert(app, id),
		SqliteChord::Undo => undo(app, id),
		SqliteChord::Area(area) => show_area(app, id, area),
		SqliteChord::Sheet(sheet) => toggle_sheet(app, id, sheet),
		SqliteChord::Log => toggle_log(app, id),
		SqliteChord::ReadOnly => toggle_read_only(app, id),
		SqliteChord::Close => {
			guard::close(app, guard::Target::Pane(id));
		},
		SqliteChord::Structure(k) => structure::chord(app, id, k),
		SqliteChord::Browse(k) => browse::chord(app, id, k),
		SqliteChord::Execute(k) => execute::chord(app, id, k),
		SqliteChord::Pragmas(k) => pragmas::chord(app, id, k),
		SqliteChord::Cell(k) => cell::chord(app, id, k),
		SqliteChord::Plot(k) => plot::chord(app, id, k),
		SqliteChord::Dialogs(k) => dialogs::chord(app, id, k),
		SqliteChord::Tools(k) => tools::run_chord(app, id, k),
	}
}

/// The chords the palette lists for the focused block: the block's, and
/// the shown area's, that apply now.
pub fn palette_chords(app: &Tern) -> Vec<SqliteChord> {
	let Some(area) = focused(app)
		.and_then(|id| app.session.pane(id))
		.and_then(Pane::sqlite)
		.map(|b| b.area)
	else {
		return Vec::new();
	};
	// The numbered recent entries are keys, not rows (Open recent lists
	// them by name).
	SqliteChord::all()
		.into_iter()
		.filter(|c| c.area().is_none_or(|a| a == area))
		.filter(|c| {
			!matches!(c, SqliteChord::Tools(ToolsKey::Recent(_) | ToolsKey::RecentFlipped(_)))
		})
		.filter(|c| ready(app, *c))
		.collect()
}

/// Copies block `id`'s selection (the shown area's); whether it did.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Some(area) = app.session.pane(id).and_then(Pane::sqlite).map(|b| b.area) else {
		return false;
	};
	if structure::sheet_focused(app, id) {
		return structure::copy(app, id);
	}
	if cell::copy(app, id) || plot::copy(app, id) {
		return true;
	}
	match area {
		Area::Structure => structure::copy(app, id),
		Area::Browse => browse::copy(app, id),
		Area::Execute => execute::copy(app, id),
		Area::Pragmas => false,
	}
}

/// Whether a paste into the focused block may take an image (Browse
/// Data's grid stores it in a cell): the window then reads the whole
/// clipboard.
pub fn wants_image(app: &Tern) -> bool {
	focused(app).is_some_and(|id| {
		app.session
			.pane(id)
			.and_then(Pane::sqlite)
			.is_some_and(|b| b.area == Area::Browse)
	})
}

/// Pastes the whole clipboard (an image) into the focused block's Browse
/// Data grid; whether it took it.
pub fn paste_data(app: &mut Tern, data: stencil_window::ClipboardData) -> bool {
	match focused(app) {
		Some(id) if wants_image(app) => browse::paste_data(app, id, data),
		_ => false,
	}
}

/// Pastes `text` into the focused block's area; whether it took it.
pub fn paste(app: &mut Tern, text: &str) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	if dialogs::paste(app, id, text) {
		return true;
	}
	if cell::paste(app, id, text) {
		return true;
	}
	match app.session.pane(id).and_then(Pane::sqlite).map(|b| b.area) {
		Some(Area::Browse) => browse::paste(app, id, text),
		_ => false,
	}
}

/// ⌘F in the focused block: the SQL Log's find while focus is in the
/// log, else the shown area's find or filter; whether it took it.
pub fn find(app: &mut Tern) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	if app
		.stage
		.sqlite(id)
		.is_some_and(|v| execute::log_focused(app, v))
	{
		return execute::find_log(app, id);
	}
	match app.session.pane(id).and_then(Pane::sqlite).map(|b| b.area) {
		Some(Area::Structure) => structure::find(app, id),
		Some(Area::Browse) => browse::find(app, id),
		Some(Area::Execute) => execute::find(app, id),
		_ => false,
	}
}

/// The pane menu's SQLite rows for block `id`: write, revert, undo, the
/// areas, the sheets and the database menu.
pub fn pane_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.sqlite(id) else {
		return Vec::new();
	};
	let block = app.session.pane(id).and_then(Pane::sqlite);
	let area = block.map(|b| b.area);
	let mut items = vec![
		chord_item(SqliteChord::Write, Icon::Save, !(view.writable() && view.status.dirty)),
		chord_item(SqliteChord::Revert, Icon::Revert, !(view.is_open() && view.status.dirty)),
		chord_item(SqliteChord::Undo, Icon::Undo, !(view.is_open() && view.status.can_undo)),
		MenuItem::separator(),
	];
	for &a in areas(view) {
		items.push(
			MenuItem::new(a.label())
				.radio(area == Some(a))
				.sub(super::menus::chord(&super::keymap::shown_caps(&super::keymap::Action::Sqlite(
					SqliteChord::Area(a),
				))))
				.on_click(move |app: &mut Tern| show_area(app, id, a)),
		);
	}
	items.push(MenuItem::separator());
	items.extend(database_items(app, id));
	items.push(MenuItem::separator());
	items
}

/// A menu item running `chord` in block `id`'s focus.
fn chord_item(chord: SqliteChord, icon: Icon, disabled: bool) -> MenuItem<Tern> {
	let caps = super::keymap::shown_caps(&super::keymap::Action::Sqlite(chord));
	MenuItem::new(chord.label())
		.lead(icon)
		.sub(super::menus::chord(&caps))
		.disabled(disabled)
		.on_click(move |app: &mut Tern| run_chord(app, chord))
}

/// The ⋯ Database menu's rows for block `id`: open, attach, import,
/// export, tools, project, close.
fn database_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let view = app.stage.sqlite(id);
	let open = view.is_some_and(SqliteView::is_open);
	let file = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.target.path().map(|_| b.target.read_only()));
	let mut items = vec![
		MenuItem::new(tr!("sqlite.database.open_database_2"))
			.lead(Icon::Open)
			.on_click(|app: &mut Tern| open_dialog(app, false)),
		MenuItem::new(tr!("sqlite.database.open_database_read_only"))
			.on_click(|app: &mut Tern| open_dialog(app, true)),
		MenuItem::submenu(tr!("sqlite.database.open_recent"), recent_items(app)),
		// DB4S disables it while changes wait for Write Changes.
		chord_item(
			SqliteChord::Tools(ToolsKey::SaveDatabaseAs),
			Icon::Save,
			!(open && view.is_some_and(|v| !v.status.dirty)),
		),
	];
	if let Some(read_only) = file {
		items.push(
			MenuItem::new(if read_only {
				"Reopen writable"
			} else {
				"Reopen read-only"
			})
			.disabled(!open)
			.on_click(move |app: &mut Tern| toggle_read_only(app, id)),
		);
	}
	items.push(MenuItem::separator());
	items.extend(dialogs::menu_items(app, id));
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("sqlite.database.close_database"))
			.lead(Icon::X)
			.on_click(move |app: &mut Tern| {
				guard::close(app, guard::Target::Pane(id));
			}),
	);
	items
}

/// The ⋯ button's Database menu under it.
fn more_menu(app: &mut Tern, id: u64, ev: &Event) {
	app.session.focus(id);
	let items = database_items(app, id);
	menus::toggle_below(app, ev.current, items);
}

/// Reads one database's loaded schema and the active browse and SQL tabs.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	let Some(v) = app.stage.sqlite(id) else {
		return json!({ "phase": "opening" });
	};
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite) else {
		return json!({});
	};
	let mut value = json!({
		"path": block.target.path(), "memory": matches!(block.target, Target::Memory),
		"phase": match &v.phase {
			Phase::Closed => json!("closed"), Phase::Opening => json!("opening"),
			Phase::Open => json!("open"), Phase::Failed(e) => json!({ "failed": e }),
			Phase::Unhosted(title, detail) => json!({ "unhosted": title, "detail": detail }),
		},
		"read_only": v.status.read_only, "dirty": v.status.dirty, "area": block.area.code(),
	});
	if v.phase != Phase::Open {
		return value;
	}
	let fields = |fields: &[stencil_db::sqlite::schema::Field],
	              pk: &[stencil_db::sqlite::schema::IndexedColumn]| {
		fields
			.iter()
			.map(|f| {
				json!({
					"name": super::read::prefix(&f.name, caps.chars),
					"type": super::read::prefix(&f.ty, caps.chars), "notnull": f.not_null.is_some(),
					"pk": pk.iter().any(|p| p.is_column(&f.name)),
				})
			})
			.collect::<Vec<_>>()
	};
	let objects = v.schema.schemata.iter().flat_map(|(schema, objects)| {
		objects
			.tables
			.iter()
			.map(move |(name, table)| {
				json!({
					"name": name, "schema": schema, "kind": "table",
					"columns": fields(&table.fields, table.primary_key_columns()),
				})
			})
			.chain(objects.views.iter().map(move |(name, view)| {
				json!({
					"name": name, "schema": schema, "kind": "view",
					"columns": fields(&view.fields, &[]),
				})
			}))
			.chain(objects.indices.keys().map(
				move |name| json!({ "name": name, "schema": schema, "kind": "index", "columns": [] }),
			))
			.chain(objects.triggers.keys().map(
				move |name| json!({ "name": name, "schema": schema, "kind": "trigger", "columns": [] }),
			))
	});
	let total: usize = v
		.schema
		.schemata
		.values()
		.map(|o| o.tables.len() + o.views.len() + o.indices.len() + o.triggers.len())
		.sum();
	let schema: Vec<_> = objects.take(caps.rows).collect();
	value["schema_more"] = json!(total.saturating_sub(schema.len()));
	value["schema"] = json!(schema);
	if let Some(tab) = v.browse.tabs.get(v.browse.current) {
		let mut browse = read_query(&tab.model, caps);
		browse["table"] = json!(tab.table.to_string());
		let sql = tab.query.select_sql(true);
		let prefix = super::read::prefix(&sql, caps.chars);
		browse["sql"] = json!(prefix);
		browse["sql_chars_clipped"] = json!(prefix.len() < sql.len());
		browse["selection"] = json!(
			tab.grid
				.selection()
				.ranges()
				.iter()
				.map(|r| {
					json!({ "rows": [r.rows.start, r.rows.end], "cols": [r.cols.start, r.cols.end] })
				})
				.collect::<Vec<_>>()
		);
		value["browse"] = browse;
	}
	value["execute"] = execute::read(v, caps);
	value
}

/// Converts an actual SQL storage value, keeping NULL distinct from unloaded
/// rows.
fn read_cell(value: &stencil_db::sqlite::Value, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	match value {
		stencil_db::sqlite::Value::Null => serde_json::Value::Null,
		stencil_db::sqlite::Value::Integer(n) => json!(n),
		stencil_db::sqlite::Value::Real(n) => json!(n),
		stencil_db::sqlite::Value::Text(text) => json!(super::read::prefix(text, caps.chars)),
		stencil_db::sqlite::Value::Blob(bytes) => json!({ "blob": bytes.len() }),
	}
}

/// Converts one cached row, counting text cells whose contents were capped.
fn read_row(
	row: &[stencil_db::sqlite::Value],
	offset: usize,
	caps: &super::read::Caps,
) -> (Vec<serde_json::Value>, usize) {
	let mut clipped = 0;
	let cells = row
		.iter()
		.skip(offset)
		.map(|cell| {
			let value = read_cell(cell, caps);
			if let stencil_db::sqlite::Value::Text(text) = cell
				&& value.as_str().is_some_and(|s| s.len() < text.len())
			{
				clipped += 1;
			}
			value
		})
		.collect();
	(cells, clipped)
}

/// Reads only the requested window of a query's already cached rows.
fn read_query(model: &browse::model::QueryModel, caps: &super::read::Caps) -> serde_json::Value {
	use browse::model::RowCount;
	use serde_json::json;
	let count = match model.count() {
		RowCount::Unknown => json!({ "state": "unknown" }),
		RowCount::Partial(n) => json!({ "state": "partial", "rows": n }),
		RowCount::Complete(n) => json!({
			"state": "complete", "rows": n, "clipped": model.clipped(),
		}),
	};
	let from = caps.from.unwrap_or(1).saturating_sub(1).min(model.rows());
	let end = from.saturating_add(caps.rows).min(model.rows());
	let mut chars_clipped = 0;
	let rows: Vec<_> = (from..end)
		.map(|i| {
			model.row(i).map(|row| {
				let (cells, clipped) = read_row(row, model.offset(), caps);
				chars_clipped += clipped;
				cells
			})
		})
		.collect();
	json!({
		"count": count, "loaded": model.cache().loaded(),
		"columns": model.columns().iter()
			.map(|s| super::read::prefix(s, caps.chars)).collect::<Vec<_>>(),
		"rows": rows, "first": from + 1, "more": model.rows().saturating_sub(end),
		"unloaded": rows.iter().filter(|r| r.is_none()).count(), "chars_clipped": chars_clipped,
		"error": model.error().map(|e| super::read::prefix(e, caps.chars)),
	})
}

/// Every SQLite block's view for `state.sqlite_blocks.blocks[]`: what it holds,
/// where its database stands, what it shows and each area's own state.
pub fn state(app: &Tern) -> serde_json::Value {
	let blocks: Vec<serde_json::Value> = app
		.stage
		.sqlite_views_ref()
		.filter_map(|v| {
			let block = app.session.pane(v.id)?.sqlite()?;
			let phase = match &v.phase {
				Phase::Closed => serde_json::json!("closed"),
				Phase::Opening => serde_json::json!("opening"),
				Phase::Open => serde_json::json!("open"),
				Phase::Failed(message) => serde_json::json!({ "failed": message }),
				Phase::Unhosted(title, detail) => {
					serde_json::json!({ "unhosted": title, "detail": detail })
				},
			};
			Some(serde_json::json!({
				"id": v.id,
				"name": block.name(),
				"path": block.target.path(),
				"memory": matches!(block.target, Target::Memory),
				"project": block.project_file,
				"phase": phase,
				"dirty": v.status.dirty,
				"can_undo": v.status.can_undo,
				"read_only": v.status.read_only,
				"encoding": v.status.encoding,
				"busy": v.busy(),
				"area": block.area.code(),
				"sheet": block.sheet.map(Sheet::code),
				"sheet_width": block.sheet_width,
				"log": block.log_open,
				"schema_seq": v.schema_seq,
				"data_seq": v.data_seq,
				"collations": v.status.collations,
				"startup": block.startup.is_some(),
				"structure": structure::state(v),
				"browse": browse::state(v, block),
				"execute": execute::state(v),
				"pragmas": pragmas::state(v),
				"cell": cell::state(v),
				"plot": plot::state(v),
				"dialogs": dialogs::state(v),
			}))
		})
		.collect();
	let recent: Vec<serde_json::Value> = app
		.session
		.settings
		.sqlite
		.recent
		.iter()
		.map(|r| serde_json::json!({ "path": r.path, "read_only": r.read_only }))
		.collect();
	serde_json::json!({ "blocks": blocks, "recent": recent, "asking": app.sqlite.asking })
}

/// Whether every SQLite block of the window settled: nothing opening, no
/// job running and no Edit Cell picture on its way (world commands wait
/// for it).
pub fn settled(app: &Tern) -> bool {
	app.stage
		.sqlite_views_ref()
		.all(|v| !v.busy() && !v.cell.picture_pending(&app.ui))
}

/// The session a module needs beside a view (areas reading the block).
pub fn block_of(session: &Session, id: u64) -> Option<&SqliteBlock> {
	session.pane(id).and_then(Pane::sqlite)
}

/// Bits of an editor id holding the block's index
/// ([`crate::view::editor_block_index`]; the slot sits above them).
const CODE_BLOCK_BITS: u32 = 40;

/// Bits of an editor id holding the slot (above the block's).
const CODE_SLOT_BITS: u32 = 22;

/// The editor id of code view `slot` of block `block`.
///
/// The slot is an SQL tab's key,
/// or [`cell::SLOT`]: the `EditorHost` callbacks carry only an id, so
/// the SQLite block's editors get ids of their own, the top two bits `10`
/// (`11` is a notebook cell's, `crate::view::notebook::code_id`), naming
/// the block by its index ([`crate::view::editor_block_index`]): its pane
/// id may not fit.
pub fn code_id(block: u64, slot: u32) -> u64 {
	(0b10 << 62)
		| ((u64::from(slot) & ((1 << CODE_SLOT_BITS) - 1)) << CODE_BLOCK_BITS)
		| (crate::view::editor_block_index(block) & ((1 << CODE_BLOCK_BITS) - 1))
}

/// The block and slot editor id `id` stands for ([`code_id`]); `None`
/// for other ids.
pub fn code_of(id: u64) -> Option<(u64, u32)> {
	if id >> 62 != 0b10 {
		return None;
	}
	let slot = u32::try_from((id >> CODE_BLOCK_BITS) & ((1 << CODE_SLOT_BITS) - 1)).ok()?;
	Some((crate::view::editor_block(id & ((1 << CODE_BLOCK_BITS) - 1))?, slot))
}

/// The code view editor id `id` names, with its document
/// (`CodeHost::code` for SQLite editors).
pub fn code(app: &mut Tern, id: u64) -> Option<stencil_code::CodeMut<'_, Tern>> {
	let (block, slot) = code_of(id)?;
	if slot == cell::SLOT {
		return cell::code(app, block);
	}
	execute::code(app, block, slot)
}

/// An edit in SQLite editor `id` (`CodeHost::edited`).
pub fn edited(app: &mut Tern, id: u64, tx: &stencil_textbuf::Transaction) {
	if let Some((block, slot)) = code_of(id) {
		if slot == cell::SLOT {
			return cell::edited(app, block, tx);
		}
		execute::edited(app, block, slot, tx);
	}
}

/// The carets moved in SQLite editor `id`.
pub fn selection_changed(app: &mut Tern, id: u64) {
	if let Some((block, slot)) = code_of(id) {
		if slot == cell::SLOT {
			return cell::selection_changed(app, block);
		}
		execute::selection_changed(app, block, slot);
	}
}

/// SQLite editor `id` refused an edit (read-only).
pub fn refused(app: &mut Tern, id: u64) {
	if let Some((block, slot)) = code_of(id) {
		if slot == cell::SLOT {
			return cell::refused(app, block);
		}
		execute::refused(app, block, slot);
	}
}

/// SQLite editor `id`'s context menu at viewport (`x`, `y`).
pub fn editor_menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &stencil_code::MenuContext) {
	if let Some((block, slot)) = code_of(id) {
		if slot == cell::SLOT {
			return cell::menu(app, block, x, y, at);
		}
		execute::menu(app, block, slot, x, y, at);
	}
}

/// CSS px of a SQLite text size in points (DB4S's settings; 0: the
/// default 10pt), read at 96 dpi. Sizes at the default font size: the
/// block follows the font size (`--tn-zoom`) beyond them.
pub fn font_px(points: u8) -> f32 {
	let points = if points == 0 { 10 } else { points };
	f32::from(points) * 4.0 / 3.0
}

/// [`font_px`] in whole px, for code views (their font is whole px).
pub fn code_font_px(points: u8) -> u16 {
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "at most 255pt: 340px"
	)]
	let px = font_px(points).round() as u16;
	px
}

/// SQLite editor `id` asked for text size `px` (pinch, the editor's own
/// keys): its area's zoom.
pub fn set_font_size(app: &mut Tern, id: u64, px: u16) {
	if let Some((block, _)) = code_of(id) {
		execute::set_font_size(app, block, px);
	}
}

/// Whether the focused SQLite block keeps key `press` from its editor
/// (`CodeHost::keeps`: the completion list's keys).
pub fn keeps(app: &Tern, press: &stencil_ui::KeyPress) -> bool {
	execute::keeps(app, press)
}

/// Whether keyboard focus is in a SQLite block's SQL editor (the editor
/// chords apply there).
pub fn editor_focused(app: &Tern) -> bool {
	execute::any_editor_focused(app) || cell::editor_focused(app)
}

/// Every frame: the SQLite blocks' editors (highlighting, blink, wrap);
/// whether frames are still needed.
pub fn tick(app: &mut Tern, window: bool) -> bool {
	let mut frames = execute::tick(app, window);
	let ids: Vec<u64> = app.stage.sqlite_views_ref().map(|v| v.id).collect();
	for id in ids {
		frames |= cell::tick(app, id, window);
		frames |= plot::tick(app, id);
	}
	frames
}

/// The image view SQLite editor `id` names (`EditorHost::image`: the Edit
/// Cell sheet's).
pub fn image(app: &mut Tern, id: u64) -> Option<stencil_editor::ImageMut<'_, Tern>> {
	let (block, slot) = code_of(id)?;
	(slot == cell::SLOT).then_some(())?;
	cell::image(app, block)
}

/// An in-process engine on a memory database after `sql` ran (tests).
#[cfg(test)]
pub fn memory_db(sql: &str) -> Db {
	use stencil_db::sqlite::conn::{OpenOptions, Source as LogSource, Target};
	let db = Db::spawn(stencil_thread::Wake::Noop);
	db.submit(Op::Open {
		target:  Target::Memory,
		options: OpenOptions::default(),
		quotes:  Quotes::default(),
		project: None,
	});
	if !sql.is_empty() {
		db.submit(Op::ExecClean { sql: sql.to_owned(), source: LogSource::User });
	}
	db.settle();
	for (_, event) in db.drain() {
		if let ops::Event::Done(reply) = event {
			match *reply {
				Reply::Opened(Err(why)) => panic!("cannot open: {why}"),
				Reply::Landed(ops::Landed { result: Err(why), .. }) => panic!("{sql}: {why}"),
				_ => {},
			}
		}
	}
	db
}

#[cfg(all(test, desktop))]
mod host_tests {
	use std::{path::Path, time::Duration};

	use super::Phase;
	use crate::{
		daemon::{client::Client, wire},
		session::{Session, file::Where},
		settings::Settings,
		view::Tern,
	};

	/// A daemon serving in `dir` (another host to the window), and a
	/// window connection to it.
	fn host_daemon(dir: &Path) -> (Client, crate::daemon::client::Welcome) {
		let socket = crate::daemon::private_socket(dir);
		let path = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&path))
			.expect("daemon thread");
		let deadline = web_time::Instant::now() + Duration::from_secs(5);
		loop {
			match Client::connect_to(&socket) {
				Ok(attached) => break attached,
				Err(error) => {
					assert!(web_time::Instant::now() < deadline, "no daemon: {error}");
					std::thread::sleep(Duration::from_millis(5));
				},
			}
		}
	}

	/// Polls `app` until `done` holds.
	fn until(app: &mut Tern, what: &str, done: impl Fn(&Tern) -> bool) {
		let deadline = web_time::Instant::now() + Duration::from_secs(20);
		while !done(app) {
			assert!(web_time::Instant::now() < deadline, "gave up waiting for {what}");
			app.poll();
			app.render();
			std::thread::sleep(Duration::from_millis(5));
		}
	}

	/// A project on another host opens through the block's document (its
	/// database taken from it, then opened by the host's engine) and saves
	/// back through it: the file on the host holds what the block wrote.
	#[test]
	fn a_project_on_another_host_round_trips_through_block_documents() {
		use stencil_db::sqlite::{
			conn::{OpenOptions, Target},
			ident::Quotes,
			ops::{Engine as _, Op},
			project::{self as sqbpro, Project},
		};

		let dir = tempfile::tempdir().expect("tmp");
		let root = dir.path().canonicalize().expect("canonical");
		let db = root.join("data.db");
		let made = stencil_db::sqlite::Db::spawn(stencil_thread::Wake::Noop);
		made.submit(Op::Open {
			target:  Target::Create(db.clone()),
			options: OpenOptions::default(),
			quotes:  Quotes::Double,
			project: None,
		});
		made.settle();
		drop(made);
		let file = root.join("data.sqbpro");
		let project = Project { db: Some(db.clone()), ..Project::default() };
		std::fs::write(&file, sqbpro::write(&project, &file, |_| None)).expect("the project");

		let (client, welcome) = host_daemon(dir.path());
		let mut app = Tern::new(Session::new(Settings::default(), dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.session.set_wake(stencil_thread::Wake::Noop);
		let host = app
			.session
			.attach_client("box", client, welcome)
			.expect("the host attaches");
		app.session.switch_host(host);
		let id = super::open_path(&mut app, &file, false, Where::Default).expect("the block opens");
		app.render();
		until(&mut app, "the project's database to open", |app| {
			app.stage.sqlite(id).is_some_and(super::SqliteView::is_open)
		});
		let block = super::block_of(&app.session, id).expect("the block");
		assert_eq!(block.target.path(), Some(db.as_path()), "the project named the database");
		let view = app.stage.sqlite(id).expect("the view");
		assert!(view.hosted.is_some(), "the host's engine runs it");
		// The open took the project it applied ([`SqliteView::project`]);
		// the block keeps its file.
		assert_eq!(block.project_file.as_ref(), Some(&file), "the block knows its project file");

		// Saving writes through the block's document on the host.
		std::fs::remove_file(&file).expect("the old project goes");
		super::project::save_to(&mut app, id, &file, false);
		// The engine builds the XML first (a tools job), then the block's
		// document writes it; the open's read already set `project_disk`.
		until(&mut app, "the project to save", |app| {
			app.stage.sqlite(id).is_some_and(|v| {
				!v.structure.tools.busy() && v.project_io.is_none() && v.project_disk.is_some()
			})
		});
		let written = std::fs::read_to_string(&file).expect("the project was written on the host");
		let head = sqbpro::head(&written, &file).expect("a project");
		assert_eq!(head.db, db);
		let view = app.stage.sqlite(id).expect("the view");
		assert_eq!(view.project_disk.as_ref().map(|(_, xml)| xml.as_str()), Some(written.as_str()));
		assert_eq!(
			super::block_of(&app.session, id).and_then(|b| b.project_file.clone()),
			Some(file.clone())
		);
		assert!(!super::project::modified(&app, id), "the file holds what the block saved");
	}

	/// A database on a host whose daemon predates SQLite sessions shows the
	/// too-old card and gets no engine.
	#[test]
	fn a_database_on_a_host_too_old_for_sqlite_shows_the_too_old_card() {
		let dir = tempfile::tempdir().expect("tmp");
		let (client, welcome) = host_daemon(dir.path());
		client.pretend_level(wire::SQLITE_LEVEL - 1);
		let mut app = Tern::new(Session::new(Settings::default(), dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let host = app
			.session
			.attach_client("box", client, welcome)
			.expect("the host attaches");
		app.session.switch_host(host);
		let id = super::open_path(&mut app, Path::new("/srv/data/a.db"), false, Where::Default)
			.expect("the block opens");
		app.render();
		let name = app
			.session
			.host(host)
			.map(|h| h.name.clone())
			.expect("the host");
		let view = app.stage.sqlite(id).expect("the view mounts");
		assert!(view.db.is_none(), "no engine on a host that can't run one");
		let Phase::Unhosted(title, detail) = &view.phase else {
			panic!("no too-old card");
		};
		assert_eq!(
			title,
			&stencil_i18n::tr!("sqlite.database.name_runs_an_older_tern", name = &name),
		);
		assert!(detail.ends_with("to open databases there."), "{detail}");
	}
}

#[cfg(test)]
mod read_tests;
