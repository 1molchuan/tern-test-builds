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

/// Newline-delimited JSON (`.jsonl`, `.ndjson`).
pub const JSONL: Format = Format {
	name_key:   "file_format.jsonl_file",
	extensions: &["jsonl", "ndjson"],
	mime:       &["application/x-ndjson", "application/jsonl"],
	magic:      b"",
	text:       true,
	opens:      Opens::Table(TableFormat {
		module:                   "jsonl",
		#[cfg(native)]
		open:                     crate::json_table::open_jsonl,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// HTTP Archive (HAR 1.2) files.
pub const HAR: Format = Format {
	name_key:   "file_format.har_file",
	extensions: &["har"],
	mime:       &["application/har+json"],
	magic:      b"",
	text:       true,
	opens:      Opens::Table(TableFormat {
		module:                   "har",
		#[cfg(native)]
		open:                     crate::json_table::open_har,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// JSON arrays of objects (`[{...}, ...]`); plain JSON objects stay code.
pub const JSON_ARRAY: Format = Format {
	name_key:   "file_format.json_table",
	extensions: &["json"],
	mime:       &["application/json"],
	magic:      b"",
	text:       true,
	opens:      Opens::Table(TableFormat {
		module:                   "json_table",
		#[cfg(native)]
		open:                     crate::json_table::open_json_array,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// Excel workbooks (`.xlsx`, `.xlsm`), opened with one table per worksheet.
pub const XLSX: Format = Format {
	name_key:   "file_format.excel_workbook",
	extensions: &["xlsx", "xlsm"],
	mime:       &[
		"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
		"application/vnd.ms-excel.sheet.macroEnabled.12",
	],
	magic:      b"",
	text:       false,
	opens:      Opens::Table(TableFormat {
		module:                   "xlsx",
		#[cfg(native)]
		open:                     crate::spreadsheet::open_xlsx,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// `OpenDocument` spreadsheets (`.ods`), opened with one table per worksheet.
pub const ODS: Format = Format {
	name_key:   "file_format.ods_spreadsheet",
	extensions: &["ods"],
	mime:       &["application/vnd.oasis.opendocument.spreadsheet"],
	magic:      b"",
	text:       false,
	opens:      Opens::Table(TableFormat {
		module:                   "ods",
		#[cfg(native)]
		open:                     crate::spreadsheet::open_ods,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// Apache Arrow IPC files, streams and Feather v2 files (`ARROW1\0\0` or
/// stream).
pub const ARROW_IPC: Format = Format {
	name_key:   "file_format.arrow_ipc_file",
	extensions: &["arrow", "arrows", "ipc", "feather"],
	mime:       &["application/vnd.apache.arrow.file", "application/vnd.apache.arrow.stream"],
	magic:      b"ARROW1\0\0",
	text:       false,
	opens:      Opens::Table(TableFormat {
		module:                   "arrow_ipc",
		#[cfg(native)]
		open:                     crate::arrow_ipc::open,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// Apache Avro Object Container Files (`Obj\x01`).
pub const AVRO: Format = Format {
	name_key:   "file_format.avro_file",
	extensions: &["avro"],
	mime:       &["application/avro"],
	magic:      b"Obj\x01",
	text:       false,
	opens:      Opens::Table(TableFormat {
		module:                   "avro",
		#[cfg(native)]
		open:                     crate::avro::open,
		#[cfg(native)]
		head:                     None,
		#[cfg(native)]
		functions:                None,
	}),
};

/// Every format, the database first.
pub static FORMATS: &[&Format] =
	&[&SQLITE, &PARQUET, &CSV, &JSONL, &HAR, &JSON_ARRAY, &XLSX, &ODS, &ARROW_IPC, &AVRO];

/// How many leading bytes [`by_head`] looks at.
pub const HEAD: usize = 16;

/// How many leading bytes [`detect`] reads when sniffing content-gated text
/// formats such as [`JSON_ARRAY`].
const SNIFF_HEAD: usize = 512;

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

	/// Whether this format requires leading-byte content verification in
	/// addition to its file extension (so extension-only checks never claim
	/// unrelated files such as `package.json`).
	pub fn requires_content_check(&self) -> bool {
		self.name_key == JSON_ARRAY.name_key
	}

	/// Whether `head` (the file's leading bytes) satisfies this format's
	/// content check. Formats without content restrictions return `true`.
	pub fn matches_content(&self, head: &[u8]) -> bool {
		if self.name_key == JSON_ARRAY.name_key {
			is_json_object_array_head(head)
		} else {
			true
		}
	}
}

/// Whether `head` begins a JSON array whose first element is an object
/// (optional UTF-8 BOM, whitespace, `[`, whitespace, `{`).
fn is_json_object_array_head(head: &[u8]) -> bool {
	let rest = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
	let mut iter = rest
		.iter()
		.copied()
		.skip_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
	if iter.next() != Some(b'[') {
		return false;
	}
	let mut after_bracket = iter.skip_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
	after_bracket.next() == Some(b'{')
}

/// Reads up to [`SNIFF_HEAD`] leading bytes of `path`.
fn read_head(path: &Path) -> Option<([u8; SNIFF_HEAD], usize)> {
	let mut head = [0_u8; SNIFF_HEAD];
	let read = std::fs::File::open(path).and_then(|mut file| {
		let mut n = 0;
		while n < SNIFF_HEAD {
			match std::io::Read::read(&mut file, &mut head[n..]) {
				Ok(0) => break,
				Ok(got) => n += got,
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {},
				Err(e) => return Err(e),
			}
		}
		Ok(n)
	});
	read.ok().map(|n| (head, n))
}

/// The format `path` names unconditionally by its extension.
pub fn by_name(path: &Path) -> Option<&'static Format> {
	FORMATS
		.iter()
		.copied()
		.find(|f| !f.requires_content_check() && f.names(path))
}

/// The format of a file starting with `head` (its first [`HEAD`] bytes),
/// by the bytes its files start with.
pub fn by_head(head: &[u8]) -> Option<&'static Format> {
	FORMATS
		.iter()
		.copied()
		.find(|f| !f.magic.is_empty() && head.starts_with(f.magic))
}

/// The format of the local file at `path`: by its first bytes, else by its
/// name (checking leading bytes for content-gated formats such as `.json`).
/// Unreadable files go by their unconditional name.
pub fn detect(path: &Path) -> Option<&'static Format> {
	if let Some((head, n)) = read_head(path) {
		let slice = &head[..n];
		by_head(slice).or_else(|| {
			FORMATS
				.iter()
				.copied()
				.find(|f| f.names(path) && f.matches_content(slice))
		})
	} else {
		by_name(path)
	}
}

/// Whether `path` is a text table format: unconditionally by extension, or by
/// extension plus leading bytes for content-gated formats such as `.json`.
pub fn is_text_table(path: &Path) -> bool {
	FORMATS.iter().copied().any(|f| {
		f.text
			&& f.names(path)
			&& (!f.requires_content_check()
				|| read_head(path).is_some_and(|(head, n)| f.matches_content(&head[..n])))
	})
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

	#[test]
	fn json_jsonl_and_har_detection() {
		let dir = tempfile::tempdir().unwrap();

		// Plain config objects and missing `.json` files are NOT detected as
		// tables.
		let pkg = dir.path().join("package.json");
		std::fs::write(&pkg, br#"{"name":"tern","private":true}"#).unwrap();
		assert!(detect(&pkg).is_none());
		assert!(by_name(&pkg).is_none());
		assert!(!is_text_table(&pkg));
		assert!(detect(&dir.path().join("missing.json")).is_none());
		assert!(!is_text_table(&dir.path().join("missing.json")));

		// Empty arrays and scalar arrays are NOT detected as tables.
		let empty_arr = dir.path().join("empty.json");
		std::fs::write(&empty_arr, b"[]").unwrap();
		assert!(detect(&empty_arr).is_none());
		let scalars = dir.path().join("nums.json");
		std::fs::write(&scalars, b"[1, 2, 3]").unwrap();
		assert!(detect(&scalars).is_none());

		// JSON array of objects (including pretty-printed with UTF-8 BOM) IS
		// detected.
		let users = dir.path().join("users.json");
		std::fs::write(&users, b"\xef\xbb\xbf\n  [\n    {\"id\": 1}\n  ]\n").unwrap();
		assert_eq!(detect(&users).map(Format::name), Some(JSON_ARRAY.name()));
		assert!(is_text_table(&users));

		// JSONL / NDJSON and HAR match by extension and are text tables.
		assert_eq!(detect(&dir.path().join("events.jsonl")).map(Format::name), Some(JSONL.name()));
		assert_eq!(detect(&dir.path().join("events.NDJSON")).map(Format::name), Some(JSONL.name()));
		assert_eq!(detect(&dir.path().join("trace.har")).map(Format::name), Some(HAR.name()));
		assert!(is_text_table(&dir.path().join("events.jsonl")));
		assert!(is_text_table(&dir.path().join("trace.har")));
	}

	#[test]
	fn spreadsheet_formats_detect_by_extension() {
		let dir = tempfile::tempdir().unwrap();
		assert_eq!(detect(&dir.path().join("book.xlsx")).map(Format::name), Some(XLSX.name()));
		assert_eq!(detect(&dir.path().join("book.XLSM")).map(Format::name), Some(XLSX.name()));
		assert_eq!(detect(&dir.path().join("sheet.ods")).map(Format::name), Some(ODS.name()));
		assert!(!is_text_table(&dir.path().join("book.xlsx")));
		assert!(!is_text_table(&dir.path().join("sheet.ods")));
	}
}
