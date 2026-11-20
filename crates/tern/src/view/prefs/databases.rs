//! The Databases page: the SQLite block's preferences
//! ([`SqliteSettings`]): General (where file dialogs start, the recent
//! list, restoring, the database file types), Database, Data browser
//! (with the cells' colors, Edit Cell and what dragging from the
//! structure writes), SQL and Extensions.
//!
//! The kit has no select or color picker: a choice of more than a few long
//! options is a button opening a menu of them ([`select`]), a color a
//! `#rrggbb` field beside a swatch ([`color`]). Folders and extension
//! libraries come from the native open dialog (`picked` takes its answer).

use std::rc::Rc;

use stencil_db::sqlite::ident::Quotes;
use stencil_kit::{
	MenuItem,
	prefs::{
		self as kit, Get, Set, Steps, actions, row, section, segmented, stack, stepper, switch, text,
	},
};
use stencil_system::{DialogResult, FileFilter, OpenDialog, Pick};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, InlineStyle, NodeId, css::Property as P, ui};

use super::{At, Tern};
use crate::{
	settings::sqlite::{
		CellColors, FileType, KeywordCase, Location, MAX_RECENT, SqliteSettings, Wrap,
	},
	view::{
		keymap::{self, sqlite::tools::Key as ToolsKey},
		menus,
	},
};

/// The encodings a new database may get (DB4S's).
const ENCODINGS: [&str; 4] = ["UTF-8", "UTF-16", "UTF-16le", "UTF-16be"];

/// The types a new field may get in Edit Table (DB4S's).
const FIELD_TYPES: [&str; 5] = ["INTEGER", "TEXT", "BLOB", "REAL", "NUMERIC"];

/// The font sizes the steppers allow (pt).
const FONT: Steps = Steps { min: 6, max: 40, step: 1, unit: "pt", zero: None };

/// What an open dialog picks for the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picking {
	/// The default location's folder.
	Folder,
	/// Extension libraries to add.
	Extensions,
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	general(app);
	file_types(app);
	database(app);
	browser(app);
	sql(app);
	extensions(app);
}

/// `settings` without what the page's text and number fields change as
/// they are typed, and without the recent list blocks keep: neither
/// rebuilds the page (the field would lose focus).
pub fn discrete(settings: &SqliteSettings) -> SqliteSettings {
	SqliteSettings {
		last_dir: String::new(),
		recent: Vec::new(),
		file_types: settings
			.file_types
			.iter()
			.map(|_| FileType { description: String::new(), patterns: Vec::new() })
			.collect(),
		prefetch: 0,
		rows_limit: 0,
		startup_sql: String::new(),
		browse_font: String::new(),
		symbol_limit: 0,
		complete_threshold: 0,
		filter_escape: String::new(),
		null_text: String::new(),
		blob_text: String::new(),
		null_colors: CellColors::default(),
		blob_colors: CellColors::default(),
		regular_colors: CellColors::default(),
		formatted_colors: CellColors::default(),
		editor_font: String::new(),
		dialogs: crate::settings::sqlite::DialogMemory::default(),
		..settings.clone()
	}
}

/// General: where file dialogs start, the recent list, restoring and
/// projects.
fn general(app: &mut Tern) {
	let sec = section(app, "General");
	select(
		app,
		sec,
		"Default location",
		"Where New database and Open database start.",
		&Location::ALL.map(|l| (l, l.label())),
		|s| s.sqlite.location,
		|s, v| s.sqlite.location = v,
	);
	folder(app, sec);
	stepper(
		app,
		sec,
		"Recent files",
		"How many databases Open recent lists.",
		|s| i64::from(s.sqlite.max_recent),
		|s, v| s.sqlite.max_recent = u8::try_from(v).unwrap_or(MAX_RECENT),
		Steps { min: 1, max: i64::from(MAX_RECENT), step: 1, unit: "", zero: None },
	);
	switch(
		app,
		sec,
		"Read-only recent shortcuts",
		&format!(
			"{}–9 open recent databases with read-only inverted, as {}–9 open them.",
			flipped_keys(ToolsKey::RecentFlipped(0)),
			flipped_keys(ToolsKey::Recent(0)),
		),
		|s| s.sqlite.recent_ro_keys,
		|s, v| s.sqlite.recent_ro_keys = v,
	);
	switch(
		app,
		sec,
		"Reopen databases on restore",
		"Restored database blocks open their file at once. Off, they wait for Open.",
		|s| s.sqlite.reopen_on_restore,
		|s, v| s.sqlite.reopen_on_restore = v,
	);
	switch(
		app,
		sec,
		"Ask about SQL tabs",
		"Saving a project asks whether to keep each SQL tab's text in it.",
		|s| s.sqlite.ask_sql_tabs,
		|s, v| s.sqlite.ask_sql_tabs = v,
	);
}

