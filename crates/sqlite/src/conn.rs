//! One SQLite connection and everything DB Browser for SQLite does through
//! it (its `DBBrowserDB`).
//!
//! Opening (a file, a new file, in memory,
//! read-only), the schema it reads back after every structure change,
//! attaching, the savepoints every edit happens in (Write Changes = release
//! them all, Revert Changes = roll them all back, Undo = back to the last
//! undo point), pragmas with DB4S's special cases, record edits, table
//! creation and renaming, extensions, the `REGEXP`, composite-key and
//! collation helpers it registers, paged reads, and the log of every
//! statement it runs.
//!
//! Every method is synchronous; the UI calls them on the worker through
//! [`crate::Db::call`]. DB4S's "the database is busy: abort the other
//! operation?" prompt becomes the worker's queue plus
//! [`crate::Db::interrupt`].

use std::{
	cmp::Ordering,
	collections::HashMap,
	path::{Path, PathBuf},
	sync::{
		Arc, LazyLock,
		atomic::{AtomicU32, Ordering as AtomicOrdering},
	},
	time::{SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;
use rusqlite::{OpenFlags, functions::FunctionFlags};
use serde::{Deserialize, Serialize};

use crate::{
	Class, Error, ObjectId, Result, Value, ident, lexer,
	query::{self, MAKE_SINGLE_VALUE},
	schema::{Create, Field, MasterRow, Schema, Table},
};

/// Who issued a logged statement (the SQL Log's two sources).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
	/// The user's own SQL (Execute SQL, filters they typed).
	User,
	/// SQL the application generated (browsing, edits, schema reads).
	App,
}

/// One logged statement.
#[derive(Clone, Debug)]
pub struct Entry {
	/// Who issued it.
	pub source: Source,
	/// The statement as run (bound values expanded).
	pub sql:    String,
}

/// Every statement a connection ran, shared between the worker and the UI.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<LogInner>>);

#[derive(Default)]
struct LogInner {
	entries: Vec<Entry>,
	/// Bumped on every change, so views redraw only when it moved.
	seq:     u64,
}

impl Log {
	/// Appends a statement, trimmed like DB4S's `logSQL`.
	pub fn push(&self, source: Source, sql: impl Into<String>) {
		let sql = sql.into();
		let trimmed = sql.trim();
		let sql = if trimmed.len() == sql.len() {
			sql
		} else {
			trimmed.to_owned()
		};
		let mut log = self.0.lock();
		log.entries.push(Entry { source, sql });
		log.seq += 1;
	}

	/// Forgets the statements from `source` (the log's Clear).
	pub fn clear(&self, source: Source) {
		let mut log = self.0.lock();
		log.entries.retain(|e| e.source != source);
		log.seq += 1;
	}

	/// The change counter: equal counters, equal logs.
	pub fn seq(&self) -> u64 {
		self.0.lock().seq
	}

	/// The statements from `source`, oldest first.
	pub fn entries(&self, source: Source) -> Vec<Entry> {
		self
			.0
			.lock()
			.entries
			.iter()
			.filter(|e| e.source == source)
			.cloned()
			.collect()
	}
}

/// The savepoint every edit sets once (unique) until Write or Revert
/// (DB4S's default savepoint name).
pub const RESTOREPOINT: &str = "RESTOREPOINT";

/// The non-unique savepoint set before every single write, so Undo rolls
/// back only the last one (DB4S `setUndoSavepoint`).
pub const UNDOPOINT: &str = "UNDOPOINT";

/// The values the Edit Pragmas journal-mode choice offers, in order
/// (DB4S `journalModeValues`).
pub const JOURNAL_MODES: [&str; 6] = ["DELETE", "TRUNCATE", "PERSIST", "MEMORY", "WAL", "OFF"];

/// The values the Edit Pragmas locking-mode choice offers, in order
/// (DB4S `lockingModeValues`).
pub const LOCKING_MODES: [&str; 2] = ["NORMAL", "EXCLUSIVE"];

/// What to open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
	/// An existing database file. A file (or its directory) that is not
	/// writable opens read-only whatever `read_only` says.
	File {
		/// The file.
		path:      PathBuf,
		/// Open read-only (DB4S Open Database Read Only).
		read_only: bool,
	},
	/// A new database file (DB4S New Database): written with a valid header
	/// in the default encoding, then opened like [`Target::File`].
	Create(PathBuf),
	/// A temporary database in memory (DB4S New In-Memory Database); never
	/// read-only, lost on close.
	Memory,
}

impl Target {
	/// `path`, writable.
	pub fn file(path: impl Into<PathBuf>) -> Self {
		Self::File { path: path.into(), read_only: false }
	}
}

/// The text encoding new databases get (DB4S `db/defaultencoding`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NewEncoding {
	/// UTF-8 (the default).
	#[default]
	Utf8,
	/// UTF-16 in the machine's byte order.
	Utf16,
	/// UTF-16 little endian.
	Utf16le,
	/// UTF-16 big endian.
	Utf16be,
}

impl NewEncoding {
	/// Every choice, in the order the preference lists them.
	pub const ALL: [Self; 4] = [Self::Utf8, Self::Utf16, Self::Utf16le, Self::Utf16be];

	/// The name `PRAGMA encoding` takes and shows.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Utf8 => "UTF-8",
			Self::Utf16 => "UTF-16",
			Self::Utf16le => "UTF-16le",
			Self::Utf16be => "UTF-16be",
		}
	}
}

/// What happens when a statement needs a collation SQLite doesn't know
/// (DB4S asks "Collation needed! Proceed?" and then registers a
/// byte-comparing stand-in).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Collations {
	/// Register the stand-in and remember its name
	/// ([`Conn::auto_collations`]) so the UI can warn once.
	#[default]
	Fallback,
	/// Leave it missing: the statement fails with SQLite's
	/// "no such collation sequence".
	Refuse,
}

/// The DB4S preferences that shape a connection; [`Default`] is DB4S's
/// defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOptions {
	/// `PRAGMA foreign_keys` at open (`db/foreignkeys`, on).
	pub foreign_keys:            bool,
	/// Register the `REGEXP` function (`extensions/disableregex` off).
	pub regex:                   bool,
	/// Let SQL call `load_extension()` (`extensions/enable_load_extension`,
	/// off).
	pub load_extension_from_sql: bool,
	/// Extension libraries loaded at open (`extensions/list` plus the
	/// enabled `extensions/builtin` ones).
	pub extensions:              Vec<PathBuf>,
	/// SQL run after opening a writable database (`db/defaultsqltext`).
	pub startup_sql:             String,
	/// The encoding of databases created through [`Target::Create`].
	pub encoding:                NewEncoding,
	/// Unknown collations: stand in or refuse.
	pub collations:              Collations,
}

impl Default for OpenOptions {
	fn default() -> Self {
		Self {
			foreign_keys:            true,
			regex:                   true,
			load_extension_from_sql: false,
			extensions:              Vec::new(),
			startup_sql:             String::new(),
			encoding:                NewEncoding::Utf8,
			collations:              Collations::Fallback,
		}
	}
}

/// What went wrong while opening without stopping it (DB4S shows each as
/// a warning and keeps the database open).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenReport {
	/// Extensions that failed to load, with SQLite's message.
	pub extension_errors:  Vec<(PathBuf, String)>,
	/// The startup SQL's error, if it failed.
	pub startup_sql_error: Option<String>,
}

/// Rows a query returned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
	/// The result column names.
	pub columns:   Vec<String>,
	/// Each column's declared type when it comes straight from a table
	/// column.
	pub decltypes: Vec<Option<String>>,
	/// The rows, each as wide as `columns`.
	pub rows:      Vec<Vec<Value>>,
}

/// A schema object's kind, for [`Conn::drop_object`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ObjectKind {
	/// `TABLE`.
	Table,
	/// `VIEW`.
	View,
	/// `INDEX`.
	Index,
	/// `TRIGGER`.
	Trigger,
}

impl ObjectKind {
	/// The keyword in `CREATE`/`DROP` statements.
	pub const fn keyword(self) -> &'static str {
		match self {
			Self::Table => "TABLE",
			Self::View => "VIEW",
			Self::Index => "INDEX",
			Self::Trigger => "TRIGGER",
		}
	}
}

/// How the grid stores an edited cell: the column's DB4S type (the
/// field's DB4S affinity for a table, the first row's value class for a
/// query result) and whether it is an integer primary-key column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditColumn {
	/// [`Class::Integer`] or [`Class::Real`] store numeric text as numbers;
	/// anything else stores text.
	pub class:      Class,
	/// An integer column in the primary key: an empty edit becomes `0`
	/// (SQLite would refuse it with "datatype mismatch").
	pub integer_pk: bool,
}

impl EditColumn {
	/// The column `field` of `table` as DB4S's `SqliteTableModel` types it
	/// (`Field::affinity`: integer, text, blob or float by DB4S's type-name
	/// lists, blob otherwise).
	pub fn of(table: &Table, field: &Field) -> Self {
		let class = if field.is_integer() {
			Class::Integer
		} else if field.is_text() {
			Class::Text
		} else if field.is_blob() {
			Class::Blob
		} else if field.is_real() || field.is_numeric() {
			Class::Real
		} else {
			Class::Blob
		};
		let integer_pk = field.is_integer()
			&& table
				.primary_key_columns()
				.iter()
				.any(|c| !c.is_expr && c.name_or_expr == field.name);
		Self { class, integer_pk }
	}
}

