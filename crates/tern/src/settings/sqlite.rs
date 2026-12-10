//! The SQLite block's preferences (Settings › Databases): every preference
//! that applies to a block, with DB4S's defaults, plus the recently opened
//! databases.
//!
//! The view feeds them to the engine (`stencil_db::sqlite::conn::OpenOptions`,
//! the identifier quotes) and to the areas (browse colors and limits, the
//! SQL editor). What DB4S keeps that a Tern block has no use for (toolbar
//! styles, language, application style, `SQLCipher`, proxy, update checks)
//! has no field here.

use std::path::Path;

use serde::{Deserialize, Serialize};
use stencil_db::{format, sqlite::ident::Quotes};

/// Where New database… and Open database… start (DB4S
/// `db/savedefaultlocation`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
	/// The folder last opened from or saved to, remembered across launches
	/// (DB4S 2, its default).
	#[default]
	Remember,
	/// Always [`SqliteSettings::location_dir`] (DB4S 1).
	Always,
	/// The folder last used while Tern runs; each launch starts at
	/// [`SqliteSettings::location_dir`] (DB4S 0).
	Session,
}

impl Location {
	/// Every policy, in the order the preferences list them.
	pub const ALL: [Self; 3] = [Self::Remember, Self::Always, Self::Session];

	/// Its label on the preferences page.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Remember => "Remember last location",
			Self::Always => "Always use this location",
			Self::Session => "Remember last location for this session",
		}
	}

	/// The display text in the active locale.
	pub fn localized_label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Remember => stencil_i18n::tr!("core.settings_location_label.remember_last_location"),
			Self::Always => stencil_i18n::tr!("core.settings_location_label.always_use_this_location"),
			Self::Session => stencil_i18n::tr!(
				"core.settings_location_label.remember_last_location_for_this_session"
			),
		}
	}

	/// Its name in `settings.json`.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Remember => "remember",
			Self::Always => "always",
			Self::Session => "session",
		}
	}
}

/// How the SQL editor wraps long lines (DB4S `editor/wrap_lines`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wrap {
	/// Never (DB4S's default).
	#[default]
	Never,
	/// At word boundaries.
	Word,
	/// At character boundaries.
	Character,
	/// At whitespace boundaries.
	Whitespace,
}

impl Wrap {
	/// Every mode, in the preferences' order.
	pub const ALL: [Self; 4] = [Self::Never, Self::Word, Self::Character, Self::Whitespace];

	/// Its label on the preferences page.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Never => "Never",
			Self::Word => "At word boundaries",
			Self::Character => "At character boundaries",
			Self::Whitespace => "At whitespace boundaries",
		}
	}

	/// The display text in the active locale.
	pub fn localized_label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Never => stencil_i18n::tr!("core.settings_wrap_label.never"),
			Self::Word => stencil_i18n::tr!("core.settings_wrap_label.at_word_boundaries"),
			Self::Character => stencil_i18n::tr!("core.settings_wrap_label.at_character_boundaries"),
			Self::Whitespace => stencil_i18n::tr!("core.settings_wrap_label.at_whitespace_boundaries"),
		}
	}

	/// Its name in `settings.json`.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Never => "never",
			Self::Word => "word",
			Self::Character => "character",
			Self::Whitespace => "whitespace",
		}
	}
}

/// Completion's keyword case (DB4S `editor/upper_keywords`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeywordCase {
	/// `SELECT` (DB4S's default).
	#[default]
	Upper,
	/// `select`.
	Lower,
}

/// A database file type the open and save dialogs offer (DB4S's DB file
/// extensions, edited in its extension manager).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileType {
	/// What the dialog calls it (`SQLite database files`).
	pub description: String,
	/// Its patterns (`*.db`, `*.sqlite`).
	pub patterns:    Vec<String>,
}