/// An identifier quote style's label on this page.
const fn quotes_label(quotes: Quotes) -> &'static str {
	match quotes {
		Quotes::Double => "\"Double quotes\" — standard SQL",
		Quotes::Grave => "`Grave accents` — MySQL",
		Quotes::Brackets => "[Square brackets] — SQL Server",
	}
}

/// The keys of recent chord `key` without its digit (`⌃⇧`), as the
/// keymap binds them now.
fn flipped_keys(key: ToolsKey) -> String {
	let action = keymap::Action::Sqlite(keymap::SqliteChord::Tools(key));
	keymap::label(&keymap::shown_caps(&action))
		.trim_end_matches('1')
		.to_owned()
}

/// The default location's folder, with Choose… (the native folder dialog)
/// and a clear button.
fn folder(app: &mut Tern, sec: NodeId) {
	let dir = app.session.settings.sqlite.location_dir.clone();
	let ctl = row(
		app,
		sec,
		"Folder",
		"Where Always use this location starts, and where each launch starts for this session's \
		 location.",
	);
	stack(app, ctl);
	let ui = &mut app.ui;
	let shown = if dir.is_empty() {
		String::from("Home")
	} else {
		dir.clone()
	};
	ui!(ui, ctl =>
		<span class="mono pf-db-path" class:dim={dir.is_empty()} title={shown.clone()}>{shown}</span>
	);
	if !dir.is_empty() {
		ui!(ui, ctl =>
			<button class="icon-btn" title="Use home" aria-label="Use home"
				on:click={|app: &mut Tern, _| {
					app.session.settings.sqlite.location_dir.clear();
					kit::refresh(app);
					kit::save(app, At::Client);
				}}><i:x/></button>
		);
	}
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| {
			let directory = Some(app.session.settings.sqlite.location_dir.clone())
				.filter(|d| !d.is_empty())
				.map(Into::into);
			let dialog = OpenDialog {
				title: Some(String::from("Default location")),
				button: Some(String::from("Choose")),
				directory,
				pick: Pick::Directories,
				..OpenDialog::default()
			};
			app.system.open_dialog_then(dialog, |app: &mut Tern, result| {
				picked(app, Picking::Folder, &result);
			});
		}}><i:folder-open/>"Choose…"</button>
	);
}

/// General › Database file types: DB4S's extension manager, each type a
/// description and its patterns, to add, remove and reorder.
fn file_types(app: &mut Tern) {
	let sec = section(app, "Database file types");
	let ctl = actions(
		app,
		sec,
		"File types",
		"What the open and save dialogs offer before All files. Patterns are separated by spaces.",
	);
	let types = app.session.settings.sqlite.file_types.clone();
	let ui = &mut app.ui;
	kit::EditableList::add(ui, ctl, Icon::Plus, "Add", |app: &mut Tern| {
		app.session.settings.sqlite.file_types.push(FileType {
			description: String::from("Description"),
			patterns:    vec![String::from("*.extension")],
		});
		kit::refresh(app);
		kit::save(app, At::Client);
	});
	let list =
		kit::EditableList::mount(ui, sec, types.len(), "No file types: the dialogs offer all files.");
	ui.add_class(list.root, "pf-db-list");
	let last = types.len().saturating_sub(1);
	for (i, t) in types.iter().enumerate() {
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder="Description" autocomplete="off" spellcheck="false"
						aria-label="Description"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							if let Some(t) = app.session.settings.sqlite.file_types.get_mut(i) {
								t.description = v;
								kit::save_soon(app, At::Client);
							}
						}}/>
					<input ref=patterns class="pf-in mono" placeholder="*.db *.sqlite" autocomplete="off" spellcheck="false"
						aria-label="Patterns"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							if let Some(t) = app.session.settings.sqlite.file_types.get_mut(i) {
								t.patterns = v.split_whitespace().map(str::to_owned).collect();
								kit::save_soon(app, At::Client);
							}
						}}/>
				</div>
		);
		let up = kit::EditableList::action(
			ui,
			row,
			Icon::ChevUp,
			"Move up",
			"Move up",
			move |app: &mut Tern| move_type(app, i, i.wrapping_sub(1)),
		);
		let down = kit::EditableList::action(
			ui,
			row,
			Icon::Chev,
			"Move down",
			"Move down",
			move |app: &mut Tern| move_type(app, i, i + 1),
		);
		ui.set_attr(up, "disabled", i == 0);
		ui.set_attr(down, "disabled", i == last);
		kit::EditableList::action(ui, row, Icon::Trash, "Remove", "Remove", move |app: &mut Tern| {
			let types = &mut app.session.settings.sqlite.file_types;
			if i < types.len() {
				types.remove(i);
				kit::refresh(app);
				kit::save(app, At::Client);
			}
		});
		ui.set_input_value(r.name, &t.description);
		ui.set_input_value(r.patterns, &t.patterns.join(" "));
	}
}

