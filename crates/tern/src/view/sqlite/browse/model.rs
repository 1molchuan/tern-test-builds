//! A lazy model over one query's rows (DB4S `SqliteTableModel` with its
//! `RowLoader`): the Browse Data grid's and the Execute SQL results'.
//!
//! [`QueryModel::start`] runs a query on the block's [`Db`]: the first
//! page, then the row count. The grid asks for the rows it mounts
//! ([`QueryModel::need`]); pages of `chunk` rows centered on them load
//! in the background (DB4S `triggerCacheLoad`), so a table of millions
//! of rows costs what is on screen. The count goes Unknown → Partial
//! (rows seen so far) → Complete, clipped at the rows limit. Starting
//! again bumps a generation every queued job checks first, so stale
//! fetches give up without touching the database; with `keep` the old
//! rows stay on screen until the new first page replaces them (a refetch
//! after an edit does not flash skeletons).
//!
//! [`QueryModel::cell`] shows a value the DB4S way: `NULL`/`BLOB` text
//! from the settings, text past the symbol limit cut with ` ...`, numbers
//! right-aligned by column affinity, image thumbnails when the preview
//! setting is on (decoded on the worker, registered with the UI by
//! [`QueryModel::take_thumbs`]).

use std::{
	borrow::Cow,
	collections::{HashMap, hash_map::DefaultHasher},
	hash::{Hash, Hasher},
	ops::Range,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use stencil_kit::grid::{Cell, CellKind, GridModel, Header};
use stencil_sqlite::{Class, Db, Pending, Value, conn::Conn, data, rows::RowCache};
use stencil_ui::{
	ImageKey, Ui,
	gfx::{ImageData, ImageFormat},
};

use crate::settings::sqlite::SqliteSettings;

/// Longest side a cell thumbnail keeps, in px (the row is ~26px; this
/// leaves room for taller rows and the backing scale).
const THUMB_SIDE: u32 = 96;

/// How sure the model is of its row count (DB4S `RowCount`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowCount {
	/// Nothing known yet ("determining row count…").
	Unknown,
	/// At least this many rows (pages arrived before the count did).
	Partial(usize),
	/// Exactly this many rows (before the rows limit).
	Complete(usize),
}

/// How cells read: the Data Browser preferences that change the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
	/// Longest text shown before it is cut with ` ...` (DB4S `symbol_limit`).
	pub symbol_limit:  usize,
	/// What a `NULL` reads as.
	pub null_text:     String,
	/// What binary data reads as.
	pub blob_text:     String,
	/// Images show as thumbnails.
	pub image_preview: bool,
}

impl Display {
	/// The display `settings` ask for.
	pub fn of(settings: &SqliteSettings) -> Self {
		Self {
			symbol_limit:  usize::try_from(settings.symbol_limit)
				.unwrap_or(usize::MAX)
				.max(1),
			null_text:     settings.null_text.clone(),
			blob_text:     settings.blob_text.clone(),
			image_preview: settings.image_preview,
		}
	}
}

impl Default for Display {
	fn default() -> Self {
		Self {
			symbol_limit:  5000,
			null_text:     String::from("NULL"),
			blob_text:     String::from("BLOB"),
			image_preview: false,
		}
	}
}

/// What a model shows: the query and how to page it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
	/// The `SELECT` paged through.
	pub sql:       String,
	/// The count query; `None` counts `sql` itself (`SELECT COUNT(*) FROM
	/// (sql)`, or by stepping for `PRAGMA`/`EXPLAIN`).
	pub count_sql: Option<String>,
	/// Leading values per row that are not columns (1 for the browse
	/// query's rowid, 0 for a plain query).
	pub offset:    usize,
	/// The text encoding to decode through (a table's setting).
	pub encoding:  Option<&'static encoding_rs::Encoding>,
	/// Rows per page (DB4S `db/prefetchsize`).
	pub chunk:     usize,
	/// Rows shown at most (DB4S `databrowser/rows_limit`, the
	/// `rows_limit` setting); past it the record label says "clipped".
	pub limit:     usize,
	/// Each column's storage class by affinity (numbers right-align);
	/// shorter than the columns (or empty): the value's own class decides.
	pub affinity:  Vec<Option<Class>>,
	/// Decode image thumbnails (the preview setting).
	pub thumbs:    bool,
}

