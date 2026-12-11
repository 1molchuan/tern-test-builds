//! Import ▸ Table from CSV file… and Table from CSV data in Clipboard…
//! (DB4S `ImportCsvDialog`): one or more text files (or the clipboard's
//! text) into tables, with a live preview of what the options make of the
//! selected file.
//!
//! The dialog: with several files a list of them (checkbox, name, its own
//! table name while *Separate tables* is on, a status note; Select All /
//! Deselect All, Match Similar); the options (table name, column names in
//! the first line, field separator, quote character, encoding, trim; the
//! advanced ones folded: no type detection, local number conventions, fail
//! on missing values, ignore default values, conflict strategy, sanitized
//! column names) beside a read-only kit grid previewing the first
//! [`import::PREVIEW_ROWS`] rows, re-read on every change. Import runs
//! file by file: [`import::decide`] first (an existing table asks inline,
//! Yes / No / Yes to all / Cancel, remembered for the dialog's life; a
//! different column count skips the file with DB4S's warning), then
//! [`import::import`] as a job with progress and Stop (reverted on error
//! or Stop). Files imported stay listed as done; the dialog closes once
//! none is left. The options are remembered for next time.
//!
//! World words (`sqlite dialogs …` while it is open) are `Verb`'s.

#[cfg(native)]
use std::num::NonZero;
use std::{collections::VecDeque, sync::Arc};

use stencil_db::sqlite::{
	import::{
		self, Answer, Decision, ImportOptions, ImportOutcome, Imported, NumberLocale, OnConflict,
		Preview, Proceed, Source,
	},
	ops::{self, CsvReply, Op},
};
use stencil_i18n::tr;
use stencil_kit::{
	Checkbox, CheckboxHandle, Combo, ComboHandle, Dialog, DialogHandle, DialogSize, Empty,
	FieldHandle, NumberField, NumberHandle, NumberRange, Select, SelectHandle, SelectOption,
	TextField, ToastLevel, Toolbar, form,
	grid::{Cell, CellKind, EditMode, Grid, GridCtx, GridEvent, GridModel, Header},
};
use stencil_system::{DialogResult, FileFilter, OpenDialog, Pick};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};
use stencil_window::grammar::Grammar;
#[cfg(native)]
use stencil_window::grammar::OnOff;

#[cfg(native)]
use super::Words;
use super::{
	super::grid::{GridArea, key as grid_key},
	ImportFile,
};
use crate::{settings::sqlite::DialogMemory, view::Tern};

/// The table name DB4S proposes for clipboard text: the base name of the
/// temporary file it writes it to (`csv_clipboard.XXXXXX`).
const CLIPBOARD_TABLE: &str = "csv_clipboard";

/// The field separators offered by name (DB4S's combo).
const SEPARATORS: [char; 4] = [',', ';', '\t', '|'];

/// The quote characters offered by name.
const QUOTES: [char; 2] = ['"', '\''];

/// The encodings offered by name; anything else is Other.
const ENCODINGS: [&str; 3] = ["UTF-8", "UTF-16", "ISO-8859-1"];

/// The Other encoding choice.
const OTHER_ENCODING: &str = "Other";

/// Encoding labels the Other field suggests (WHATWG labels the engine
/// decodes).
const MORE_ENCODINGS: [&str; 14] = [
	"windows-1252",
	"windows-1251",
	"windows-1250",
	"ISO-8859-2",
	"ISO-8859-15",
	"KOI8-R",
	"macintosh",
	"Shift_JIS",
	"EUC-JP",
	"GBK",
	"gb18030",
	"Big5",
	"EUC-KR",
	"UTF-16BE",
];

/// What the native dialogs Import CSV opened ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// Choose text files (the open dialog).
	Files,
}

/// A separator or quote choice as its select holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CharPick {
	/// One of the named characters.
	Char(char),
	/// No quote character (quotes are data).
	None,
	/// A printable character typed in.
	Other,
	/// A character by its code (0: none).
	Code,
}

/// A separator or quote setting: the choice, the typed character and the
/// code (DB4S keeps all three, showing the field the choice needs).
#[derive(Clone, Debug, PartialEq, Eq)]
struct CharSetting {
	/// The choice.
	pick:  CharPick,
	/// Other (printable): the typed text (its first character counts).
	other: String,
	/// Other (code): the code point.
	code:  u32,
}

impl CharSetting {
	/// The setting picking `pick`, the typed fields empty.
	#[cfg(native)]
	const fn pick(pick: CharPick) -> Self {
		Self { pick, other: String::new(), code: 0 }
	}

	/// Other (printable) with `text` typed.
	#[cfg(native)]
	fn other(text: &str) -> Self {
		Self { pick: CharPick::Other, other: text.to_owned(), code: 0 }
	}

	/// Other (code) with `code`.
	#[cfg(native)]
	const fn code(code: u32) -> Self {
		Self { pick: CharPick::Code, other: String::new(), code }
	}

	/// The setting showing `c` (DB4S `setSeparatorChar`/`setQuoteChar`):
	/// a named character, None when offered, a printable character typed
	/// in, else its code.
	fn of(c: Option<char>, presets: &[char], offers_none: bool) -> Self {
		let code = c.map_or_default(u32::from);
		let pick = match c {
			None if offers_none => CharPick::None,
			None => CharPick::Code,
			Some(c) if presets.contains(&c) => CharPick::Char(c),
			Some(c) if !c.is_control() => CharPick::Other,
			Some(_) => CharPick::Code,
		};
		let other = match (pick, c) {
			(CharPick::Other, Some(c)) => c.to_string(),
			_ => String::new(),
		};
		Self { pick, other, code }
	}

	/// The character it means (DB4S `currentSeparatorChar`): empty Other
	/// text and code 0 mean none.
	fn value(&self) -> Option<char> {
		match self.pick {
			CharPick::Char(c) => Some(c),
			CharPick::None => None,
			CharPick::Other => self.other.chars().next(),
			CharPick::Code => char::from_u32(self.code).filter(|c| *c != '\0'),
		}
	}
}

/// The encoding choice for `encoding` (DB4S `setEncoding`): a named one,
/// else Other with its label.
fn encoding_pick(encoding: &str) -> (&'static str, String) {
	ENCODINGS
		.iter()
		.find(|e| **e == encoding)
		.map_or_else(|| (OTHER_ENCODING, encoding.to_owned()), |e| (*e, String::new()))
}

/// The encoding chosen (DB4S `currentEncoding`): Other's label, UTF-8
/// while it is empty.
fn encoding_of(pick: &str, other: &str) -> String {
	if pick != OTHER_ENCODING {
		return pick.to_owned();
	}
	let other = other.trim();
	if other.is_empty() {
		String::from("UTF-8")
	} else {
		other.to_owned()
	}
}

/// The conflict strategy remembered as `word` (`""`, `IGNORE`, `REPLACE`).
fn conflict_of(word: &str) -> OnConflict {
	match word {
		"IGNORE" => OnConflict::Ignore,
		"REPLACE" => OnConflict::Replace,
		_ => OnConflict::Abort,
	}
}

/// How `conflict` is remembered.
const fn conflict_word(conflict: OnConflict) -> &'static str {
	match conflict {
		OnConflict::Abort => "",
		OnConflict::Ignore => "IGNORE",
		OnConflict::Replace => "REPLACE",
	}
}

/// The options last used (DB4S reads `importcsv/*` on open); `locale` is
/// the system's number conventions.
fn options_from(m: &DialogMemory, locale: NumberLocale) -> ImportOptions {
	ImportOptions {
		header: m.csv_header,
		separator: m.csv_separator,
		quote: m.csv_quote,
		encoding: if m.csv_encoding.trim().is_empty() {
			String::from("UTF-8")
		} else {
			m.csv_encoding.clone()
		},
		trim: m.csv_trim,
		separate_tables: m.csv_separate_tables,
		no_type_detection: m.csv_no_type_detection,
		local_conventions: m.csv_local_conventions,
		locale,
		fail_on_missing: m.csv_fail_on_missing,
		ignore_defaults: m.csv_ignore_defaults,
		conflict: conflict_of(&m.csv_conflict),
		sanitize_names: m.csv_sanitize,
	}
}

/// Remembers `o` for the next import (DB4S writes `importcsv/*` on
/// accept).
fn remember(m: &mut DialogMemory, o: &ImportOptions) {
	m.csv_header = o.header;
	m.csv_separator = o.separator;
	m.csv_quote = o.quote;
	m.csv_encoding.clone_from(&o.encoding);
	m.csv_trim = o.trim;
	m.csv_separate_tables = o.separate_tables;
	m.csv_no_type_detection = o.no_type_detection;
	m.csv_local_conventions = o.local_conventions;
	m.csv_fail_on_missing = o.fail_on_missing;
	m.csv_ignore_defaults = o.ignore_defaults;
	conflict_word(o.conflict).clone_into(&mut m.csv_conflict);
	m.csv_sanitize = o.sanitize_names;
}

/// The number conventions of locale `tag` (`de_DE.UTF-8`, `fr-CA`, `C`):
/// decimal comma with a dot or a no-break space between digit groups
/// where the language writes them so, else the C locale's.
fn locale_for(tag: &str) -> NumberLocale {
	let tag = tag.split('.').next().unwrap_or_default();
	let mut parts = tag.split(['_', '-']);
	let lang = parts.next().unwrap_or_default().to_ascii_lowercase();
	let region = parts.next().unwrap_or_default().to_ascii_uppercase();
	match (lang.as_str(), region.as_str()) {
		("de" | "it", "CH") => NumberLocale { decimal: '.', group: '\'' },
		(
			"de" | "es" | "it" | "nl" | "pt" | "da" | "id" | "tr" | "el" | "ro" | "hr" | "sl" | "sr"
			| "vi" | "ca",
			_,
		) => NumberLocale { decimal: ',', group: '.' },
		(
			"fr" | "ru" | "pl" | "cs" | "sk" | "sv" | "fi" | "nb" | "nn" | "no" | "uk" | "hu" | "bg"
			| "lt" | "lv" | "et" | "be" | "kk",
			_,
		) => NumberLocale { decimal: ',', group: '\u{a0}' },
		_ => NumberLocale::C,
	}
}

