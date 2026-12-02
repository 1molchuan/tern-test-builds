//! What a database block opens: the one list of file formats that
//! [`crate::sqlite::conn::Conn`] opens files by and Tern routes files,
//! fills its dialogs and registers file associations with.
//!
//! A format either is a SQLite database ([`Opens::Database`]) or opens as a
//! read-only table of an in-memory database through its own virtual table
//! module ([`Opens::Table`]). Adding a table format: a module implementing
//! `table::Table` and its `Open`, and an entry here.

use std::path::Path;

/// A kind of file a database block opens.
#[derive(Debug)]
pub struct Format {
	/// What it is called, singular (`Parquet file`).
	name_key:       &'static str,
	/// The file extensions it goes by, lowercase without the dot.
	pub extensions: &'static [&'static str],
	/// Its MIME types.
	pub mime:       &'static [&'static str],
	/// The bytes its files start with; empty when they have none.
	magic:          &'static [u8],
	/// Whether its files are text people also read and edit as such: a
	/// block on one offers that text in its place (Tern's Table / Text
	/// switch), and a link to one of its lines opens the text.
	pub text:       bool,
	/// How a block opens it.
	pub opens:      Opens,
}

/// How a database block opens a [`Format`].
#[derive(Debug)]
pub enum Opens {
	/// As the SQLite database it is.
	Database,
	/// Read-only, as one table of an in-memory database.
	Table(TableFormat),
}

/// A format that opens as a virtual table.
#[derive(Debug)]
pub struct TableFormat {
	/// The module `CREATE VIRTUAL TABLE … USING` names.
	pub module:           &'static str,
	/// Opens a file of it.
	#[cfg(native)]
	pub(crate) open:      crate::table::Open,
	/// Opens a large file of it on its leading rows while the rest is read,
	/// when the format can.
	#[cfg(native)]
	pub(crate) head:      Option<crate::table::load::OpenHead>,
	/// Registers its SQL functions on a connection.
	#[cfg(native)]
	pub(crate) functions: Option<fn(&rusqlite::Connection) -> rusqlite::Result<()>>,
}

/// SQLite database files.
pub const SQLITE: Format = Format {
	name_key:   "file_format.sqlite_database",
	extensions: &["db", "sqlite", "sqlite3", "db3"],
	mime:       &["application/vnd.sqlite3", "application/x-sqlite3"],
	magic:      b"SQLite format 3\0",
	text:       false,
	opens:      Opens::Database,
};

/// Apache Parquet files (`PAR1`; encrypted footers, `PARE`, aren't read).
pub const PARQUET: Format = Format {
	name_key:   "file_format.parquet_file",
	extensions: &["parquet"],
	mime:       &["application/vnd.apache.parquet"],
	magic:      b"PAR1",
	text:       false,
	opens:      Opens::Table(TableFormat {
		module:                   "parquet",
		#[cfg(native)]
		open:                     crate::parquet::open,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                Some(crate::parquet::register_functions),
	}),
};

/// Comma-, tab-, semicolon- or pipe-separated text.
pub const CSV: Format = Format {
	name_key:   "file_format.csv_or_tsv_file",
	extensions: &["csv", "tsv", "tab"],
	mime:       &["text/csv", "text/tab-separated-values"],
	magic:      b"",
	text:       true,
	opens:      Opens::Table(TableFormat {
		module:                   "csv",
		#[cfg(native)]
		open:                     crate::csv::open,
		#[cfg(native)]
		head:                     Some(crate::csv::head),
		#[cfg(native)]
		functions:                None,
	}),
};

/// Every format, the database first.
pub static FORMATS: [&Format; 3] = [&SQLITE, &PARQUET, &CSV];

/// How many leading bytes [`by_head`] looks at.
pub const HEAD: usize = 16;

impl Format {
	/// The format name shown in dialogs and file associations.
	pub fn name(&self) -> std::borrow::Cow<'static, str> {
		stencil_i18n::tr!(self.name_key)
	}

	/// Whether `path`'s extension is one of this format's.
	pub fn names(&self, path: &Path) -> bool {
		path
			.extension()
			.and_then(|e| e.to_str())
			.is_some_and(|ext| self.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
	}

	/// The table format, unless it opens as a database.
	pub const fn table(&self) -> Option<&TableFormat> {
		match &self.opens {
			Opens::Database => None,
			Opens::Table(table) => Some(table),
		}
	}
}

/// The format `path` names by its extension.
pub fn by_name(path: &Path) -> Option<&'static Format> {
	FORMATS.into_iter().find(|f| f.names(path))
}

/// The format of a file starting with `head` (its first [`HEAD`] bytes),
/// by the bytes its files start with.
pub fn by_head(head: &[u8]) -> Option<&'static Format> {
	FORMATS
		.into_iter()
		.find(|f| !f.magic.is_empty() && head.starts_with(f.magic))
}

/// The format of the local file at `path`: by its first bytes, else by its
/// name. Unreadable files go by their name.
pub fn detect(path: &Path) -> Option<&'static Format> {
	let mut head = [0_u8; HEAD];
	let read = std::fs::File::open(path).and_then(|mut file| {
		let mut n = 0;
		while n < HEAD {
			match std::io::Read::read(&mut file, &mut head[n..])? {
				0 => break,
				got => n += got,
			}
		}
		Ok(n)
	});
	read
		.ok()
		.and_then(|n| by_head(&head[..n]))
		.or_else(|| by_name(path))
}

/// The table a file opens as: its name without the last extension (`trips`
/// for `trips.parquet`).
pub fn table_name(path: &Path) -> String {
	path
		.file_stem()
		.map(|stem| stem.to_string_lossy().into_owned())
		.filter(|stem| !stem.is_empty())
		.unwrap_or_else(|| String::from("data"))
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use super::*;

	#[test]
	fn first_bytes_outrank_names() {
		let dir = tempfile::tempdir().unwrap();
		let disguised = dir.path().join("export.csv");
		std::fs::write(&disguised, b"PAR1\x15\x04").unwrap();
		assert_eq!(detect(&disguised).map(|f| f.name()), Some(PARQUET.name()));
		let sqlite = dir.path().join("plain");
		std::fs::write(&sqlite, b"SQLite format 3\0rest").unwrap();
		assert_eq!(detect(&sqlite).map(|f| f.name()), Some(SQLITE.name()));
		assert_eq!(detect(&dir.path().join("missing.TSV")).map(|f| f.name()), Some(CSV.name()));
		assert!(detect(&dir.path().join("notes.txt")).is_none());
	}

	#[test]
	fn table_names_drop_only_the_last_extension() {
		assert_eq!(table_name(Path::new("/d/trips.v2.parquet")), "trips.v2");
		assert_eq!(table_name(Path::new("/d/.csv")), ".csv");
	}
}