impl Source {
	/// A source paging `sql` with the defaults `settings` give.
	pub fn new(sql: String, settings: &SqliteSettings) -> Self {
		Self {
			sql,
			count_sql: None,
			offset: 0,
			encoding: None,
			chunk: usize::try_from(settings.prefetch)
				.unwrap_or(usize::MAX)
				.max(1),
			limit: settings.rows_limit.max(1),
			affinity: Vec::new(),
			thumbs: settings.image_preview,
		}
	}
}

/// A decoded thumbnail (premultiplied RGBA8).
struct Thumb {
	/// Width in px.
	width:  u32,
	/// Height in px.
	height: u32,
	/// Pixels.
	bytes:  Vec<u8>,
}

/// A page as the worker returns it.
struct Page {
	/// Its first row.
	start:     usize,
	/// How many rows were asked for.
	asked:     usize,
	/// The columns.
	columns:   Vec<String>,
	/// Their declared types.
	decltypes: Vec<Option<String>>,
	/// The rows.
	rows:      Vec<Vec<Value>>,
	/// Thumbnails of image blobs, by content hash.
	thumbs:    Vec<(u64, Thumb)>,
}

/// Why a job brought no page.
enum Failed {
	/// A newer start made it pointless.
	Stale,
	/// SQLite's message.
	Sql(String),
}

/// A page on its way.
struct Fetch {
	/// The rows asked for.
	range:   Range<usize>,
	/// Its result.
	pending: Pending<Result<Page, Failed>>,
}

/// One query's rows for a grid; see the module docs.
#[derive(Default)]
pub struct QueryModel {
	/// What it shows.
	source:     Option<Source>,
	/// The current generation, shared with queued jobs.
	generation: Arc<AtomicU64>,
	/// Column names (from the first page).
	columns:    Vec<String>,
	/// Declared types.
	decltypes:  Vec<Option<String>>,
	/// Loaded rows (each with `source.offset` leading values).
	cache:      RowCache<Vec<Value>>,
	/// The old rows stay until the first page of a restart lands.
	replace:    bool,
	/// The row count.
	count:      Option<RowCount>,
	/// Pages in flight.
	fetches:    Vec<Fetch>,
	/// The count in flight.
	counting:   Option<Pending<Result<u64, Failed>>>,
	/// Every row is wanted once the count is known.
	want_all:   bool,
	/// The last failure.
	error:      Option<String>,
	/// Thumbnails decoded, waiting for the UI.
	new_thumbs: Vec<(u64, Thumb)>,
	/// Registered thumbnails by content hash.
	thumbs:     HashMap<u64, ImageKey>,
	/// When the query started.
	started:    Option<Instant>,
	/// Time to the first page.
	first_page: Option<Duration>,
	/// Bumped whenever rows, columns or the count change.
	seq:        u64,
}

impl QueryModel {
	/// An empty model (no query).
	pub fn new() -> Self {
		Self::default()
	}

	/// Shows `source`'s rows: drops what is in flight (queued jobs see a
	/// newer generation and give up), then loads the first page and counts.
	/// With `keep`, the rows shown stay until the first page arrives.
	pub fn start(&mut self, db: &Db, source: Source, keep: bool) {
		let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
		self.fetches.clear();
		self.counting = None;
		self.want_all = false;
		self.error = None;
		self.first_page = None;
		self.started = Some(Instant::now());
		if keep
			&& self
				.source
				.as_ref()
				.is_some_and(|s| s.offset == source.offset)
		{
			self.replace = true;
		} else {
			self.cache.clear();
			self.replace = false;
			self.count = Some(RowCount::Unknown);
			self.columns.clear();
			self.decltypes.clear();
		}
		let first = 0..source.chunk;
		tracing::debug!(generation, keep, chunk = source.chunk, "browse query started");
		self.source = Some(source);
		self.fetch(db, first, generation);
		self.count_rows(db, generation);
		self.seq += 1;
	}