/// The value an in-place edit stores (DB4S `setTypedData`, non-blob).
///
/// An empty edit of an integer primary-key column is `0`; numeric text in
/// an integer or float column becomes that number; everything else is
/// text. Setting `NULL` or a blob bypasses this.
pub fn coerce_edit(text: &str, column: EditColumn) -> Value {
	let text = if text.is_empty() && column.integer_pk {
		"0"
	} else {
		text
	};
	match column.class {
		Class::Integer => match text.trim().parse::<i64>() {
			Ok(i) => Value::Integer(i),
			Err(_) => Value::Text(text.to_owned()),
		},
		Class::Real => match text.trim().parse::<f64>() {
			Ok(f) => Value::Real(f),
			Err(_) => Value::Text(text.to_owned()),
		},
		_ => Value::Text(text.to_owned()),
	}
}

/// A savepoint name nobody else uses: `db4s_<identifier>_<nanoseconds>`
/// (DB4S `generateSavepointName`), for imports, dialogs and table rebuilds
/// that need their own point to revert to.
pub fn generate_savepoint_name(identifier: &str) -> String {
	let nanos = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or(0, |d| d.as_nanos());
	format!("db4s_{identifier}_{nanos}")
}

/// The schema alias DB4S proposes when attaching `path`: the file name up
/// to its first dot (`QFileInfo::baseName`).
pub fn default_alias(path: &Path) -> String {
	let name = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	match name.split_once('.') {
		Some((base, _)) => base.to_owned(),
		None => name,
	}
}

/// Collations SQLite has built in and asks for anyway; DB4S never stands
/// in for them.
const BUILTIN_COLLATIONS: [&str; 3] = ["BINARY", "NOCASE", "RTRIM"];

/// Per-connection state the collation-needed callback reaches (SQLite's
/// callback is a plain function, so it finds its connection by handle).
struct Needed {
	/// Stand in or refuse.
	policy:  Collations,
	/// Names stood in for so far.
	created: Vec<String>,
	/// The connection's log, where each stand-in is noted.
	log:     Log,
}

/// [`Needed`] by connection handle address.
static NEEDED: LazyLock<Mutex<HashMap<usize, Needed>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));

/// The key [`NEEDED`] files a connection under.
fn handle_key(db: &rusqlite::Connection) -> usize {
	// SAFETY: only the pointer's address is read, never dereferenced.
	let handle = unsafe { db.handle() };
	handle.addr()
}

/// DB4S's stand-in collation (`collCompare`): shorter sorts first, equal
/// lengths compare bytes.
fn fallback_compare(a: &str, b: &str) -> Ordering {
	a.len()
		.cmp(&b.len())
		.then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

/// Registers the stand-in for `name` when the connection's policy allows.
fn stand_in(db: &rusqlite::Connection, name: &str) -> rusqlite::Result<()> {
	if BUILTIN_COLLATIONS
		.iter()
		.any(|b| b.eq_ignore_ascii_case(name))
	{
		return Ok(());
	}
	let mut needed = NEEDED.lock();
	let Some(entry) = needed.get_mut(&handle_key(db)) else {
		return Ok(());
	};
	if entry.policy == Collations::Refuse
		|| entry.created.iter().any(|c| c.eq_ignore_ascii_case(name))
	{
		return Ok(());
	}
	db.create_collation(name, fallback_compare)?;
	entry.created.push(name.to_owned());
	entry.log.push(
		Source::App,
		format!(
			"-- Collation '{name}' is not available; using a byte-comparing stand-in. Create a \
			 backup before writing."
		),
	);
	Ok(())
}

/// SQLite's collation-needed callback.
fn collation_needed(db: &rusqlite::Connection, name: &str) -> rusqlite::Result<()> {
	stand_in(db, name)
}

/// The `UTF16` collation: compares UTF-16 code units (DB4S
/// `sqlite_compare_utf16`, `QString::compare`).
fn compare_utf16(a: &str, b: &str) -> Ordering {
	a.encode_utf16().cmp(b.encode_utf16())
}

/// The `UTF16CI` collation: [`compare_utf16`] after case folding.
fn compare_utf16_ci(a: &str, b: &str) -> Ordering {
	let fold = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
	compare_utf16(&fold(a), &fold(b))
}

/// The error a user function reports to SQLite.
#[derive(Debug)]
struct FunctionError(&'static str);

impl std::fmt::Display for FunctionError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(self.0)
	}
}

impl std::error::Error for FunctionError {}

/// How many compiled patterns `REGEXP` keeps across statements (DB4S
/// caches the last 50).
const REGEX_CACHE: usize = 50;

/// Registers `REGEXP(pattern, text)` (Unicode-aware; an invalid pattern
/// fails with DB4S's "invalid operand"; `NULL` reads as empty text).
fn register_regexp(db: &rusqlite::Connection) -> rusqlite::Result<()> {
	let cache: Mutex<Vec<(String, Arc<regex::Regex>)>> = Mutex::new(Vec::with_capacity(REGEX_CACHE));
	db.create_scalar_function(
		"REGEXP",
		2,
		FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
		move |ctx| {
			let pattern = Value::from_ref(ctx.get_raw(0), None).text().into_owned();
			let regex = {
				let mut cache = cache.lock();
				if let Some(at) = cache.iter().position(|(p, _)| *p == pattern) {
					Arc::clone(&cache[at].1)
				} else {
					let compiled = Arc::new(regex::Regex::new(&pattern).map_err(|_| {
						rusqlite::Error::UserFunctionError(Box::new(FunctionError("invalid operand")))
					})?);
					if cache.len() == REGEX_CACHE {
						cache.remove(0);
					}
					cache.push((pattern, Arc::clone(&compiled)));
					compiled
				}
			};
			let text = Value::from_ref(ctx.get_raw(1), None);
			Ok(regex.is_match(&text.text()))
		},
	)
}

/// Registers [`MAKE_SINGLE_VALUE`]: every argument as
/// `<byte length>:<text>`, concatenated ([`query::rowid_value`]).
fn register_make_single_value(db: &rusqlite::Connection) -> rusqlite::Result<()> {
	db.create_scalar_function(
		MAKE_SINGLE_VALUE,
		-1,
		FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
		|ctx| {
			let values: Vec<Value> = (0..ctx.len())
				.map(|i| Value::from_ref(ctx.get_raw(i), None))
				.collect();
			Ok(query::rowid_value(&values))
		},
	)
}

/// Reads up to `take` rows of `stmt` after skipping `skip`.
fn read_rows(
	stmt: &mut rusqlite::Statement<'_>,
	skip: u64,
	take: Option<u64>,
	encoding: Option<&'static encoding_rs::Encoding>,
) -> Result<Rows> {
	let columns: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
	let decltypes = stmt
		.columns()
		.iter()
		.map(|c| c.decl_type().map(str::to_owned))
		.collect();
	let width = columns.len();
	let mut out = Rows { columns, decltypes, rows: Vec::new() };
	let mut rows = stmt.raw_query();
	let mut index = 0u64;
	while let Some(row) = rows.next()? {
		if index >= skip {
			if take.is_some_and(|take| index - skip >= take) {
				break;
			}
			let mut cells = Vec::with_capacity(width);
			for i in 0..width {
				cells.push(Value::from_ref(row.get_ref(i)?, encoding));
			}
			out.rows.push(cells);
		}
		index += 1;
	}
	Ok(out)
}

/// Whether `sql` starts (after whitespace and comments) with a statement
/// that changes the schema, so DB4S's `executeSQL` reloads it.
fn changes_structure(sql: &str) -> bool {
	matches!(lexer::first_keyword(sql).as_deref(), Some("ALTER" | "CREATE" | "DROP" | "ROLLBACK"))
}

/// A table name in `schema` nobody uses: `sqlb_temp_table_<n>` (DB4S
/// `generateTemporaryTableName`).
fn temporary_table_name(schema: &Schema, in_schema: &str) -> String {
	static COUNTER: AtomicU32 = AtomicU32::new(0);
	loop {
		let name = format!("sqlb_temp_table_{}", COUNTER.fetch_add(1, AtomicOrdering::Relaxed) + 1);
		if schema
			.relation(&ObjectId::new(in_schema, name.as_str()))
			.is_none()
		{
			return name;
		}
	}
}

/// One connection (or none open yet).
pub struct Conn {
	/// The open database.
	db: Option<rusqlite::Connection>,
	/// What ran through it.
	log: Log,
	/// The open file; `None` in memory or closed.
	path: Option<PathBuf>,
	/// Opened read-only (asked for, or the file or its directory is not
	/// writable).
	read_only: bool,
	/// The savepoints set and not yet released, oldest first (DB4S
	/// `savepointList`); non-empty = unsaved changes.
	savepoints: Vec<String>,
	/// The schema as last read.
	schema: Schema,
	/// Whether SQL may call `load_extension()` (restored after
	/// [`Conn::load_extension`]).
	load_extension_from_sql: bool,
}