/// The conventions of the system's number format; a locale writing no
/// group separator gets the one its decimal separator leaves free.
fn locale_of(format: stencil_platform::NumberFormat) -> NumberLocale {
	let decimal = format.decimal;
	let group = format
		.group
		.filter(|g| *g != decimal)
		.unwrap_or(if decimal == ',' { '.' } else { ',' });
	NumberLocale { decimal, group }
}

/// The system's number conventions, for "Use local number conventions"
/// (DB4S `QLocale::system()`): an explicit `LC_ALL` / `LC_NUMERIC`
/// first, then the effective platform format (the regional settings
/// GUI launches carry, which have no locale variables), then `LANG`.
fn system_locale() -> NumberLocale {
	let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
	if let Some(tag) = env("LC_ALL").or_else(|| env("LC_NUMERIC")) {
		return locale_for(&tag);
	}
	if let Some(format) = stencil_platform::number_format() {
		return locale_of(format);
	}
	env("LANG").map_or(NumberLocale::C, |tag| locale_for(&tag))
}

/// The name proposed for `source`'s table: the file's base name, DB4S's
/// temporary file's for clipboard text.
fn default_table(source: &Source) -> String {
	match source {
		Source::File(path) => import::table_name(path),
		Source::Text(_) => String::from(CLIPBOARD_TABLE),
		Source::Staged(_) => String::new(),
	}
}

/// The table a file goes into (DB4S `importCsv`): with several files and
/// Separate tables its own name (its base name while that is empty), else
/// the dialog's table name.
fn table_for(several: bool, separate: bool, own: &str, source: &Source, name: &str) -> String {
	if several && separate {
		if own.is_empty() {
			default_table(source)
		} else {
			own.to_owned()
		}
	} else {
		name.to_owned()
	}
}

/// `n` rows, singular for one.
fn rows_text(n: u64) -> String {
	if n == 1 {
		String::from("1 row")
	} else {
		tr!("sqlite.dialogs_import_csv.n_rows", n = stencil_i18n::Arg::display(&n))
	}
}

/// Where a file is in this dialog's imports.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FileState {
	/// Not imported yet.
	Waiting,
	/// Match Similar found its columns match the selected file's.
	Similar,
	/// Imported (rows).
	Imported(u64),
	/// It had no data.
	Empty,
	/// The user answered No to importing into the existing table.
	Declined,
	/// The existing table has another column count (DB4S's warning).
	Mismatch(String),
}

impl FileState {
	/// Whether it is behind us (DB4S hides these rows).
	const fn done(&self) -> bool {
		matches!(self, Self::Imported(_) | Self::Empty | Self::Declined)
	}

	/// Its name in `state`.
	const fn code(&self) -> &'static str {
		match self {
			Self::Waiting => "waiting",
			Self::Similar => "similar",
			Self::Imported(_) => "imported",
			Self::Empty => "empty",
			Self::Declined => "declined",
			Self::Mismatch(_) => "mismatch",
		}
	}
}

/// A file's row in the list.
#[derive(Clone, Copy, Debug)]
struct FileRow {
	/// `.sq-lt-row`.
	root:  NodeId,
	/// Import it.
	check: CheckboxHandle,
	/// Its table name (Separate tables).
	table: NodeId,
	/// Its status note.
	note:  NodeId,
}

/// One file (or the clipboard's text) to import.
struct Entry {
	/// What is read, as shown (a window file's path or name).
	source:  Source,
	/// What the engine reads: the same, or the upload of a window file to
	/// the engine's host.
	read:    Source,
	/// Its name (the file's, `Clipboard`).
	label:   String,
	/// The table it goes into with Separate tables (empty: its base name).
	table:   String,
	/// Import it.
	checked: bool,
	/// Where it is.
	state:   FileState,
	/// Its list row, with several files.
	row:     Option<FileRow>,
}

/// The separator or quote setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
	/// Field separator.
	Separator,
	/// Quote character.
	Quote,
}

/// A separator or quote's controls.
#[derive(Clone)]
struct CharControls {
	/// The choice.
	select: SelectHandle<Tern, CharPick>,
	/// Other (printable).
	other:  FieldHandle,
	/// Other (code).
	code:   NumberHandle,
}

/// The on/off options, as world words name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Flag {
	/// Column names in first line.
	#[op("header")]
	Header,
	/// Trim fields.
	#[op("trim")]
	Trim,
	/// Separate tables.
	#[op("separate")]
	Separate,
	/// Disable data type detection.
	#[op("no-types")]
	NoTypes,
	/// Use local number conventions.
	#[op("local")]
	Local,
	/// Fail on missing values.
	#[op("fail-missing")]
	FailMissing,
	/// Ignore default values.
	#[op("ignore-defaults")]
	IgnoreDefaults,
	/// Replace non-alphanumeric characters in column names.
	#[op("sanitize")]
	Sanitize,
}

/// The dialog's controls.
#[derive(Clone)]
struct Controls {
	/// `.sq-ic-files`: the file list's section (several files).
	files:      NodeId,
	/// The list.
	list:       NodeId,
	/// Select All / Deselect All.
	toggle:     NodeId,
	/// The Table name row.
	name_row:   NodeId,
	/// The Table name.
	name:       FieldHandle,
	/// The checkboxes, by [`Flag`].
	flags:      Vec<(Flag, CheckboxHandle)>,
	/// The Separate tables checkbox's holder.
	separate:   NodeId,
	/// Field separator.
	separator:  CharControls,
	/// Quote character.
	quote:      CharControls,
	/// Encoding.
	encoding:   SelectHandle<Tern, &'static str>,
	/// Other encoding.
	enc_other:  ComboHandle<Tern>,
	/// Conflict strategy.
	conflict:   SelectHandle<Tern, OnConflict>,
	/// The Advanced disclosure.
	adv_button: NodeId,
	/// The advanced options.
	advanced:   NodeId,
	/// The preview's meta line.
	meta:       NodeId,
	/// The preview's grid holder.
	gridbox:    NodeId,
	/// The preview's error/empty state.
	empty:      NodeId,
	/// Its text.
	empty_text: NodeId,
	/// The existing-table question.
	ask:        NodeId,
	/// Its text.
	ask_text:   NodeId,
	/// Its No button (focused: DB4S's default).
	ask_no:     NodeId,
}

/// An import going through the checked files.
struct Run {
	/// Files still to go.
	queue: VecDeque<usize>,
	/// Rows imported per table so far.
	done:  Vec<(String, u64)>,
}

impl Run {
	/// Counts `rows` into `table`.
	fn add(&mut self, table: &str, rows: u64) {
		match self.done.iter_mut().find(|(t, _)| t == table) {
			Some((_, n)) => *n += rows,
			None => self.done.push((table.to_owned(), rows)),
		}
	}
}

/// The open Import CSV dialog.
pub(super) struct ImportCsv {
	/// The kit dialog.
	pub(super) handle: DialogHandle,
	/// The files (one entry for clipboard text).
	files:             Vec<Entry>,
	/// The file previewed.
	selected:          usize,
	/// The options.
	opts:              ImportOptions,
	/// Field separator choice.
	separator:         CharSetting,
	/// Quote choice.
	quote:             CharSetting,
	/// Encoding choice.
	enc_pick:          &'static str,
	/// Other encoding's label.
	enc_other:         String,
	/// The advanced options are shown.
	advanced:          bool,
	/// The Table name.
	name:              String,
	/// The preview shown.
	preview:           Option<Preview>,
	/// Why the preview failed (the parser's or decoder's words).
	preview_error:     Option<String>,
	/// The preview asked for last.
	preview_seq:       u64,
	/// A preview is being read.
	previewing:        bool,
	/// Answers to "import into the existing table?" (for the dialog's
	/// life, as DB4S).
	asked:             import::Asked,
	/// The import running.
	run:               Option<Run>,
	/// The question shown: file and table.
	question:          Option<(usize, String)>,
	/// The controls.
	controls:          Controls,
	/// The preview grid.
	grid:              Grid,
}

impl ImportCsv {
	/// Whether several files are listed.
	const fn several(&self) -> bool {
		self.files.len() > 1
	}

	/// The table file `i` goes into.
	fn table_of(&self, i: usize) -> String {
		let e = &self.files[i];
		table_for(self.several(), self.opts.separate_tables, &e.table, &e.source, &self.name)
	}

	/// Files not done yet.
	fn left(&self) -> usize {
		self.files.iter().filter(|e| !e.state.done()).count()
	}

	/// Files to import on accept: checked and not done.
	fn queued(&self) -> VecDeque<usize> {
		(0..self.files.len())
			.filter(|&i| self.files[i].checked && !self.files[i].state.done())
			.collect()
	}

	/// Whether Import can run (DB4S `checkInput`): a table name unless
	/// each file names its own, and a file to import.
	fn can_accept(&self) -> bool {
		let named = (self.several() && self.opts.separate_tables) || !self.name.is_empty();
		self.run.is_none() && self.question.is_none() && named && !self.queued().is_empty()
	}
}

/// The preview as the grid reads it.
struct Model<'a> {
	/// What is shown.
	preview: Option<&'a Preview>,
}

impl GridModel for Model<'_> {
	fn rows(&self) -> usize {
		self.preview.map_or_default(|p| p.rows.len())
	}

	fn columns(&self) -> usize {
		self.preview.map_or_default(|p| p.fields.len())
	}

	fn header(&self, col: usize) -> Header<'_> {
		let Some(field) = self.preview.and_then(|p| p.fields.get(col)) else {
			return Header::default();
		};
		if field.ty.is_empty() {
			Header::new(field.name.as_str()).title(tr!(
				"sqlite.dialogs_import_csv.value_no_type",
				value = stencil_i18n::Arg::display(&(field.name))
			))
		} else {
			Header::new(format!("{} \u{b7} {}", field.name, field.ty))
				.title(format!("{}: {}", field.name, field.ty))
		}
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		let Some(p) = self.preview else {
			return Cell::loading(CellKind::Plain);
		};
		let number = p
			.fields
			.get(col)
			.is_some_and(|f| f.ty == "INTEGER" || f.ty == "REAL");
		match p.rows.get(row).and_then(|r| r.get(col)) {
			Some(text) if !text.is_empty() => Cell::new(
				text.as_str(),
				if number {
					CellKind::Number
				} else {
					CellKind::Plain
				},
			),
			_ => Cell::new("", CellKind::Absent),
		}
	}

	fn edit_mode(&self, _: usize, _: usize) -> EditMode {
		EditMode::ReadOnly
	}
}