	/// Forgets the query (nothing shows).
	pub fn clear(&mut self) {
		self.generation.fetch_add(1, Ordering::AcqRel);
		*self =
			Self { generation: Arc::clone(&self.generation), seq: self.seq + 1, ..Self::default() };
	}

	/// Queues the count job.
	fn count_rows(&mut self, db: &Db, generation: u64) {
		let Some(source) = &self.source else {
			return;
		};
		let current = Arc::clone(&self.generation);
		let (sql, count_sql) = (source.sql.clone(), source.count_sql.clone());
		self.counting = Some(db.call(move |c| {
			if current.load(Ordering::Acquire) != generation {
				return Err(Failed::Stale);
			}
			let _span = tracing::debug_span!("browse count", generation).entered();
			let n = match count_sql {
				Some(sql) => c.query_value(&sql).map(|v| match v {
					Value::Integer(i) => u64::try_from(i).unwrap_or(0),
					other => other.text().trim().parse().unwrap_or(0),
				}),
				None => c.count(&sql),
			};
			n.map_err(|e| Failed::Sql(e.to_string()))
		}));
	}

	/// Queues a page of `range`.
	fn fetch(&mut self, db: &Db, range: Range<usize>, generation: u64) {
		let Some(source) = &self.source else {
			return;
		};
		if range.is_empty() {
			return;
		}
		let current = Arc::clone(&self.generation);
		let sql = source.sql.clone();
		let encoding = source.encoding;
		let thumbs = source.thumbs;
		let (start, asked) = (range.start, range.len());
		let pending = db.call(move |c| {
			if current.load(Ordering::Acquire) != generation {
				return Err(Failed::Stale);
			}
			let _span = tracing::debug_span!("browse page", start, rows = asked).entered();
			page(c, &sql, start, asked, encoding, thumbs)
		});
		tracing::debug!(start, rows = asked, "browse page queued");
		self.fetches.push(Fetch { range, pending });
	}

	/// Takes landed pages and the count; whether anything changed.
	pub fn poll(&mut self) -> bool {
		let mut changed = false;
		let mut i = 0;
		while i < self.fetches.len() {
			let Some(result) = self.fetches[i].pending.take() else {
				i += 1;
				continue;
			};
			self.fetches.remove(i);
			changed = true;
			match result {
				Ok(page) => self.land(page),
				Err(Failed::Sql(message)) => {
					tracing::warn!("browse page failed");
					self.error = Some(message);
				},
				Err(Failed::Stale) => {},
			}
		}
		if let Some(result) = self.counting.as_mut().and_then(Pending::take) {
			self.counting = None;
			changed = true;
			match result {
				Ok(n) => {
					tracing::debug!(rows = n, "browse count landed");
					self.count = Some(RowCount::Complete(usize::try_from(n).unwrap_or(usize::MAX)));
					self.seq += 1;
				},
				Err(Failed::Sql(message)) => {
					tracing::warn!("browse count failed");
					self.error = Some(message);
				},
				Err(Failed::Stale) => {},
			}
		}
		changed
	}

	/// Puts a page in the cache.
	fn land(&mut self, page: Page) {
		if self.replace {
			self.replace = false;
			self.cache.clear();
			self.count = None;
		}
		if self.first_page.is_none() {
			self.first_page = self.started.map(|s| s.elapsed());
		}
		if self.columns.is_empty() || self.columns != page.columns {
			self.columns = page.columns;
			self.decltypes = page.decltypes;
		}
		let end = page.start + page.rows.len();
		let short = page.rows.len() < page.asked;
		for (i, row) in page.rows.into_iter().enumerate() {
			self.cache.set(page.start + i, row);
		}
		self.new_thumbs.extend(page.thumbs);
		self.count = Some(match self.count {
			// A short page ends the rows, whatever an older count said.
			_ if short => RowCount::Complete(end),
			Some(RowCount::Complete(n)) => RowCount::Complete(n),
			Some(RowCount::Partial(n)) => RowCount::Partial(n.max(end)),
			Some(RowCount::Unknown) | None => RowCount::Partial(end),
		});
		self.seq += 1;
	}