/// Swaps file types `a` and `b` when both exist.
fn move_type(app: &mut Tern, a: usize, b: usize) {
	let types = &mut app.session.settings.sqlite.file_types;
	if a < types.len() && b < types.len() {
		types.swap(a, b);
		kit::refresh(app);
		kit::save(app, At::Client);
	}
}

/// Database: how databases open and what new ones get.
fn database(app: &mut Tern) {
	let sec = section(app, "Database");
	select(
		app,
		sec,
		"Default encoding",
		"The text encoding new databases get.",
		&ENCODINGS.map(|e| (e, e)),
		|s| {
			ENCODINGS
				.into_iter()
				.find(|e| *e == s.sqlite.encoding)
				.unwrap_or(ENCODINGS[0])
		},
		|s, v| v.clone_into(&mut s.sqlite.encoding),
	);
	switch(
		app,
		sec,
		"Foreign keys",
		"Turn on foreign key checks when a database opens.",
		|s| s.sqlite.foreign_keys,
		|s, v| s.sqlite.foreign_keys = v,
	);
	switch(
		app,
		sec,
		"Remove line breaks in schema",
		"The structure shows each CREATE statement on one line.",
		|s| s.sqlite.hide_line_breaks,
		|s, v| s.sqlite.hide_line_breaks = v,
	);
	number(
		app,
		sec,
		"Prefetch block size",
		"Rows the data browser fetches at a time.",
		|s| s.sqlite.prefetch,
		|s, v| s.sqlite.prefetch = v,
		1,
		10_000_000,
	);
	select(
		app,
		sec,
		"Default field type",
		"The type new fields get in Edit table.",
		&FIELD_TYPES.map(|t| (t, t)),
		|s| {
			FIELD_TYPES
				.into_iter()
				.find(|t| *t == s.sqlite.default_field_type)
				.unwrap_or(FIELD_TYPES[0])
		},
		|s, v| v.clone_into(&mut s.sqlite.default_field_type),
	);
	stepper(
		app,
		sec,
		"Structure font size",
		"The size of the structure's text at the default font size; it scales with Tern's font size.",
		|s| i64::from(s.sqlite.structure_font),
		|s, v| s.sqlite.structure_font = font(v),
		FONT,
	);
	switch(
		app,
		sec,
		"Refresh read-only databases",
		"A database opened read-only reloads when its file changes on disk.",
		|s| s.sqlite.watch_read_only,
		|s, v| s.sqlite.watch_read_only = v,
	);
	switch(
		app,
		sec,
		"Don't ask about collations",
		"A database using a collation SQLite doesn't know gets a stand-in that sorts shorter text \
		 first, without asking.",
		|s| s.sqlite.dont_ask_collation,
		|s, v| s.sqlite.dont_ask_collation = v,
	);
	let ctl = row(
		app,
		sec,
		"SQL to run after opening",
		"Runs on every database opened for writing, such as PRAGMA statements.",
	);
	stack(app, ctl);
	let sql = app.session.settings.sqlite.startup_sql.clone();
	let ui = &mut app.ui;
	let area = stencil_ui::Component::mount(
		stencil_kit::TextArea::default()
			.value(sql)
			.placeholder("PRAGMA journal_mode = WAL;")
			.label("SQL to run after opening")
			.spellcheck(false)
			.min_rows(4)
			.submit_policy(stencil_kit::SubmitPolicy::Never)
			.on_input(|app: &mut Tern, value| {
				value.clone_into(&mut app.session.settings.sqlite.startup_sql);
				kit::save_soon(app, At::Client);
			}),
		ui,
		ctl,
	);
	ui.add_class(area.root, "pf-db-sql");
	ui.add_class(area.input, "mono");
}

