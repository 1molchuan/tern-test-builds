//! The engine's side of [`crate::ops`]: a connection and what it keeps
//! between ops, with one function per op.
//!
//! [`Session::apply`] runs an [`Op`] to its [`Reply`]; [`crate::Db`] runs
//! it on its worker thread, a daemon in a session of its own.

use std::{
	collections::{HashMap, hash_map::DefaultHasher},
	hash::{Hash, Hasher},
	path::{Path, PathBuf},
	sync::Arc,
};

use parking_lot::Mutex;

use crate::{
	ObjectId, Value,
	conn::{Collations, Conn, OpenOptions, Rows, Target},
	find, format, ident,
	ops::{
		CellData, Event, Failed, Landed, Op, Opened, Page, PageCaps, Reply, Status, Thumb, Ticket,
	},
	project::{self, Project},
};

/// Longest side a cell thumbnail keeps, in px (a grid row is ~26px; this
/// leaves room for taller rows and the backing scale).
const THUMB_SIDE: u32 = 96;

/// Each model's current generation ([`crate::ops::Engine::stale`]),
/// shared with whoever marks them stale.
pub type Generations = Arc<Mutex<HashMap<u32, u64>>>;

/// One connection and what it keeps between ops.
pub struct Session {
	/// The connection.
	conn:        Conn,
	/// Each model's current generation: older paged reads are skipped.
	generations: Generations,
	/// What a page may carry.
	caps:        PageCaps,
}

impl Session {
	/// No database open yet; pages are bounded by `caps`.
	pub fn new(generations: Generations, caps: PageCaps) -> Self {
		Self { conn: Conn::new(), generations, caps }
	}

	/// The connection.
	pub const fn conn(&self) -> &Conn {
		&self.conn
	}

	/// The connection, to change.
	pub const fn conn_mut(&mut self) -> &mut Conn {
		&mut self.conn
	}

	/// Runs `op` (ticket `ticket`) to its reply; `out` gets the events it
	/// produces before it ends.
	pub fn apply(&mut self, _ticket: Ticket, op: Op, _out: &mut dyn FnMut(Event)) -> Reply {
		let c = &mut self.conn;
		match op {
			Op::Open { target, options, quotes, project } => {
				let _span = tracing::debug_span!("open_database").entered();
				ident::set_quotes(quotes);
				Reply::Opened(open(c, target, &options, project))
			},
			Op::Close => {
				let result = c.close().map(|()| String::new()).map_err(|e| e.to_string());
				Reply::Landed(land(c, result, false))
			},
			Op::Configure { quotes } => {
				ident::set_quotes(quotes);
				Reply::Landed(land(c, Ok(String::new()), false))
			},
			Op::Refresh { schema } => Reply::Landed(land(c, Ok(String::new()), schema)),
			Op::Write => {
				let result = c
					.release_all()
					.map(|()| String::new())
					.map_err(|e| e.to_string());
				Reply::Landed(land(c, result, false))
			},
			Op::Revert => {
				let result = c
					.revert_all()
					.map(|()| String::new())
					.map_err(|e| e.to_string());
				Reply::Landed(land(c, result, true))
			},
			Op::Undo => {
				let result = c.undo().map(|()| String::new()).map_err(|e| e.to_string());
				Reply::Landed(land(c, result, true))
			},
			Op::AllowCollation(name) => {
				let result = match name {
					Some(name) => c.allow_collation(&name),
					None => c.set_collation_policy(Collations::Fallback),
				};
				let result = result.map(|()| String::new()).map_err(|e| e.to_string());
				Reply::Landed(land(c, result, true))
			},
			Op::Count { model, generation, sql, count_sql } => {
				if self.stale(model, generation) {
					return Reply::Counted(Err(Failed::Stale));
				}
				let _span = tracing::debug_span!("browse count", generation).entered();
				Reply::Counted(count(&self.conn, &sql, count_sql.as_deref()))
			},
			Op::Page { model, generation, sql, start, asked, lead, encoding, thumbs } => {
				if self.stale(model, generation) {
					return Reply::Paged(Err(Failed::Stale));
				}
				let _span = tracing::debug_span!("browse page", start, rows = asked).entered();
				let encoding = encoding
					.as_deref()
					.and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()));
				let ask = PageAsk { start, asked, lead, encoding, thumbs };
				Reply::Paged(page(&self.conn, &sql, &ask, self.caps))
			},
			Op::Value { sql } => Reply::Value(c.query_value(&sql).map_err(|e| e.to_string())),
			Op::Rows { sql, limit, readonly } => Reply::Rows(
				if readonly {
					c.query_readonly(&sql, limit.unwrap_or(u64::MAX))
				} else {
					c.fetch_all(&sql, None).map(|mut rows| {
						if let Some(limit) = limit {
							rows
								.rows
								.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
						}
						rows
					})
				}
				.map_err(|e| e.to_string()),
			),
			Op::LoadCell { table, column, rowid } => Reply::Cell(load_cell(c, &table, &column, rowid)),
			Op::Databases => Reply::Databases(c.databases().map_err(|e| e.to_string())),
			Op::Pragmas { names } => Reply::Values(
				names
					.iter()
					.map(|name| c.pragma("main", name))
					.collect::<crate::Result<Vec<_>>>()
					.map_err(|e| e.to_string()),
			),
			Op::CheckFormat { table, column, expr } => Reply::Text(
				format::check_custom(c, &table, &column, &expr)
					.map(|()| String::new())
					.map_err(|e| e.to_string()),
			),
			Op::Verdicts { escape, batch } => Reply::Verdicts(
				batch
					.iter()
					.map(|(format, text)| format.matches_in(c, text, escape))
					.collect(),
			),
			Op::Find { search, pattern, options } => {
				let _span =
					tracing::debug_span!("find", back = search.back, rows = search.rows).entered();
				let matcher =
					find::Matcher::new(&pattern, options).map_err(|e| format!("Bad pattern: {e}"));
				Reply::Found(matcher.and_then(|matcher| {
					find::find_next(c, &search, &matcher).map_err(|e| e.to_string())
				}))
			},
			Op::Inserts { objects } => Reply::Text(inserts(c, &objects).map_err(|e| e.to_string())),
		}
	}

	/// Whether `generation` of `model` is older than its current one.
	fn stale(&self, model: u32, generation: u64) -> bool {
		self
			.generations
			.lock()
			.get(&model)
			.is_some_and(|&current| current > generation)
	}
}