	/// Registers decoded thumbnails with the UI (call from a sync).
	pub fn take_thumbs<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.new_thumbs.is_empty() {
			return false;
		}
		for (hash, thumb) in self.new_thumbs.drain(..) {
			self.thumbs.entry(hash).or_insert_with(|| {
				ui.add_image(ImageData {
					width:  thumb.width,
					height: thumb.height,
					format: ImageFormat::Rgba8Premul,
					bytes:  thumb.bytes,
				})
			});
		}
		self.seq += 1;
		true
	}

	/// Loads what is missing around `rows` (the rows a grid mounts).
	pub fn need(&mut self, db: &Db, rows: Range<usize>) {
		let Some(source) = &self.source else {
			return;
		};
		if self.replace {
			return;
		}
		let total = match self.count {
			Some(RowCount::Complete(n)) => Some(n.min(source.limit)),
			_ => None,
		};
		let chunk = source.chunk;
		let Some(page) = self.cache.needed(rows, chunk, total) else {
			return;
		};
		if self
			.fetches
			.iter()
			.any(|f| f.range.start <= page.start && page.end <= f.range.end)
		{
			return;
		}
		let generation = self.generation.load(Ordering::Acquire);
		self.fetch(db, page, generation);
	}

	/// Loads every row (DB4S `completeCache`): select all, copy all, plot.
	pub fn load_all(&mut self, db: &Db) {
		let Some(source) = &self.source else {
			return;
		};
		let Some(RowCount::Complete(n)) = self.count else {
			self.want_all = true;
			return;
		};
		let total = n.min(source.limit);
		let mut gaps = Vec::new();
		let mut at = 0;
		for run in self.cache.runs() {
			if run.start > at {
				gaps.push(at..run.start.min(total));
			}
			at = at.max(run.end);
		}
		if at < total {
			gaps.push(at..total);
		}
		let generation = self.generation.load(Ordering::Acquire);
		for gap in gaps.into_iter().filter(|g| !g.is_empty()) {
			if !self
				.fetches
				.iter()
				.any(|f| f.range.start <= gap.start && gap.end <= f.range.end)
			{
				self.fetch(db, gap, generation);
			}
		}
	}

	/// After [`QueryModel::poll`]: starts what waited for the count.
	pub fn follow_up(&mut self, db: &Db) {
		if self.want_all && matches!(self.count, Some(RowCount::Complete(_))) {
			self.want_all = false;
			self.load_all(db);
		}
	}

	/// Whether jobs are in flight.
	pub const fn busy(&self) -> bool {
		!self.fetches.is_empty() || self.counting.is_some()
	}

	/// The last failure (SQLite's message).
	pub fn error(&self) -> Option<&str> {
		self.error.as_deref()
	}

	/// Whether a query is shown.
	pub const fn is_started(&self) -> bool {
		self.source.is_some()
	}

	/// What it shows.
	pub const fn source(&self) -> Option<&Source> {
		self.source.as_ref()
	}

	/// The rows a grid shows: the count clipped at the rows limit (rows
	/// seen so far while counting).
	pub fn rows(&self) -> usize {
		let limit = self.source.as_ref().map_or(usize::MAX, |s| s.limit);
		match self.count {
			Some(RowCount::Complete(n) | RowCount::Partial(n)) => n.min(limit),
			Some(RowCount::Unknown) | None => 0,
		}
	}

	/// How sure the count is.
	pub fn count(&self) -> RowCount {
		self.count.unwrap_or(RowCount::Unknown)
	}

	/// Whether the rows limit cut the rows shown.
	pub fn clipped(&self) -> bool {
		let limit = self.source.as_ref().map_or(usize::MAX, |s| s.limit);
		matches!(self.count, Some(RowCount::Complete(n)) if n > limit)
	}

	/// Whether every row shown is loaded.
	pub fn complete(&self) -> bool {
		matches!(self.count, Some(RowCount::Complete(_))) && self.cache.loaded() >= self.rows()
	}

	/// The column names.
	pub fn columns(&self) -> &[String] {
		let offset = self.offset().min(self.columns.len());
		&self.columns[offset..]
	}

	/// The columns' declared types.
	pub fn decltypes(&self) -> &[Option<String>] {
		let offset = self.offset().min(self.decltypes.len());
		&self.decltypes[offset..]
	}

	/// Leading values per row that are not columns.
	pub fn offset(&self) -> usize {
		self.source.as_ref().map_or(0, |s| s.offset)
	}

	/// Row `r` with its leading values, if loaded.
	pub fn row(&self, r: usize) -> Option<&[Value]> {
		self.cache.get(r).map(Vec::as_slice)
	}

	/// Row `r`'s leading value `i` (the browse rowid is 0).
	pub fn lead(&self, r: usize, i: usize) -> Option<&Value> {
		self.cache.get(r)?.get(i)
	}

	/// Column `c` of row `r`, if loaded.
	pub fn value(&self, r: usize, c: usize) -> Option<&Value> {
		self.cache.get(r)?.get(self.offset() + c)
	}

	/// The loaded rows.
	pub const fn cache(&self) -> &RowCache<Vec<Value>> {
		&self.cache
	}

	/// Bumped whenever what it shows changed.
	pub const fn seq(&self) -> u64 {
		self.seq
	}

	/// Time from the start to the first page.
	pub const fn first_page(&self) -> Option<Duration> {
		self.first_page
	}

	/// Sets column `c` of row `r` (an edit shown before the refetch).
	pub fn set_value(&mut self, r: usize, c: usize, value: Value) {
		let offset = self.offset();
		if let Some(slot) = self
			.cache
			.get_mut(r)
			.and_then(|row| row.get_mut(offset + c))
		{
			*slot = value;
			self.seq += 1;
		}
	}

	/// Sets row `r`'s leading value `i` (a new rowid after a key edit).
	pub fn set_lead(&mut self, r: usize, i: usize, value: Value) {
		if let Some(slot) = self.cache.get_mut(r).and_then(|row| row.get_mut(i)) {
			*slot = value;
			self.seq += 1;
		}
	}

	/// Inserts `row` at `r` (a new record), counting it.
	pub fn insert_row(&mut self, r: usize, row: Vec<Value>) {
		self.cache.insert(r, row);
		self.count = Some(match self.count() {
			RowCount::Complete(n) => RowCount::Complete(n + 1),
			RowCount::Partial(n) => RowCount::Partial(n + 1),
			RowCount::Unknown => RowCount::Partial(r + 1),
		});
		self.seq += 1;
	}

	/// Removes row `r` (a deleted record), uncounting it.
	pub fn erase_row(&mut self, r: usize) {
		self.cache.erase(r);
		self.count = Some(match self.count() {
			RowCount::Complete(n) => RowCount::Complete(n.saturating_sub(1)),
			RowCount::Partial(n) => RowCount::Partial(n.saturating_sub(1)),
			RowCount::Unknown => RowCount::Unknown,
		});
		self.seq += 1;
	}

	/// Column `c`'s class by affinity, when the source gives one.
	pub fn affinity(&self, c: usize) -> Option<Class> {
		self
			.source
			.as_ref()
			.and_then(|s| s.affinity.get(c).copied().flatten())
	}

	/// Whether column `c`'s value in row `r` shows as binary.
	pub fn is_binary(&self, r: usize, c: usize) -> bool {
		let encoding = self.source.as_ref().and_then(|s| s.encoding);
		self
			.value(r, c)
			.is_some_and(|v| data::value_is_binary(v, encoding))
	}

	/// Cell (`r`, `c`) as the grid shows it (see the module docs).
	pub fn cell(&self, display: &Display, r: usize, c: usize) -> Cell<'_> {
		let Some(value) = self.value(r, c) else {
			return Cell::LOADING;
		};
		let encoding = self.source.as_ref().and_then(|s| s.encoding);
		match value {
			Value::Null => Cell::new(display.null_text.clone(), CellKind::Null),
			v if data::value_is_binary(v, encoding) => {
				let mut cell = Cell::new(display.blob_text.clone(), CellKind::Blob);
				if display.image_preview
					&& let Value::Blob(bytes) = v
				{
					cell.image = self.thumbs.get(&content_hash(bytes)).copied();
				}
				cell
			},
			v => {
				let numeric = match self.affinity(c) {
					Some(class) => matches!(class, Class::Integer | Class::Real),
					None => matches!(v, Value::Integer(_) | Value::Real(_)),
				};
				let kind = if numeric {
					CellKind::Number
				} else {
					CellKind::Plain
				};
				Cell::new(truncated(v.text(), display.symbol_limit), kind)
			},
		}
	}

	/// The full text an inline editor starts from.
	pub fn edit_text(&self, r: usize, c: usize) -> Cow<'_, str> {
		self.value(r, c).map_or(Cow::Borrowed(""), Value::text)
	}
}