/// Data browser: the grid's text, limits and filters, its cells' colors,
/// Edit Cell, and what dragging from the structure writes.
fn browser(app: &mut Tern) {
	let sec = section(app, "Data browser");
	text(
		app,
		sec,
		"Font",
		"The grid's font family. Empty uses Tern's monospace face.",
		"Monospace",
		|s| s.sqlite.browse_font.clone(),
		|s, v| s.sqlite.browse_font = v,
	);
	stepper(
		app,
		sec,
		"Font size",
		"The size of the grid's and Edit Cell's text at the default font size; it scales with the \
		 UI font size.",
		|s| i64::from(s.sqlite.browse_font_size),
		|s, v| s.sqlite.browse_font_size = font(v),
		FONT,
	);
	number(
		app,
		sec,
		"Row limit",
		"Most rows a table or query shows in the grid.",
		|s| u32::try_from(s.sqlite.rows_limit).unwrap_or(u32::MAX),
		|s, v| s.sqlite.rows_limit = usize::try_from(v).unwrap_or(usize::MAX),
		1,
		u32::MAX,
	);
	number(
		app,
		sec,
		"Symbol limit in cell",
		"Characters a cell shows before it cuts its text short.",
		|s| s.sqlite.symbol_limit,
		|s, v| s.sqlite.symbol_limit = v,
		1,
		10_000_000,
	);
	number(
		app,
		sec,
		"Completion threshold",
		"Past this many rows, filters stop completing values and the grid stops summing columns.",
		|s| s.sqlite.complete_threshold,
		|s, v| s.sqlite.complete_threshold = v,
		1,
		10_000_000,
	);
	switch(
		app,
		sec,
		"Show images in cells",
		"Cells holding an image show it.",
		|s| s.sqlite.image_preview,
		|s, v| s.sqlite.image_preview = v,
	);
	switch(
		app,
		sec,
		"Wrap text in cells",
		"Long text wraps onto more lines in its cell.",
		|s| s.sqlite.cell_word_wrap,
		|s, v| s.sqlite.cell_word_wrap = v,
	);
	stepper(
		app,
		sec,
		"Filter delay",
		"How long after typing stops a filter applies.",
		|s| i64::from(s.sqlite.filter_delay_ms),
		|s, v| s.sqlite.filter_delay_ms = u32::try_from(v).unwrap_or(0),
		Steps { min: 0, max: 5_000, step: 50, unit: "ms", zero: None },
	);
	text(
		app,
		sec,
		"Escape character",
		"Put before % or _ in a filter to match it literally.",
		"\\",
		|s| s.sqlite.filter_escape.clone(),
		|s, v| s.sqlite.filter_escape = v,
	);
	text(
		app,
		sec,
		"NULL text",
		"What cells holding NULL read.",
		"NULL",
		|s| s.sqlite.null_text.clone(),
		|s, v| s.sqlite.null_text = v,
	);
	text(
		app,
		sec,
		"BLOB text",
		"What cells holding binary data read.",
		"BLOB",
		|s| s.sqlite.blob_text.clone(),
		|s, v| s.sqlite.blob_text = v,
	);

	let sec = section(app, "Cell colors");
	colors(app, sec, "NULL cells", [
		(|s| s.sqlite.null_colors.fg.clone(), |s, v| s.sqlite.null_colors.fg = v),
		(|s| s.sqlite.null_colors.bg.clone(), |s, v| s.sqlite.null_colors.bg = v),
	]);
	colors(app, sec, "BLOB cells", [
		(|s| s.sqlite.blob_colors.fg.clone(), |s, v| s.sqlite.blob_colors.fg = v),
		(|s| s.sqlite.blob_colors.bg.clone(), |s, v| s.sqlite.blob_colors.bg = v),
	]);
	colors(app, sec, "Regular cells", [
		(|s| s.sqlite.regular_colors.fg.clone(), |s, v| s.sqlite.regular_colors.fg = v),
		(|s| s.sqlite.regular_colors.bg.clone(), |s, v| s.sqlite.regular_colors.bg = v),
	]);
	colors(app, sec, "Formatted cells", [
		(|s| s.sqlite.formatted_colors.fg.clone(), |s, v| s.sqlite.formatted_colors.fg = v),
		(|s| s.sqlite.formatted_colors.bg.clone(), |s, v| s.sqlite.formatted_colors.bg = v),
	]);

	let sec = section(app, "Edit cell");
	switch(
		app,
		sec,
		"Compact indent",
		"JSON and XML indent with fewer spaces.",
		|s| s.sqlite.indent_compact,
		|s, v| s.sqlite.indent_compact = v,
	);
	switch(
		app,
		sec,
		"Sort JSON keys",
		"Formatting JSON orders each object's keys.",
		|s| s.sqlite.sort_keys,
		|s, v| s.sqlite.sort_keys = v,
	);
	switch(
		app,
		sec,
		"Switch mode automatically",
		"The editor picks text, JSON, XML or image to suit the cell.",
		|s| s.sqlite.auto_switch_mode,
		|s, v| s.sqlite.auto_switch_mode = v,
	);
	switch(
		app,
		sec,
		"Wrap text",
		"Long lines wrap in the cell editor.",
		|s| s.sqlite.editor_word_wrap,
		|s, v| s.sqlite.editor_word_wrap = v,
	);

	let sec = section(app, "Dragging from the structure");
	switch(
		app,
		sec,
		"Write a SELECT",
		"Dropping a table or its columns writes a query of them.",
		|s| s.sqlite.drop.select_query,
		|s, v| s.sqlite.drop.select_query = v,
	);
	switch(
		app,
		sec,
		"Write an INSERT",
		"Dropping writes an INSERT of them.",
		|s| s.sqlite.drop.insert,
		|s, v| s.sqlite.drop.insert = v,
	);
	switch(
		app,
		sec,
		"Qualified names",
		"Names come with their schema: main.users.",
		|s| s.sqlite.drop.qualified,
		|s, v| s.sqlite.drop.qualified = v,
	);
	switch(
		app,
		sec,
		"Quoted names",
		"Names come quoted as the SQL page's identifier quotes say.",
		|s| s.sqlite.drop.quoted,
		|s, v| s.sqlite.drop.quoted = v,
	);
}

