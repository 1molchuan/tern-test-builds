//! Apache Parquet files as SQLite tables: how Tern's database block browses,
//! filters, sorts and queries a `.parquet` file without importing it.
//!
//! [`register`] adds to a connection:
//!
//! - the `parquet` module. `CREATE VIRTUAL TABLE trips USING
//!   parquet('trips.parquet')` makes the file's top-level fields the table's
//!   columns (types mapped as [`cell`] lists) and its rows the table's rows,
//!   rowids counting from 0. The table is read-only and reads the file in
//!   place; a relative path starts at the database's directory.
//! - `parquet_file_metadata(path)`, `parquet_schema(path)`,
//!   `parquet_metadata(path)` and `parquet_kv_metadata(path)`, table-valued
//!   functions over the file's footer ([`meta`]).
//!
//! # Reading only what a statement needs
//!
//! - Columns decode lazily, a batch at a time, and only those SQLite asks a
//!   value of ([`scan`]): `SELECT name FROM t WHERE age > 30` decodes `name`
//!   only around rows that passed.
//! - Row groups and pages whose statistics rule out a `WHERE` comparison (`=`,
//!   `<`, `>=`, `IN`, `IS NULL`, …) are skipped ([`prune`]), and rowid bounds
//!   go straight to their rows.
//! - Without a `WHERE`, `LIMIT … OFFSET …` starts at the offset, skipping pages
//!   through the offset index, so paging deep into a file costs what the first
//!   page does; and an `ORDER BY` on plain columns with such a `LIMIT` sorts
//!   the key columns alone and gathers just the rows of the page ([`sort`]).
//!
//! String and binary columns decode as Arrow views, without copying values
//! out of their pages.
//!
//! # Example
//!
//! ```ignore
//! let db = rusqlite::Connection::open_in_memory()?;
//! stencil_db::parquet::register(&db)?;
//! db.execute_batch(&stencil_db::parquet::create_table("trips", "trips.parquet".as_ref()))?;
//! let late: i64 = db.query_row(
//! 	"SELECT count(*) FROM trips WHERE pickup >= '2024-06-01'",
//! 	[],
//! 	|row| row.get(0),
//! )?;
//! ```

mod cell;
mod compare;
mod input;
mod meta;
mod prune;
mod scan;
mod sort;
mod source;
#[cfg(test)]
mod tests;
mod text;
mod vtab;

use std::path::{Path, PathBuf};

use rusqlite::{Connection, vtab::Module};

/// The module name `CREATE VIRTUAL TABLE … USING` takes.
pub const MODULE: &str = "parquet";

/// Registers the `parquet` module and the metadata functions on `db`.
///
/// # Errors
///
/// SQLite refuses a registration (out of memory).
pub fn register(db: &Connection) -> rusqlite::Result<()> {
	const TABLE: Module<'static, vtab::Table> = Module::read_only_module();
	db.create_module(c"parquet", &TABLE, None)?;
	meta::register(db)
}

/// Whether `head`, a file's first bytes, starts like a Parquet file
/// (`PAR1`; encrypted footers, `PARE`, aren't read).
pub fn is_parquet(head: &[u8]) -> bool {
	head.starts_with(b"PAR1")
}

/// The statement making `path` table `name` in the main schema:
/// `CREATE VIRTUAL TABLE "main"."name" USING parquet('path')`.
pub fn create_table(name: &str, path: &Path) -> String {
	let path = path.to_string_lossy().replace('\'', "''");
	format!("CREATE VIRTUAL TABLE \"main\".{} USING {MODULE}('{path}')", source::quote(name))
}

/// Why a Parquet file can't be read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The file can't be opened or read.
	#[error("cannot read {}: {source}", path.display())]
	Io {
		/// The file.
		path:   PathBuf,
		/// What the system said.
		source: std::io::Error,
	},
	/// The file isn't Parquet, or is encrypted, corrupt or cut short.
	#[error("{} is not a readable Parquet file: {source}", path.display())]
	Parquet {
		/// The file.
		path:   PathBuf,
		/// What the reader said.
		source: parquet::errors::ParquetError,
	},
	/// Decoded values didn't fit together (a corrupt file).
	#[error("cannot decode {}: {source}", path.display())]
	Arrow {
		/// The file.
		path:   PathBuf,
		/// What Arrow said.
		source: arrow_schema::ArrowError,
	},
	/// SQLite failed handing over a value list.
	#[error("{0}")]
	Sqlite(String),
	/// The statement was interrupted while sorting.
	#[error("interrupted")]
	Interrupted,
	/// The file ended before a row its footer promised.
	#[error("the file has fewer rows than its footer says")]
	Exhausted,
}
