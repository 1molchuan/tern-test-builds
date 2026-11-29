//! Tools and project chords: `sqlite.tools.ID` keymap actions that run in
//! the focused SQLite block whatever area shows (`crate::view::sqlite::tools`
//! and `crate::view::sqlite::project` run them): DB4S's Tools menu, Attach
//! and Detach, the Project items and the Schema sheet's drop options.
//!
//! | keys | action |
//! |---|---|
//! | ⌥⌘S | save all: SQL files, the project, then write changes (DB4S's Ctrl+Shift+S, taken by Tern) |
//! | ⌃1 … ⌃9 | open recent database N (DB4S's Ctrl+1 … Ctrl+9) |
//! | ⌃⇧1 … ⌃⇧9 (PC: Ctrl+Alt) | open it with read-only inverted, while the Databases preference "Read-only recent shortcuts" is on (DB4S's Ctrl+Shift+N) |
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
	/// Save Database As… (a copy through SQLite's backup; the block
	/// continues on it).
	SaveDatabaseAs,
	/// Open recent database N (0-based; the first nine have keys).
	Recent(u8),
	/// Open recent database N with read-only inverted (DB4S's Shift).
	RecentFlipped(u8),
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
	pub const ALL: [Self; 38] = [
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
		Self::SaveDatabaseAs,
		Self::DropSelect,
		Self::DropInsert,
		Self::DropNames,
		Self::DropQualified,
		Self::DropQuoted,
		Self::Recent(0),
		Self::Recent(1),
		Self::Recent(2),
		Self::Recent(3),
		Self::Recent(4),
		Self::Recent(5),
		Self::Recent(6),
		Self::Recent(7),
		Self::Recent(8),
		Self::RecentFlipped(0),
		Self::RecentFlipped(1),
		Self::RecentFlipped(2),
		Self::RecentFlipped(3),
		Self::RecentFlipped(4),
		Self::RecentFlipped(5),
		Self::RecentFlipped(6),
		Self::RecentFlipped(7),
		Self::RecentFlipped(8),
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
			Self::SaveDatabaseAs => "save_database_as",
			Self::Recent(n) => RECENT_IDS[slot(n)],
			Self::RecentFlipped(n) => FLIPPED_IDS[slot(n)],
			Self::DropSelect => "drop_select",
			Self::DropInsert => "drop_insert",
			Self::DropNames => "drop_names",
			Self::DropQualified => "drop_qualified",
			Self::DropQuoted => "drop_quoted",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Compact => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.compact_database"),
			Self::IntegrityCheck => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.integrity_check")
			},
			Self::QuickCheck => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.quick_integrity_check")
			},
			Self::ForeignKeyCheck => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.foreign_key_check")
			},
			Self::Optimize => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.optimize_database"),
			Self::RowCounts => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.show_row_counts_in_a_sql_tab")
			},
			Self::LoadExtension => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.load_extension"),
			Self::Attach => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.attach_database"),
			Self::Detach => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.detach_database"),
			Self::OpenProject => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.open_project"),
			Self::SaveProject => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.save_project"),
			Self::SaveProjectAs => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.save_project_as")
			},
			Self::SaveAll => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.save_all"),
			Self::CloseProject => stencil_i18n::tr!("files_carly.keymap_sqlite_tools.close_project"),
			Self::SaveDatabaseAs => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.save_database_as")
			},
			Self::Recent(n) => RECENT_LABELS[slot(n)].into(),
			Self::RecentFlipped(n) => FLIPPED_LABELS[slot(n)].into(),
			Self::DropSelect => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.schema_drops_select_statement")
			},
			Self::DropInsert => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.schema_drops_insert_statement")
			},
			Self::DropNames => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.schema_drops_just_names")
			},
			Self::DropQualified => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.schema_drops_qualified_names")
			},
			Self::DropQuoted => {
				stencil_i18n::tr!("files_carly.keymap_sqlite_tools.schema_drops_quoted_names")
			},
		}
	}
}