impl Conn {
	/// No database open yet.
	pub fn new() -> Self {
		Self {
			db: None,
			log: Log::default(),
			path: None,
			read_only: false,
			savepoints: Vec::new(),
			schema: Schema::new(),
			load_extension_from_sql: false,
		}
	}

	/// The statement log.
	pub const fn log(&self) -> &Log {
		&self.log
	}

	/// The raw connection, for the engine's own modules.
	pub(crate) fn raw(&self) -> Result<&rusqlite::Connection> {
		self.db.as_ref().ok_or(Error::Closed)
	}

	/// What interrupts the open database's running statement.
	pub fn interrupt_handle(&self) -> Option<rusqlite::InterruptHandle> {
		self
			.db
			.as_ref()
			.map(rusqlite::Connection::get_interrupt_handle)
	}

	// ── open / close ────────────────────────────────────────────────

	/// Opens `target` (DB4S `open`/`create`), closing what was open first
	/// without committing it (decide Write or Revert before). Registers the
	/// UTF16/UTF16CI collations, the collation stand-in, `REGEXP` (unless
	/// disabled) and [`MAKE_SINGLE_VALUE`], sets `foreign_keys`, loads the
	/// extensions, runs the startup SQL on writable databases and reads the
	/// schema. Extension and startup-SQL failures don't stop it; they come
	/// back in the report.
	pub fn open(&mut self, target: Target, options: &OpenOptions) -> Result<OpenReport> {
		self.close()?;
		let flags = OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
		let (db, path, read_only) = match target {
			Target::Memory => (rusqlite::Connection::open_in_memory()?, None, false),
			Target::Create(path) => {
				create_file(&path, options.encoding, &self.log)?;
				let db = rusqlite::Connection::open_with_flags(
					&path,
					flags | OpenFlags::SQLITE_OPEN_READ_WRITE,
				)?;
				let read_only = db.is_readonly("main")? || !dir_writable(&path);
				(db, Some(path), read_only)
			},
			Target::File { path, read_only } => {
				let mode = if read_only {
					OpenFlags::SQLITE_OPEN_READ_ONLY
				} else {
					OpenFlags::SQLITE_OPEN_READ_WRITE
				};
				let db = rusqlite::Connection::open_with_flags(&path, flags | mode)?;
				let read_only = read_only || db.is_readonly("main")? || !dir_writable(&path);
				(db, Some(path), read_only)
			},
		};
		db.create_collation("UTF16", compare_utf16)?;
		db.create_collation("UTF16CI", compare_utf16_ci)?;
		NEEDED.lock().insert(handle_key(&db), Needed {
			policy:  options.collations,
			created: Vec::new(),
			log:     self.log.clone(),
		});
		db.collation_needed(collation_needed)?;
		self.db = Some(db);
		self.path = path;
		self.read_only = read_only;
		self.savepoints.clear();
		self.load_extension_from_sql = options.load_extension_from_sql;
		match self.setup(options) {
			Ok(report) => Ok(report),
			Err(error) => {
				let _ = self.close();
				Err(error)
			},
		}
	}

	/// The part of [`Conn::open`] after the file is open.
	fn setup(&mut self, options: &OpenOptions) -> Result<OpenReport> {
		self.set_pragma("main", "foreign_keys", if options.foreign_keys { "1" } else { "0" })?;
		let db = self.raw()?;
		if options.regex {
			register_regexp(db)?;
		}
		register_make_single_value(db)?;
		let mut report = OpenReport::default();
		self.set_load_extension_enabled(options.load_extension_from_sql)?;
		for path in &options.extensions {
			if let Err(error) = self.load_extension(path, None) {
				report
					.extension_errors
					.push((path.clone(), error.to_string()));
			}
		}
		if !self.read_only
			&& !options.startup_sql.trim().is_empty()
			&& let Err(error) =
				crate::run::batch(self, &options.startup_sql, crate::run::Batch::Clean, &mut |_| true)
		{
			report.startup_sql_error = Some(error.to_string());
		}
		self.reload_schema()?;
		Ok(report)
	}

	/// Closes the database (DB4S `close` after its Save/Discard question):
	/// nothing is committed here; open savepoints are rolled back by
	/// SQLite. Call [`Conn::release_all`] or [`Conn::revert_all`] first.
	pub fn close(&mut self) -> Result<()> {
		if let Some(db) = self.db.take() {
			NEEDED.lock().remove(&handle_key(&db));
			if let Err((_, error)) = db.close() {
				self.log.push(
					Source::App,
					format!("-- Database didn't close correctly, probably still busy: {error}"),
				);
			}
		}
		self.path = None;
		self.read_only = false;
		self.savepoints.clear();
		self.schema = Schema::new();
		Ok(())
	}

	/// Whether a database is open.
	pub const fn is_open(&self) -> bool {
		self.db.is_some()
	}

	/// The open file; `None` for an in-memory database or when closed.
	pub fn path(&self) -> Option<&Path> {
		self.path.as_deref()
	}

	/// Whether the open database lives in memory.
	pub const fn is_memory(&self) -> bool {
		self.db.is_some() && self.path.is_none()
	}

	/// Whether the open database is read-only (the header chip; edits are
	/// refused).
	pub const fn read_only(&self) -> bool {
		self.read_only
	}

	/// The main database's text encoding (`PRAGMA encoding`: `UTF-8`,
	/// `UTF-16le`, `UTF-16be`), shown next to the file name.
	pub fn encoding(&self) -> Result<String> {
		Ok(self.pragma("main", "encoding")?.text().into_owned())
	}

	/// The collations the stand-in was registered for since opening, so
	/// the UI can tell the user once.
	pub fn auto_collations(&self) -> Vec<String> {
		let Ok(db) = self.raw() else {
			return Vec::new();
		};
		NEEDED
			.lock()
			.get(&handle_key(db))
			.map(|n| n.created.clone())
			.unwrap_or_default()
	}

	// ── schema ──────────────────────────────────────────────────────

	/// The schema as last read (all databases: `main`, `temp`, attached).
	pub const fn schema(&self) -> &Schema {
		&self.schema
	}

	/// Reads the schema again (DB4S `updateSchema`): `PRAGMA database_list`,
	/// each database's `sqlite_master` (`sqlite_temp_master` for `temp`),
	/// and `PRAGMA table_info` for views, virtual and unparsable tables.
	/// Collations the schema names that SQLite lacks get the stand-in now
	/// (the collation-needed callback misses UTF-16 databases).
	pub fn reload_schema(&mut self) -> Result<()> {
		let mut schema = Schema::new();
		for (name, _) in self.databases()? {
			schema.add_schema(&name);
			let sql = if name == "temp" {
				String::from("SELECT type,name,sql,tbl_name FROM sqlite_temp_master;")
			} else {
				format!("SELECT type,name,sql,tbl_name FROM {}.sqlite_master;", ident::quote(&name))
			};
			self.log.push(Source::App, sql.as_str());
			let db = self.raw()?;
			let mut stmt = db.prepare(&sql)?;
			let mut rows = stmt.query([])?;
			while let Some(row) = rows.next()? {
				schema.insert(MasterRow {
					schema: name.clone(),
					kind:   row.get(0)?,
					name:   row.get(1)?,
					sql:    row.get(2)?,
					table:  row.get(3)?,
				});
			}
		}
		schema.fill_columns(|id| self.column_info(id).unwrap_or_default());
		self.schema = schema;
		self.stand_in_schema_collations()
	}

	/// Registers the stand-in for collations the schema uses that SQLite
	/// doesn't have (`PRAGMA collation_list`).
	fn stand_in_schema_collations(&self) -> Result<()> {
		let db = self.raw()?;
		let mut used: Vec<String> = Vec::new();
		for objects in self.schema.schemata.values() {
			for table in objects.tables.values() {
				used.extend(
					table
						.fields
						.iter()
						.filter_map(|f| f.collation().map(str::to_owned)),
				);
			}
			for index in objects.indices.values() {
				used.extend(index.columns.iter().filter_map(|c| c.collate.clone()));
			}
		}
		if used.is_empty() {
			return Ok(());
		}
		let mut stmt = db.prepare("PRAGMA collation_list;")?;
		let known: Vec<String> = stmt
			.query_map([], |row| row.get::<_, String>(1))?
			.collect::<rusqlite::Result<_>>()?;
		for name in used {
			let name = lexer::unquote(&name).into_owned();
			if !known.iter().any(|k| k.eq_ignore_ascii_case(&name)) {
				stand_in(db, &name)?;
			}
		}
		Ok(())
	}

	/// A relation's columns as SQLite reports them (DB4S
	/// `queryColumnInformation`): `(name, type)` from `PRAGMA table_info`.
	pub fn column_info(&self, id: &ObjectId) -> Result<Vec<(String, String)>> {
		let schema = if id.schema.is_empty() {
			"main"
		} else {
			id.schema.as_str()
		};
		let sql = format!("PRAGMA {}.TABLE_INFO({});", ident::quote(schema), ident::quote(&id.name));
		self.log.push(Source::App, sql.as_str());
		let db = self.raw()?;
		let mut stmt = db.prepare(&sql)?;
		let columns = stmt
			.query_map([], |row| {
				let name: Option<String> = row.get(1)?;
				let ty: Option<String> = row.get(2)?;
				Ok((name.unwrap_or_default(), ty.unwrap_or_default()))
			})?
			.collect::<rusqlite::Result<_>>()?;
		Ok(columns)
	}