/// SQL: the editor's text, indenting and wrapping, quoting, completion and
/// layout.
fn sql(app: &mut Tern) {
	let sec = section(app, "SQL editor");
	text(
		app,
		sec,
		"Font",
		"The SQL editor's font family. Empty uses Tern's monospace face.",
		"Monospace",
		|s| s.sqlite.editor_font.clone(),
		|s, v| s.sqlite.editor_font = v,
	);
	stepper(
		app,
		sec,
		"Font size",
		"The size of the SQL editor's text at the default font size; it scales with the UI font \
		 size.",
		|s| i64::from(s.sqlite.editor_font_size),
		|s, v| s.sqlite.editor_font_size = font(v),
		FONT,
	);
	stepper(
		app,
		sec,
		"Results font size",
		"The size of query messages and the SQL Log at the default font size; it scales with Tern's \
		 font size.",
		|s| i64::from(s.sqlite.results_font_size),
		|s, v| s.sqlite.results_font_size = font(v),
		FONT,
	);
	stepper(
		app,
		sec,
		"Tab size",
		"Columns per tab stop.",
		|s| i64::from(s.sqlite.tab_size),
		|s, v| s.sqlite.tab_size = u8::try_from(v).unwrap_or(4),
		Steps { min: 1, max: 16, step: 1, unit: "", zero: None },
	);
	switch(
		app,
		sec,
		"Indent with tabs",
		"Tab inserts a tab. Off, it inserts spaces.",
		|s| s.sqlite.indent_tabs,
		|s, v| s.sqlite.indent_tabs = v,
	);
	select(
		app,
		sec,
		"Wrap lines",
		"How long lines in the SQL editor wrap.",
		&Wrap::ALL.map(|w| (w, w.label())),
		|s| s.sqlite.wrap,
		|s, v| s.sqlite.wrap = v,
	);
	select(
		app,
		sec,
		"Identifier quotes",
		"How generated SQL quotes table and column names.",
		&Quotes::ALL.map(|q| (q, quotes_label(q))),
		|s| s.sqlite.quotes,
		|s, v| s.sqlite.quotes = v,
	);
	switch(
		app,
		sec,
		"Code completion",
		"The editor completes keywords, tables and columns as you type.",
		|s| s.sqlite.completion,
		|s, v| s.sqlite.completion = v,
	);
	segmented(
		app,
		sec,
		"Keyword case",
		"How completion writes keywords.",
		&[(KeywordCase::Upper, "SELECT"), (KeywordCase::Lower, "select")],
		|s| s.sqlite.keyword_case,
		|s, v| s.sqlite.keyword_case = v,
	);
	switch(
		app,
		sec,
		"Error indicators",
		"The editor marks the statement that failed.",
		|s| s.sqlite.error_indicators,
		|s, v| s.sqlite.error_indicators = v,
	);
	switch(
		app,
		sec,
		"Side-by-side results",
		"The editor and its results sit side by side. Off, results go below.",
		|s| s.sqlite.horizontal_tiling,
		|s, v| s.sqlite.horizontal_tiling = v,
	);
	switch(
		app,
		sec,
		"Close buttons on tabs",
		"SQL tabs show a close button.",
		|s| s.sqlite.close_buttons,
		|s, v| s.sqlite.close_buttons = v,
	);
}