/// The open dialog's preview grid for the kit grid's host.
pub(super) fn with_grid(app: &mut Tern, id: u64, f: &mut dyn FnMut(GridCtx<'_, Tern>)) {
	super::with::<ImportCsv, _>(app, id, |ui, d| {
		let ImportCsv { grid, preview, .. } = d;
		let mut model = Model { preview: preview.as_ref() };
		f(GridCtx { ui, grid, model: &mut model });
	});
}

/// Input on the preview grid: it is read-only and has no menus, so
/// nothing needs deciding.
pub(super) fn grid_event(app: &mut Tern, id: u64, event: GridEvent) {
	let _ = (app, id, event);
}

// Opening.

/// Import ▸ Table from CSV file…: asks for the files (DB4S "Choose text
/// files").
pub(super) fn ask_files(app: &mut Tern, id: u64) {
	if !writable(app, id) {
		return;
	}
	let filter = |name: &str, ext: &str| FileFilter {
		name:       name.to_owned(),
		extensions: vec![ext.to_owned()],
	};
	let dialog = OpenDialog {
		title: Some(tr!("sqlite.dialogs_import_csv.choose_text_files").into_owned()),
		button: Some(tr!("sqlite.dialogs_import_csv.import").into_owned()),
		pick: Pick::Files,
		multiple: true,
		filters: vec![
			filter(&tr!("sqlite.dialogs_import_csv.comma_separated_values_files"), "csv"),
			filter(&tr!("sqlite.dialogs_import_csv.tab_separated_values_files"), "tsv"),
			filter(&tr!("sqlite.dialogs_import_csv.delimiter_separated_values_files"), "dsv"),
			filter(&tr!("sqlite.dialogs_import_csv.text_files"), "txt"),
			filter(&tr!("sqlite.dialogs_import_csv.concordance_dat_files"), "dat"),
			filter(&tr!("sqlite.dialogs_import_csv.all_files"), "*"),
		],
		..OpenDialog::default()
	};
	super::ask_open(app, id, dialog, super::Asked::Csv(Asked::Files));
}

/// A native dialog answered.
pub(super) fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	match (asked, result) {
		(Asked::Files, DialogResult::Open { files, blobs })
			if !files.is_empty() || !blobs.is_empty() =>
		{
			if let Some(first) = files.first() {
				super::note_dir(app, first);
			}
			let blobs = blobs.iter().map(|b| (b.name.clone(), Arc::clone(&b.bytes)));
			open_files(app, id, ImportFile::window(files, blobs));
		},
		_ => {},
	}
}

/// Whether block `id` can take an import (open and writable); toasts why
/// not.
fn writable(app: &mut Tern, id: u64) -> bool {
	let ok = app
		.stage
		.sqlite(id)
		.is_some_and(super::super::SqliteView::writable);
	if !ok {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.dialogs_import_csv.can_t_import_here"),
			&tr!("sqlite.dialogs_import_csv.the_database_isn_t_open_for_writing"),
		);
	}
	ok
}

/// Opens the dialog on `files` (window files that don't exist are left
/// out, as DB4S does; those for an engine on another host start
/// uploading).
pub(super) fn open_files(app: &mut Tern, id: u64, files: Vec<ImportFile>) {
	if !writable(app, id) {
		return;
	}
	let mut missing = None;
	let mut entries = Vec::with_capacity(files.len());
	for file in files {
		let shown = file.shown();
		if matches!(file, ImportFile::Window(_)) && !shown.is_file() {
			missing.get_or_insert_with(|| shown.to_string_lossy().into_owned());
			continue;
		}
		let read = match super::engine_source(app, id, &file) {
			Ok(read) => read,
			Err(why) => {
				missing.get_or_insert(why);
				continue;
			},
		};
		let label = shown
			.file_name()
			.map_or_default(|n| n.to_string_lossy().into_owned());
		let source = Source::File(shown);
		entries.push(Entry {
			table: default_table(&source),
			source,
			read,
			label,
			checked: true,
			state: FileState::Waiting,
			row: None,
		});
	}
	if entries.is_empty() {
		let detail = missing.unwrap_or_default();
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.dialogs_import_csv.no_such_file_to_import"),
			&detail,
		);
		return;
	}
	open(app, id, entries);
}

/// Opens the dialog on clipboard `text` (DB4S writes it to a temporary
/// file first; here it is read as is).
pub(super) fn open_text(app: &mut Tern, id: u64, text: String) {
	if !writable(app, id) {
		return;
	}
	if text.is_empty() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.dialogs_import_csv.nothing_to_import"),
			&tr!("sqlite.dialogs_import_csv.the_clipboard_holds_no_text"),
		);
		return;
	}
	let source = Source::Text(text);
	let entry = Entry {
		table: default_table(&source),
		read: source.clone(),
		source,
		label: tr!("sqlite.dialogs_import_csv.clipboard").into_owned(),
		checked: true,
		state: FileState::Waiting,
		row: None,
	};
	open(app, id, vec![entry]);
}

/// The dialog's subtitle: the file, the clipboard text's size, or the
/// file count.
fn subtitle(files: &[Entry]) -> String {
	match files {
		[Entry { source: Source::Text(text), .. }] => {
			let lines = xutf::lines_str(text, xutf::LineEnds::Lf).count();
			tr!("sqlite.dialogs_import_csv.clipboard_text_lines_line_value_2", lines = lines)
		},
		[Entry { source: Source::File(path), .. }] => path.to_string_lossy().into_owned(),
		[Entry { label, .. }] => label.clone(),
		_ => tr!(
			"sqlite.dialogs_import_csv.count_plural_one_count_file_other_count",
			count = files.len()
		),
	}
}

/// Opens the dialog on `files` with the remembered options.
fn open(app: &mut Tern, id: u64, mut files: Vec<Entry>) {
	let opts = options_from(&app.session.settings.sqlite.dialogs, system_locale());
	let text = matches!(files.first().map(|e| &e.source), Some(Source::Text(_)));
	let title = if text {
		tr!("sqlite.dialogs_import_csv.import_csv_data_from_the_clipboard")
	} else {
		tr!("sqlite.dialogs_import_csv.import_csv_file")
	};
	let dialog = Dialog::<Tern>::new(title)
		.subtitle(subtitle(&files))
		.icon(Icon::Download)
		.size(DialogSize::Lg)
		.primary(tr!("sqlite.dialogs_import_csv.import"), move |app: &mut Tern| accept(app, id))
		.cancel(tr!("sqlite.dialogs_import_csv.cancel"));
	let Some(handle) = super::open_dialog(app, id, dialog) else {
		return;
	};
	app.ui.add_class(handle.card, "sq-wide");
	app.ui.add_class(handle.card, "sq-ic-dlg");
	let separator = CharSetting::of(opts.separator, &SEPARATORS, false);
	let quote = CharSetting::of(opts.quote, &QUOTES, true);
	let (enc_pick, enc_other) = encoding_pick(&opts.encoding);
	let name = files.first().map_or_default(|e| e.table.clone());
	let several = files.len() > 1;
	let ui = &mut app.ui;
	let controls =
		build(ui, id, handle, &opts, &separator, &quote, (enc_pick, &enc_other), &name, text);
	if several {
		for (i, e) in files.iter_mut().enumerate() {
			e.row = Some(file_row(ui, id, controls.list, i, e));
		}
	}
	let grid = super::super::grid::mount(ui, controls.gridbox, grid_key(id, GridArea::Dialog, 0));
	// The question sits over the footer, in view however far the body
	// scrolled.
	ui.insert_before(handle.card, controls.ask, Some(handle.foot));
	// Columns fitted while the card still scales in measure short: fit
	// again once it has arrived.
	ui.after(ARRIVAL_MS, move |app: &mut Tern| refit(app, id));
	let d = ImportCsv {
		handle,
		files,
		selected: 0,
		opts,
		separator,
		quote,
		enc_pick,
		enc_other,
		advanced: false,
		name,
		preview: None,
		preview_error: None,
		preview_seq: 0,
		previewing: false,
		asked: import::Asked::default(),
		run: None,
		question: None,
		controls,
		grid,
	};
	super::put(app, id, super::Open::Csv(Box::new(d)));
	super::with::<ImportCsv, _>(app, id, |ui, d| {
		layout(ui, d);
		d.handle.focus_first(ui);
	});
	preview(app, id);
	app.render();
}

