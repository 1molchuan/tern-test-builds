//! Browse Data chords: `sqlite.browse.ID` keymap actions that run in
//! the Browse area of the focused SQLite block (`crate::view::sqlite::browse`
//! runs them).
//!
//! Add an action as a variant with its `id`, `label` and, when it has
//! default keys, a [`DEFAULTS`] row (keys spelled as in
//! `super::super::DEFAULTS`).
//!
//! | keys | action |
//! |---|---|
//! | F5 / ⌘R | refresh |
//! | ⌃⇞ / ⌃⇟ | previous / next table |
//! | ⇧⌘" / ⌘' | duplicate records / copy cell above |
//! | ⌥⌫ | set to NULL |
//! | ⌫ / ⌦ / ⌘⌫ | empty cells / delete records or empty cells / delete records |
//! | ⌘X, ⇧⌘C, ⌥⌘C | cut, copy with headers, copy as SQL |
//! | ⌘F / ⌥⌘F, F3 ⌘G / ⇧F3 ⇧⌘G | find / replace, next / previous match |
//! | ⌃⇧F | focus the current column's filter |
//! | ⇧⌘F | focus the global filter |
//! | ⌘B / ⌘U | bold / underline the selection's format |

/// A Browse Data action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	// BrowseGrid: rows, records, clipboard, find (`browse` runs them).
	/// Read the table's rows again.
	Refresh,
	/// Browse the previous table or view (wraps).
	PreviousTable,
	/// Browse the next table or view (wraps).
	NextTable,
	/// Open another Data Browser tab.
	NewTab,
	/// Rename the current Data Browser tab.
	RenameTab,
	/// Close the current Data Browser tab.
	CloseTab,
	/// Add a record with the columns' defaults.
	NewRecord,
	/// Add a record by filling in its values.
	InsertValues,
	/// Delete the selected records.
	DeleteRecords,
	/// Duplicate the selected records.
	DuplicateRecord,
	/// Edit the current cell starting from the value above it.
	CopyAbove,
	/// Set the selected cells to NULL.
	SetNull,
	/// Empty the selected cells.
	ClearCells,
	/// Delete whole selected records, else empty the cells.
	Delete,
	/// Copy the selected cells, then empty them.
	Cut,
	/// Copy the selection under its column names.
	CopyHeaders,
	/// Copy the selection as INSERT statements.
	CopySql,
	/// Select every cell (loading every row first).
	SelectAll,
	/// Open the current cell in the Edit Cell sheet.
	EditCell,
	/// Find in the table.
	Find,
	/// Find and replace in the table.
	Replace,
	/// The next match.
	FindNext,
	/// The previous match.
	FindPrevious,
	/// Replace the current match.
	ReplaceNext,
	/// Replace every match.
	ReplaceAll,
	/// Taller rows that wrap their text.
	AdjustRows,
	/// Go to the first row.
	FirstPage,
	/// Go up a page.
	PreviousPage,
	/// Go down a page.
	NextPage,
	/// Go to the last row.
	LastPage,
	/// Type a row number to go to.
	GotoRow,
	// BrowseColumns: filters, sorting, columns and formats
	// (`browse::columns` runs them).
	/// Clear every column filter and the global filter.
	ClearFilters,
	/// Clear the sort.
	ClearSorting,
	/// Focus the current column's filter field.
	FocusFilter,
	/// Focus the global filter field.
	GlobalFilter,
	/// Find a column by name.
	FindColumn,
	/// Show or hide the rowid column.
	ShowRowid,
	/// Freeze the columns up to the current one (again: unfreeze).
	FreezeColumns,
	/// Hide the selected (or current) columns.
	HideColumns,
	/// Show every hidden column.
	ShowAllColumns,
	/// Select the current column.
	SelectColumn,
	/// Unlock (or lock) a view for editing with a pseudo primary key.
	UnlockView,
	/// Edit the current column's display format.
	EditDisplayFormat,
	/// Set the table's text encoding.
	SetEncoding,
	/// Set the text encoding of every table.
	SetEncodingAll,
	/// Copy the current column's name.
	CopyColumnName,
	/// Edit the current column's conditional formats.
	EditCondFormats,
	/// Show or hide the format toolbar.
	FormatToolbar,
	/// Bold.
	Bold,
	/// Italic.
	Italic,
	/// Underline.
	Underline,
	/// Align left.
	AlignLeft,
	/// Align center.
	AlignCenter,
	/// Align right.
	AlignRight,
	/// Justify.
	AlignJustify,
	/// Clear the selection's formats.
	ClearFormat,
	/// Save the filtered, sorted rows as a view.
	SaveAsView,
	/// Export the filtered, sorted rows as CSV.
	ExportCsv,
	/// Export the filtered, sorted rows as JSON.
	ExportJson,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 59] = [
		// BrowseGrid
		Self::Refresh,
		Self::PreviousTable,
		Self::NextTable,
		Self::NewTab,
		Self::RenameTab,
		Self::CloseTab,
		Self::NewRecord,
		Self::InsertValues,
		Self::DeleteRecords,
		Self::DuplicateRecord,
		Self::CopyAbove,
		Self::SetNull,
		Self::ClearCells,
		Self::Delete,
		Self::Cut,
		Self::CopyHeaders,
		Self::CopySql,
		Self::SelectAll,
		Self::EditCell,
		Self::Find,
		Self::Replace,
		Self::FindNext,
		Self::FindPrevious,
		Self::ReplaceNext,
		Self::ReplaceAll,
		Self::AdjustRows,
		Self::FirstPage,
		Self::PreviousPage,
		Self::NextPage,
		Self::LastPage,
		Self::GotoRow,
		// BrowseColumns
		Self::ClearFilters,
		Self::ClearSorting,
		Self::FocusFilter,
		Self::GlobalFilter,
		Self::FindColumn,
		Self::ShowRowid,
		Self::FreezeColumns,
		Self::HideColumns,
		Self::ShowAllColumns,
		Self::SelectColumn,
		Self::UnlockView,
		Self::EditDisplayFormat,
		Self::SetEncoding,
		Self::SetEncodingAll,
		Self::CopyColumnName,
		Self::EditCondFormats,
		Self::FormatToolbar,
		Self::Bold,
		Self::Italic,
		Self::Underline,
		Self::AlignLeft,
		Self::AlignCenter,
		Self::AlignRight,
		Self::AlignJustify,
		Self::ClearFormat,
		Self::SaveAsView,
		Self::ExportCsv,
		Self::ExportJson,
	];

	/// Whether `crate::view::sqlite::browse::columns` runs it.
	pub const fn is_columns(self) -> bool {
		match self {
			Self::Refresh
			| Self::PreviousTable
			| Self::NextTable
			| Self::NewTab
			| Self::RenameTab
			| Self::CloseTab
			| Self::NewRecord
			| Self::InsertValues
			| Self::DeleteRecords
			| Self::DuplicateRecord
			| Self::CopyAbove
			| Self::SetNull
			| Self::ClearCells
			| Self::Delete
			| Self::Cut
			| Self::CopyHeaders
			| Self::CopySql
			| Self::SelectAll
			| Self::EditCell
			| Self::Find
			| Self::Replace
			| Self::FindNext
			| Self::FindPrevious
			| Self::ReplaceNext
			| Self::ReplaceAll
			| Self::AdjustRows
			| Self::FirstPage
			| Self::PreviousPage
			| Self::NextPage
			| Self::LastPage
			| Self::GotoRow => false,
			// BrowseColumns
			Self::ClearFilters
			| Self::ClearSorting
			| Self::FocusFilter
			| Self::GlobalFilter
			| Self::FindColumn
			| Self::ShowRowid
			| Self::FreezeColumns
			| Self::HideColumns
			| Self::ShowAllColumns
			| Self::SelectColumn
			| Self::UnlockView
			| Self::EditDisplayFormat
			| Self::SetEncoding
			| Self::SetEncodingAll
			| Self::CopyColumnName
			| Self::EditCondFormats
			| Self::FormatToolbar
			| Self::Bold
			| Self::Italic
			| Self::Underline
			| Self::AlignLeft
			| Self::AlignCenter
			| Self::AlignRight
			| Self::AlignJustify
			| Self::ClearFormat
			| Self::SaveAsView
			| Self::ExportCsv
			| Self::ExportJson => true,
		}
	}

	/// Its name after `sqlite.browse.`.
	pub const fn id(self) -> &'static str {
		match self {
			// BrowseGrid
			Self::Refresh => "refresh",
			Self::PreviousTable => "previous_table",
			Self::NextTable => "next_table",
			Self::NewTab => "new_tab",
			Self::RenameTab => "rename_tab",
			Self::CloseTab => "close_tab",
			Self::NewRecord => "new_record",
			Self::InsertValues => "insert_values",
			Self::DeleteRecords => "delete_records",
			Self::DuplicateRecord => "duplicate_record",
			Self::CopyAbove => "copy_above",
			Self::SetNull => "set_null",
			Self::ClearCells => "clear_cells",
			Self::Delete => "delete",
			Self::Cut => "cut",
			Self::CopyHeaders => "copy_headers",
			Self::CopySql => "copy_sql",
			Self::SelectAll => "select_all",
			Self::EditCell => "edit_cell",
			Self::Find => "find",
			Self::Replace => "replace",
			Self::FindNext => "find_next",
			Self::FindPrevious => "find_previous",
			Self::ReplaceNext => "replace_next",
			Self::ReplaceAll => "replace_all",
			Self::AdjustRows => "adjust_rows",
			Self::FirstPage => "first_page",
			Self::PreviousPage => "previous_page",
			Self::NextPage => "next_page",
			Self::LastPage => "last_page",
			Self::GotoRow => "goto_row",
			// BrowseColumns
			Self::ClearFilters => "clear_filters",
			Self::ClearSorting => "clear_sorting",
			Self::FocusFilter => "focus_filter",
			Self::GlobalFilter => "global_filter",
			Self::FindColumn => "find_column",
			Self::ShowRowid => "show_rowid",
			Self::FreezeColumns => "freeze_columns",
			Self::HideColumns => "hide_columns",
			Self::ShowAllColumns => "show_all_columns",
			Self::SelectColumn => "select_column",
			Self::UnlockView => "unlock_view",
			Self::EditDisplayFormat => "display_format",
			Self::SetEncoding => "encoding",
			Self::SetEncodingAll => "encoding_all",
			Self::CopyColumnName => "copy_column_name",
			Self::EditCondFormats => "cond_formats",
			Self::FormatToolbar => "format_toolbar",
			Self::Bold => "bold",
			Self::Italic => "italic",
			Self::Underline => "underline",
			Self::AlignLeft => "align_left",
			Self::AlignCenter => "align_center",
			Self::AlignRight => "align_right",
			Self::AlignJustify => "align_justify",
			Self::ClearFormat => "clear_format",
			Self::SaveAsView => "save_as_view",
			Self::ExportCsv => "export_csv",
			Self::ExportJson => "export_json",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			// BrowseGrid
			Self::Refresh => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.refresh"),
			Self::PreviousTable => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.previous_table")
			},
			Self::NextTable => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.next_table"),
			Self::NewTab => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.new_data_browser"),
			Self::RenameTab => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.rename_data_browser")
			},
			Self::CloseTab => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.close_data_browser"),
			Self::NewRecord => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.new_record"),
			Self::InsertValues => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.insert_values"),
			Self::DeleteRecords => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.delete_records")
			},
			Self::DuplicateRecord => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.duplicate_records")
			},
			Self::CopyAbove => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.copy_cell_above"),
			Self::SetNull => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.set_to_null"),
			Self::ClearCells => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.empty_cells"),
			Self::Delete => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.delete_records_or_empty_cells")
			},
			Self::Cut => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.cut"),
			Self::CopyHeaders => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.copy_with_headers")
			},
			Self::CopySql => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.copy_as_sql"),
			Self::SelectAll => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.select_all"),
			Self::EditCell => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.edit_cell"),
			Self::Find => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.find"),
			Self::Replace => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.find_and_replace"),
			Self::FindNext => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.find_next"),
			Self::FindPrevious => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.find_previous"),
			Self::ReplaceNext => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.replace"),
			Self::ReplaceAll => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.replace_all"),
			Self::AdjustRows => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.adjust_rows_to_contents")
			},
			Self::FirstPage => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.first_page"),
			Self::PreviousPage => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.previous_page"),
			Self::NextPage => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.next_page"),
			Self::LastPage => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.last_page"),
			Self::GotoRow => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.go_to_row"),
			// BrowseColumns
			Self::ClearFilters => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.clear_filters"),
			Self::ClearSorting => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.clear_sorting"),
			Self::FocusFilter => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.filter_this_column")
			},
			Self::GlobalFilter => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.filter_in_any_column")
			},
			Self::FindColumn => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.find_column"),
			Self::ShowRowid => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.show_rowid_column"),
			Self::FreezeColumns => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.freeze_columns_up_to_this_one")
			},
			Self::HideColumns => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.hide_columns"),
			Self::ShowAllColumns => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.show_all_columns")
			},
			Self::SelectColumn => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.select_column"),
			Self::UnlockView => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.unlock_view_editing")
			},
			Self::EditDisplayFormat => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.edit_display_format")
			},
			Self::SetEncoding => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.set_encoding"),
			Self::SetEncodingAll => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.set_encoding_for_all_tables")
			},
			Self::CopyColumnName => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.copy_column_name")
			},
			Self::EditCondFormats => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.edit_conditional_formats")
			},
			Self::FormatToolbar => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.format_toolbar")
			},
			Self::Bold => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.bold"),
			Self::Italic => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.italic"),
			Self::Underline => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.underline"),
			Self::AlignLeft => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.align_left"),
			Self::AlignCenter => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.align_center"),
			Self::AlignRight => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.align_right"),
			Self::AlignJustify => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.justify"),
			Self::ClearFormat => stencil_i18n::tr!("files_carly.keymap_sqlite_browse.clear_format"),
			Self::SaveAsView => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.save_current_filter_as_view")
			},
			Self::ExportCsv => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.export_filtered_data_as_csv")
			},
			Self::ExportJson => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_browse.export_filtered_data_as_json")
			},
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	// BrowseGrid
	("f5", Key::Refresh),
	("cmd+r", Key::Refresh),
	("ctrl+page_up", Key::PreviousTable),
	("ctrl+page_down", Key::NextTable),
	("shift+cmd+\"", Key::DuplicateRecord),
	("cmd+'", Key::CopyAbove),
	("alt+backspace", Key::SetNull),
	("alt+delete", Key::SetNull),
	("backspace", Key::ClearCells),
	("delete", Key::Delete),
	("cmd+backspace", Key::DeleteRecords),
	("cmd+x", Key::Cut),
	("shift+cmd+c", Key::CopyHeaders),
	("alt+cmd+c", Key::CopySql),
	("cmd+a", Key::SelectAll),
	("cmd+f", Key::Find),
	("alt+cmd+f", Key::Replace),
	("f3", Key::FindNext),
	("cmd+g", Key::FindNext),
	("shift+f3", Key::FindPrevious),
	("shift+cmd+g", Key::FindPrevious),
	// BrowseColumns
	("ctrl+shift+f", Key::FocusFilter),
	// ⇧⌘F and ⌃⇧F both land on Ctrl+Shift+F on PCs.
	("apple:shift+cmd+f", Key::GlobalFilter),
	("pc:ctrl+alt+shift+f", Key::GlobalFilter),
	("cmd+b", Key::Bold),
	("cmd+u", Key::Underline),
];