/// `text` cut after `limit` characters with ` ...` (DB4S's symbol limit).
pub fn truncated(text: Cow<'_, str>, limit: usize) -> Cow<'_, str> {
	match text.char_indices().nth(limit) {
		Some((at, _)) => Cow::Owned(format!("{} ...", &text[..at])),
		None => text,
	}
}

/// A blob's thumbnail key.
fn content_hash(bytes: &[u8]) -> u64 {
	let mut h = DefaultHasher::new();
	bytes.hash(&mut h);
	h.finish()
}

/// Reads a page on the worker, decoding image thumbnails when asked.
fn page(
	c: &Conn,
	sql: &str,
	start: usize,
	asked: usize,
	encoding: Option<&'static encoding_rs::Encoding>,
	thumbs: bool,
) -> Result<Page, Failed> {
	let rows = c
		.fetch(
			sql,
			u64::try_from(start).unwrap_or(u64::MAX),
			u64::try_from(asked).unwrap_or(u64::MAX),
			encoding,
		)
		.map_err(|e| Failed::Sql(e.to_string()))?;
	let mut decoded = Vec::new();
	if thumbs {
		let mut seen = std::collections::HashSet::new();
		for value in rows.rows.iter().flatten() {
			if let Value::Blob(bytes) = value {
				let hash = content_hash(bytes);
				if seen.insert(hash)
					&& let Some(thumb) = thumbnail(bytes)
				{
					decoded.push((hash, thumb));
				}
			}
		}
	}
	Ok(Page {
		start,
		asked,
		columns: rows.columns,
		decltypes: rows.decltypes,
		rows: rows.rows,
		thumbs: decoded,
	})
}

/// A small premultiplied rendition of image `bytes` (DB4S's preview).
fn thumbnail(bytes: &[u8]) -> Option<Thumb> {
	let format = stencil_image::Format::sniff(bytes)?;
	let limits = stencil_image::Limits { side: 8192, pixels: 32 * 1024 * 1024 };
	let bitmap = stencil_image::decode(format, bytes, limits)
		.ok()?
		.premultiply();
	let mut levels = vec![bitmap];
	while levels
		.last()
		.is_some_and(|b| b.width.max(b.height) > THUMB_SIDE)
	{
		let next = stencil_image::halve(levels.last()?);
		levels = vec![next];
	}
	let small = levels.pop()?;
	Some(Thumb {
		width:  small.width,
		height: small.height,
		bytes:  small.pixels.iter().flat_map(|px| px.0).collect(),
	})
}

/// A read-only grid model over a [`QueryModel`] (the Execute SQL results).
pub struct Plain<'a> {
	/// The rows.
	pub model:   &'a mut QueryModel,
	/// The connection pages load through.
	pub db:      Option<&'a Db>,
	/// How cells read.
	pub display: &'a Display,
}