/// Mounts the body: the file list, the options and the preview.
#[expect(clippy::too_many_arguments, reason = "the options' starting values")]
fn build(
	ui: &mut Ui<Tern>,
	id: u64,
	handle: DialogHandle,
	opts: &ImportOptions,
	separator: &CharSetting,
	quote: &CharSetting,
	encoding: (&'static str, &str),
	name: &str,
	text: bool,
) -> Controls {
	let r = ui!(ui, handle.body =>
		<div class="sq-ic">
			<section ref=files class="sq-ic-files" aria-label={tr!("sqlite.dialogs_import_csv.files")}>
				<div ref=file_tools class="sq-tools" aria-label={tr!("sqlite.dialogs_import_csv.files")}>
					<span class="sq-ic-lbl">{tr!("sqlite.dialogs_import_csv.files")}</span>
					<button ref=toggle class="btn sm quiet" on:click={move |app: &mut Tern, _| toggle_all(app, id)}>{tr!("sqlite.dialogs_import_csv.deselect_all")}</button>
					<button class="btn sm quiet" title={tr!("sqlite.dialogs_import_csv.check_the_files_whose_columns_match_the")}
						on:click={move |app: &mut Tern, _| match_similar(app, id)}>{tr!("sqlite.dialogs_import_csv.match_similar")}</button>
					<span class="sq-sp"/>
					<span ref=separate class="sq-ic-sep"/>
				</div>
				<div ref=list class="sq-lt sq-ic-list" role="list">
					<div class="sq-lt-head"><span/><span>{tr!("sqlite.dialogs_import_csv.file")}</span><span class="sq-ic-tcol">{tr!("sqlite.dialogs_import_csv.table")}</span><span>{tr!("sqlite.dialogs_import_csv.status")}</span></div>
				</div>
			</section>
			<div class="sq-ic-main">
				<div ref=opts class="sq-ic-opts"/>
				<section class="sq-ic-prev" aria-label={tr!("sqlite.dialogs_import_csv.preview")}>
					<div class="sq-ic-prev-head">
						<span class="sq-ic-lbl">{tr!("sqlite.dialogs_import_csv.preview")}</span>
						<span ref=meta class="sq-ic-meta"/>
					</div>
					<div ref=gridbox class="sq-ic-grid"/>
					<div ref=empty class="sq-ic-empty" hidden>
						<i:warn/>
						<span ref=empty_text class="sq-ic-empty-t"/>
					</div>
				</section>
			</div>
			<div ref=ask class="sq-callout sq-ic-ask" role="alertdialog" aria-label={tr!("sqlite.dialogs_import_csv.import_into_the_existing_table")} hidden>
				<i:help/>
				<span ref=ask_text class="sq-ic-ask-t"/>
				<div class="acts">
					<button class="btn sm" on:click={move |app: &mut Tern, _| answer_question(app, id, Answer::Yes)}>{tr!("sqlite.dialogs_import_csv.yes")}</button>
					<button ref=ask_no class="btn sm" on:click={move |app: &mut Tern, _| answer_question(app, id, Answer::No)}>{tr!("sqlite.dialogs_import_csv.no")}</button>
					<button class="btn sm" on:click={move |app: &mut Tern, _| answer_question(app, id, Answer::YesToAll)}>{tr!("sqlite.dialogs_import_csv.yes_to_all")}</button>
					<button class="btn sm quiet" on:click={move |app: &mut Tern, _| answer_question(app, id, Answer::Cancel)}>{tr!("sqlite.dialogs_import_csv.cancel")}</button>
				</div>
			</div>
		</div>
	);
	Toolbar::attach(ui, r.file_tools);
	Empty::<Tern>::default()
		.skin(stencil_kit::EmptySkin { root: "sq-ic-empty", ..Default::default() })
		.mount_into(ui, r.empty);
	let flag =
		|ui: &mut Ui<Tern>, parent: NodeId, which: Flag, label: &str, title: &str, on: bool| {
			let mut b = Checkbox::<Tern>::default()
				.label(label)
				.checked(on)
				.on_change(move |app: &mut Tern, &on: &bool| set_flag(app, id, which, on));
			if !title.is_empty() {
				b = b.title(title);
			}
			(which, Component::mount(b, ui, parent))
		};
	let mut flags = Vec::new();
	flags.push(flag(
		ui,
		r.separate,
		Flag::Separate,
		&tr!("sqlite.dialogs_import_csv.separate_tables"),
		&tr!("sqlite.dialogs_import_csv.import_each_file_into_its_own_table"),
		opts.separate_tables,
	));

	let rows = form::section(ui, r.opts, None);
	let name_row = form::row(ui, rows, &tr!("sqlite.dialogs_import_csv.table_name"));
	let name_field = Component::mount(
		TextField::<Tern>::default()
			.label(tr!("sqlite.dialogs_import_csv.table_name"))
			.value(name)
			.on_input(move |app: &mut Tern, v: &str| set_name(app, id, v)),
		ui,
		name_row.control,
	);
	ui.set_attr(name_field.input, "spellcheck", "false");
	let row = form::bare(ui, rows);
	flags.push(flag(
		ui,
		row.control,
		Flag::Header,
		&tr!("sqlite.dialogs_import_csv.column_names_in_first_line"),
		"",
		opts.header,
	));

	let row = form::row(ui, rows, &tr!("sqlite.dialogs_import_csv.field_separator"));
	let separator = char_controls(ui, id, row.control, Which::Separator, separator);
	let row = form::row(ui, rows, &tr!("sqlite.dialogs_import_csv.quote_character"));
	let quote = char_controls(ui, id, row.control, Which::Quote, quote);

	let row = form::row(ui, rows, &tr!("sqlite.dialogs_import_csv.encoding"));
	let mut enc_options: Vec<SelectOption<&'static str>> = ENCODINGS
		.iter()
		.map(|e| SelectOption::new(*e, *e))
		.collect();
	enc_options.push(SelectOption::new(OTHER_ENCODING, tr!("sqlite.dialogs_import_csv.other")));
	let enc_select = Select::<Tern, &'static str>::default()
		.label(tr!("sqlite.dialogs_import_csv.encoding"))
		.options(enc_options)
		.value(encoding.0)
		.disabled(text)
		.on_change(move |app: &mut Tern, v: &&'static str| set_encoding(app, id, Some(v), None));
	let enc_select = Component::mount(enc_select, ui, row.control);
	let enc_other = Component::mount(
		Combo::<Tern>::default()
			.label(tr!("sqlite.dialogs_import_csv.other_encoding"))
			.placeholder(tr!("sqlite.dialogs_import_csv.windows_1252"))
			.value(encoding.1)
			.suggestions(MORE_ENCODINGS.iter().map(|e| (*e).to_owned()).collect())
			.on_change(move |app: &mut Tern, v: &str| set_encoding(app, id, None, Some(v))),
		ui,
		row.control,
	);
	if text {
		ui.set_attr(
			row.root,
			"title",
			tr!("sqlite.dialogs_import_csv.clipboard_text_is_read_as_it_is"),
		);
	}
	let row = form::bare(ui, rows);
	flags.push(flag(
		ui,
		row.control,
		Flag::Trim,
		&tr!("sqlite.dialogs_import_csv.trim_fields"),
		&tr!("sqlite.dialogs_import_csv.remove_spaces_around_each_field"),
		opts.trim,
	));

	let adv = ui!(ui, r.opts =>
		<button class="sq-ic-adv" aria-expanded="false" on:click={move |app: &mut Tern, _| set_advanced(app, id, None)}>
			<i:chev-r/>{tr!("sqlite.dialogs_import_csv.advanced")}
		</button>
	);
	let advanced = form::section(ui, r.opts, None);
	ui.add_class(advanced, "sq-ic-advanced");
	for (which, label, title, on) in [
		(
			Flag::NoTypes,
			"Disable data type detection",
			"Disable the automatic data type detection when creating a new table.",
			opts.no_type_detection,
		),
		(
			Flag::Local,
			"Use local number conventions",
			"Use decimal and thousands separators according to the system locale.",
			opts.local_conventions,
		),
		(
			Flag::FailMissing,
			"Fail on missing values",
			"Activate this option to stop the import when trying to import an empty value into a NOT \
			 NULL column without a default value.",
			opts.fail_on_missing,
		),
		(
			Flag::IgnoreDefaults,
			"Ignore default values",
			"When importing an empty value from the CSV file into an existing table with a default \
			 value for this column, that default value is inserted. Activate this option to insert \
			 an empty value instead.",
			opts.ignore_defaults,
		),
		(
			Flag::Sanitize,
			"Replace non-alphanumeric in column name",
			"Replace non-alphanumeric characters in column name with an underscore.",
			opts.sanitize_names,
		),
	] {
		let row = form::bare(ui, advanced);
		flags.push(flag(ui, row.control, which, label, title, on));
	}
	let row = form::row(ui, advanced, &tr!("sqlite.dialogs_import_csv.on_conflict"));
	ui.set_attr(
		row.root,
		"title",
		"When importing into an existing table with a primary key, unique constraints or a unique \
		 index there is a chance for a conflict. By default the import is aborted and rolled back, \
		 but you can also ignore conflicting rows or replace the existing row in the table.",
	);
	let conflict = Component::mount(
		Select::<Tern, OnConflict>::default()
			.label(tr!("sqlite.dialogs_import_csv.conflict_strategy"))
			.option(OnConflict::Abort, tr!("sqlite.dialogs_import_csv.abort_import"))
			.option(OnConflict::Ignore, tr!("sqlite.dialogs_import_csv.ignore_row"))
			.option(OnConflict::Replace, tr!("sqlite.dialogs_import_csv.replace_existing_row"))
			.value(opts.conflict)
			.on_change(move |app: &mut Tern, c: &OnConflict| set_conflict(app, id, *c)),
		ui,
		row.control,
	);
	Controls {
		files: r.files,
		list: r.list,
		toggle: r.toggle,
		name_row: name_row.root,
		name: name_field,
		flags,
		separate: r.separate,
		separator,
		quote,
		encoding: enc_select,
		enc_other,
		conflict,
		adv_button: adv.root,
		advanced,
		meta: r.meta,
		gridbox: r.gridbox,
		empty: r.empty,
		empty_text: r.empty_text,
		ask: r.ask,
		ask_text: r.ask_text,
		ask_no: r.ask_no,
	}
}

/// A separator or quote's select, Other field and code field.
fn char_controls(
	ui: &mut Ui<Tern>,
	id: u64,
	parent: NodeId,
	which: Which,
	setting: &CharSetting,
) -> CharControls {
	let (label, mut options) = match which {
		Which::Separator => (tr!("sqlite.dialogs_import_csv.field_separator"), vec![
			SelectOption::new(CharPick::Char(','), ",").detail(tr!("sqlite.dialogs_import_csv.comma")),
			SelectOption::new(CharPick::Char(';'), ";")
				.detail(tr!("sqlite.dialogs_import_csv.semicolon")),
			SelectOption::new(CharPick::Char('\t'), tr!("sqlite.dialogs_import_csv.tab")),
			SelectOption::new(CharPick::Char('|'), "|").detail(tr!("sqlite.dialogs_import_csv.pipe")),
		]),
		Which::Quote => (tr!("sqlite.dialogs_import_csv.quote_character"), vec![
			SelectOption::new(CharPick::Char('"'), "\"")
				.detail(tr!("sqlite.dialogs_import_csv.double")),
			SelectOption::new(CharPick::Char('\''), "'")
				.detail(tr!("sqlite.dialogs_import_csv.single")),
			SelectOption::new(CharPick::None, tr!("sqlite.dialogs_import_csv.none"))
				.detail(tr!("sqlite.dialogs_import_csv.quotes_are_data")),
		]),
	};
	options
		.push(SelectOption::new(CharPick::Other, tr!("sqlite.dialogs_import_csv.other_printable")));
	options.push(SelectOption::new(CharPick::Code, tr!("sqlite.dialogs_import_csv.other_code")));
	let select = Component::mount(
		Select::<Tern, CharPick>::default()
			.label(label.as_ref())
			.options(options)
			.value(setting.pick)
			.on_change(move |app: &mut Tern, p: &CharPick| {
				let p = *p;
				edit_char(app, id, which, |s| s.pick = p);
			}),
		ui,
		parent,
	);
	let other = Component::mount(
		TextField::<Tern>::default()
			.label(format!("{label}: character"))
			.placeholder(tr!("sqlite.dialogs_import_csv.char"))
			.value(setting.other.clone())
			.on_input(move |app: &mut Tern, v: &str| {
				let v = v.to_owned();
				edit_char(app, id, which, |s| s.other = v);
			}),
		ui,
		parent,
	);
	ui.set_attr(other.input, "maxlength", "1");
	ui.set_attr(other.input, "spellcheck", "false");
	ui.add_class(other.root, "sq-ic-char");
	let code = Component::mount(
		NumberField::<Tern>::default()
			.label(format!("{label}: code"))
			.number(i64::from(setting.code))
			.range(NumberRange { min: 0, max: 0x10_ffff, step: 1 })
			.on_change(move |app: &mut Tern, &n: &i64| {
				let n = u32::try_from(n).unwrap_or(0);
				edit_char(app, id, which, |s| s.code = n);
			}),
		ui,
		parent,
	);
	ui.add_class(code.field.root, "sq-ic-code");
	CharControls { select, other, code }
}

/// Mounts file `i`'s row in `list`.
fn file_row(ui: &mut Ui<Tern>, id: u64, list: NodeId, i: usize, e: &Entry) -> FileRow {
	let (dir, full) = match &e.source {
		Source::File(path) => (
			path
				.parent()
				.map_or_default(|p| format!("{}/", crate::session::display_path(p))),
			path.to_string_lossy().into_owned(),
		),
		Source::Text(_) | Source::Staged(_) => (String::new(), e.label.clone()),
	};
	let r = ui!(ui, list =>
		<div class="sq-lt-row sq-ic-file" role="listitem" on:pointerdown={move |app: &mut Tern, _| choose(app, id, i)}>
			<span ref=check class="c"/>
			<span class="sq-ic-fname" title={full}><span class="dim">{dir}</span><span class="leaf">{e.label.clone()}</span></span>
			<input ref=table class="sq-in" spellcheck="false" aria-label={tr!("sqlite.dialogs_import_csv.table_name")}
				on:input={move |app: &mut Tern, ev| {
					let v = app.ui.input_value(ev.target).to_owned();
					set_file_table(app, id, i, &v);
				}}/>
			<span ref=note class="sq-ic-note"/>
		</div>
	);
	ui.set_input_value(r.table, &e.table);
	ui.set_attr(r.table, "placeholder", default_table(&e.source));
	let check = Component::mount(
		Checkbox::<Tern>::default()
			.aria_label(tr!(
				"sqlite.dialogs_import_csv.import_value",
				value = stencil_i18n::Arg::display(&(e.label))
			))
			.checked(e.checked)
			.on_change(move |app: &mut Tern, &on: &bool| set_file_checked(app, id, i, on)),
		ui,
		r.check,
	);
	FileRow { root: r.root, check, table: r.table, note: r.note }
}

// Showing state.

/// Shows or hides `node`.
fn show(ui: &mut Ui<Tern>, node: NodeId, shown: bool) {
	if shown {
		ui.remove_attr(node, "hidden");
	} else {
		ui.set_attr(node, "hidden", true);
	}
}

/// Brings every control's visibility, the file rows and Import's state up
/// to date with the model.
fn layout(ui: &mut Ui<Tern>, d: &ImportCsv) {
	let c = &d.controls;
	let several = d.several();
	let separate = several && d.opts.separate_tables;
	show(ui, c.files, several);
	show(ui, c.separate, several);
	show(ui, c.name_row, !separate);
	ui.toggle_class(c.list, "sep", separate);
	for (pick, controls) in [(d.separator.pick, &c.separator), (d.quote.pick, &c.quote)] {
		show(ui, controls.other.root, pick == CharPick::Other);
		show(ui, controls.code.field.root, pick == CharPick::Code);
	}
	show(ui, c.enc_other.field().root, d.enc_pick == OTHER_ENCODING);
	show(ui, c.advanced, d.advanced);
	ui.set_attr(c.adv_button, "aria-expanded", if d.advanced { "true" } else { "false" });
	ui.toggle_class(c.adv_button, "open", d.advanced);
	let all = d
		.files
		.iter()
		.filter(|e| !e.state.done())
		.all(|e| e.checked);
	ui.set_text(
		c.toggle,
		&if all {
			tr!("sqlite.dialogs_import_csv.deselect_all")
		} else {
			tr!("sqlite.dialogs_import_csv.select_all")
		},
	);
	for (i, e) in d.files.iter().enumerate() {
		let Some(row) = e.row else {
			continue;
		};
		ui.toggle_class(row.root, "on", i == d.selected);
		ui.toggle_class(row.root, "done", e.state.done());
		ui.toggle_class(row.root, "similar", e.state == FileState::Similar);
		ui.toggle_class(row.root, "bad", matches!(e.state, FileState::Mismatch(_)));
		row.check.set_state(ui, e.checked && !e.state.done());
		row.check
			.set_disabled(ui, e.state.done() || d.run.is_some());
		let (note, title) = match &e.state {
			FileState::Waiting => (String::new(), String::new()),
			FileState::Similar => (
				tr!("sqlite.dialogs_import_csv.matches").into_owned(),
				tr!("sqlite.dialogs_import_csv.same_columns_as_the_selected_file").into_owned(),
			),
			FileState::Imported(n) => (
				rows_text(*n),
				tr!(
					"sqlite.dialogs_import_csv.imported_into_value",
					value = stencil_i18n::Arg::display(&(d.table_of(i)))
				),
			),
			FileState::Empty => (
				tr!("sqlite.dialogs_import_csv.no_data").into_owned(),
				tr!("sqlite.dialogs_import_csv.the_file_holds_no_rows").into_owned(),
			),
			FileState::Declined => (
				tr!("sqlite.dialogs_import_csv.skipped").into_owned(),
				tr!("sqlite.dialogs_import_csv.not_imported_into_the_existing_table").into_owned(),
			),
			FileState::Mismatch(m) => {
				(tr!("sqlite.dialogs_import_csv.columns_differ").into_owned(), m.clone())
			},
		};
		ui.set_text(row.note, &note);
		ui.set_attr(row.note, "title", title);
	}
	d.handle.set_primary_enabled(ui, d.can_accept());
	show_preview(ui, d);
	match &d.question {
		Some((_, table)) => {
			ui.set_text(
				c.ask_text,
				&tr!(
					"sqlite.dialogs_import_csv.there_is_already_a_table_named_table",
					table = stencil_i18n::Arg::display(&(table))
				),
			);
			show(ui, c.ask, true);
		},
		None => show(ui, c.ask, false),
	}
}

/// The preview's meta line and its error or empty state.
fn show_preview(ui: &mut Ui<Tern>, d: &ImportCsv) {
	let c = &d.controls;
	ui.toggle_class(c.gridbox, "loading", d.previewing);
	let file = d.files.get(d.selected).map_or_default(|e| e.label.as_str());
	let (meta, problem) = match (&d.preview_error, &d.preview) {
		(Some(e), _) => (file.to_owned(), Some(e.clone())),
		(None, Some(p)) if p.fields.is_empty() => (
			file.to_owned(),
			Some(tr!("sqlite.dialogs_import_csv.nothing_to_import_the_file_holds_no").into_owned()),
		),
		(None, Some(p)) => {
			let cols = p.fields.len();
			let rows = p.rows.len();
			let first = if rows >= import::PREVIEW_ROWS - usize::from(d.opts.header) {
				"first "
			} else {
				""
			};
			(
				format!(
					"{file} \u{b7} {cols} column{} \u{b7} {first}{rows} row{}",
					if cols == 1 { "" } else { "s" },
					if rows == 1 { "" } else { "s" }
				),
				None,
			)
		},
		(None, None) => (
			tr!("sqlite.dialogs_import_csv.file_reading", file = stencil_i18n::Arg::display(&(file))),
			None,
		),
	};
	ui.set_text(c.meta, &meta);
	show(ui, c.gridbox, problem.is_none());
	show(ui, c.empty, problem.is_some());
	ui.toggle_class(c.empty, "err", d.preview_error.is_some());
	ui.set_text(c.empty_text, problem.as_deref().unwrap_or_default());
}

// Changes.

/// Applies `f` to the open dialog, then shows the change and reads the
/// preview again when `repreview`.
fn update(app: &mut Tern, id: u64, repreview: bool, f: impl FnOnce(&mut Ui<Tern>, &mut ImportCsv)) {
	let found = super::with::<ImportCsv, _>(app, id, |ui, d| {
		f(ui, d);
		d.handle.set_error(ui, None);
		layout(ui, d);
	});
	if found.is_some() {
		if repreview {
			preview(app, id);
		}
		app.render();
	}
}

/// An on/off option changed (a checkbox or a world command).
fn set_flag(app: &mut Tern, id: u64, which: Flag, on: bool) {
	update(app, id, which != Flag::Separate, |ui, d| {
		let o = &mut d.opts;
		match which {
			Flag::Header => o.header = on,
			Flag::Trim => o.trim = on,
			Flag::Separate => o.separate_tables = on,
			Flag::NoTypes => o.no_type_detection = on,
			Flag::Local => o.local_conventions = on,
			Flag::FailMissing => o.fail_on_missing = on,
			Flag::IgnoreDefaults => o.ignore_defaults = on,
			Flag::Sanitize => o.sanitize_names = on,
		}
		if let Some((_, h)) = d.controls.flags.iter().find(|(f, _)| *f == which) {
			h.set_state(ui, on);
		}
	});
}

/// The separator or quote setting changed through `f`.
fn edit_char(app: &mut Tern, id: u64, which: Which, f: impl FnOnce(&mut CharSetting)) {
	update(app, id, true, |ui, d| {
		let (setting, controls) = match which {
			Which::Separator => (&mut d.separator, &d.controls.separator),
			Which::Quote => (&mut d.quote, &d.controls.quote),
		};
		f(setting);
		controls.select.set_value(ui, Some(setting.pick));
		if controls.other.value(ui) != setting.other {
			controls.other.set_value(ui, &setting.other);
		}
		if controls.code.number(ui) != Some(i64::from(setting.code)) {
			controls.code.set_number(ui, i64::from(setting.code));
		}
		let value = setting.value();
		match which {
			Which::Separator => d.opts.separator = value,
			Which::Quote => d.opts.quote = value,
		}
	});
}

/// The encoding choice (`pick`) or Other's label (`other`) changed.
fn set_encoding(app: &mut Tern, id: u64, pick: Option<&'static str>, other: Option<&str>) {
	update(app, id, true, |ui, d| {
		if let Some(p) = pick {
			d.enc_pick = p;
			d.controls.encoding.set_value(ui, Some(p));
		}
		if let Some(o) = other {
			o.clone_into(&mut d.enc_other);
			if d.controls.enc_other.value(ui) != o {
				d.controls.enc_other.set_value(ui, o);
			}
		}
		d.opts.encoding = encoding_of(d.enc_pick, &d.enc_other);
	});
}

/// The conflict strategy changed.
fn set_conflict(app: &mut Tern, id: u64, conflict: OnConflict) {
	update(app, id, false, |ui, d| {
		d.opts.conflict = conflict;
		d.controls.conflict.set_value(ui, Some(conflict));
	});
}

/// Folds or unfolds the advanced options (`None` toggles).
fn set_advanced(app: &mut Tern, id: u64, open: Option<bool>) {
	update(app, id, false, |_, d| d.advanced = open.unwrap_or(!d.advanced));
}

/// The Table name changed.
fn set_name(app: &mut Tern, id: u64, name: &str) {
	update(app, id, false, |ui, d| {
		name.clone_into(&mut d.name);
		if d.controls.name.value(ui) != name {
			d.controls.name.set_value(ui, name);
		}
	});
}

/// File `i`'s own table name changed (Separate tables).
fn set_file_table(app: &mut Tern, id: u64, i: usize, name: &str) {
	update(app, id, false, |ui, d| {
		if let Some(e) = d.files.get_mut(i) {
			name.clone_into(&mut e.table);
			if let Some(row) = e.row
				&& ui.input_value(row.table) != name
			{
				ui.set_input_value(row.table, name);
			}
		}
	});
}

/// File `i` is checked or unchecked.
fn set_file_checked(app: &mut Tern, id: u64, i: usize, on: bool) {
	update(app, id, false, |_, d| {
		if let Some(e) = d.files.get_mut(i).filter(|e| !e.state.done()) {
			e.checked = on;
		}
	});
}

/// File `i` is previewed (DB4S `updateSelectedFilePreview`).
fn choose(app: &mut Tern, id: u64, i: usize) {
	if get(app, id).is_some_and(|d| d.selected == i) {
		return;
	}
	update(app, id, true, |_, d| {
		if i < d.files.len() {
			d.selected = i;
		}
	});
}

/// Select All / Deselect All (DB4S `updateSelection`).
fn toggle_all(app: &mut Tern, id: u64) {
	let all = get(app, id).is_some_and(|d| {
		d.files
			.iter()
			.filter(|e| !e.state.done())
			.all(|e| e.checked)
	});
	set_all(app, id, !all);
}

/// Checks or unchecks every file left.
fn set_all(app: &mut Tern, id: u64, on: bool) {
	update(app, id, false, |_, d| {
		for e in d.files.iter_mut().filter(|e| !e.state.done()) {
			e.checked = on;
		}
	});
}

/// The open dialog.
fn get(app: &Tern, id: u64) -> Option<&ImportCsv> {
	super::get::<ImportCsv>(app, id)
}

// The preview.

/// Reads the selected file's preview again with the options (stale
/// answers are dropped by sequence number).
fn preview(app: &mut Tern, id: u64) {
	let asked = super::with::<ImportCsv, _>(app, id, |ui, d| {
		d.preview_seq += 1;
		d.previewing = true;
		show_preview(ui, d);
		(d.preview_seq, d.files[d.selected].read.clone(), d.opts.clone())
	});
	let Some((seq, source, opts)) = asked else {
		return;
	};
	super::query(app, id, Op::CsvPreview { source, opts }, move |app, id, reply| {
		let result = match reply {
			ops::Reply::Csv(CsvReply::Preview(result)) => result,
			_ => Err(tr!("sqlite.dialogs_import_csv.the_preview_didn_t_run").into_owned()),
		};
		previewed(app, id, seq, result);
	});
}

/// The card's arrival animation (kit `glassIn` and `mdlMove`), in ms.
const ARRIVAL_MS: f64 = 360.0;

/// Fits the preview's columns to their contents again.
fn refit(app: &mut Tern, id: u64) {
	let fitted = super::with::<ImportCsv, _>(app, id, |ui, d| {
		let ImportCsv { grid, preview, .. } = d;
		let mut model = Model { preview: preview.as_ref() };
		grid.fit_all(ui, &mut model);
	});
	if fitted.is_some() {
		app.render();
	}
}

/// A preview landed.
fn previewed(app: &mut Tern, id: u64, seq: u64, result: Result<Preview, String>) {
	super::with::<ImportCsv, _>(app, id, |ui, d| {
		if d.preview_seq != seq {
			return;
		}
		d.previewing = false;
		let columns = d.preview.as_ref().map(|p| p.fields.clone());
		match result {
			Ok(p) => {
				d.preview = Some(p);
				d.preview_error = None;
			},
			Err(e) => {
				d.preview = None;
				d.preview_error = Some(e);
			},
		}
		show_preview(ui, d);
		let ImportCsv { grid, preview, .. } = d;
		let mut model = Model { preview: preview.as_ref() };
		grid.refresh(ui, &mut model);
		if columns != preview.as_ref().map(|p| p.fields.clone()) {
			grid.fit_all(ui, &mut model);
		}
	});
	app.render();
}

/// Match Similar (DB4S `matchSimilar`): files whose columns are named like
/// the selected file's are checked and marked, the others unchecked.
fn match_similar(app: &mut Tern, id: u64) {
	let Some((sources, opts, selected)) = get(app, id).filter(|d| d.run.is_none()).map(|d| {
		let sources: Vec<Source> = d.files.iter().map(|e| e.read.clone()).collect();
		(sources, d.opts.clone(), d.selected)
	}) else {
		return;
	};
	let op = Op::CsvSimilar { sources, opts, selected };
	super::query(app, id, op, move |app, id, reply| {
		let ops::Reply::Csv(CsvReply::Similar(similar)) = reply else {
			return;
		};
		update(app, id, false, |_, d| {
			for (e, same) in d.files.iter_mut().zip(similar) {
				if e.state.done() {
					continue;
				}
				e.checked = same;
				e.state = if same {
					FileState::Similar
				} else {
					FileState::Waiting
				};
			}
		});
	});
}

// Importing.

/// Import (⌘⏎): remembers the options, then imports the checked files one
/// by one (DB4S `accept`).
pub(super) fn accept(app: &mut Tern, id: u64) {
	let Some(d) = get(app, id) else {
		return;
	};
	if d.run.is_some() || d.question.is_some() {
		return;
	}
	let handle = d.handle;
	if !d.can_accept() {
		let why = if d.queued().is_empty() {
			tr!("sqlite.dialogs_import_csv.choose_a_file_to_import")
		} else {
			tr!("sqlite.dialogs_import_csv.please_enter_a_table_name")
		};
		super::error(app, id, Some(&why));
		return;
	}
	let opts = d.opts.clone();
	remember(&mut app.session.settings.sqlite.dialogs, &opts);
	app.session.save_settings();
	handle.set_error(&mut app.ui, None);
	super::with::<ImportCsv, _>(app, id, |ui, d| {
		for e in &mut d.files {
			if matches!(e.state, FileState::Mismatch(_) | FileState::Similar) {
				e.state = FileState::Waiting;
			}
		}
		d.run = Some(Run { queue: d.queued(), done: Vec::new() });
		d.handle.set_busy(ui, true);
		layout(ui, d);
	});
	next(app, id);
}

/// What the run does next.
enum Step {
	/// Every file went: finish.
	Finish,
	/// Decide about file `i` going into `table`.
	Decide(usize, String, Source, ImportOptions, import::Asked),
}

/// Goes on with the next file of the run.
fn next(app: &mut Tern, id: u64) {
	let step = super::with::<ImportCsv, _>(app, id, |ui, d| {
		d.handle.set_busy(ui, true);
		let i = d.run.as_mut()?.queue.pop_front();
		Some(match i {
			None => Step::Finish,
			Some(i) => {
				Step::Decide(i, d.table_of(i), d.files[i].read.clone(), d.opts.clone(), d.asked.clone())
			},
		})
	})
	.flatten();
	match step {
		None => {},
		Some(Step::Finish) => finish(app, id, None),
		Some(Step::Decide(i, table, source, opts, asked)) => {
			let op = Op::CsvDecide { source, opts, table: table.clone(), asked };
			super::query(app, id, op, move |app, id, reply| {
				let result = match reply {
					ops::Reply::Csv(CsvReply::Decided(result)) => result,
					_ => Err(tr!("sqlite.dialogs_import_csv.the_import_didn_t_run").into_owned()),
				};
				decided(app, id, i, table, result);
			});
		},
	}
}

/// What to do with file `i` is known.
fn decided(app: &mut Tern, id: u64, i: usize, table: String, decision: Result<Decision, String>) {
	match decision {
		Err(message) => finish(app, id, Some(message)),
		Ok(Decision::Empty) => {
			set_state(app, id, i, FileState::Empty);
			next(app, id);
		},
		Ok(Decision::Mismatch { .. }) => {
			let message = format!(
				"There is already a table named '{table}' and an import into an existing table is \
				 only possible if the number of columns match."
			);
			set_state(app, id, i, FileState::Mismatch(message));
			next(app, id);
		},
		Ok(Decision::Ask) => {
			update(app, id, false, |ui, d| {
				d.question = Some((i, table));
				// Waiting for the answer, not working.
				d.handle.set_busy(ui, false);
			});
			// DB4S's default answer is No.
			super::with::<ImportCsv, _>(app, id, |ui, d| ui.focus(d.controls.ask_no));
		},
		Ok(Decision::Create | Decision::Append) => start(app, id, i, table),
	}
}

/// Records file `i`'s state.
fn set_state(app: &mut Tern, id: u64, i: usize, state: FileState) {
	super::with::<ImportCsv, _>(app, id, |ui, d| {
		if let Some(e) = d.files.get_mut(i) {
			e.state = state;
		}
		layout(ui, d);
	});
}

/// The existing-table question answered (DB4S's message box: Yes, No,
/// Yes to All, Cancel).
fn answer_question(app: &mut Tern, id: u64, answer: Answer) {
	let proceed = super::with::<ImportCsv, _>(app, id, |ui, d| {
		let (i, table) = d.question.take()?;
		let proceed = d.asked.answer(&table, answer);
		layout(ui, d);
		Some((i, table, proceed))
	})
	.flatten();
	let Some((i, table, proceed)) = proceed else {
		return;
	};
	match proceed {
		Proceed::Import => start(app, id, i, table),
		Proceed::Skip => {
			set_state(app, id, i, FileState::Declined);
			next(app, id);
		},
		Proceed::Stop => finish(app, id, None),
	}
	app.render();
}

/// Imports file `i` into `table` as a job with progress and Stop.
fn start(app: &mut Tern, id: u64, i: usize, table: String) {
	let Some((source, opts, label)) =
		get(app, id).map(|d| (d.files[i].read.clone(), d.opts.clone(), d.files[i].label.clone()))
	else {
		return;
	};
	let title = tr!(
		"sqlite.dialogs_import_csv.importing_label",
		label = stencil_i18n::Arg::display(&(label))
	);
	let op = Op::CsvImport { source, table, opts };
	let started = super::job(app, id, &title, op, move |app, id, reply| {
		let result = match reply {
			ops::Reply::Imported(Ok(ImportOutcome::Csv(done))) => Ok(done),
			ops::Reply::Imported(Err(e)) => Err(e),
			_ => Err(Some(tr!("sqlite.dialogs_import_csv.the_import_didn_t_run").into_owned())),
		};
		imported(app, id, i, result);
	});
	if !started {
		finish(app, id, None);
	}
}

/// File `i`'s import landed.
fn imported(app: &mut Tern, id: u64, i: usize, result: Result<Imported, Option<String>>) {
	if get(app, id).is_none() {
		// The dialog closed meanwhile (Esc stops the job; a finished one
		// still counts).
		if let Ok(done) = result {
			toast_done(app, &[(done.table, done.rows)]);
			super::refresh(app, id);
		}
		return;
	}
	match result {
		Ok(done) => {
			super::with::<ImportCsv, _>(app, id, |_, d| {
				if done.created {
					d.asked.created(&done.table);
				}
				if let Some(run) = &mut d.run {
					run.add(&done.table, done.rows);
				}
				if let Some(e) = d.files.get_mut(i) {
					e.state = FileState::Imported(done.rows);
				}
			});
			next(app, id);
		},
		Err(None) => {
			finish(
				app,
				id,
				Some(tr!("sqlite.dialogs_import_csv.import_stopped_the_file_s_rows_were").into_owned()),
			);
		},
		Err(Some(message)) => finish(app, id, Some(message)),
	}
}

/// Toasts what a run imported.
fn toast_done(app: &mut Tern, done: &[(String, u64)]) {
	let total: u64 = done.iter().map(|(_, n)| n).sum();
	match done {
		[] => {},
		[(table, n)] => {
			stencil_kit::toast(
				&mut app.ui,
				&tr!(
					"sqlite.dialogs_import_csv.imported_value_into_table",
					value = stencil_i18n::Arg::display(&(rows_text(*n))),
					table = stencil_i18n::Arg::display(&(table))
				),
				"",
			);
		},
		_ => {
			let detail = done
				.iter()
				.map(|(t, n)| format!("{t} {n}"))
				.collect::<Vec<_>>()
				.join(" \u{b7} ");
			stencil_kit::toast(
				&mut app.ui,
				&tr!(
					"sqlite.dialogs_import_csv.imported_value_1_into_value_2_tables",
					value_1 = stencil_i18n::Arg::display(&(rows_text(total))),
					value_2 = stencil_i18n::Arg::display(&(done.len()))
				),
				&detail,
			);
		},
	}
}

/// Ends the run: toasts what it imported, then closes the dialog when no
/// file is left, else keeps it open with `error` (SQLite's message, a
/// stop) or the first column-count warning.
fn finish(app: &mut Tern, id: u64, error: Option<String>) {
	let Some((done, left, warning)) = super::with::<ImportCsv, _>(app, id, |ui, d| {
		let run = d.run.take();
		d.question = None;
		d.handle.set_busy(ui, false);
		let warning = d.files.iter().find_map(|e| match &e.state {
			FileState::Mismatch(m) => Some(m.clone()),
			_ => None,
		});
		layout(ui, d);
		(run.map_or_default(|r| r.done), d.left(), warning)
	}) else {
		return;
	};
	toast_done(app, &done);
	if !done.is_empty() {
		super::refresh(app, id);
	}
	match error.or(warning) {
		Some(message) => super::error(app, id, Some(&message)),
		None if left == 0 => super::close(app, id),
		None => {},
	}
	app.render();
}

// State and world commands.

/// The dialog for `state`.
pub(super) fn state(d: &ImportCsv) -> serde_json::Value {
	let files: Vec<serde_json::Value> = d
		.files
		.iter()
		.enumerate()
		.map(|(i, e)| {
			let (path, text) = match &e.source {
				Source::File(p) => (Some(p.to_string_lossy().into_owned()), None),
				Source::Text(t) => (None, Some(t.len())),
				Source::Staged(_) => (None, None),
			};
			serde_json::json!({
				"label": e.label,
				"path": path,
				"text_bytes": text,
				"table": d.table_of(i),
				"checked": e.checked,
				"state": e.state.code(),
				"rows": match e.state { FileState::Imported(n) => Some(n), _ => None },
				"note": match &e.state { FileState::Mismatch(m) => Some(m.as_str()), _ => None },
			})
		})
		.collect();
	let preview = d.preview.as_ref().map(|p| {
		serde_json::json!({
			"fields": p.fields.iter().map(|f| serde_json::json!({ "name": f.name, "type": f.ty })).collect::<Vec<_>>(),
			"rows": p.rows,
		})
	});
	serde_json::json!({
		"files": files,
		"selected": d.selected,
		"name": d.name,
		"options": {
			"header": d.opts.header,
			"separator": d.opts.separator.map(String::from),
			"quote": d.opts.quote.map(String::from),
			"encoding": d.opts.encoding,
			"trim": d.opts.trim,
			"separate_tables": d.opts.separate_tables,
			"no_type_detection": d.opts.no_type_detection,
			"local_conventions": d.opts.local_conventions,
			"fail_on_missing": d.opts.fail_on_missing,
			"ignore_defaults": d.opts.ignore_defaults,
			"conflict": conflict_word(d.opts.conflict),
			"sanitize_names": d.opts.sanitize_names,
		},
		"advanced": d.advanced,
		"preview": preview,
		"preview_error": d.preview_error,
		"previewing": d.previewing,
		"question": d.question.as_ref().map(|(_, t)| t),
		"running": d.run.is_some(),
		"can_accept": d.can_accept(),
	})
}

/// A field separator as world words name it.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum SepMark {
	/// `,`.
	#[op("comma")]
	Comma,
	/// `;`.
	#[op("semicolon")]
	Semicolon,
	/// A tab.
	#[op("tab")]
	Tab,
	/// `|`.
	#[op("pipe")]
	Pipe,
	/// Other, with its text.
	#[op("other {text}")]
	Other(String),
	/// A character by its code.
	#[op("code {code}")]
	Code(u32),
	/// The character itself (a preset when it is one).
	#[op("{c}")]
	Char(char),
}

#[cfg(native)]
impl SepMark {
	/// The setting it names.
	fn setting(&self) -> CharSetting {
		match self {
			Self::Comma => CharSetting::pick(CharPick::Char(',')),
			Self::Semicolon => CharSetting::pick(CharPick::Char(';')),
			Self::Tab => CharSetting::pick(CharPick::Char('\t')),
			Self::Pipe => CharSetting::pick(CharPick::Char('|')),
			Self::Other(text) => CharSetting::other(text),
			Self::Code(code) => CharSetting::code(*code),
			Self::Char(c) => CharSetting::of(Some(*c), &SEPARATORS, false),
		}
	}
}

/// A quote character as world words name it.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum QuoteMark {
	/// `"`.
	#[op("double")]
	Double,
	/// `'`.
	#[op("single")]
	Single,
	/// No quoting.
	#[op("none")]
	None,
	/// Other, with its text.
	#[op("other {text}")]
	Other(String),
	/// A character by its code.
	#[op("code {code}")]
	Code(u32),
	/// The character itself (a preset when it is one).
	#[op("{c}")]
	Char(char),
}