/// Extensions: the libraries every database loads, `REGEXP`, and
/// `load_extension()`.
fn extensions(app: &mut Tern) {
	let sec = section(app, "Extensions");
	let ctl = actions(app, sec, "Extensions", "Libraries loaded into every database opened.");
	let paths = app.session.settings.sqlite.extensions.clone();
	let ui = &mut app.ui;
	kit::EditableList::add(ui, ctl, Icon::Plus, "Add…", |app: &mut Tern| {
		let dialog = OpenDialog {
			title: Some(String::from("Add extensions")),
			button: Some(String::from("Add")),
			multiple: true,
			filters: vec![FileFilter {
				name:       String::from("SQLite extensions"),
				extensions: ["dylib", "so", "dll"].map(String::from).to_vec(),
			}],
			..OpenDialog::default()
		};
		app.system
			.open_dialog_then(dialog, |app: &mut Tern, result| {
				picked(app, Picking::Extensions, &result);
			});
	});
	let list = kit::EditableList::mount(
		ui,
		sec,
		paths.len(),
		"No extensions: databases open with SQLite's built-in functions.",
	);
	ui.add_class(list.root, "pf-db-list");
	for (i, path) in paths.into_iter().enumerate() {
		let row = list.row(ui, "");
		ui!(ui, row => <i:puzzle/>);
		ui!(ui, row => <span class="mono" title={path.clone()}>{path}</span>);
		kit::EditableList::action(ui, row, Icon::X, "Remove", "Remove", move |app: &mut Tern| {
			let paths = &mut app.session.settings.sqlite.extensions;
			if i < paths.len() {
				paths.remove(i);
				kit::refresh(app);
				kit::save(app, At::Client);
			}
		});
	}
	switch(
		app,
		sec,
		"Disable REGEXP",
		"Databases get no REGEXP function, so an extension can bring its own.",
		|s| s.sqlite.disable_regex,
		|s, v| s.sqlite.disable_regex = v,
	);
	switch(
		app,
		sec,
		"Allow load_extension from SQL",
		"SQL may load extension libraries itself. Only turn on for databases you trust.",
		|s| s.sqlite.load_extension,
		|s, v| s.sqlite.load_extension = v,
	);
}

/// The open dialog picking `picking` answered `result`.
fn picked(app: &mut Tern, picking: Picking, result: &DialogResult) {
	let DialogResult::Open { files, .. } = result else {
		return;
	};
	if files.is_empty() {
		return;
	}
	let sqlite = &mut app.session.settings.sqlite;
	match picking {
		Picking::Folder => {
			if let Some(dir) = files.first() {
				sqlite.location_dir = dir.to_string_lossy().into_owned();
			}
		},
		Picking::Extensions => {
			for file in files {
				let path = file.to_string_lossy().into_owned();
				if !sqlite.extensions.contains(&path) {
					sqlite.extensions.push(path);
				}
			}
		},
	}
	kit::refresh(app);
	kit::save(app, At::Client);
}

/// A font size stepper's value as points.
fn font(v: i64) -> u8 {
	u8::try_from(v).unwrap_or(10)
}

