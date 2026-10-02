//! Dialog chords: `sqlite.dialogs.ID` keymap actions that open the block's
//! dialogs (Create Table, Import, Export, …) or act inside them, in the
//! focused SQLite block (`crate::view::sqlite::dialogs` runs them).
//!
//! DB4S gives these no keys (they live in its File and Edit menus), so
//! they have none here either, except Set NULL in Add Record (⌥⌫, DB4S's
//! `NullLineEdit`). The palette lists them while a block has focus.

/// A dialog action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Create Table…
	CreateTable,
	/// Modify Table… (picks the table).
	ModifyTable,
	/// Create Index…
	CreateIndex,
	/// Import ▸ Table from CSV file…
	ImportCsv,
	/// Import ▸ Table from CSV data in Clipboard…
	ImportCsvClipboard,
	/// Import ▸ Database from SQL file…
	ImportSql,
	/// Export ▸ Table(s) as CSV file…
	ExportCsv,
	/// Export ▸ Table(s) to JSON…
	ExportJson,
	/// Export ▸ Database to SQL file…
	ExportSql,
	/// Add Record: the focused value becomes NULL.
	SetNull,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 10] = [
		Self::CreateTable,
		Self::ModifyTable,
		Self::CreateIndex,
		Self::ImportCsv,
		Self::ImportCsvClipboard,
		Self::ImportSql,
		Self::ExportCsv,
		Self::ExportJson,
		Self::ExportSql,
		Self::SetNull,
	];

	/// Its name after `sqlite.dialogs.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::CreateTable => "create_table",
			Self::ModifyTable => "modify_table",
			Self::CreateIndex => "create_index",
			Self::ImportCsv => "import_csv",
			Self::ImportCsvClipboard => "import_csv_clipboard",
			Self::ImportSql => "import_sql",
			Self::ExportCsv => "export_csv",
			Self::ExportJson => "export_json",
			Self::ExportSql => "export_sql",
			Self::SetNull => "set_null",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::CreateTable => "Create table…",
			Self::ModifyTable => "Modify table…",
			Self::CreateIndex => "Create index…",
			Self::ImportCsv => "Import table from CSV file…",
			Self::ImportCsvClipboard => "Import table from CSV data in clipboard…",
			Self::ImportSql => "Import database from SQL file…",
			Self::ExportCsv => "Export table(s) as CSV file…",
			Self::ExportJson => "Export table(s) to JSON…",
			Self::ExportSql => "Export database to SQL file…",
			Self::SetNull => "Set value to NULL",
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[("alt+backspace", Key::SetNull)];