impl FileType {
	/// The extensions its patterns name (`*.db` → `db`); patterns that
	/// aren't `*.ext` (`*`, `data-*`) name none.
	pub fn extensions(&self) -> impl Iterator<Item = &str> {
		self
			.patterns
			.iter()
			.filter_map(|p| p.strip_prefix("*."))
			.filter(|e| !e.is_empty() && !e.contains(['*', '?']))
	}

	/// How DB4S lists it: `description (*.a *.b)`.
	pub fn filter(&self) -> String {
		format!("{} ({})", self.description, self.patterns.join(" "))
	}
}

/// A recently opened database or project (DB4S `General/recentFileList`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
	/// The file's absolute path.
	pub path:      String,
	/// Opened read-only (DB4S's `[ro]` marker): a separate entry from the
	/// same file opened for writing.
	#[serde(default)]
	pub read_only: bool,
}

/// The data browser's colors for a kind of cell, `#rrggbb`; `None` keeps the
/// theme's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CellColors {
	/// Text.
	pub fg: Option<String>,
	/// Background.
	pub bg: Option<String>,
}

/// What the Structure area drags into an editor (DB4S's schema dock
/// options, `SchemaDock/drop*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DropSettings {
	/// Dropping a table or columns writes a `SELECT` of them.
	pub select_query: bool,
	/// Dropping writes an `INSERT` of them.
	pub insert:       bool,
	/// Names come schema-qualified.
	pub qualified:    bool,
	/// Names come quoted.
	pub quoted:       bool,
}

impl Default for DropSettings {
	fn default() -> Self {
		Self { select_query: true, insert: false, qualified: false, quoted: true }
	}
}