/// `conn`'s status.
pub fn status(conn: &Conn) -> Status {
	let mut live = Project::default();
	if let Err(e) = live.sync_from(conn) {
		tracing::warn!(error = %e, "couldn't read the project's live state");
	}
	Status {
		dirty:      conn.dirty(),
		can_undo:   conn.can_undo(),
		read_only:  conn.read_only(),
		memory:     conn.is_memory(),
		encoding:   conn.encoding().unwrap_or_default(),
		pragmas:    live.pragmas,
		attached:   live.attached,
		collations: conn.pending_collations(),
	}
}

/// A job's [`Landed`]: its result, the status after it and, with
/// `schema`, the schema read again.
pub fn land(conn: &mut Conn, result: Result<String, String>, schema: bool) -> Landed {
	let schema = schema
		.then(|| conn.reload_schema().ok().map(|()| conn.schema().clone()))
		.flatten();
	Landed { result, status: status(conn), schema }
}

/// Opens `target`, applies a project's attachments and pragmas and reads
/// its settings against the schema.
fn open(
	c: &mut Conn,
	target: Target,
	options: &OpenOptions,
	project: Option<(PathBuf, String)>,
) -> Result<Opened, String> {
	let report = c.open(target, options).map_err(|e| e.to_string())?;
	let mut warnings: Vec<String> = report
		.extension_errors
		.iter()
		.map(|(path, error)| format!("{}: {error}", path.display()))
		.collect();
	warnings.extend(
		report
			.startup_sql_error
			.map(|e| format!("Startup SQL: {e}")),
	);
	let mut read = None;
	if let Some((path, xml)) = project {
		apply_head(c, &xml, &path, &mut warnings);
		let schema = c.schema().clone();
		let mut columns = |id: &ObjectId| {
			schema
				.relation(id)
				.map(|r| r.fields().iter().map(|f| f.name.clone()).collect())
		};
		match project::read(&xml, &path, &mut columns) {
			Ok(project) => read = Some(project),
			Err(e) => warnings.push(format!("Project: {e}")),
		}
	}
	Ok(Opened { status: status(c), schema: c.schema().clone(), warnings, project: read })
}