/// Recent entries with keys (DB4S's: single digits).
const RECENT_KEYS: usize = 9;

/// Recent entry `n`'s row in the tables below (the last for any later).
const fn slot(n: u8) -> usize {
	let (mut i, mut left) = (0, n);
	while left > 0 && i + 1 < RECENT_KEYS {
		i += 1;
		left -= 1;
	}
	i
}

/// [`Key::Recent`]'s ids.
const RECENT_IDS: [&str; RECENT_KEYS] = [
	"recent_1", "recent_2", "recent_3", "recent_4", "recent_5", "recent_6", "recent_7", "recent_8",
	"recent_9",
];

/// [`Key::RecentFlipped`]'s ids.
const FLIPPED_IDS: [&str; RECENT_KEYS] = [
	"recent_flipped_1",
	"recent_flipped_2",
	"recent_flipped_3",
	"recent_flipped_4",
	"recent_flipped_5",
	"recent_flipped_6",
	"recent_flipped_7",
	"recent_flipped_8",
	"recent_flipped_9",
];

/// [`Key::Recent`]'s labels.
const RECENT_LABELS: [&str; RECENT_KEYS] = [
	"Open recent database 1",
	"Open recent database 2",
	"Open recent database 3",
	"Open recent database 4",
	"Open recent database 5",
	"Open recent database 6",
	"Open recent database 7",
	"Open recent database 8",
	"Open recent database 9",
];

/// [`Key::RecentFlipped`]'s labels.
const FLIPPED_LABELS: [&str; RECENT_KEYS] = [
	"Open recent database 1, read-only inverted",
	"Open recent database 2, read-only inverted",
	"Open recent database 3, read-only inverted",
	"Open recent database 4, read-only inverted",
	"Open recent database 5, read-only inverted",
	"Open recent database 6, read-only inverted",
	"Open recent database 7, read-only inverted",
	"Open recent database 8, read-only inverted",
	"Open recent database 9, read-only inverted",
];

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	("alt+cmd+s", Key::SaveAll),
	("ctrl+1", Key::Recent(0)),
	("ctrl+2", Key::Recent(1)),
	("ctrl+3", Key::Recent(2)),
	("ctrl+4", Key::Recent(3)),
	("ctrl+5", Key::Recent(4)),
	("ctrl+6", Key::Recent(5)),
	("ctrl+7", Key::Recent(6)),
	("ctrl+8", Key::Recent(7)),
	("ctrl+9", Key::Recent(8)),
	("apple:ctrl+shift+1", Key::RecentFlipped(0)),
	("apple:ctrl+shift+2", Key::RecentFlipped(1)),
	("apple:ctrl+shift+3", Key::RecentFlipped(2)),
	("apple:ctrl+shift+4", Key::RecentFlipped(3)),
	("apple:ctrl+shift+5", Key::RecentFlipped(4)),
	("apple:ctrl+shift+6", Key::RecentFlipped(5)),
	("apple:ctrl+shift+7", Key::RecentFlipped(6)),
	("apple:ctrl+shift+8", Key::RecentFlipped(7)),
	("apple:ctrl+shift+9", Key::RecentFlipped(8)),
	// Ctrl+Alt+digits are the area switches on PCs (⌥⌘1–4).
	("pc:ctrl+alt+shift+1", Key::RecentFlipped(0)),
	("pc:ctrl+alt+shift+2", Key::RecentFlipped(1)),
	("pc:ctrl+alt+shift+3", Key::RecentFlipped(2)),
	("pc:ctrl+alt+shift+4", Key::RecentFlipped(3)),
	("pc:ctrl+alt+shift+5", Key::RecentFlipped(4)),
	("pc:ctrl+alt+shift+6", Key::RecentFlipped(5)),
	("pc:ctrl+alt+shift+7", Key::RecentFlipped(6)),
	("pc:ctrl+alt+shift+8", Key::RecentFlipped(7)),
	("pc:ctrl+alt+shift+9", Key::RecentFlipped(8)),
];