/// The SQLite block's preferences (Settings › Databases) and its recent
/// list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SqliteSettings {
	// General
	/// Where file dialogs start.
	pub location:           Location,
	/// The folder [`Location::Always`] uses and [`Location::Session`]
	/// starts each launch at; empty: home.
	pub location_dir:       String,
	/// The folder last opened from or saved to ([`Location::Remember`]).
	pub last_dir:           String,
	/// How many databases Open recent lists (DB4S 5).
	pub max_recent:         u8,
	/// Recently opened databases and projects, newest first.
	pub recent:             Vec<Recent>,
	/// ⌃⇧1–9 open the recent entries read-only (DB4S's read-only recent
	/// file shortcuts).
	pub recent_ro_keys:     bool,
	/// Database file types the dialogs offer, before "All files".
	pub file_types:         Vec<FileType>,
	/// Restored blocks reopen their database at once (DB4S's "auto-load
	/// last database at startup"); off, a restored block waits for Open.
	pub reopen_on_restore:  bool,
	/// Saving a project asks whether to keep each SQL tab's text in it
	/// (DB4S `General/promptsqltabsinnewproject`).
	pub ask_sql_tabs:       bool,
	// Database
	/// The encoding new databases get (`UTF-8`, `UTF-16`, `UTF-16le`,
	/// `UTF-16be`).
	pub encoding:           String,
	/// `PRAGMA foreign_keys` on at open.
	pub foreign_keys:       bool,
	/// The structure shows `CREATE` statements on one line.
	pub hide_line_breaks:   bool,
	/// Rows the data browser fetches per page.
	pub prefetch:           u32,
	/// Most rows a browse query fetches (DB4S `databrowser/rows_limit`).
	pub rows_limit:         usize,
	/// The type new fields get in Edit Table.
	pub default_field_type: String,
	/// The structure's font size (pt). Every SQLite text size is points
	/// read at 96 dpi and is the size at the default font size: the block
	/// follows the font size beyond it. The tree defaults to 9pt (12px),
	/// a source list's density, a step under the chrome.
	pub structure_font:     u8,
	/// A read-only database refreshes when its file changes on disk.
	pub watch_read_only:    bool,
	/// SQL run after opening a database (not read-only ones).
	pub startup_sql:        String,
	/// A database asking for a collation SQLite doesn't know gets DB4S's
	/// stand-in without asking (DB4S `db/dont_ask_collation`, the "don't
	/// ask again" box of its "Collation needed! Proceed?").
	pub dont_ask_collation: bool,
	// Data browser
	/// The grid's font family; empty: the monospace face.
	pub browse_font:        String,
	/// The grid's and Edit Cell's font size (pt).
	pub browse_font_size:   u8,
	/// Characters a cell shows before it truncates.
	pub symbol_limit:       u32,
	/// Rows past which the grid stops completing filters and computing
	/// column sums.
	pub complete_threshold: u32,
	/// Image cells show the image.
	pub image_preview:      bool,
	/// Cells wrap their text.
	pub cell_word_wrap:     bool,
	/// Filters apply this long after typing stops (ms).
	pub filter_delay_ms:    u32,
	/// The filter's escape character.
	pub filter_escape:      String,
	/// What `NULL` cells read.
	pub null_text:          String,
	/// What binary cells read.
	pub blob_text:          String,
	/// `NULL` cells' colors.
	pub null_colors:        CellColors,
	/// Binary cells' colors.
	pub blob_colors:        CellColors,
	/// Plain cells' colors.
	pub regular_colors:     CellColors,
	/// Cells under a display format's colors.
	pub formatted_colors:   CellColors,
	/// Edit Cell indents JSON and XML compactly.
	pub indent_compact:     bool,
	/// Edit Cell sorts JSON object keys.
	pub sort_keys:          bool,
	/// Edit Cell switches its mode to the cell's kind.
	pub auto_switch_mode:   bool,
	/// Edit Cell wraps text.
	pub editor_word_wrap:   bool,
	/// What dragging from the structure writes.
	pub drop:               DropSettings,
	// SQL
	/// The SQL editor's font family; empty: the monospace face.
	pub editor_font:        String,
	/// The SQL editor's font size (pt).
	pub editor_font_size:   u8,
	/// The results' and messages' font size (pt).
	pub results_font_size:  u8,
	/// Columns per tab stop.
	pub tab_size:           u8,
	/// Indent with tabs (else spaces).
	pub indent_tabs:        bool,
	/// How long lines wrap.
	pub wrap:               Wrap,
	/// How generated SQL quotes identifiers.
	pub quotes:             Quotes,
	/// The editor completes keywords, tables and columns.
	pub completion:         bool,
	/// Completion's keyword case.
	pub keyword_case:       KeywordCase,
	/// The editor marks the statement that failed.
	pub error_indicators:   bool,
	/// The editor and its results sit side by side.
	pub horizontal_tiling:  bool,
	/// SQL tabs show a close button.
	pub close_buttons:      bool,
	/// The Execute area's editor share of the editor/results split, per
	/// mille (DB4S `editor/splitter1_sizes`).
	pub editor_split:       u16,
	/// The results' share of the results/messages split, per mille (DB4S
	/// `editor/splitter2_sizes`).
	pub results_split:      u16,
	// Extensions
	/// Extension libraries loaded into every database opened.
	pub extensions:         Vec<String>,
	/// No `REGEXP` function is registered.
	pub disable_regex:      bool,
	/// SQL may call `load_extension()`.
	pub load_extension:     bool,
	// Plot
	/// The Plot sheet's line type, as DB4S's combo index (`PlotDock/lineType`:
	/// `None`, `Line`, `StepLeft`, `StepRight`, `StepCenter`, `Impulse`;
	/// default `Line`).
	pub plot_line_type:     u8,
	/// The Plot sheet's point shape, as DB4S's combo index
	/// (`PlotDock/pointShape`: None, Cross, Plus, Circle, Disc, …; default
	/// Disc).
	pub plot_point_shape:   u8,
	// Dialogs
	/// What Import CSV and the exports used last.
	pub dialogs:            DialogMemory,
}

