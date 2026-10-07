//! Database Structure chords: `sqlite.structure.ID` keymap actions that run in
//! the Structure area (and the Schema sheet) of the focused SQLite block
//! (`crate::view::sqlite::structure` runs them).
//!
//! | keys | action |
//! |---|---|
//! | F5 / ⌘R / ⌘⏎ | refresh the structure (DB4S's F5, Ctrl+R, Ctrl+Enter) |
//! | ⏎ | browse the selected table or view |
//! | ⌫ / ⌦ | delete the selected object (asks) |
//! | ⌘C | copy the selected object's `CREATE` statement |
//! | ⌥⌘C | copy the selected names |
//! | ⇧⌘C | copy the selection as the editor drop would insert it |
//! | ⇧F10 | the selected row's menu |
//!
//! Add an action as a variant with its `id`, `label` and, when it has
//! default keys, a [`DEFAULTS`] row (keys spelled as in
//! `super::super::DEFAULTS`).
//!
//! Scenario scripts spell an action by its [`Grammar`] word
//! (`sqlite structure counts`).

use stencil_window::grammar::Grammar;

/// A Database Structure action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Key {
	/// Reads the schema again (DB4S Refresh).
	#[op("refresh")]
	Refresh,
	/// Browses the selected table or view (DB4S Browse Table).
	#[op("browse")]
	Browse,
	/// Modifies the selected object: Edit Table, Edit Index, or a view's or
	/// trigger's SQL in a new Execute tab.
	#[op("modify")]
	Modify,
	/// Deletes the selected object (asks first).
	#[op("delete")]
	Delete,
	/// Copies the selected object's `CREATE` statement.
	#[op("copy-create")]
	CopyCreate,
	/// Copies the selected rows' names.
	#[op("copy-name")]
	CopyName,
	/// Copies the selection as dropping it on the SQL editor inserts it (the
	/// Schema sheet's Copy).
	#[op("copy-drop")]
	CopyDrop,
	/// Opens the selected row's context menu.
	#[op("menu-key")]
	Menu,
	/// Shows or hides each table's row count.
	#[op("counts")]
	RowCounts,
	/// Unfolds every table, view and index.
	#[op("unfold-all")]
	UnfoldAll,
	/// Folds everything.
	#[op("fold-all")]
	FoldAll,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 11] = [
		Self::Refresh,
		Self::Browse,
		Self::Modify,
		Self::Delete,
		Self::CopyCreate,
		Self::CopyName,
		Self::CopyDrop,
		Self::Menu,
		Self::RowCounts,
		Self::UnfoldAll,
		Self::FoldAll,
	];

	/// Its name after `sqlite.structure.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Refresh => "refresh",
			Self::Browse => "browse",
			Self::Modify => "modify",
			Self::Delete => "delete",
			Self::CopyCreate => "copy_create",
			Self::CopyName => "copy_name",
			Self::CopyDrop => "copy_drop",
			Self::Menu => "menu",
			Self::RowCounts => "row_counts",
			Self::UnfoldAll => "unfold_all",
			Self::FoldAll => "fold_all",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Refresh => "Refresh structure",
			Self::Browse => "Browse selected table",
			Self::Modify => "Modify selected object…",
			Self::Delete => "Delete selected object…",
			Self::CopyCreate => "Copy create statement",
			Self::CopyName => "Copy name",
			Self::CopyDrop => "Copy for the SQL editor",
			Self::Menu => "Selected object's menu",
			Self::RowCounts => "Show row counts in the structure",
			Self::UnfoldAll => "Unfold all objects",
			Self::FoldAll => "Fold all objects",
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	("f5", Key::Refresh),
	("cmd+r", Key::Refresh),
	("cmd+enter", Key::Refresh),
	("enter", Key::Browse),
	("backspace", Key::Delete),
	("delete", Key::Delete),
	("cmd+c", Key::CopyCreate),
	("alt+cmd+c", Key::CopyName),
	("shift+cmd+c", Key::CopyDrop),
	("shift+f10", Key::Menu),
];