	/// The open databases `(alias, file)` from `PRAGMA database_list`:
	/// `main`, `temp` and every attached one (empty file in memory).
	pub fn databases(&self) -> Result<Vec<(String, String)>> {
		let sql = "PRAGMA database_list;";
		self.log.push(Source::App, sql);
		let db = self.raw()?;
		let mut stmt = db.prepare(sql)?;
		let list = stmt
			.query_map([], |row| {
				let file: Option<String> = row.get(2)?;
				Ok((row.get::<_, String>(1)?, file.unwrap_or_default()))
			})?
			.collect::<rusqlite::Result<_>>()?;
		Ok(list)
	}

	/// Attaches the database file `path` as `alias` (DB4S `attach`; the UI
	/// proposes [`default_alias`]) and rereads the schema. SQLite refuses
	/// it inside a transaction: offer Write Changes first while dirty.
	pub fn attach(&mut self, path: &Path, alias: &str) -> Result<()> {
		let sql =
			format!("ATTACH {} AS {}", ident::string(&path.to_string_lossy()), ident::quote(alias));
		self.execute_clean(&sql, Source::App)?;
		self.reload_schema()
	}

	/// Detaches the database attached as `alias` (DB4S `detach`) and
	/// rereads the schema.
	pub fn detach(&mut self, alias: &str) -> Result<()> {
		let sql = format!("DETACH {};", ident::quote(alias));
		self.execute_clean(&sql, Source::App)?;
		self.reload_schema()
	}

	// ── statements ──────────────────────────────────────────────────

	/// Runs `sql` (one or more statements) and logs it, nothing more: no
	/// savepoint, no schema reload (DB4S `executeSQL` under
	/// `NoStructureUpdateChecks` with `dirtyDB` off).
	pub(crate) fn exec(&self, sql: &str, source: Source) -> Result<()> {
		self.log.push(source, sql);
		self.raw()?.execute_batch(sql)?;
		Ok(())
	}

	/// Runs `sql` as an edit (DB4S `executeSQL` with `dirtyDB`): sets the
	/// [`RESTOREPOINT`] savepoint first (on writable databases), logs it,
	/// and rereads the schema after `ALTER`/`CREATE`/`DROP`/`ROLLBACK`.
	pub fn execute(&mut self, sql: &str, source: Source) -> Result<()> {
		if !self.read_only {
			self.set_savepoint(RESTOREPOINT)?;
		}
		self.execute_clean(sql, source)
	}

	/// Runs `sql` without a savepoint (DB4S `executeSQL` with `dirtyDB`
	/// off: statements that must not run in a transaction, or that change
	/// nothing worth reverting); logs it and rereads the schema after
	/// structure changes.
	pub fn execute_clean(&mut self, sql: &str, source: Source) -> Result<()> {
		self.exec(sql, source)?;
		self.sync_transaction();
		if changes_structure(sql) {
			self.reload_schema()?;
		}
		Ok(())
	}

	/// The first column of the first row `sql` returns, `NULL` when it
	/// returns none (DB4S `querySingleValueFromDb`).
	pub fn query_value(&self, sql: &str) -> Result<Value> {
		self.log.push(Source::App, sql);
		let db = self.raw()?;
		let mut stmt = db.prepare(sql)?;
		let mut rows = stmt.raw_query();
		match rows.next()? {
			Some(row) if row.as_ref().column_count() > 0 => Ok(Value::from_ref(row.get_ref(0)?, None)),
			_ => Ok(Value::Null),
		}
	}

	/// One page of what `sql` returns (DB4S `RowLoader::process`): `limit`
	/// rows from row `offset`, text decoded through `encoding` when given.
	/// `SELECT`s get `LIMIT … OFFSET …` appended; `PRAGMA`, `EXPLAIN`,
	/// `INSERT`/`UPDATE`/`DELETE`, and queries with their own `LIMIT` or a
	/// compound operator run as written and are paged here.
	pub fn fetch(
		&self,
		sql: &str,
		offset: u64,
		limit: u64,
		encoding: Option<&'static encoding_rs::Encoding>,
	) -> Result<Rows> {
		let paged_in_sql = lexer::is_select_like(sql) && !lexer::has_limit_or_compound(sql);
		let sql = lexer::paged(sql, limit, offset);
		self.log.push(Source::App, sql.as_str());
		let db = self.raw()?;
		let mut stmt = db.prepare(&sql)?;
		if paged_in_sql {
			read_rows(&mut stmt, 0, None, encoding)
		} else {
			read_rows(&mut stmt, offset, Some(limit), encoding)
		}
	}

	/// Every row of `sql` (exports, small queries).
	pub fn fetch_all(
		&self,
		sql: &str,
		encoding: Option<&'static encoding_rs::Encoding>,
	) -> Result<Rows> {
		self.log.push(Source::App, sql);
		let db = self.raw()?;
		let mut stmt = db.prepare(sql)?;
		read_rows(&mut stmt, 0, None, encoding)
	}

	/// How many rows `sql` returns (DB4S `RowLoader::countRows`):
	/// `SELECT COUNT(*) FROM (sql)`, or stepping through `PRAGMA` and
	/// `EXPLAIN` results, which `COUNT` can't wrap.
	pub fn count(&self, sql: &str) -> Result<u64> {
		let db = self.raw()?;
		if matches!(lexer::first_keyword(sql).as_deref(), Some("PRAGMA" | "EXPLAIN")) {
			self.log.push(Source::App, sql);
			let mut stmt = db.prepare(sql)?;
			let mut rows = stmt.raw_query();
			let mut count = 0u64;
			while rows.next()?.is_some() {
				count += 1;
			}
			return Ok(count);
		}
		let count_sql = format!("SELECT COUNT(*) FROM ({}\n);", lexer::trim_trailing_semicolons(sql));
		self.log.push(Source::App, count_sql.as_str());
		let count: i64 = db.query_row(&count_sql, [], |row| row.get(0))?;
		Ok(u64::try_from(count).unwrap_or(0))
	}

	// ── savepoints ──────────────────────────────────────────────────

	/// Whether there are unsaved changes (savepoints set and not released;
	/// DB4S `getDirty`): enables Write, Revert and Undo.
	pub const fn dirty(&self) -> bool {
		!self.savepoints.is_empty()
	}

	/// The savepoints set and not released, oldest first.
	pub fn savepoints(&self) -> &[String] {
		&self.savepoints
	}

	/// Sets savepoint `name` unless it is already set (DB4S `setSavepoint`
	/// with `unique`). Read-only databases refuse.
	pub fn set_savepoint(&mut self, name: &str) -> Result<()> {
		if self.savepoints.iter().any(|s| s == name) {
			return Ok(());
		}
		self.push_savepoint(name)
	}

	/// Sets another [`UNDOPOINT`] (DB4S `setUndoSavepoint`), before a
	/// single write Undo should take back.
	pub fn set_undo_savepoint(&mut self) -> Result<()> {
		self.push_savepoint(UNDOPOINT)
	}

	/// `SAVEPOINT name`, remembered.
	fn push_savepoint(&mut self, name: &str) -> Result<()> {
		self.raw()?;
		if self.read_only {
			return Err(Error::ReadOnly);
		}
		self.exec(&format!("SAVEPOINT {};", ident::quote(name)), Source::App)?;
		self.savepoints.push(name.to_owned());
		Ok(())
	}

	/// Releases the latest savepoint `name` and every one set after it
	/// (DB4S `releaseSavepoint`); not set = already released, fine.
	pub fn release_savepoint(&mut self, name: &str) -> Result<()> {
		self.raw()?;
		let Some(at) = self.savepoints.iter().rposition(|s| s == name) else {
			return Ok(());
		};
		self.exec(&format!("RELEASE {};", ident::quote(name)), Source::App)?;
		self.savepoints.truncate(at);
		Ok(())
	}

	/// Rolls back to the latest savepoint `name` and releases it and
	/// everything after it (DB4S `revertToSavepoint`), then rereads the
	/// schema. Not set: nothing to do.
	pub fn revert_to_savepoint(&mut self, name: &str) -> Result<()> {
		if self.rollback_savepoint(name)? {
			self.reload_schema()?;
		}
		Ok(())
	}

	/// `ROLLBACK TO` + `RELEASE` without the schema reload; whether `name`
	/// was set.
	fn rollback_savepoint(&mut self, name: &str) -> Result<bool> {
		self.raw()?;
		let Some(at) = self.savepoints.iter().rposition(|s| s == name) else {
			return Ok(false);
		};
		let quoted = ident::quote(name);
		self.exec(&format!("ROLLBACK TO SAVEPOINT {quoted};"), Source::App)?;
		self.exec(&format!("RELEASE {quoted};"), Source::App)?;
		self.savepoints.truncate(at);
		Ok(true)
	}