/// What the import and export dialogs used last, offered again next time
/// (DB4S `importcsv/*`, `exportcsv/*`, `exportjson/*`, `exportsql/*`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DialogMemory {
	/// Import CSV: the first line holds the column names.
	pub csv_header:            bool,
	/// Import CSV: the field separator (`None`: none).
	pub csv_separator:         Option<char>,
	/// Import CSV: the quote character (`None`: none).
	pub csv_quote:             Option<char>,
	/// Import CSV: the file encoding.
	pub csv_encoding:          String,
	/// Import CSV: trim fields.
	pub csv_trim:              bool,
	/// Import CSV: each file into a table of its own.
	pub csv_separate_tables:   bool,
	/// Import CSV: every column TEXT.
	pub csv_no_type_detection: bool,
	/// Import CSV: numbers in the system's local format.
	pub csv_local_conventions: bool,
	/// Import CSV: an empty value in a NOT NULL column without default
	/// fails the import.
	pub csv_fail_on_missing:   bool,
	/// Import CSV: empty values don't take the column default.
	pub csv_ignore_defaults:   bool,
	/// Import CSV: `""`, `IGNORE` or `REPLACE`.
	pub csv_conflict:          String,
	/// Import CSV: non-alphanumeric characters in column names become `_`.
	pub csv_sanitize:          bool,
	/// Export CSV: column names in the first line.
	pub export_header:         bool,
	/// Export CSV: the field separator.
	pub export_separator:      Option<char>,
	/// Export CSV: the quote character.
	pub export_quote:          Option<char>,
	/// Export CSV: the line break.
	pub export_newline:        String,
	/// Export JSON: indented.
	pub json_pretty:           bool,
	/// Export SQL: `everything`, `schema` or `data`.
	pub sql_what:              String,
	/// Export SQL: column names in each `INSERT`.
	pub sql_column_names:      bool,
	/// Export SQL: one `INSERT` with many rows.
	pub sql_multi_row:         bool,
	/// Export SQL: the `CREATE` statements as stored.
	pub sql_keep_original:     bool,
	/// Export SQL: `IF NOT EXISTS` instead of dropping first.
	pub sql_keep_old_schema:   bool,
}

impl Default for DialogMemory {
	fn default() -> Self {
		Self {
			csv_header:            true,
			csv_separator:         Some(','),
			csv_quote:             Some('"'),
			csv_encoding:          String::from("UTF-8"),
			csv_trim:              true,
			csv_separate_tables:   false,
			csv_no_type_detection: false,
			csv_local_conventions: false,
			csv_fail_on_missing:   false,
			csv_ignore_defaults:   false,
			csv_conflict:          String::new(),
			csv_sanitize:          false,
			export_header:         true,
			export_separator:      Some(','),
			export_quote:          Some('"'),
			export_newline:        String::from(if cfg!(windows) { "\r\n" } else { "\n" }),
			json_pretty:           true,
			sql_what:              String::from("everything"),
			sql_column_names:      false,
			sql_multi_row:         false,
			sql_keep_original:     false,
			sql_keep_old_schema:   true,
		}
	}
}

/// DB4S's default database file type: SQLite's extensions.
pub fn default_file_types() -> Vec<FileType> {
	vec![FileType {
		description: String::from("SQLite database files"),
		patterns:    format::SQLITE
			.extensions
			.iter()
			.map(|e| format!("*.{e}"))
			.collect(),
	}]
}

