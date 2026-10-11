//! The operations a database view asks of its engine, as data.
//!
//! A view hands an [`Engine`] [`Op`]s ([`Engine::submit`]) and takes the
//! [`Event`]s they produce ([`Engine::drain`]), each under the [`Ticket`]
//! its op got. The engine is the in-process worker ([`crate::Db`]) or a
//! session in a host's daemon; either way nothing but owned, serializable
//! data crosses, so a view builds on every target.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use stencil_encoding::base64::{Engine as _, STANDARD};

use crate::{
	ObjectId, Value,
	conn::{Log, OpenOptions, Rows, Target},
	find,
	format::CondFormat,
	ident::Quotes,
	project::{Attached, Pragmas, Project},
	schema::Schema,
};

/// An op's number, given by [`Engine::submit`].
pub type Ticket = u64;

/// One operation on the engine's connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Op {
	/// Opens `target` (closing what was open), applies a project's
	/// attachments and pragmas and reads its settings: `project` is its
	/// path and XML. Generated SQL quotes names with `quotes` from now on.
	/// → [`Reply::Opened`].
	Open {
		/// What to open.
		target:  Target,
		/// The preferences it opens with.
		options: OpenOptions,
		/// How generated SQL quotes names.
		quotes:  Quotes,
		/// A project to apply: its path and XML.
		project: Option<(PathBuf, String)>,
	},
	/// Closes the database without committing. → [`Reply::Landed`].
	Close,
	/// Generated SQL quotes names with `quotes` from now on. →
	/// [`Reply::Landed`].
	Configure {
		/// The style.
		quotes: Quotes,
	},
	/// Reads the status (and the schema again with `schema`). →
	/// [`Reply::Landed`].
	Refresh {
		/// Read the schema again.
		schema: bool,
	},
	/// Write Changes: releases every savepoint. → [`Reply::Landed`].
	Write,
	/// Revert Changes: rolls every savepoint back. → [`Reply::Landed`]
	/// with the schema.
	Revert,
	/// Undo: back to the last undo point. → [`Reply::Landed`] with the
	/// schema.
	Undo,
	/// Allows the stand-in for collation `name`, or for every collation
	/// from now on with `None`. → [`Reply::Landed`] with the schema.
	AllowCollation(Option<String>),
	/// Counts the rows of model `model`'s query (`count_sql` instead when
	/// given); skipped once the model moved past `generation`
	/// ([`Engine::stale`]). → [`Reply::Counted`].
	Count {
		/// The model asking.
		model:      u32,
		/// The model's generation when it asked.
		generation: u64,
		/// The query.
		sql:        String,
		/// The query counting it, when not `sql` itself.
		count_sql:  Option<String>,
	},
	/// Reads `asked` rows of model `model`'s query from row `start`;
	/// skipped once the model moved past `generation`. → [`Reply::Paged`].
	Page {
		/// The model asking.
		model:      u32,
		/// The model's generation when it asked.
		generation: u64,
		/// The query.
		sql:        String,
		/// The first row.
		start:      u64,
		/// Rows asked for.
		asked:      u64,
		/// Leading values per row that are never cut (rowid, keys).
		lead:       u32,
		/// The text encoding's label (`encoding_rs`), when not UTF-8.
		encoding:   Option<String>,
		/// Decode image thumbnails.
		thumbs:     bool,
	},
	/// The first value of `sql`'s first row. → [`Reply::Value`].
	Value {
		/// The query.
		sql: String,
	},
	/// Every row of `sql` (at most `limit`); with `readonly`, only a
	/// read-only statement returning columns runs. → [`Reply::Rows`].
	Rows {
		/// The query.
		sql:      String,
		/// Rows at most.
		limit:    Option<u64>,
		/// Refuse statements that write.
		readonly: bool,
	},
	/// Column `column` of the row of `table` with rowid `rowid`, and the
	/// rows before it. → [`Reply::Cell`].
	LoadCell {
		/// The table.
		table:  ObjectId,
		/// The column.
		column: String,
		/// The row.
		rowid:  i64,
	},
	/// The databases open on the connection: (schema, file). →
	/// [`Reply::Databases`].
	Databases,
	/// The values of pragmas `names` on `main`. → [`Reply::Values`].
	Pragmas {
		/// The pragmas.
		names: Vec<String>,
	},
	/// Vets custom display format `expr` of `column` in `table`. →
	/// [`Reply::Text`] (empty when it is fine).
	CheckFormat {
		/// The table.
		table:  ObjectId,
		/// The column.
		column: String,
		/// The expression.
		expr:   String,
	},
	/// Whether each cell text matches its conditional format, as SQLite
	/// decides (`escape`: the filter escape character). →
	/// [`Reply::Verdicts`], in order.
	Verdicts {
		/// The filter escape character.
		escape: Option<char>,
		/// Each format with the text of the cell asked about.
		batch:  Vec<(CondFormat, String)>,
	},
	/// The first match of `pattern` under `options` in `search`. →
	/// [`Reply::Found`].
	Find {
		/// Where to look.
		search:  find::Search,
		/// What to look for.
		pattern: String,
		/// How.
		options: find::Options,
	},
	/// The text a drag of schema objects carries: each `CREATE` statement
	/// followed, for tables, by their rows as `INSERT`s. → [`Reply::Text`].
	Inserts {
		/// Each object's statement, and the table whose rows follow it.
		objects: Vec<(String, Option<ObjectId>)>,
	},
}

