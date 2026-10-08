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
	#[cfg(not(target_arch = "wasm32"))]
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
	pub const fn label(self) -> &'static str {
		match self {
			// BrowseGrid
			Self::Refresh => "Refresh",
			Self::PreviousTable => "Previous table",
			Self::NextTable => "Next table",
			Self::NewTab => "New data browser",
			Self::RenameTab => "Rename data browser…",
			Self::CloseTab => "Close data browser",
			Self::NewRecord => "New record",
			Self::InsertValues => "Insert values…",
			Self::DeleteRecords => "Delete records",
			Self::DuplicateRecord => "Duplicate records",
			Self::CopyAbove => "Copy cell above",
			Self::SetNull => "Set to NULL",
			Self::ClearCells => "Empty cells",
			Self::Delete => "Delete records or empty cells",
			Self::Cut => "Cut",
			Self::CopyHeaders => "Copy with headers",
			Self::CopySql => "Copy as SQL",
			Self::SelectAll => "Select all",
			Self::EditCell => "Edit cell…",
			Self::Find => "Find…",
			Self::Replace => "Find and replace…",
			Self::FindNext => "Find next",
			Self::FindPrevious => "Find previous",
			Self::ReplaceNext => "Replace",
			Self::ReplaceAll => "Replace all",
			Self::AdjustRows => "Adjust rows to contents",
			Self::FirstPage => "First page",
			Self::PreviousPage => "Previous page",
			Self::NextPage => "Next page",
			Self::LastPage => "Last page",
			Self::GotoRow => "Go to row…",
			// BrowseColumns
			Self::ClearFilters => "Clear filters",
			Self::ClearSorting => "Clear sorting",
			Self::FocusFilter => "Filter this column",
			Self::GlobalFilter => "Filter in any column",
			Self::FindColumn => "Find column…",
			Self::ShowRowid => "Show rowid column",
			Self::FreezeColumns => "Freeze columns up to this one",
			Self::HideColumns => "Hide columns",
			Self::ShowAllColumns => "Show all columns",
			Self::SelectColumn => "Select column",
			Self::UnlockView => "Unlock view editing…",
			Self::EditDisplayFormat => "Edit display format…",
			Self::SetEncoding => "Set encoding…",
			Self::SetEncodingAll => "Set encoding for all tables…",
			Self::CopyColumnName => "Copy column name",
			Self::EditCondFormats => "Edit conditional formats…",
			Self::FormatToolbar => "Format toolbar",
			Self::Bold => "Bold",
			Self::Italic => "Italic",
			Self::Underline => "Underline",
			Self::AlignLeft => "Align left",
			Self::AlignCenter => "Align center",
			Self::AlignRight => "Align right",
			Self::AlignJustify => "Justify",
			Self::ClearFormat => "Clear format",
			Self::SaveAsView => "Save current filter as view…",
			Self::ExportCsv => "Export filtered data as CSV…",
			Self::ExportJson => "Export filtered data as JSON…",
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