impl Default for SqliteSettings {
	fn default() -> Self {
		Self {
			location:           Location::Remember,
			location_dir:       String::new(),
			last_dir:           String::new(),
			max_recent:         5,
			recent:             Vec::new(),
			recent_ro_keys:     false,
			file_types:         default_file_types(),
			reopen_on_restore:  false,
			ask_sql_tabs:       true,
			encoding:           String::from("UTF-8"),
			foreign_keys:       true,
			hide_line_breaks:   true,
			prefetch:           50_000,
			rows_limit:         10_000_000,
			default_field_type: String::from("INTEGER"),
			structure_font:     9,
			watch_read_only:    false,
			startup_sql:        String::new(),
			dont_ask_collation: false,
			browse_font:        String::new(),
			browse_font_size:   10,
			symbol_limit:       5000,
			complete_threshold: 1000,
			image_preview:      false,
			cell_word_wrap:     true,
			filter_delay_ms:    200,
			filter_escape:      String::from("\\"),
			null_text:          String::from("NULL"),
			blob_text:          String::from("BLOB"),
			null_colors:        CellColors::default(),
			blob_colors:        CellColors::default(),
			regular_colors:     CellColors::default(),
			formatted_colors:   CellColors::default(),
			indent_compact:     false,
			sort_keys:          true,
			auto_switch_mode:   true,
			editor_word_wrap:   true,
			drop:               DropSettings::default(),
			editor_font:        String::new(),
			// DB4S's own are 12 on macOS (where Qt draws a point as a
			// pixel), else 9; read at 96 dpi like every size here, 10pt
			// matches the other SQLite text.
			editor_font_size:   10,
			results_font_size:  10,
			tab_size:           4,
			indent_tabs:        true,
			wrap:               Wrap::Never,
			quotes:             Quotes::Double,
			completion:         true,
			keyword_case:       KeywordCase::Upper,
			error_indicators:   true,
			horizontal_tiling:  false,
			close_buttons:      true,
			editor_split:       500,
			results_split:      720,
			extensions:         Vec::new(),
			disable_regex:      false,
			load_extension:     false,
			plot_line_type:     1,
			plot_point_shape:   4,
			dialogs:            DialogMemory::default(),
		}
	}
}

/// Most entries [`SqliteSettings::max_recent`] allows.
pub const MAX_RECENT: u8 = 30;

/// The extension of DB4S project files.
pub const PROJECT_EXTENSION: &str = "sqbpro";

impl SqliteSettings {
	/// Records `path` as opened (DB4S `addToRecentFilesMenu`): the same file
	/// opened the same way moves to the front, the list keeps
	/// [`SqliteSettings::max_recent`] entries.
	pub fn remember(&mut self, path: &str, read_only: bool) {
		let entry = Recent { path: path.to_owned(), read_only };
		self.recent.retain(|r| *r != entry);
		self.recent.insert(0, entry);
		self.recent.truncate(usize::from(self.max_recent));
	}

	/// The recent entries whose files still exist, at most
	/// [`SqliteSettings::max_recent`] (DB4S `updateRecentFileActions`, which
	/// also forgets missing ones: [`SqliteSettings::forget_missing`]).
	pub fn recent_existing(&self) -> impl Iterator<Item = &Recent> {
		self
			.recent
			.iter()
			.filter(|r| Path::new(&r.path).exists())
			.take(usize::from(self.max_recent))
	}

	/// Drops recent entries whose file is gone; whether any was.
	pub fn forget_missing(&mut self) -> bool {
		let before = self.recent.len();
		self.recent.retain(|r| Path::new(&r.path).exists());
		self.recent.len() != before
	}

	/// The folder a file dialog starts in under the location policy;
	/// `None`: the platform's default (home).
	pub fn dialog_dir(&self, session_dir: Option<&str>) -> Option<String> {
		let fixed = || Some(self.location_dir.clone()).filter(|d| !d.is_empty());
		match self.location {
			Location::Remember => Some(self.last_dir.clone())
				.filter(|d| !d.is_empty())
				.or_else(fixed),
			Location::Always => fixed(),
			Location::Session => session_dir.map(str::to_owned).or_else(fixed),
		}
	}

	/// Whether the configured database file types explicitly claim `path`.
	fn configured_name(&self, path: &Path) -> bool {
		path
			.extension()
			.and_then(|e| e.to_str())
			.is_some_and(|ext| {
				self
					.file_types
					.iter()
					.flat_map(FileType::extensions)
					.any(|e| e.eq_ignore_ascii_case(ext))
			})
	}