	/// Write Changes (DB4S `releaseAllSavepoints`): releases every
	/// savepoint, then commits a transaction still open (one the user's
	/// SQL began).
	pub fn release_all(&mut self) -> Result<()> {
		while let Some(first) = self.savepoints.first().cloned() {
			self.release_savepoint(&first)?;
		}
		if !self.raw()?.is_autocommit() {
			self.exec("COMMIT;", Source::App)?;
		}
		Ok(())
	}

	/// Revert Changes (DB4S `revertAll`): rolls every savepoint back, then
	/// rereads the schema.
	pub fn revert_all(&mut self) -> Result<()> {
		let mut reverted = false;
		while let Some(first) = self.savepoints.first().cloned() {
			reverted |= self.rollback_savepoint(&first)?;
		}
		if reverted {
			self.reload_schema()?;
		}
		Ok(())
	}

	/// Undo (DB4S `revertToUndoSavepoint`): rolls back to the latest
	/// [`UNDOPOINT`], taking back only the last write.
	pub fn undo(&mut self) -> Result<()> {
		self.revert_to_savepoint(UNDOPOINT)
	}

	/// Whether [`Conn::undo`] has a write to take back.
	pub fn can_undo(&self) -> bool {
		self.savepoints.iter().any(|s| s == UNDOPOINT)
	}

	/// Forgets the savepoints once the transaction they lived in ended
	/// (the user's SQL ran `COMMIT`, `END` or `ROLLBACK`), so Write and
	/// Revert don't name savepoints SQLite no longer has.
	pub(crate) fn sync_transaction(&mut self) {
		if let Some(db) = &self.db
			&& db.is_autocommit()
		{
			self.savepoints.clear();
		}
	}

	// ── pragmas ─────────────────────────────────────────────────────

	/// A pragma's value in `schema` (DB4S `getPragma`); `NULL` when it
	/// returns nothing. `case_sensitive_like` can't be read, so it is
	/// probed: `SELECT 'x' NOT LIKE 'X'`.
	pub fn pragma(&self, schema: &str, name: &str) -> Result<Value> {
		check_pragma_name(name)?;
		if name.eq_ignore_ascii_case("case_sensitive_like") {
			return self.query_value("SELECT 'x' NOT LIKE 'X';");
		}
		self.query_value(&format!("PRAGMA {}.{name};", ident::quote(schema)))
	}

	/// Sets a pragma in `schema` (DB4S `setPragma`): commits outstanding
	/// changes first (pragmas can't be rolled back and many fail inside a
	/// transaction) except `defer_foreign_keys`, which must stay settable
	/// inside one; `page_size` and `auto_vacuum` take effect through the
	/// `VACUUM` that follows. Ask "Setting PRAGMA values will commit your
	/// current transaction" while [`Conn::dirty`].
	pub fn set_pragma(&mut self, schema: &str, name: &str, value: &str) -> Result<()> {
		check_pragma_name(name)?;
		if !name.eq_ignore_ascii_case("defer_foreign_keys") {
			self.release_all()?;
		}
		let schema = ident::quote(schema);
		self.exec(&format!("PRAGMA {schema}.{name} = {};", ident::string(value)), Source::App)?;
		if name.eq_ignore_ascii_case("page_size") || name.eq_ignore_ascii_case("auto_vacuum") {
			self.exec(&format!("VACUUM {schema};"), Source::App)?;
		}
		Ok(())
	}

	/// Compacts database `schema` (DB4S Compact Database): commits
	/// outstanding changes, then `VACUUM`.
	pub fn vacuum(&mut self, schema: &str) -> Result<()> {
		self.release_all()?;
		self.exec(&format!("VACUUM {};", ident::quote(schema)), Source::App)
	}

	// ── records ─────────────────────────────────────────────────────

	/// The table `id` from the schema, or an error naming it.
	fn table(&self, id: &ObjectId) -> Result<&Table> {
		self.schema.table(id).ok_or_else(|| {
			Error::Message(format!(
				"No table with name '{}' exists in schema '{}'.",
				id.name, id.schema
			))
		})
	}

	/// The columns identifying a row for editing (DB4S
	/// `primaryKeyForEditing`): the pseudo primary key when given (views),
	/// else the table's rowid columns; empty for a view without one, which
	/// can't be edited.
	pub fn primary_key_for_editing(&self, table: &ObjectId, pseudo_pk: &[String]) -> Vec<String> {
		if !pseudo_pk.is_empty() {
			return pseudo_pk.to_vec();
		}
		self
			.schema
			.table(table)
			.map(Table::rowid_columns)
			.unwrap_or_default()
	}

	/// The largest value of `field` in `table` as an integer (DB4S `max`),
	/// or the table's `sqlite_sequence` entry when `field` is its only
	/// primary-key column and the database has one; 0 when empty.
	pub fn max(&self, table: &ObjectId, field: &str) -> Result<u64> {
		let mut sql =
			format!("SELECT MAX(CAST({} AS INTEGER)) FROM {}", ident::quote(field), table.qualified());
		let has_sequence = self
			.schema
			.objects(if table.schema.is_empty() {
				"main"
			} else {
				&table.schema
			})
			.is_some_and(|o| o.tables.contains_key("sqlite_sequence"));
		if has_sequence
			&& let Some(t) = self.schema.table(table)
			&& let [pk] = t.primary_key_columns()
			&& pk.name_or_expr == field
		{
			sql = format!(
				"SELECT COALESCE(SUM(seq), ({sql})) FROM sqlite_sequence WHERE name={}",
				ident::string(&table.name)
			);
		}
		Ok(match self.query_value(&sql)? {
			Value::Integer(i) => u64::try_from(i).unwrap_or(0),
			Value::Real(f) if f >= 0.0 => u64_of(f),
			Value::Text(t) => t.trim().parse().unwrap_or(0),
			_ => 0,
		})
	}

	/// The `INSERT` that adds a blank record (DB4S `emptyInsertStmt`):
	/// a single primary-key column gets `pk_value`, else max + 1 when it is
	/// `NOT NULL`, else `NULL`; other `NOT NULL` columns without a default
	/// get `0` (integer) or `''`; columns with a default are left out so it
	/// applies, the rest get `NULL`; generated columns are never written.
	pub fn empty_insert_sql(&self, table: &ObjectId, pk_value: Option<&str>) -> Result<String> {
		let t = self.table(table)?;
		let pk = t.primary_key_columns();
		let single_pk = match pk {
			[one] if !one.is_expr => Some(one.name_or_expr.as_str()),
			_ => None,
		};
		let mut fields = Vec::new();
		let mut values = Vec::new();
		for f in &t.fields {
			if f.generated.is_some() {
				continue;
			}
			let quote_text = |v: String| if f.is_text() { format!("'{v}'") } else { v };
			if single_pk == Some(f.name.as_str()) {
				fields.push(ident::quote(&f.name));
				match pk_value {
					Some(v) => values.push(quote_text(v.to_owned())),
					None if f.is_not_null() => {
						values.push(quote_text((self.max(table, &f.name)? + 1).to_string()));
					},
					None => values.push(String::from("NULL")),
				}
			} else if f.is_not_null() && f.default_value().is_none_or(str::is_empty) {
				fields.push(ident::quote(&f.name));
				values.push(String::from(if f.is_integer() { "0" } else { "''" }));
			} else if f.default_value().is_none_or(str::is_empty) {
				fields.push(ident::quote(&f.name));
				values.push(String::from("NULL"));
			}
		}
		let target = format!("{}.{}", ident::quote(schema_of(table)), ident::quote(&t.name));
		Ok(if fields.is_empty() {
			format!("INSERT INTO {target} DEFAULT VALUES;")
		} else {
			format!("INSERT INTO {target}({}) VALUES ({});", fields.join(","), values.join(","))
		})
	}

	/// Adds a blank record to `table` (DB4S `addRecord`, after an undo
	/// point) and returns its rowid; `WITHOUT ROWID` tables get max + 1 of
	/// their last primary-key column, which is what comes back.
	pub fn add_record(&mut self, table: &ObjectId) -> Result<Value> {
		let t = self.table(table)?;
		let (sql, pk_value) = if t.without_rowid {
			let rowid = t.rowid_columns();
			let last = rowid.last().cloned().unwrap_or_default();
			let text = t.find_field(&last).is_some_and(Field::is_text);
			let next = self.max(table, &last)? + 1;
			let value = if text {
				Value::Text(next.to_string())
			} else {
				Value::Integer(i64::try_from(next).unwrap_or(i64::MAX))
			};
			(self.empty_insert_sql(table, Some(&next.to_string()))?, Some(value))
		} else {
			(self.empty_insert_sql(table, None)?, None)
		};
		self.set_undo_savepoint()?;
		self.execute(&sql, Source::App)?;
		Ok(match pk_value {
			Some(value) => value,
			None => Value::Integer(self.raw()?.last_insert_rowid()),
		})
	}

	/// The `WHERE` condition matching `rowid` through `pks`.
	fn rowid_condition(pks: &[String], rowid: &Value) -> String {
		format!("{}={}", query::rowid_expr(pks), ident::literal(rowid))
	}