/// Attaches a project's databases and sets its pragmas.
fn apply_head(c: &mut Conn, xml: &str, path: &Path, warnings: &mut Vec<String>) {
	match project::head(xml, path) {
		Ok(head) => {
			for attached in &head.attached {
				if let Err(e) = c.attach(&attached.path, &attached.schema) {
					warnings.push(format!("Attaching {}: {e}", attached.path.display()));
				}
			}
			for (name, value) in head.pragmas.pairs() {
				if let Err(e) = c.set_pragma("main", name, &value) {
					warnings.push(format!("PRAGMA {name}: {e}"));
				}
			}
			let _ = c.reload_schema();
		},
		Err(e) => warnings.push(format!("Project: {e}")),
	}
}

/// Counts `sql`'s rows, or runs `count_sql` for them.
fn count(c: &Conn, sql: &str, count_sql: Option<&str>) -> Result<u64, Failed> {
	match count_sql {
		Some(sql) => c.query_value(sql).map(|v| match v {
			Value::Integer(i) => u64::try_from(i).unwrap_or(0),
			other => other.text().trim().parse().unwrap_or(0),
		}),
		None => c.count(sql),
	}
	.map_err(|e| Failed::Sql(e.to_string()))
}

/// What [`page`] reads.
struct PageAsk {
	/// The first row.
	start:    u64,
	/// Rows asked for.
	asked:    u64,
	/// Leading values per row never cut.
	lead:     u32,
	/// The text encoding.
	encoding: Option<&'static encoding_rs::Encoding>,
	/// Decode image thumbnails.
	thumbs:   bool,
}

/// Reads a page within `caps`, decoding image thumbnails when asked.
fn page(c: &Conn, sql: &str, ask: &PageAsk, caps: PageCaps) -> Result<Page, Failed> {
	let rows = c
		.fetch(sql, ask.start, ask.asked, ask.encoding)
		.map_err(|e| Failed::Sql(e.to_string()))?;
	let mut end = u64::try_from(rows.rows.len()).unwrap_or(u64::MAX) < ask.asked;
	let mut out = Page {
		start: ask.start,
		columns: rows.columns,
		decltypes: rows.decltypes,
		rows: Vec::with_capacity(rows.rows.len()),
		end,
		..Page::default()
	};
	let lead = usize::try_from(ask.lead).unwrap_or(usize::MAX);
	// Each blob's key and whether it decoded.
	let mut seen: HashMap<u64, bool> = HashMap::new();
	let mut bytes = 0usize;
	for (r, mut row) in rows.rows.into_iter().enumerate() {
		if caps.bytes.is_some_and(|max| bytes >= max) && !out.rows.is_empty() {
			end = false;
			break;
		}
		let r32 = u32::try_from(r).unwrap_or(u32::MAX);
		for (i, value) in row.iter_mut().enumerate() {
			let i32 = u32::try_from(i).unwrap_or(u32::MAX);
			if ask.thumbs
				&& let Value::Blob(blob) = &*value
			{
				let key = content_hash(blob);
				let shown = *seen.entry(key).or_insert_with(|| match thumbnail(blob) {
					Some(thumb) => {
						out.thumbs.push((key, thumb));
						true
					},
					None => false,
				});
				if shown {
					out.thumb_of.push((r32, i32, key));
				}
			}
			if i >= lead
				&& let Some(max) = caps.cell_bytes
				&& let Some(full) = cut(value, max)
			{
				out.cut.push((r32, i32, full));
			}
			bytes += cell_bytes(value);
		}
		out.rows.push(row);
	}
	out.end = end;
	Ok(out)
}

/// The bytes a value carries.
fn cell_bytes(value: &Value) -> usize {
	match value {
		Value::Text(text) => text.len(),
		Value::Blob(blob) => blob.len(),
		_ => 8,
	}
}