	/// Whether a plain open by name belongs in a SQLite block. JSON Lines
	/// offers Table but defaults to its outline unless explicitly configured.
	pub fn is_database_name(&self, path: &Path) -> bool {
		(!format::JSONL.names(path) && format::by_name(path).is_some()) || self.configured_name(path)
	}

	/// Whether `path` (a local file) is a database, data file or project
	/// Tern opens in a SQLite block: a `.sqbpro`, a name
	/// [`Self::is_database_name`] takes, or a file starting like a format
	/// (SQLite's header, Parquet's `PAR1`) whatever its name. A CSV file not
	/// written yet is a new text file instead. The window's opens (Finder,
	/// the Files pane, a drop) and the daemon's (`tern open`) ask the same.
	pub fn opens(&self, path: &Path) -> bool {
		if format::JSONL.names(path) {
			return self.configured_name(path) && path.is_file();
		}
		if is_text_table(path) {
			return path.is_file();
		}
		!path.is_dir()
			&& (is_project(path) || self.is_database_name(path) || format::detect(path).is_some())
	}

	/// Clamps values a hand-edited file may have put out of range.
	pub fn clamp(&mut self) {
		self.max_recent = self.max_recent.clamp(1, MAX_RECENT);
		self.prefetch = self.prefetch.max(1);
		self.tab_size = self.tab_size.clamp(1, 16);
		self.editor_split = self.editor_split.clamp(50, 950);
		self.results_split = self.results_split.clamp(50, 950);
		self.recent.truncate(usize::from(self.max_recent));
	}
}

/// Whether `path` names a DB4S project file (`.sqbpro`).
pub fn is_project(path: &Path) -> bool {
	path
		.extension()
		.is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXTENSION))
}

/// Whether `path` names a text format a SQLite block can show as a table
/// (CSV, TSV, JSONL, HAR, or a JSON array of objects;
/// [`format::Format::text`]).
///
/// Its SQLite block can switch to a file block in its place, and a link
/// to one of its lines opens the text. Table support alone does not choose
/// the default block (see [`SqliteSettings::opens`]).
pub fn is_text_table(path: &Path) -> bool {
	format::is_text_table(path)
}

#[cfg(test)]
mod tests {
	use super::{Recent, SqliteSettings};

	#[test]
	fn square_quotes_load_and_save_unchanged() {
		let text = r#"{"sqlite":{"quotes":"square"}}"#;
		let settings = crate::settings::Settings::parse(text.as_bytes());
		assert_eq!(settings.sqlite.quotes, stencil_db::sqlite::ident::Quotes::Brackets);
		assert_eq!(
			settings.changes().expect("json"),
			serde_json::from_str::<serde_json::Value>(text).expect("json")
		);
	}

	#[test]
	fn recent_moves_reopened_files_to_the_front_and_keeps_the_maximum() {
		let mut s = SqliteSettings { max_recent: 3, ..SqliteSettings::default() };
		for path in ["/a.db", "/b.db", "/c.db"] {
			s.remember(path, false);
		}
		s.remember("/a.db", false);
		s.remember("/a.db", true);
		let list: Vec<(&str, bool)> = s
			.recent
			.iter()
			.map(|r| (r.path.as_str(), r.read_only))
			.collect();
		assert_eq!(
			list,
			[("/a.db", true), ("/a.db", false), ("/c.db", false)],
			"read-only is its own entry"
		);
		assert_eq!(s.recent[0], Recent { path: String::from("/a.db"), read_only: true });
	}

	#[test]
	fn missing_files_leave_the_recent_list() {
		let dir = tempfile::tempdir().expect("tempdir");
		let here = dir.path().join("here.db");
		std::fs::write(&here, b"").expect("write");
		let here = here.to_string_lossy().into_owned();
		let mut s = SqliteSettings::default();
		s.remember("/nowhere/gone.db", false);
		s.remember(&here, false);
		assert_eq!(s.recent_existing().count(), 1);
		assert!(s.forget_missing());
		assert_eq!(s.recent.len(), 1);
	}

