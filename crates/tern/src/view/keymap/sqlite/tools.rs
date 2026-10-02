//! Tools and project chords: `sqlite.tools.ID` keymap actions that run in
//! the focused SQLite block whatever area shows (`crate::view::sqlite::tools`
//! and `crate::view::sqlite::project` run them): DB4S's Tools menu, Attach
//! and Detach, the Project items and the Schema sheet's drop options.
//!
//! | keys | action |
//! |---|---|
//! | ⌥⌘S | save all: SQL files, the project, then write changes (DB4S's Ctrl+Shift+S, taken by Tern) |
//!
//! Add an action as a variant with its `id`, `label` and, when it has
//! default keys, a [`DEFAULTS`] row (keys spelled as in
//! `super::super::DEFAULTS`).

/// A tools or project action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Compact Database… (VACUUM the chosen schemas).
	Compact,
	/// Integrity Check (`PRAGMA integrity_check` in a new Execute tab).
	IntegrityCheck,
	/// Quick Integrity Check (`PRAGMA quick_check`).
	QuickCheck,
	/// Foreign-Key Check (`PRAGMA foreign_key_check`).
	ForeignKeyCheck,
	/// Optimize (`PRAGMA optimize`).
	Optimize,
	/// Show Row Counts (a `UNION` of counts in a new Execute tab).
	RowCounts,
	/// Load Extension….
	LoadExtension,
	/// Attach Database….
	Attach,
	/// Detach an attached database.
	Detach,
	/// Open Project….
	OpenProject,
	/// Save Project.
	SaveProject,
	/// Save Project As….
	SaveProjectAs,
	/// Save All: SQL files, the project, then Write Changes.
	SaveAll,
	/// Close Project (and its database).
	CloseProject,
	/// Drops and copies write a `SELECT` of the dragged names.
	DropSelect,
	/// Drops and copies write an `INSERT` of them.
	DropInsert,
	/// Drops and copies write just the names.
	DropNames,
	/// Names come schema-qualified.
	DropQualified,
	/// Names come quoted.
	DropQuoted,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 19] = [
		Self::Compact,
		Self::IntegrityCheck,
		Self::QuickCheck,
		Self::ForeignKeyCheck,
		Self::Optimize,
		Self::RowCounts,
		Self::LoadExtension,
		Self::Attach,
		Self::Detach,
		Self::OpenProject,
		Self::SaveProject,
		Self::SaveProjectAs,
		Self::SaveAll,
		Self::CloseProject,
		Self::DropSelect,
		Self::DropInsert,
		Self::DropNames,
		Self::DropQualified,
		Self::DropQuoted,
	];

	/// Its name after `sqlite.tools.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Compact => "compact",
			Self::IntegrityCheck => "integrity_check",
			Self::QuickCheck => "quick_check",
			Self::ForeignKeyCheck => "foreign_key_check",
			Self::Optimize => "optimize",
			Self::RowCounts => "row_counts",
			Self::LoadExtension => "load_extension",
			Self::Attach => "attach",
			Self::Detach => "detach",
			Self::OpenProject => "open_project",
			Self::SaveProject => "save_project",
			Self::SaveProjectAs => "save_project_as",
			Self::SaveAll => "save_all",
			Self::CloseProject => "close_project",
			Self::DropSelect => "drop_select",
			Self::DropInsert => "drop_insert",
			Self::DropNames => "drop_names",
			Self::DropQualified => "drop_qualified",
			Self::DropQuoted => "drop_quoted",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Compact => "Compact database…",
			Self::IntegrityCheck => "Integrity check",
			Self::QuickCheck => "Quick integrity check",
			Self::ForeignKeyCheck => "Foreign-key check",
			Self::Optimize => "Optimize database",
			Self::RowCounts => "Show row counts in a SQL tab",
			Self::LoadExtension => "Load extension…",
			Self::Attach => "Attach database…",
			Self::Detach => "Detach database…",
			Self::OpenProject => "Open project…",
			Self::SaveProject => "Save project",
			Self::SaveProjectAs => "Save project as…",
			Self::SaveAll => "Save all",
			Self::CloseProject => "Close project",
			Self::DropSelect => "Schema drops: SELECT statement",
			Self::DropInsert => "Schema drops: INSERT statement",
			Self::DropNames => "Schema drops: just names",
			Self::DropQualified => "Schema drops: qualified names",
			Self::DropQuoted => "Schema drops: quoted names",
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[("alt+cmd+s", Key::SaveAll)];