impl GridModel for Plain<'_> {
	fn rows(&self) -> usize {
		self.model.rows()
	}

	fn columns(&self) -> usize {
		self.model.columns().len()
	}

	fn header(&self, col: usize) -> Header<'_> {
		Header::new(self.model.columns().get(col).map_or("", String::as_str))
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		self.model.cell(self.display, row, col)
	}

	fn need(&mut self, rows: Range<usize>) {
		if let Some(db) = self.db {
			self.model.need(db, rows);
		}
	}

	fn edit_mode(&self, _row: usize, _col: usize) -> stencil_kit::grid::EditMode {
		stencil_kit::grid::EditMode::ReadOnly
	}

	fn edit_text(&self, row: usize, col: usize) -> Cow<'_, str> {
		self.model.edit_text(row, col)
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use stencil_sqlite::{
		Db, Value,
		conn::{OpenOptions, Source as LogSource, Target},
	};

	use super::{QueryModel, RowCount, Source, truncated};

	/// A memory database with `n` rows in `t(a)`.
	fn db(n: usize) -> Db {
		let db = Db::spawn(Arc::new(|| {}));
		db.call(move |c| {
			c.open(Target::Memory, &OpenOptions::default()).unwrap();
			c.execute(
				&format!(
					"CREATE TABLE t(a); WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c \
					 WHERE i<{n}) INSERT INTO t SELECT i FROM c;"
				),
				LogSource::User,
			)
			.unwrap();
		})
		.wait();
		db
	}

	fn source(chunk: usize) -> Source {
		Source {
			sql: String::from("SELECT rowid, a FROM t"),
			count_sql: None,
			offset: 1,
			encoding: None,
			chunk,
			limit: 10_000_000,
			affinity: Vec::new(),
			thumbs: false,
		}
	}

	/// Polls until nothing is in flight.
	fn settle(m: &mut QueryModel, db: &Db) {
		while m.busy() {
			db.call(|_| ()).wait();
			m.poll();
			m.follow_up(db);
		}
	}

	#[test]
	fn pages_load_around_the_view_and_the_count_completes() {
		let db = db(1000);
		let mut m = QueryModel::new();
		m.start(&db, source(100), false);
		assert_eq!(m.count(), RowCount::Unknown);
		settle(&mut m, &db);
		assert_eq!(m.count(), RowCount::Complete(1000));
		assert_eq!(m.columns(), ["a"]);
		assert_eq!(m.value(99, 0), Some(&Value::Integer(100)));
		assert_eq!(m.value(500, 0), None);
		m.need(&db, 500..510);
		settle(&mut m, &db);
		assert_eq!(m.value(505, 0), Some(&Value::Integer(506)));
		assert!(!m.complete());
		m.load_all(&db);
		settle(&mut m, &db);
		assert!(m.complete());
	}

	#[test]
	fn the_rows_limit_clips() {
		let db = db(30);
		let mut m = QueryModel::new();
		let mut s = source(10);
		s.limit = 20;
		m.start(&db, s, false);
		settle(&mut m, &db);
		assert_eq!(m.rows(), 20);
		assert_eq!(m.count(), RowCount::Complete(30));
		assert!(m.clipped());
	}

	#[test]
	fn a_restart_keeps_old_rows_until_its_first_page_and_drops_stale_jobs() {
		let db = db(50);
		let mut m = QueryModel::new();
		m.start(&db, source(10), false);
		settle(&mut m, &db);
		assert_eq!(m.value(0, 0), Some(&Value::Integer(1)));
		let mut s = source(10);
		s.sql = String::from("SELECT rowid, a * 2 FROM t");
		m.start(&db, s.clone(), true);
		assert_eq!(m.value(0, 0), Some(&Value::Integer(1)), "old rows stay");
		m.start(&db, s, true);
		settle(&mut m, &db);
		assert_eq!(m.value(0, 0), Some(&Value::Integer(2)));
	}

	#[test]
	fn the_symbol_limit_cuts_text() {
		assert_eq!(truncated("abcdef".into(), 3), "abc ...");
		assert_eq!(truncated("abc".into(), 3), "abc");
		assert_eq!(truncated("ééé".into(), 2), "éé ...");
	}
}