	#[test]
	fn dialogs_start_where_the_location_policy_says() {
		let mut s = SqliteSettings {
			last_dir: String::from("/last"),
			location_dir: String::from("/fixed"),
			..SqliteSettings::default()
		};
		assert_eq!(s.dialog_dir(Some("/now")).as_deref(), Some("/last"));
		s.location = super::Location::Always;
		assert_eq!(s.dialog_dir(Some("/now")).as_deref(), Some("/fixed"));
		s.location = super::Location::Session;
		assert_eq!(s.dialog_dir(Some("/now")).as_deref(), Some("/now"));
		assert_eq!(s.dialog_dir(None).as_deref(), Some("/fixed"));
	}

	#[test]
	fn files_open_as_databases_by_project_extension_name_or_header() {
		let dir = tempfile::tempdir().expect("tempdir");
		let s = SqliteSettings::default();
		let sniffed = dir.path().join("data.bin");
		std::fs::write(&sniffed, b"SQLite format 3\0and the rest").expect("write");
		let parquet = dir.path().join("part-0.bin");
		std::fs::write(&parquet, b"PAR1\x15\x04\x15").expect("write");
		let text = dir.path().join("notes.bin");
		std::fs::write(&text, b"just some text here").expect("write");
		assert!(s.opens(&sniffed), "SQLite's header opens whatever the name");
		assert!(s.opens(&parquet), "so does Parquet's");
		assert!(!s.opens(&text));
		assert!(s.opens(&dir.path().join("app.SQLITE3")), "databases open by name");
		assert!(s.opens(&dir.path().join("part-0.snappy.Parquet")));
		let csv = dir.path().join("table.csv");
		assert!(!s.opens(&csv), "a CSV file not written yet is new text");
		std::fs::write(&csv, b"a,b\n1,2\n").expect("write");
		assert!(s.opens(&csv), "one on disk opens as its table");
		assert!(s.opens(&dir.path().join("shop.SQBPRO")), "projects open by name");
		assert!(!s.opens(dir.path()), "a folder never does");

		// Plain JSON config objects stay code; JSON arrays of objects and HAR
		// open as tables. JSON Lines offers Table without opening in it.
		let pkg = dir.path().join("package.json");
		std::fs::write(&pkg, br#"{"name":"tern"}"#).expect("write");
		assert!(!s.opens(&pkg), "plain JSON object opens as code");
		assert!(!super::is_text_table(&pkg));
		let users = dir.path().join("users.json");
		std::fs::write(&users, br#"[{"id":1,"name":"Ada"}]"#).expect("write");
		assert!(s.opens(&users), "JSON array of objects opens as a table");
		assert!(super::is_text_table(&users));
		for name in ["events.jsonl", "events.NDJSON"] {
			let path = dir.path().join(name);
			assert!(!s.opens(&path), "missing JSON Lines opens in a file block");
			std::fs::write(&path, b"{\"id\":1}\n").expect("write");
			assert!(!s.opens(&path), "existing JSON Lines also opens in a file block");
			assert!(!s.is_database_name(&path), "remote opens use the same default");
			assert!(super::is_text_table(&path), "an explicit Table selection still works");
		}
		let mut configured = s.clone();
		configured.file_types[0]
			.patterns
			.push(String::from("*.ndjson"));
		let path = dir.path().join("events.NDJSON");
		assert!(configured.opens(&path) && configured.is_database_name(&path));
		let har = dir.path().join("trace.har");
		std::fs::write(&har, br#"{"log":{"entries":[]}}"#).expect("write");
		assert!(s.opens(&har), "existing HAR opens as a table");
		assert!(super::is_text_table(&har));
	}
}