/// What an op produces.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
	/// The op finished.
	Done(Reply),
}

/// How an op ended.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Reply {
	/// [`Op::Open`]'s result.
	Opened(Result<Opened, String>),
	/// A lifecycle or status op's result.
	Landed(Landed),
	/// [`Op::Count`]'s result.
	Counted(Result<u64, Failed>),
	/// [`Op::Page`]'s result.
	Paged(Result<Page, Failed>),
	/// [`Op::Rows`]'s result.
	Rows(Result<Rows, String>),
	/// [`Op::Value`]'s result.
	Value(Result<Value, String>),
	/// [`Op::Pragmas`]' result.
	Values(Result<Vec<Value>, String>),
	/// A text result ([`Op::CheckFormat`], [`Op::Inserts`]).
	Text(Result<String, String>),
	/// [`Op::LoadCell`]'s result.
	Cell(Result<CellData, String>),
	/// [`Op::Databases`]' result.
	Databases(Result<Vec<(String, String)>, String>),
	/// [`Op::Verdicts`]' result.
	Verdicts(Vec<bool>),
	/// [`Op::Find`]'s result: the match (row, row value).
	Found(Result<Option<(usize, usize)>, String>),
}

/// An opened database.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Opened {
	/// The status.
	pub status:   Status,
	/// The schema.
	pub schema:   Schema,
	/// Problems that didn't stop the open (an extension that failed to
	/// load, the startup SQL failing, a project's attachment).
	pub warnings: Vec<String>,
	/// The project read with the database's columns, when one was applied.
	pub project:  Option<Project>,
}

/// A job's result as a view applies it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Landed {
	/// A detail for the job's toast, or SQLite's message.
	pub result: Result<String, String>,
	/// The connection's status after it.
	pub status: Status,
	/// The schema after it, when read again.
	pub schema: Option<Schema>,
}

/// What the connection reports after each job.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
	/// Edits wait for Write Changes.
	pub dirty:      bool,
	/// Undo has a change to go back.
	pub can_undo:   bool,
	/// Opened read-only (asked for, or a file the engine can't write).
	pub read_only:  bool,
	/// An in-memory database.
	pub memory:     bool,
	/// The database's text encoding (`UTF-8`, …).
	pub encoding:   String,
	/// The live values of the pragmas a project stores (DB4S counts a
	/// change to them as a project change).
	pub pragmas:    Pragmas,
	/// The attached databases, as a project stores them.
	pub attached:   Vec<Attached>,
	/// Collations the database asked for that SQLite doesn't know and the
	/// user hasn't allowed yet (DB4S's "Collation needed! Proceed?").
	pub collations: Vec<String>,
}

/// Why a paged read brought nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failed {
	/// A newer start of its model made it pointless.
	Stale,
	/// SQLite's message.
	Sql(String),
}

/// Rows of a paged query.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
	/// Its first row.
	pub start:     u64,
	/// The columns.
	pub columns:   Vec<String>,
	/// Their declared types.
	pub decltypes: Vec<Option<String>>,
	/// The rows.
	pub rows:      Vec<Vec<Value>>,
	/// The data ended inside this page (a page cut short by
	/// [`PageCaps::bytes`] has more).
	pub end:       bool,
	/// Cells sent shortened: (row in page, value in row, full byte length).
	pub cut:       Vec<(u32, u32, u64)>,
	/// Thumbnails of image blobs, by key.
	pub thumbs:    Vec<(u64, Thumb)>,
	/// The cells showing them: (row in page, value in row, key).
	pub thumb_of:  Vec<(u32, u32, u64)>,
}

/// A decoded thumbnail (premultiplied RGBA8).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumb {
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
	/// Pixels.
	#[serde(serialize_with = "base64_bytes", deserialize_with = "bytes_base64")]
	pub bytes:  Vec<u8>,
}

/// Bytes as base64 text.
fn base64_bytes<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
	serializer.serialize_str(&STANDARD.encode(bytes))
}

/// Bytes from base64 text.
fn bytes_base64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
	let text = String::deserialize(deserializer)?;
	STANDARD.decode(text).map_err(serde::de::Error::custom)
}

/// How much one page may carry (an engine across a link sends less).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageCaps {
	/// Bytes of cell data per page at most (the page ends early).
	pub bytes:      Option<usize>,
	/// Bytes per text or blob cell at most (longer ones are cut).
	pub cell_bytes: Option<usize>,
}

/// A cell read by [`Op::LoadCell`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CellData {
	/// Its value.
	pub value: Value,
	/// Rows before its row (its row in the unsorted table).
	pub row:   u64,
}

/// The engine a view drives: in process, or a daemon session.
pub trait Engine {
	/// Queues `op` after the ops before it; its events come under the
	/// returned ticket.
	fn submit(&self, op: Op) -> Ticket;
	/// The events since the last drain, oldest first.
	fn drain(&self) -> Vec<(Ticket, Event)>;
	/// Interrupts the statement running now; ops queued after it still run.
	fn interrupt(&self);
	/// Gives up on `ticket` (its op stops at its next check).
	fn cancel(&self, ticket: Ticket);
	/// [`Op::Page`] and [`Op::Count`] ops of `model` older than
	/// `generation` are skipped.
	fn stale(&self, model: u32, generation: u64);
	/// The statement log.
	fn log(&self) -> &Log;
	/// Rows per page this engine wants for `preferred` (the preference).
	fn chunk(&self, preferred: usize) -> usize;
}
