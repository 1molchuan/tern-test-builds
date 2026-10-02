//! Execute SQL chords: `sqlite.execute.ID` keymap actions that run in
//! the Execute area of the focused SQLite block (`crate::view::sqlite::execute`
//! runs them).
//!
//! Defaults follow DB Browser for SQLite where Tern leaves the keys free.
//! DB4S's Ctrl+T / Ctrl+W (new and close SQL tab) would be Tern's ⌘T / ⌘W
//! (new terminal tab, close pane) on a Mac, so the SQL tabs take ⌃T / ⌃W
//! there (Ctrl+T / Ctrl+W on a PC, as in DB4S); the editor's zoom takes
//! the font-size keys while it has focus.
//!
//! | keys | action |
//! |---|---|
//! | ⌘⏎, F5, ⌘R | execute all (or the selection) |
//! | ⇧F5 | execute the current line |
//! | ⌘. | stop |
//! | ⌃T / ⌃⇧T | new SQL tab / open SQL file… |
//! | ⌃W | close the SQL tab |
//! | ⌃⇥ / ⌃⌥⇥ | next / previous SQL tab |
//! | ⌃⇞ / ⌃⇟ | focus the editor / the results |
//! | ⌃Space | complete |
//! | ⌘= ⌘− ⌘0 (editor focused) | zoom in, out, reset |
//! | ⇧⌘C / ⌥⌘C (results focused) | copy with headers / as SQL |

/// An Execute SQL action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Execute all statements, or the selected ones.
	Execute,
	/// Execute the statement on the caret's line.
	ExecuteLine,
	/// Stop the running statements.
	Stop,
	/// A new SQL tab.
	NewTab,
	/// Open SQL files into tabs.
	OpenFile,
	/// Save the tab's SQL to its file (asks where when it has none).
	SaveFile,
	/// Save the tab's SQL to a new file.
	SaveFileAs,
	/// Close the SQL tab.
	CloseTab,
	/// Rename the SQL tab.
	RenameTab,
	/// Duplicate the SQL tab.
	DuplicateTab,
	/// The next SQL tab.
	NextTab,
	/// The previous SQL tab.
	PreviousTab,
	/// Keyboard focus to the editor.
	FocusEditor,
	/// Keyboard focus to the results.
	FocusResults,
	/// Open the completion list at the caret.
	Complete,
	/// Larger editor text.
	ZoomIn,
	/// Smaller editor text.
	ZoomOut,
	/// The editor text at its set size.
	ZoomReset,
	/// Copy the selected results with their column names.
	CopyHeaders,
	/// Copy the selected results as `INSERT` statements.
	CopySql,
	/// Export the results to a CSV file.
	ExportCsv,
	/// Export the results to a JSON file.
	ExportJson,
	/// Save the results' query as a view.
	SaveView,
	/// Put the results beside the editor, or under it.
	Tiling,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 24] = [
		Self::Execute,
		Self::ExecuteLine,
		Self::Stop,
		Self::NewTab,
		Self::OpenFile,
		Self::SaveFile,
		Self::SaveFileAs,
		Self::CloseTab,
		Self::RenameTab,
		Self::DuplicateTab,
		Self::NextTab,
		Self::PreviousTab,
		Self::FocusEditor,
		Self::FocusResults,
		Self::Complete,
		Self::ZoomIn,
		Self::ZoomOut,
		Self::ZoomReset,
		Self::CopyHeaders,
		Self::CopySql,
		Self::ExportCsv,
		Self::ExportJson,
		Self::SaveView,
		Self::Tiling,
	];

	/// Its name after `sqlite.execute.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Execute => "execute",
			Self::ExecuteLine => "execute_line",
			Self::Stop => "stop",
			Self::NewTab => "new_tab",
			Self::OpenFile => "open_file",
			Self::SaveFile => "save_file",
			Self::SaveFileAs => "save_file_as",
			Self::CloseTab => "close_tab",
			Self::RenameTab => "rename_tab",
			Self::DuplicateTab => "duplicate_tab",
			Self::NextTab => "next_tab",
			Self::PreviousTab => "previous_tab",
			Self::FocusEditor => "focus_editor",
			Self::FocusResults => "focus_results",
			Self::Complete => "complete",
			Self::ZoomIn => "zoom_in",
			Self::ZoomOut => "zoom_out",
			Self::ZoomReset => "zoom_reset",
			Self::CopyHeaders => "copy_with_headers",
			Self::CopySql => "copy_as_sql",
			Self::ExportCsv => "export_csv",
			Self::ExportJson => "export_json",
			Self::SaveView => "save_as_view",
			Self::Tiling => "toggle_tiling",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Execute => "Execute all/selected SQL",
			Self::ExecuteLine => "Execute current line",
			Self::Stop => "Stop SQL execution",
			Self::NewTab => "New SQL tab",
			Self::OpenFile => "Open SQL file…",
			Self::SaveFile => "Save SQL file",
			Self::SaveFileAs => "Save SQL file as…",
			Self::CloseTab => "Close SQL tab",
			Self::RenameTab => "Rename SQL tab…",
			Self::DuplicateTab => "Duplicate SQL tab",
			Self::NextTab => "Next SQL tab",
			Self::PreviousTab => "Previous SQL tab",
			Self::FocusEditor => "Focus SQL editor",
			Self::FocusResults => "Focus SQL results",
			Self::Complete => "Complete SQL",
			Self::ZoomIn => "Zoom SQL editor in",
			Self::ZoomOut => "Zoom SQL editor out",
			Self::ZoomReset => "Reset SQL editor zoom",
			Self::CopyHeaders => "Copy results with headers",
			Self::CopySql => "Copy results as SQL",
			Self::ExportCsv => "Export results to CSV…",
			Self::ExportJson => "Export results to JSON…",
			Self::SaveView => "Save results as view…",
			Self::Tiling => "Results beside the editor",
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	("apple:cmd+enter", Key::Execute),
	("pc:ctrl+enter", Key::Execute),
	("f5", Key::Execute),
	("apple:cmd+r", Key::Execute),
	("pc:ctrl+r", Key::Execute),
	("shift+f5", Key::ExecuteLine),
	("apple:cmd+.", Key::Stop),
	("pc:ctrl+.", Key::Stop),
	("ctrl+t", Key::NewTab),
	// Ctrl+Shift+T opens a tab on PCs.
	("apple:ctrl+shift+t", Key::OpenFile),
	("pc:ctrl+o", Key::OpenFile),
	("ctrl+w", Key::CloseTab),
	("ctrl+tab", Key::NextTab),
	("ctrl+alt+tab", Key::PreviousTab),
	("ctrl+page_up", Key::FocusEditor),
	("ctrl+page_down", Key::FocusResults),
	("ctrl+space", Key::Complete),
	("apple:cmd+=", Key::ZoomIn),
	("apple:shift+cmd+=", Key::ZoomIn),
	("pc:ctrl+shift+equal", Key::ZoomIn),
	("cmd+-", Key::ZoomOut),
	("pc:ctrl+shift+minus", Key::ZoomOut),
	("apple:cmd+0", Key::ZoomReset),
	("pc:ctrl+shift+backspace", Key::ZoomReset),
	("apple:shift+cmd+c", Key::CopyHeaders),
	("apple:alt+cmd+c", Key::CopySql),
];