/// A choice of a few long options: a button showing the current one that
/// opens a menu of them.
fn select<T: Copy + PartialEq + 'static>(
	app: &mut Tern,
	sec: NodeId,
	label: &str,
	hint: &str,
	options: &[(T, &str)],
	get: Get<Tern, T>,
	set: Set<Tern, T>,
) {
	let current = get(&app.session.settings);
	let shown = options
		.iter()
		.find(|(v, _)| *v == current)
		.map_or_default(|&(_, name)| name)
		.to_owned();
	let options: Rc<[(T, String)]> = options
		.iter()
		.map(|&(v, name)| (v, name.to_owned()))
		.collect();
	let ctl = row(app, sec, label, hint);
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<button class="btn sm pf-pick" aria-label={label.to_owned()} aria-haspopup="menu">
			<span ref=value class="v">{shown}</span><i:chev/>
		</button>
	);
	let value = r.value;
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		let current = get(&app.session.settings);
		let items = options
			.iter()
			.map(|(v, name)| {
				let (v, name) = (*v, name.clone());
				let item = MenuItem::new(name.clone());
				let item = if v == current {
					item.lead(Icon::Check)
				} else {
					item
				};
				item.on_click(move |app: &mut Tern| {
					set(&mut app.session.settings, v);
					app.ui.set_text(value, &name);
					kit::save(app, At::Client);
				})
			})
			.collect();
		menus::toggle_below(app, ev.current, items);
	});
}

/// A whole number field within `min..=max`: saved as typed while it
/// holds one, marked while it doesn't, put back on blur.
fn number(
	app: &mut Tern,
	sec: NodeId,
	label: &str,
	hint: &str,
	get: Get<Tern, u32>,
	set: Set<Tern, u32>,
	min: u32,
	max: u32,
) {
	let v = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	let ui = &mut app.ui;
	let input = ui!(ui, ctl =>
		<input class="pf-in mono pf-db-num" autocomplete="off" spellcheck="false"
			aria-label={label.to_owned()} title={format!("{min}–{max}")}
			on:input={move |app: &mut Tern, ev: &mut Event| {
				let typed = app.ui.input_value(ev.current).trim().replace([' ', '_', ','], "");
				let n = typed.parse::<u32>().ok().filter(|n| (min..=max).contains(n));
				app.ui.toggle_class(ev.current, "pf-db-bad", n.is_none());
				if let Some(n) = n {
					set(&mut app.session.settings, n);
					kit::save_soon(app, At::Client);
				}
			}}
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let n = get(&app.session.settings);
				app.ui.set_input_value(ev.current, &n.to_string());
				app.ui.remove_class(ev.current, "pf-db-bad");
			}}/>
	)
	.root;
	ui.set_input_value(input, &v.to_string());
}

/// A color setting's getter and setter.
type ColorField = (Get<Tern, Option<String>>, Set<Tern, Option<String>>);

/// A cell kind's text and background colors, each a `#rrggbb` field with
/// its swatch; empty keeps the theme's.
fn colors(app: &mut Tern, sec: NodeId, label: &str, fields: [ColorField; 2]) {
	if super::super::phone::on(app) {
		phone_colors(app, sec, label, fields);
		return;
	}
	let ctl = row(app, sec, label, "Text and background, as #rrggbb. Empty keeps the theme's.");
	stack(app, ctl);
	for ((get, set), what) in fields.into_iter().zip(["Text", "Background"]) {
		color(app, ctl, &format!("{label} {}", what.to_lowercase()), what, get, set);
	}
}