#[cfg(native)]
impl QuoteMark {
	/// The setting it names.
	fn setting(&self) -> CharSetting {
		match self {
			Self::Double => CharSetting::pick(CharPick::Char('"')),
			Self::Single => CharSetting::pick(CharPick::Char('\'')),
			Self::None => CharSetting::pick(CharPick::None),
			Self::Other(text) => CharSetting::other(text),
			Self::Code(code) => CharSetting::code(*code),
			Self::Char(c) => CharSetting::of(Some(*c), &QUOTES, false),
		}
	}
}

/// A conflict strategy as world words name it.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Strategy {
	/// Abort the import.
	#[op("abort")]
	Abort,
	/// Skip the row.
	#[op("ignore")]
	Ignore,
	/// Replace the existing row.
	#[op("replace")]
	Replace,
}

/// An answer to the inline question as world words name it.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Reply {
	/// Yes.
	#[op("yes")]
	Yes,
	/// No.
	#[op("no")]
	No,
	/// Yes to All.
	#[op("all")]
	All,
	/// Cancel.
	#[op("cancel")]
	Cancel,
}

/// The dialog's world words: the words after `sqlite dialogs` while it is
/// open. Files are numbered from 1.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum Verb {
	/// Folds or unfolds the advanced options.
	#[op("advanced {on}")]
	Advanced(OnOff),
	/// Sets the field separator.
	#[op("separator {mark...}")]
	Separator(SepMark),
	/// Sets the quote character.
	#[op("quote {mark...}")]
	Quote(QuoteMark),
	/// Picks an encoding by name (others: Other, with the name typed).
	#[op("encoding {name}")]
	Encoding(String),
	/// Sets the conflict strategy.
	#[op("conflict {strategy}")]
	Conflict(Strategy),
	/// Names the table (the previewed file's, with separate tables).
	#[op("table {name}")]
	Table(String),
	/// Previews a file.
	#[op("file {row}")]
	File(NonZero<usize>),
	/// Names a file's own table (separate tables).
	#[op("file {row} table {name}")]
	FileTable(NonZero<usize>, String),
	/// Checks or unchecks a file.
	#[op("file {row} {on}")]
	FileChecked(NonZero<usize>, OnOff),
	/// Checks or unchecks every file left.
	#[op("all {on}")]
	All(OnOff),
	/// Checks the files shaped like the previewed one, unchecking the others.
	#[op("match-similar")]
	MatchSimilar,
	/// Answers the inline question about an existing table.
	#[op("answer {reply}")]
	Answer(Reply),
	/// Turns an on/off option on or off.
	#[op("{flag} {on}")]
	Flag(Flag, OnOff),
}