	/// Deletes the records whose rowid (the value the browse query selects
	/// first) is in `rowids` (DB4S `deleteRecords`, after an undo point);
	/// views need their pseudo primary key.
	pub fn delete_records(
		&mut self,
		table: &ObjectId,
		rowids: &[Value],
		pseudo_pk: &[String],
	) -> Result<()> {
		let pks = self.primary_key_for_editing(table, pseudo_pk);
		if pks.is_empty() {
			return Err(Error::Message(String::from("Cannot delete this object")));
		}
		let list: Vec<String> = rowids.iter().map(ident::literal).collect();
		let sql = format!(
			"DELETE FROM {} WHERE {} IN ({});",
			table.qualified(),
			query::rowid_expr(&pks),
			list.join(", ")
		);
		self.set_undo_savepoint()?;
		self.execute(&sql, Source::App)
	}

	/// Stores `value` in `column` of the record `rowid` (DB4S
	/// `setTypedData` + `updateRecord`): an undo point, the restore point,
	/// then a parameterised `UPDATE` binding the value with its own type
	/// (see [`coerce_edit`] for typed text edits); the log shows it
	/// expanded.
	pub fn update_record(
		&mut self,
		table: &ObjectId,
		column: &str,
		rowid: &Value,
		value: &Value,
		pseudo_pk: &[String],
	) -> Result<()> {
		let pks = self.primary_key_for_editing(table, pseudo_pk);
		if pks.is_empty() {
			return Err(Error::Message(String::from("Cannot set data on this object")));
		}
		let sql = format!(
			"UPDATE {} SET {}=? WHERE {}",
			table.qualified(),
			ident::quote(column),
			Self::rowid_condition(&pks, rowid)
		);
		self.set_undo_savepoint()?;
		self.set_savepoint(RESTOREPOINT)?;
		let db = self.raw()?;
		let mut stmt = db.prepare(&sql)?;
		stmt.raw_bind_parameter(1, value)?;
		self
			.log
			.push(Source::App, stmt.expanded_sql().unwrap_or(sql));
		stmt.raw_execute()?;
		Ok(())
	}

	/// The record `rowid` of `table` (DB4S `getRow`), every column, to show
	/// a new record's defaults; `None` when there is no such record.
	pub fn row(&self, table: &ObjectId, rowid: &Value) -> Result<Option<Vec<Value>>> {
		let pks = self.table(table)?.rowid_columns();
		let sql = format!(
			"SELECT * FROM {} WHERE {}",
			table.qualified(),
			Self::rowid_condition(&pks, rowid)
		);
		let rows = self.fetch_all(&sql, None)?;
		Ok(rows.rows.into_iter().next())
	}

	/// Duplicates the record `rowid` (DB4S `dittoRecord`): adds a blank
	/// record, then copies every column outside the primary key (generated
	/// columns excepted) into it. Returns the new record's rowid.
	pub fn duplicate_record(&mut self, table: &ObjectId, rowid: &Value) -> Result<Value> {
		let t = self.table(table)?.clone();
		let old = self
			.row(table, rowid)?
			.ok_or_else(|| Error::Message(String::from("The record to duplicate is gone.")))?;
		let new_rowid = self.add_record(table)?;
		let pk: Vec<&str> = t
			.primary_key_columns()
			.iter()
			.map(|c| c.name_or_expr.as_str())
			.collect();
		for (field, value) in t.fields.iter().zip(old) {
			if field.generated.is_some() || pk.contains(&field.name.as_str()) {
				continue;
			}
			self.update_record(table, &field.name, &new_rowid, &value, &[])?;
		}
		Ok(new_rowid)
	}

	// ── structure ───────────────────────────────────────────────────

	/// Creates table `id` with `fields` (DB4S `createTable`).
	pub fn create_table(&mut self, id: &ObjectId, fields: Vec<Field>) -> Result<()> {
		let mut table = Table::new(id.name.as_str());
		table.fields = fields;
		self.execute(&table.sql(schema_of(id), Create::Plain), Source::App)
	}

	/// Adds `field` to `table` (DB4S `addColumn`).
	pub fn add_column(&mut self, table: &ObjectId, field: &Field) -> Result<()> {
		self.execute(
			&format!("ALTER TABLE {} ADD COLUMN {}", table.qualified(), field.sql_with("", " ")),
			Source::App,
		)
	}

	/// Renames table `from` in `schema` to `to` (DB4S `renameTable`),
	/// through a temporary name when only the case differs (SQLite refuses
	/// `t` → `T` directly), then rereads the schema.
	pub fn rename_table(&mut self, schema: &str, from: &str, to: &str) -> Result<()> {
		self.rename_table_quiet(schema, from, to)?;
		self.reload_schema()
	}

	/// [`Conn::rename_table`] without the schema reload (table rebuilds).
	pub(crate) fn rename_table_quiet(&mut self, schema: &str, from: &str, to: &str) -> Result<()> {
		if from == to {
			return Ok(());
		}
		if from.eq_ignore_ascii_case(to) {
			let temp = temporary_table_name(&self.schema, schema);
			self.rename_table_quiet(schema, from, &temp)?;
			return self.rename_table_quiet(schema, &temp, to);
		}
		if !self.read_only {
			self.set_savepoint(RESTOREPOINT)?;
		}
		let sql = format!(
			"ALTER TABLE {}.{} RENAME TO {}",
			ident::quote(schema),
			ident::quote(from),
			ident::quote(to)
		);
		self.exec(&sql, Source::App).map_err(|error| {
			Error::Message(format!(
				"Error renaming table '{from}' to '{to}'.\nMessage from database engine:\n{error}"
			))
		})
	}

	/// A table name in `schema` that doesn't exist yet (table rebuilds).
	pub(crate) fn temporary_table_name(&self, schema: &str) -> String {
		temporary_table_name(&self.schema, schema)
	}

	/// Drops the object `id` of `kind` (DB4S Delete Object:
	/// `DROP <KIND> "schema"."name";`) and rereads the schema.
	pub fn drop_object(&mut self, kind: ObjectKind, id: &ObjectId) -> Result<()> {
		self.execute(&format!("DROP {} {};", kind.keyword(), id.qualified()), Source::App)
	}

	// ── extensions ──────────────────────────────────────────────────

	/// Whether SQL may call `load_extension()` (DB4S
	/// `extensions/enable_load_extension`).
	pub fn set_load_extension_enabled(&mut self, enabled: bool) -> Result<()> {
		let db = self.raw()?;
		if enabled {
			// SAFETY: enabling extension loading is what the user asked
			// for; it only lets SQL load libraries they name.
			unsafe { db.load_extension_enable()? };
		} else {
			db.load_extension_disable()?;
		}
		self.load_extension_from_sql = enabled;
		Ok(())
	}

	/// Loads the extension library at `path` through `entry_point` (SQLite
	/// derives it from the file name when `None`) (DB4S `loadExtension`);
	/// SQL's own `load_extension()` stays as the preference set it.
	pub fn load_extension(&mut self, path: &Path, entry_point: Option<&str>) -> Result<()> {
		if !path.exists() {
			return Err(Error::Message(String::from("File not found.")));
		}
		let db = self.raw()?;
		self
			.log
			.push(Source::App, format!("-- Loading extension {}", path.display()));
		// SAFETY: loading a library the user chose runs its code, which is
		// the point; SQLite's API requires the caller to vouch for it.
		let loaded = unsafe {
			db.load_extension_enable()?;
			db.load_extension(path, entry_point)
		};
		if !self.load_extension_from_sql {
			db.load_extension_disable()?;
		}
		loaded?;
		Ok(())
	}
}

impl Default for Conn {
	fn default() -> Self {
		Self::new()
	}
}

/// `id`'s schema, `main` when unset.
fn schema_of(id: &ObjectId) -> &str {
	if id.schema.is_empty() {
		"main"
	} else {
		&id.schema
	}
}

/// A non-negative float's integer part, as DB4S's `toULong` reads a
/// `MAX` that came back as a real.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "callers pass non-negative values; saturation is the intent"
)]
const fn u64_of(f: f64) -> u64 {
	f as u64
}

/// Refuses pragma names that are not plain words (they are spliced into
/// SQL).
fn check_pragma_name(name: &str) -> Result<()> {
	if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
		Ok(())
	} else {
		Err(Error::Message(format!("'{name}' is not a pragma")))
	}
}

/// Whether the directory holding `path` is writable (DB4S opens a file
/// in a read-only directory read-only: SQLite can't create its journal).
fn dir_writable(path: &Path) -> bool {
	let dir = match path.parent() {
		Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
		_ => PathBuf::from("."),
	};
	std::fs::metadata(dir).is_ok_and(|m| !m.permissions().readonly())
}

