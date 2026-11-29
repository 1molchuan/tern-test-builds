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
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::CreateTable => stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.create_table"),
			Self::ModifyTable => stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.modify_table"),
			Self::CreateIndex => stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.create_index"),
			Self::ImportCsv => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.import_table_from_csv_file")
			},
			Self::ImportCsvClipboard => stencil_i18n::tr!(
				"files_carly.keymap_sqlite_dialogs.import_table_from_csv_data_in_clipboard"
			),
			Self::ImportSql => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.import_database_from_sql_file")
			},
			Self::ExportCsv => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.export_table_s_as_csv_file")
			},
			Self::ExportJson => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.export_table_s_to_json")
			},
			Self::ExportSql => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.export_database_to_sql_file")
			},
			Self::SetNull => stencil_i18n::tr!("files_carly.keymap_sqlite_dialogs.set_value_to_null"),
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[("alt+backspace", Key::SetNull)];