/// Shortens a text or blob over `max` bytes to its first `max` (text at a
/// character boundary); its full length when it did.
fn cut(value: &mut Value, max: usize) -> Option<u64> {
	match value {
		Value::Text(text) if text.len() > max => {
			let full = u64::try_from(text.len()).unwrap_or(u64::MAX);
			let mut at = max;
			while !text.is_char_boundary(at) {
				at -= 1;
			}
			text.truncate(at);
			Some(full)
		},
		Value::Blob(blob) if blob.len() > max => {
			let full = u64::try_from(blob.len()).unwrap_or(u64::MAX);
			blob.truncate(max);
			Some(full)
		},
		_ => None,
	}
}

/// A blob's thumbnail key.
fn content_hash(bytes: &[u8]) -> u64 {
	let mut h = DefaultHasher::new();
	bytes.hash(&mut h);
	h.finish()
}

/// A small premultiplied rendition of image `bytes` (DB4S's preview).
fn thumbnail(bytes: &[u8]) -> Option<Thumb> {
	let format = stencil_image::Format::sniff(bytes)?;
	let limits = stencil_image::Limits { side: 8192, pixels: 32 * 1024 * 1024 };
	let mut small = stencil_image::decode(format, bytes, limits)
		.ok()?
		.premultiply();
	while small.width.max(small.height) > THUMB_SIDE {
		small = stencil_image::halve(&small);
	}
	Some(Thumb {
		width:  small.width,
		height: small.height,
		bytes:  small.pixels.iter().flat_map(|px| px.0).collect(),
	})
}

/// Column `column` of `table`'s row with rowid `rowid`, and the rows
/// before it.
fn load_cell(c: &Conn, table: &ObjectId, column: &str, rowid: i64) -> Result<CellData, String> {
	let sql = format!(
		"SELECT {}, (SELECT count(*) FROM {} WHERE _rowid_ < {rowid}) FROM {} WHERE _rowid_ = \
		 {rowid}",
		ident::quote(column),
		table.sql(),
		table.sql()
	);
	let rows = c.fetch_all(&sql, None).map_err(|e| e.to_string())?;
	let row = rows
		.rows
		.into_iter()
		.next()
		.ok_or_else(|| format!("no row has rowid {rowid}"))?;
	let mut values = row.into_iter();
	let value = values.next().unwrap_or_default();
	let row = match values.next() {
		Some(Value::Integer(n)) => u64::try_from(n).unwrap_or(0),
		_ => 0,
	};
	Ok(CellData { value, row })
}