/// Writes a new database file with a valid header (DB4S `create`: sets
/// the encoding, then creates and drops a table so the file isn't empty).
fn create_file(path: &Path, encoding: NewEncoding, log: &Log) -> Result<()> {
	let db = rusqlite::Connection::open_with_flags(
		path,
		OpenFlags::SQLITE_OPEN_READ_WRITE
			| OpenFlags::SQLITE_OPEN_CREATE
			| OpenFlags::SQLITE_OPEN_URI
			| OpenFlags::SQLITE_OPEN_NO_MUTEX,
	)?;
	if encoding != NewEncoding::Utf8 {
		let sql = format!("PRAGMA encoding = {};", ident::string(encoding.name()));
		log.push(Source::App, sql.as_str());
		db.execute_batch(&sql)?;
	}
	let sql = "CREATE TABLE notempty (id integer primary key);\nDROP TABLE notempty;";
	db.execute_batch(sql)?;
	db.close().map_err(|(_, error)| Error::from(error))
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use super::{
		Class, Conn, EditColumn, NewEncoding, ObjectKind, OpenOptions, Source, Target, coerce_edit,
		default_alias,
	};
	use crate::{ObjectId, Value, schema::Field};

	fn text(s: &str) -> Value {
		Value::Text(s.to_owned())
	}

	fn memory(sql: &str) -> Conn {
		let mut conn = Conn::new();
		conn.open(Target::Memory, &OpenOptions::default()).unwrap();
		if !sql.is_empty() {
			conn.execute_clean(sql, Source::App).unwrap();
		}
		conn
	}

	fn values(conn: &Conn, sql: &str) -> Vec<Vec<Value>> {
		conn.fetch_all(sql, None).unwrap().rows
	}

	#[test]
	fn write_revert_and_undo_follow_the_savepoints() {
		let mut conn =
			memory("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t VALUES (1, 'a');");
		let t = ObjectId::main("t");
		assert!(!conn.dirty());
		conn
			.update_record(&t, "v", &Value::Integer(1), &text("b"), &[])
			.unwrap();
		conn
			.update_record(&t, "v", &Value::Integer(1), &text("c"), &[])
			.unwrap();
		assert!(conn.dirty() && conn.can_undo());
		conn.undo().unwrap();
		assert_eq!(values(&conn, "SELECT v FROM t"), vec![vec![text("b")]]);
		assert!(conn.dirty());
		conn.revert_all().unwrap();
		assert!(!conn.dirty());
		assert_eq!(values(&conn, "SELECT v FROM t"), vec![vec![text("a")]]);
		conn
			.update_record(&t, "v", &Value::Integer(1), &text("d"), &[])
			.unwrap();
		conn.release_all().unwrap();
		assert!(!conn.dirty() && !conn.can_undo());
		conn.revert_all().unwrap();
		assert_eq!(values(&conn, "SELECT v FROM t"), vec![vec![text("d")]]);
	}

	#[test]
	fn undo_after_the_only_edit_leaves_nothing_to_write() {
		let mut conn = memory("CREATE TABLE t(v);");
		conn.add_record(&ObjectId::main("t")).unwrap();
		conn.undo().unwrap();
		assert!(!conn.dirty());
		assert!(values(&conn, "SELECT * FROM t").is_empty());
	}

	#[test]
	fn write_commits_a_transaction_the_user_began() {
		let mut conn = memory("CREATE TABLE t(v);");
		conn
			.execute_clean("BEGIN; INSERT INTO t VALUES (1);", Source::User)
			.unwrap();
		conn.release_all().unwrap();
		assert!(conn.raw().unwrap().is_autocommit());
	}

	#[test]
	fn user_commit_forgets_savepoints_sqlite_dropped() {
		let mut conn = memory("CREATE TABLE t(v);");
		conn
			.execute("INSERT INTO t VALUES (1)", Source::App)
			.unwrap();
		assert!(conn.dirty());
		conn.execute_clean("COMMIT", Source::User).unwrap();
		assert!(!conn.dirty());
		conn.release_all().unwrap();
	}

	#[test]
	fn read_only_refuses_savepoints() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("ro.db");
		let mut conn = Conn::new();
		conn
			.open(Target::Create(path.clone()), &OpenOptions::default())
			.unwrap();
		conn.execute("CREATE TABLE t(v)", Source::App).unwrap();
		conn.release_all().unwrap();
		conn
			.open(Target::File { path, read_only: true }, &OpenOptions::default())
			.unwrap();
		assert!(conn.read_only());
		assert!(matches!(conn.set_savepoint("x"), Err(crate::Error::ReadOnly)));
		assert!(conn.add_record(&ObjectId::main("t")).is_err());
		assert!(conn.schema().table(&ObjectId::main("t")).is_some());
	}

	#[test]
	fn create_writes_a_header_in_the_chosen_encoding() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("new.db");
		let mut conn = Conn::new();
		let options = OpenOptions { encoding: NewEncoding::Utf16le, ..OpenOptions::default() };
		conn.open(Target::Create(path.clone()), &options).unwrap();
		assert!(std::fs::metadata(&path).unwrap().len() > 0);
		assert_eq!(conn.encoding().unwrap(), "UTF-16le");
		assert_eq!(conn.path(), Some(path.as_path()));
		assert!(!conn.is_memory() && !conn.read_only());
		assert!(conn.schema().objects("main").unwrap().is_empty());
	}

	#[test]
	fn attach_and_detach_reload_the_schema() {
		let dir = tempfile::tempdir().unwrap();
		let other = dir.path().join("other.v1.db");
		{
			let db = rusqlite::Connection::open(&other).unwrap();
			db.execute_batch("CREATE TABLE elsewhere(x);").unwrap();
		}
		assert_eq!(default_alias(&other), "other");
		let mut conn = memory("");
		conn.attach(&other, "aux").unwrap();
		assert!(
			conn
				.schema()
				.table(&ObjectId::new("aux", "elsewhere"))
				.is_some()
		);
		assert!(
			conn
				.databases()
				.unwrap()
				.iter()
				.any(|(alias, _)| alias == "aux")
		);
		conn.detach("aux").unwrap();
		assert!(conn.schema().objects("aux").is_none());
	}

	#[test]
	fn pragmas_commit_first_except_defer_foreign_keys() {
		let mut conn = memory("CREATE TABLE t(v);");
		assert_eq!(conn.pragma("main", "foreign_keys").unwrap(), Value::Integer(1));
		assert_eq!(conn.pragma("main", "case_sensitive_like").unwrap(), Value::Integer(0));
		conn
			.execute("INSERT INTO t VALUES (1)", Source::App)
			.unwrap();
		conn.set_pragma("main", "defer_foreign_keys", "1").unwrap();
		assert!(conn.dirty());
		assert_eq!(conn.pragma("main", "defer_foreign_keys").unwrap(), Value::Integer(1));
		conn.set_pragma("main", "case_sensitive_like", "1").unwrap();
		assert!(!conn.dirty());
		assert_eq!(conn.pragma("main", "case_sensitive_like").unwrap(), Value::Integer(1));
		conn.set_pragma("main", "user_version", "7").unwrap();
		assert_eq!(conn.pragma("main", "user_version").unwrap(), Value::Integer(7));
		assert!(conn.pragma("main", "x; DROP TABLE t").is_err());
	}

	#[test]
	fn page_size_takes_effect_through_vacuum() {
		let dir = tempfile::tempdir().unwrap();
		let mut conn = Conn::new();
		conn
			.open(Target::Create(dir.path().join("p.db")), &OpenOptions::default())
			.unwrap();
		conn
			.execute("CREATE TABLE t(v); INSERT INTO t VALUES (1)", Source::App)
			.unwrap();
		conn.set_pragma("main", "page_size", "8192").unwrap();
		assert_eq!(conn.pragma("main", "page_size").unwrap(), Value::Integer(8192));
		assert!(!conn.dirty());
	}

	#[test]
	fn add_record_fills_db4s_defaults() {
		let mut conn = memory(
			"CREATE TABLE w(code TEXT PRIMARY KEY, n INTEGER NOT NULL, s TEXT NOT NULL, d TEXT \
			 DEFAULT 'x', o REAL) WITHOUT ROWID;
			 INSERT INTO w VALUES ('41', 1, 'a', 'b', 2.0);
			 CREATE TABLE r(id INTEGER PRIMARY KEY NOT NULL, g INTEGER GENERATED ALWAYS AS (id * 2));
			 INSERT INTO r(id) VALUES (9);
			 CREATE TABLE e(v DEFAULT 3);",
		);
		let rowid = conn.add_record(&ObjectId::main("w")).unwrap();
		assert_eq!(rowid, text("42"));
		assert_eq!(values(&conn, "SELECT * FROM w WHERE code = '42'"), vec![vec![
			text("42"),
			Value::Integer(0),
			text(""),
			text("x"),
			Value::Null
		]]);
		assert_eq!(conn.add_record(&ObjectId::main("r")).unwrap(), Value::Integer(10));
		assert_eq!(
			conn.row(&ObjectId::main("r"), &Value::Integer(10)).unwrap(),
			Some(vec![Value::Integer(10), Value::Integer(20)])
		);
		conn.add_record(&ObjectId::main("e")).unwrap();
		assert_eq!(values(&conn, "SELECT v FROM e"), vec![vec![Value::Integer(3)]]);
	}

	#[test]
	fn max_prefers_the_autoincrement_sequence() {
		let mut conn = memory(
			"CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT, v); INSERT INTO a VALUES (5, 1); \
			 DELETE FROM a;",
		);
		assert_eq!(conn.max(&ObjectId::main("a"), "id").unwrap(), 5);
		assert_eq!(conn.add_record(&ObjectId::main("a")).unwrap(), Value::Integer(6));
	}

	#[test]
	fn composite_keys_edit_and_delete_through_make_single_value() {
		let mut conn = memory(
			"CREATE TABLE k(a, b, v, PRIMARY KEY(a, b)) WITHOUT ROWID; INSERT INTO k VALUES (1, 'x', \
			 'one'), (2, 'y', 'two');",
		);
		let rowid = conn
			.query_value("SELECT sqlb_make_single_value(a, b) FROM k WHERE a = 1")
			.unwrap();
		assert_eq!(rowid, text("1:11:x"));
		let k = ObjectId::main("k");
		conn
			.update_record(&k, "v", &rowid, &Value::Blob(vec![0, 1]), &[])
			.unwrap();
		assert_eq!(values(&conn, "SELECT typeof(v) FROM k WHERE a = 1"), vec![vec![text("blob")]]);
		conn.delete_records(&k, &[rowid], &[]).unwrap();
		assert_eq!(values(&conn, "SELECT a FROM k"), vec![vec![Value::Integer(2)]]);
	}

	#[test]
	fn views_edit_only_through_a_pseudo_primary_key() {
		let mut conn = memory(
			"CREATE TABLE t(id INTEGER PRIMARY KEY, v); INSERT INTO t VALUES (1, 'a'); CREATE VIEW w \
			 AS SELECT * FROM t;",
		);
		let w = ObjectId::main("w");
		assert!(conn.primary_key_for_editing(&w, &[]).is_empty());
		assert!(conn.delete_records(&w, &[Value::Integer(1)], &[]).is_err());
		assert_eq!(conn.primary_key_for_editing(&ObjectId::main("t"), &[]), vec![String::from(
			"_rowid_"
		)]);
	}

	#[test]
	fn duplicate_copies_everything_but_the_key() {
		let mut conn = memory(
			"CREATE TABLE t(id INTEGER PRIMARY KEY, a, b); INSERT INTO t VALUES (1, 'x', 2.5);",
		);
		let new = conn
			.duplicate_record(&ObjectId::main("t"), &Value::Integer(1))
			.unwrap();
		assert_eq!(new, Value::Integer(2));
		assert_eq!(values(&conn, "SELECT * FROM t WHERE id = 2"), vec![vec![
			Value::Integer(2),
			text("x"),
			Value::Real(2.5)
		]]);
	}

	#[test]
	fn edits_are_typed_like_db4s() {
		let int_pk = EditColumn { class: Class::Integer, integer_pk: true };
		let int = EditColumn { class: Class::Integer, integer_pk: false };
		let real = EditColumn { class: Class::Real, integer_pk: false };
		let plain = EditColumn { class: Class::Text, integer_pk: false };
		assert_eq!(coerce_edit("", int_pk), Value::Integer(0));
		assert_eq!(coerce_edit("", int), text(""));
		assert_eq!(coerce_edit(" 12 ", int), Value::Integer(12));
		assert_eq!(coerce_edit("1.5", int), text("1.5"));
		assert_eq!(coerce_edit("1.5", real), Value::Real(1.5));
		assert_eq!(coerce_edit("12", plain), text("12"));
		let conn = memory("CREATE TABLE t(id INTEGER PRIMARY KEY, n NUMERIC, b BLOB, x);");
		let table = conn.schema().table(&ObjectId::main("t")).unwrap();
		let column = |name: &str| EditColumn::of(table, table.find_field(name).unwrap());
		assert_eq!(column("id"), int_pk);
		assert_eq!(column("n").class, Class::Real);
		assert_eq!(column("b").class, Class::Blob);
		assert_eq!(column("x").class, Class::Blob);
	}

	#[test]
	fn structure_changes_reload_the_schema() {
		let mut conn = memory("");
		conn
			.create_table(&ObjectId::main("t"), vec![Field::new("a", "INTEGER")])
			.unwrap();
		conn
			.add_column(&ObjectId::main("t"), &Field::new("b", "TEXT"))
			.unwrap();
		assert_eq!(
			conn
				.schema()
				.table(&ObjectId::main("t"))
				.unwrap()
				.field_names(),
			vec!["a", "b"]
		);
		conn.rename_table("main", "t", "T").unwrap();
		assert_eq!(conn.schema().table(&ObjectId::main("T")).unwrap().name, "T");
		conn
			.drop_object(ObjectKind::Table, &ObjectId::main("T"))
			.unwrap();
		assert!(conn.schema().table(&ObjectId::main("T")).is_none());
		assert!(conn.dirty());
	}

	#[test]
	fn views_and_virtual_tables_get_columns_from_table_info() {
		let conn =
			memory("CREATE TABLE t(a INTEGER, b TEXT); CREATE VIEW v AS SELECT a AS x, b FROM t;");
		let view = conn.schema().view(&ObjectId::main("v")).unwrap();
		let names: Vec<&str> = view.fields.iter().map(|f| f.name.as_str()).collect();
		assert_eq!(names, vec!["x", "b"]);
	}

	#[test]
	fn regexp_and_collations_are_registered() {
		let conn =
			memory("CREATE TABLE t(a TEXT COLLATE mystery); INSERT INTO t VALUES ('bb'), ('a');");
		assert_eq!(conn.query_value("SELECT 'Grüße' REGEXP '^\\w+$'").unwrap(), Value::Integer(1));
		assert!(conn.query_value("SELECT 'x' REGEXP '('").is_err());
		assert_eq!(conn.auto_collations(), vec![String::from("mystery")]);
		assert_eq!(values(&conn, "SELECT a FROM t ORDER BY a"), vec![vec![text("a")], vec![text(
			"bb"
		)]]);
		assert_eq!(
			conn
				.query_value("SELECT 'a' < 'B' COLLATE UTF16CI")
				.unwrap(),
			Value::Integer(1)
		);
		let ad_hoc = conn.query_value("SELECT 'a' = 'b' COLLATE other");
		assert!(ad_hoc.is_ok());
		assert!(conn.auto_collations().contains(&String::from("other")));
	}

	#[test]
	fn refused_collations_stay_missing() {
		let mut conn = Conn::new();
		let options = OpenOptions {
			collations: super::Collations::Refuse,
			regex: false,
			..OpenOptions::default()
		};
		conn.open(Target::Memory, &options).unwrap();
		assert!(conn.query_value("SELECT 'a' = 'b' COLLATE other").is_err());
		assert!(conn.query_value("SELECT 'a' REGEXP 'a'").is_err());
		assert!(conn.auto_collations().is_empty());
	}

	#[test]
	fn startup_sql_runs_on_open_and_failures_are_reported() {
		let mut conn = Conn::new();
		let options = OpenOptions {
			startup_sql: String::from("CREATE TEMP TABLE hello(x);"),
			extensions: vec![Path::new("/nonexistent/ext.so").to_path_buf()],
			..OpenOptions::default()
		};
		let report = conn.open(Target::Memory, &options).unwrap();
		assert_eq!(report.extension_errors.len(), 1);
		assert_eq!(report.startup_sql_error, None);
		assert!(
			conn
				.schema()
				.table(&ObjectId::new("temp", "hello"))
				.is_some()
		);
		let bad =
			OpenOptions { startup_sql: String::from("CREATE nonsense;"), ..OpenOptions::default() };
		assert!(
			conn
				.open(Target::Memory, &bad)
				.unwrap()
				.startup_sql_error
				.is_some()
		);
	}

	#[test]
	fn fetch_pages_and_count_counts() {
		let conn = memory(
			"CREATE TABLE t(v); WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE \
			 i < 10) INSERT INTO t SELECT i FROM c;",
		);
		let page = conn
			.fetch("SELECT v FROM t ORDER BY v;", 3, 2, None)
			.unwrap();
		assert_eq!(page.columns, vec!["v"]);
		assert_eq!(page.rows, vec![vec![Value::Integer(4)], vec![Value::Integer(5)]]);
		let limited = conn
			.fetch("SELECT v FROM t ORDER BY v LIMIT 5", 3, 10, None)
			.unwrap();
		assert_eq!(limited.rows.len(), 2);
		let pragma = conn.fetch("PRAGMA table_info(t)", 0, 10, None).unwrap();
		assert_eq!(pragma.rows.len(), 1);
		assert_eq!(conn.count("SELECT v FROM t WHERE v > 4 -- tail").unwrap(), 6);
		assert_eq!(conn.count("PRAGMA table_info(t)").unwrap(), 1);
		let typed = conn.fetch("SELECT v FROM t", 0, 1, None).unwrap();
		assert_eq!(typed.decltypes, vec![None]);
	}

	#[test]
	fn interrupting_a_query_reports_interrupted() {
		let conn = memory("");
		let handle = conn.interrupt_handle().unwrap();
		let stopper = std::thread::spawn(move || {
			std::thread::sleep(std::time::Duration::from_millis(100));
			handle.interrupt();
		});
		let result = conn
			.count("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c) SELECT i FROM c");
		stopper.join().unwrap();
		assert!(matches!(result, Err(crate::Error::Interrupted)));
	}
}