/// Runs the open dialog's world verbs (see the module docs).
#[cfg(native)]
pub(super) fn command(app: &mut Tern, id: u64, words: &Words) -> Result<(), String> {
	let verb: Verb = words.read()?;
	let files = get(app, id).map_or_default(|d| d.files.len());
	match verb {
		Verb::Flag(flag, on) => set_flag(app, id, flag, on.on()),
		Verb::Advanced(on) => set_advanced(app, id, Some(on.on())),
		Verb::Separator(mark) => {
			let s = mark.setting();
			edit_char(app, id, Which::Separator, |c| *c = s);
		},
		Verb::Quote(mark) => {
			let s = mark.setting();
			edit_char(app, id, Which::Quote, |c| *c = s);
		},
		Verb::Encoding(name) => match ENCODINGS.iter().find(|e| **e == name) {
			Some(e) => set_encoding(app, id, Some(e), None),
			None => set_encoding(app, id, Some(OTHER_ENCODING), Some(&name)),
		},
		Verb::Conflict(strategy) => set_conflict(app, id, match strategy {
			Strategy::Abort => OnConflict::Abort,
			Strategy::Ignore => OnConflict::Ignore,
			Strategy::Replace => OnConflict::Replace,
		}),
		Verb::Table(name) => {
			let per_file = get(app, id).is_some_and(|d| d.several() && d.opts.separate_tables);
			if per_file {
				let i = get(app, id).map_or_default(|d| d.selected);
				set_file_table(app, id, i, &name);
			} else {
				set_name(app, id, &name);
			}
		},
		Verb::File(n) => choose(app, id, super::row(n, files)?),
		Verb::FileTable(n, name) => set_file_table(app, id, super::row(n, files)?, &name),
		Verb::FileChecked(n, on) => set_file_checked(app, id, super::row(n, files)?, on.on()),
		Verb::All(on) => set_all(app, id, on.on()),
		Verb::MatchSimilar => match_similar(app, id),
		Verb::Answer(reply) => {
			if get(app, id).is_none_or(|d| d.question.is_none()) {
				return Err(tr!("sqlite.dialogs_import_csv.no_question_is_asked").into_owned());
			}
			answer_question(app, id, match reply {
				Reply::Yes => Answer::Yes,
				Reply::No => Answer::No,
				Reply::All => Answer::YesToAll,
				Reply::Cancel => Answer::Cancel,
			});
		},
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use stencil_db::sqlite::import::{NumberLocale, OnConflict, Source};

	use super::{
		CharPick, CharSetting, DialogMemory, QUOTES, SEPARATORS, Verb, conflict_of, conflict_word,
		encoding_of, encoding_pick, locale_for, locale_of, options_from, remember, table_for,
	};

	#[test]
	fn separator_and_quote_settings_round_trip_like_db4s() {
		// Named characters pick their entry; printable others are typed;
		// control characters go by code; no separator is code 0.
		for (c, pick) in [
			(Some(','), CharPick::Char(',')),
			(Some('\t'), CharPick::Char('\t')),
			(Some('#'), CharPick::Other),
			(Some(' '), CharPick::Other),
			(Some('\u{1f}'), CharPick::Code),
			(None, CharPick::Code),
		] {
			let s = CharSetting::of(c, &SEPARATORS, false);
			assert_eq!(s.pick, pick, "{c:?}");
			assert_eq!(s.value(), c, "{c:?}");
		}
		let none = CharSetting::of(None, &QUOTES, true);
		assert_eq!(none.pick, CharPick::None);
		assert_eq!(none.value(), None);
		// An empty Other field means none, as does code 0.
		assert_eq!(
			CharSetting { pick: CharPick::Other, other: String::new(), code: 44 }.value(),
			None
		);
		assert_eq!(
			CharSetting { pick: CharPick::Other, other: String::from("ab"), code: 0 }.value(),
			Some('a')
		);
		assert_eq!(
			CharSetting { pick: CharPick::Code, other: String::new(), code: 59 }.value(),
			Some(';')
		);
		assert_eq!(
			CharSetting { pick: CharPick::Code, other: String::new(), code: 0xd800 }.value(),
			None
		);
	}

	#[test]
	fn world_words_name_separators_and_quotes() {
		let v = |line: &str| match line.parse::<Verb>() {
			Ok(Verb::Separator(mark)) => Ok(mark.setting().value()),
			Ok(Verb::Quote(mark)) => Ok(mark.setting().value()),
			Ok(other) => Err(format!("{other:?}")),
			Err(e) => Err(e),
		};
		assert_eq!(v("separator tab"), Ok(Some('\t')));
		assert_eq!(v("separator ;"), Ok(Some(';')));
		assert_eq!(v("separator other \"#\""), Ok(Some('#')));
		assert_eq!(v("separator code 31"), Ok(Some('\u{1f}')));
		assert_eq!(v("quote none"), Ok(None));
		assert_eq!(v("quote '"), Ok(Some('\'')));
		assert!(v("separator none").is_err());
		assert!(v("quote code x").is_err());
		for line in ["separator other \"#\"", "separator ;", "quote '", "file 4 off", "trim on"] {
			let verb: Verb = line.parse().expect(line);
			assert_eq!(verb.to_string().parse(), Ok(verb), "{line}");
		}
	}

	#[test]
	fn encodings_fall_back_to_other_and_utf8() {
		assert_eq!(encoding_pick("UTF-16"), ("UTF-16", String::new()));
		assert_eq!(encoding_pick("windows-1252"), ("Other", String::from("windows-1252")));
		assert_eq!(encoding_of("ISO-8859-1", "ignored"), "ISO-8859-1");
		assert_eq!(encoding_of("Other", "  "), "UTF-8");
		assert_eq!(encoding_of("Other", " KOI8-R "), "KOI8-R");
	}

	#[test]
	fn remembered_options_come_back_and_conflicts_map_to_words() {
		for c in [OnConflict::Abort, OnConflict::Ignore, OnConflict::Replace] {
			assert_eq!(conflict_of(conflict_word(c)), c);
		}
		assert_eq!(conflict_of("bogus"), OnConflict::Abort);
		let locale = NumberLocale { decimal: ',', group: '.' };
		let mut m = DialogMemory::default();
		let mut o = options_from(&m, locale);
		o.header = false;
		o.separator = Some(';');
		o.quote = None;
		o.encoding = String::from("ISO-8859-1");
		o.conflict = OnConflict::Replace;
		o.sanitize_names = true;
		o.local_conventions = true;
		remember(&mut m, &o);
		assert_eq!(m.csv_conflict, "REPLACE");
		assert_eq!(options_from(&m, locale), o);
		m.csv_encoding.clear();
		assert_eq!(options_from(&m, locale).encoding, "UTF-8");
	}

	#[test]
	fn system_number_formats_give_their_conventions() {
		use stencil_platform::NumberFormat;
		let of = |decimal, group| locale_of(NumberFormat { decimal, group });
		assert_eq!(of(',', Some('.')), NumberLocale { decimal: ',', group: '.' });
		assert_eq!(of(',', Some('\u{202f}')), NumberLocale { decimal: ',', group: '\u{202f}' });
		// No group separator (or the decimal one again): the free one.
		assert_eq!(of(',', None), NumberLocale { decimal: ',', group: '.' });
		assert_eq!(of('.', None), NumberLocale::C);
		assert_eq!(of('.', Some('.')), NumberLocale::C);
	}

	#[test]
	fn locales_give_their_number_conventions() {
		assert_eq!(locale_for("de_DE.UTF-8"), NumberLocale { decimal: ',', group: '.' });
		assert_eq!(locale_for("de-CH"), NumberLocale { decimal: '.', group: '\'' });
		assert_eq!(locale_for("fr_CA"), NumberLocale { decimal: ',', group: '\u{a0}' });
		assert_eq!(locale_for("en_US.UTF-8"), NumberLocale::C);
		assert_eq!(locale_for("C"), NumberLocale::C);
		assert_eq!(locale_for(""), NumberLocale::C);
	}

	#[test]
	fn tables_come_from_the_dialog_or_each_file() {
		let file = Source::File(PathBuf::from("/tmp/sales.2024.csv"));
		let text = Source::Text(String::from("a,b"));
		// One table for all unless several files go to separate tables.
		assert_eq!(table_for(false, true, "own", &file, "shared"), "shared");
		assert_eq!(table_for(true, false, "own", &file, "shared"), "shared");
		assert_eq!(table_for(true, true, "own", &file, "shared"), "own");
		// An emptied own name falls back to the file's base name; clipboard
		// text to DB4S's temporary file's.
		assert_eq!(table_for(true, true, "", &file, "shared"), "sales");
		assert_eq!(table_for(true, true, "", &text, "shared"), "csv_clipboard");
	}
}