/// Each statement followed, for a table, by its rows as `INSERT`s.
fn inserts(c: &Conn, objects: &[(String, Option<ObjectId>)]) -> crate::Result<String> {
	use std::fmt::Write as _;
	let mut out = String::new();
	for (sql, table) in objects {
		out.push_str(sql);
		out.push_str(";\n");
		let Some(table) = table else {
			continue;
		};
		let rows: Rows = c.fetch_all(&format!("SELECT * FROM {};", table.sql()), None)?;
		for row in rows.rows {
			let values: Vec<String> = row.iter().map(ident::literal).collect();
			writeln!(out, "INSERT INTO {} VALUES({});", table.sql(), values.join(",")).ok();
		}
	}
	Ok(out)
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use parking_lot::Mutex;

	use super::Session;
	use crate::{
		Value,
		conn::{OpenOptions, Source, Target},
		find,
		ident::Quotes,
		ops::{Failed, Op, PageCaps, Reply},
	};

	fn session(rows: usize, caps: PageCaps) -> Session {
		let mut s = Session::new(Arc::new(Mutex::new(Default::default())), caps);
		let reply = s.apply(
			1,
			Op::Open {
				target:  Target::Memory,
				options: OpenOptions::default(),
				quotes:  Quotes::Double,
				project: None,
			},
			&mut |_| {},
		);
		let Reply::Opened(Ok(opened)) = reply else {
			panic!("didn't open: {reply:?}");
		};
		assert!(opened.status.memory);
		s.conn_mut()
			.execute_clean(
				&format!(
					"CREATE TABLE t(a, b); WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM \
					 c WHERE i<{rows}) INSERT INTO t SELECT i, printf('row %d', i) FROM c;"
				),
				Source::App,
			)
			.unwrap();
		s
	}

	fn page(s: &mut Session, generation: u64, start: u64, asked: u64) -> Reply {
		s.apply(
			2,
			Op::Page {
				model: 7,
				generation,
				sql: String::from("SELECT rowid, a, b FROM t"),
				start,
				asked,
				lead: 1,
				encoding: None,
				thumbs: false,
			},
			&mut |_| {},
		)
	}

	#[test]
	fn open_reports_status_and_schema() {
		let mut s = session(3, PageCaps::default());
		let reply = s.apply(3, Op::Refresh { schema: true }, &mut |_| {});
		let Reply::Landed(landed) = reply else {
			panic!("{reply:?}");
		};
		assert!(
			landed
				.schema
				.is_some_and(|schema| { schema.table(&crate::ObjectId::main("t")).is_some() })
		);
		assert!(!landed.status.dirty);
	}

	#[test]
	fn pages_end_only_where_the_data_does() {
		let mut s = session(25, PageCaps::default());
		let Reply::Paged(Ok(first)) = page(&mut s, 1, 0, 10) else {
			panic!("no page");
		};
		assert_eq!(first.rows.len(), 10);
		assert!(!first.end);
		let Reply::Paged(Ok(last)) = page(&mut s, 1, 20, 10) else {
			panic!("no page");
		};
		assert_eq!(last.start, 20);
		assert_eq!(last.rows.len(), 5);
		assert!(last.end, "the data ended inside the page");
		assert_eq!(last.rows[0][1], Value::Integer(21));
	}

	#[test]
	fn caps_end_pages_early_and_cut_long_cells() {
		let caps = PageCaps { bytes: Some(40), cell_bytes: Some(4) };
		let mut s = session(25, caps);
		let Reply::Paged(Ok(p)) = page(&mut s, 1, 0, 25) else {
			panic!("no page");
		};
		assert!(p.rows.len() < 25 && !p.rows.is_empty());
		assert!(!p.end, "a page cut short by the caps has more");
		assert_eq!(p.rows[0][2], Value::Text(String::from("row ")));
		assert!(p.cut.contains(&(0, 2, 5)));
		assert!(!p.cut.iter().any(|&(_, col, _)| col == 0), "lead values are never cut");
	}

	#[test]
	fn stale_reads_are_skipped() {
		let generations = Arc::new(Mutex::new(std::collections::HashMap::new()));
		let mut s = Session::new(Arc::clone(&generations), PageCaps::default());
		s.conn_mut()
			.open(Target::Memory, &OpenOptions::default())
			.unwrap();
		s.conn_mut()
			.execute_clean("CREATE TABLE t(a, b); INSERT INTO t VALUES(1, 2);", Source::App)
			.unwrap();
		generations.lock().insert(7, 2);
		assert!(matches!(page(&mut s, 1, 0, 10), Reply::Paged(Err(Failed::Stale))));
		let count = Op::Count {
			model:      7,
			generation: 1,
			sql:        String::from("SELECT * FROM t"),
			count_sql:  None,
		};
		assert!(matches!(s.apply(3, count, &mut |_| {}), Reply::Counted(Err(Failed::Stale))));
		assert!(matches!(page(&mut s, 2, 0, 10), Reply::Paged(Ok(p)) if p.rows.len() == 1));
	}

	#[test]
	fn find_reports_the_first_match_or_a_bad_pattern() {
		let mut s = session(30, PageCaps::default());
		let search = find::Search {
			sql:      String::from("SELECT rowid, a, b FROM t"),
			encoding: None,
			cols:     vec![1, 2],
			rows:     30,
			start:    (0, 0),
			include:  true,
			back:     false,
		};
		let found = s.apply(
			4,
			Op::Find {
				search:  search.clone(),
				pattern: String::from("ROW 12"),
				options: find::Options::default(),
			},
			&mut |_| {},
		);
		assert!(matches!(found, Reply::Found(Ok(Some((11, 2))))), "{found:?}");
		let bad = s.apply(
			5,
			Op::Find {
				search,
				pattern: String::from("("),
				options: find::Options { regex: true, ..find::Options::default() },
			},
			&mut |_| {},
		);
		assert!(matches!(bad, Reply::Found(Err(_))));
	}
}