/// The phone's row for a cell kind's colors: a swatch of its text on its
/// background, its name, what it colors and the text's hex (else Theme);
/// a tap opens the editor under it (the `#rrggbb` fields).
fn phone_colors(app: &mut Tern, sec: NodeId, label: &str, fields: [ColorField; 2]) {
	let about = match label {
		"NULL cells" => "Cells holding NULL",
		"BLOB cells" => "Binary data cells",
		"Regular cells" => "Every other cell",
		_ => "Cells a display format changes",
	};
	let ui = &mut app.ui;
	let r = ui!(ui, sec =>
		<div class="pf-db-crow" data-q={format!("{label} colors {about}").to_lowercase()}>
			<button ref=head class="pf-db-chead tp-press" aria-expanded="false"
				on:click={|app: &mut Tern, ev: &mut Event| {
					let open = app.ui.attr(ev.current, "aria-expanded").and_then(|v| v.text())
						.is_some_and(|v| v == "true");
					app.ui.set_attr(ev.current, "aria-expanded", (!open).to_string());
					if let Some(row) = app.ui.parent(ev.current) {
						app.ui.toggle_class(row, "open", !open);
					}
					app.render();
				}}>
				<i ref=sw class="pf-db-big" aria-hidden="true">"Aa"</i>
				<span class="tx">
					<span class="t">{label.to_owned()}</span>
					<span class="d">{about}</span>
				</span>
				<span ref=hex class="hex mono"/>
				<i:chev-r/>
			</button>
			<div ref=ed class="pf-db-ced" role="group" aria-label={format!("{label} colors")}/>
		</div>
	);
	let (sw, hex) = (r.sw, r.hex);
	let [(fg, _), (bg, _)] = fields;
	let paint = move |app: &mut Tern| {
		let (f, b) = (fg(&app.session.settings), bg(&app.session.settings));
		let ui = &mut app.ui;
		let mut style = InlineStyle::new();
		if let Some(f) = &f {
			style = style.with_text(P::Color, f);
		}
		if let Some(b) = &b {
			style = style.with_text(P::Background, b);
		}
		ui.set_style(sw, style);
		ui.toggle_class(sw, "none", f.is_none() && b.is_none());
		let shown = f
			.or(b)
			.map_or_else(|| String::from("Theme"), |c| c.to_uppercase());
		ui.set_text(hex, &shown);
	};
	paint(app);
	for ((get, set), what) in fields.into_iter().zip(["Text", "Background"]) {
		let field =
			ui!(&mut app.ui, r.ed => <label class="pf-db-cf"><span class="pf-db-cl">{what}</span></label>).root;
		color(app, field, &format!("{label} {}", what.to_lowercase()), "Theme", get, set);
	}
	app.ui
		.on(r.ed, EventKind::Input, move |app: &mut Tern, _: &mut Event| paint(app));
}

/// A `#rrggbb` field with its swatch under `parent`.
fn color(
	app: &mut Tern,
	parent: NodeId,
	label: &str,
	placeholder: &str,
	get: Get<Tern, Option<String>>,
	set: Set<Tern, Option<String>>,
) {
	let v = get(&app.session.settings);
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<span class="pf-db-color">
			<i ref=swatch class="pf-db-sw" aria-hidden="true"/>
			<input ref=input class="pf-in mono" placeholder={placeholder.to_owned()} autocomplete="off"
				spellcheck="false" aria-label={label.to_owned()}/>
		</span>
	);
	ui.set_input_value(r.input, v.as_deref().unwrap_or_default());
	paint_swatch(ui, r.swatch, v.as_deref());
	let swatch = r.swatch;
	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let parsed = parse_color(app.ui.input_value(ev.current));
		app.ui
			.toggle_class(ev.current, "pf-db-bad", parsed.is_err());
		if let Ok(c) = parsed {
			paint_swatch(&mut app.ui, swatch, c.as_deref());
			set(&mut app.session.settings, c);
			kit::save_soon(app, At::Client);
		}
	});
	ui.on(r.input, EventKind::Blur, move |app: &mut Tern, ev: &mut Event| {
		let c = get(&app.session.settings);
		app.ui
			.set_input_value(ev.current, c.as_deref().unwrap_or_default());
		app.ui.remove_class(ev.current, "pf-db-bad");
	});
}

/// Shows `color` on swatch `node`; `None` marks it the theme's.
fn paint_swatch(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, color: Option<&str>) {
	ui.toggle_class(node, "none", color.is_none());
	match color {
		Some(c) => ui.set_style(node, InlineStyle::new().with_text(P::Background, c)),
		None => ui.set_style(node, ""),
	}
}

/// What a color field holds: `Ok(None)` empty (the theme's),
/// `Ok(Some("#rrggbb"))` a color (lowercased, `#` optional), `Err` anything
/// else.
#[allow(clippy::result_unit_err, reason = "private; the only failure is 'not a color'")]
fn parse_color(typed: &str) -> Result<Option<String>, ()> {
	let t = typed.trim();
	if t.is_empty() {
		return Ok(None);
	}
	let hex = t.strip_prefix('#').unwrap_or(t);
	if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
		Ok(Some(format!("#{}", hex.to_ascii_lowercase())))
	} else {
		Err(())
	}
}
