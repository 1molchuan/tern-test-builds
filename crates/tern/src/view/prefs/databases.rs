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
	FontKind, FontPicker, MenuItem,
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

/// The pickers of the grid's and the SQL editor's family: one family,
/// fixed-pitch ones first.
const FONTS: FontPicker = FontPicker { kind: FontKind::Mono, list: false };

/// The font sizes the steppers allow (pt).
fn font_steps() -> Steps {
	Steps::new(6, 40, 1).unit(stencil_i18n::tr!("prefs.units.pt"))
}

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
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.general"));
	let labels = Location::ALL.map(Location::localized_label);
	let locations = std::array::from_fn::<_, { Location::ALL.len() }, _>(|i| {
		(Location::ALL[i], labels[i].as_ref())
	});
	select(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.default_location"),
		&stencil_i18n::tr!("prefs.databases.where_new_database_and_open_database_start"),
		&locations,
		|s| s.sqlite.location,
		|s, v| s.sqlite.location = v,
	);
	folder(app, sec);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.recent_files"),
		&stencil_i18n::tr!("prefs.databases.how_many_databases_open_recent_lists"),
		|s| i64::from(s.sqlite.max_recent),
		|s, v| s.sqlite.max_recent = u8::try_from(v).unwrap_or(MAX_RECENT),
		Steps::new(1, i64::from(MAX_RECENT), 1),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.read_only_recent_shortcuts"),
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
		&stencil_i18n::tr!("prefs.databases.reopen_databases_on_restore"),
		&stencil_i18n::tr!("prefs.databases.restored_database_blocks_open_their_file_at"),
		|s| s.sqlite.reopen_on_restore,
		|s, v| s.sqlite.reopen_on_restore = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.ask_about_sql_tabs"),
		&stencil_i18n::tr!("prefs.databases.saving_a_project_asks_whether_to_keep"),
		|s| s.sqlite.ask_sql_tabs,
		|s, v| s.sqlite.ask_sql_tabs = v,
	);
}

/// An identifier quote style's label on this page.
fn quotes_label(quotes: Quotes) -> std::borrow::Cow<'static, str> {
	match quotes {
		Quotes::Double => stencil_i18n::tr!("prefs.databases.double_quotes_standard_sql"),
		Quotes::Grave => stencil_i18n::tr!("prefs.databases.grave_accents_mysql"),
		Quotes::Brackets => stencil_i18n::tr!("prefs.databases.square_brackets_sql_server"),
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
		&stencil_i18n::tr!("prefs.databases.folder"),
		&stencil_i18n::tr!("prefs.databases.where_always_use_this_location_starts_and"),
	);
	stack(app, ctl);
	let ui = &mut app.ui;
	let shown = if dir.is_empty() {
		stencil_i18n::tr!("prefs.databases.home").into_owned()
	} else {
		dir.clone()
	};
	ui!(ui, ctl =>
		<span class="pf-db-path" class:dim={dir.is_empty()} title={shown.clone()}>{shown}</span>
	);
	if !dir.is_empty() {
		ui!(ui, ctl =>
			<button class="icon-btn" title={stencil_i18n::tr!("prefs.databases.use_home")} aria-label={stencil_i18n::tr!("prefs.databases.use_home")}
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
				title: Some(stencil_i18n::tr!("prefs.databases.default_location").into_owned()),
				button: Some(stencil_i18n::tr!("prefs.databases.choose").into_owned()),
				directory,
				pick: Pick::Directories,
				..OpenDialog::default()
			};
			app.system.open_dialog_then(dialog, |app: &mut Tern, result| {
				picked(app, Picking::Folder, &result);
			});
		}}><i:folder-open/>{stencil_i18n::tr!("prefs.databases.choose_2")}</button>
	);
}

/// General › Database file types: DB4S's extension manager, each type a
/// description and its patterns, to add, remove and reorder.
fn file_types(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.database_file_types"));
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.file_types"),
		&stencil_i18n::tr!("prefs.databases.what_the_open_and_save_dialogs_offer"),
	);
	let types = app.session.settings.sqlite.file_types.clone();
	let ui = &mut app.ui;
	kit::EditableList::add(
		ui,
		ctl,
		Icon::Plus,
		&stencil_i18n::tr!("prefs.databases.add"),
		|app: &mut Tern| {
			app.session.settings.sqlite.file_types.push(FileType {
				description: stencil_i18n::tr!("prefs.databases.description").into_owned(),
				patterns:    vec![stencil_i18n::tr!("prefs.databases.extension").into_owned()],
			});
			kit::refresh(app);
			kit::save(app, At::Client);
		},
	);
	let list = kit::EditableList::mount(
		ui,
		sec,
		types.len(),
		&stencil_i18n::tr!("prefs.databases.no_file_types_the_dialogs_offer_all"),
	);
	ui.add_class(list.root, "pf-db-list");
	let last = types.len().saturating_sub(1);
	for (i, t) in types.iter().enumerate() {
		let row = list.row(ui, "pf-db-ft");
		let r = ui!(ui, row =>
				<div class="pf-db-ft-in">
					<input ref=name class="pf-in" placeholder={stencil_i18n::tr!("prefs.databases.description")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.databases.description")}
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let v = app.ui.input_value(ev.current).to_owned();
							if let Some(t) = app.session.settings.sqlite.file_types.get_mut(i) {
								t.description = v;
								kit::save_soon(app, At::Client);
							}
						}}/>
					<input ref=patterns class="pf-in" placeholder={stencil_i18n::tr!("prefs.databases.db_sqlite")} autocomplete="off" spellcheck="false"
						aria-label={stencil_i18n::tr!("prefs.databases.patterns")}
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
			&stencil_i18n::tr!("prefs.databases.move_up"),
			&stencil_i18n::tr!("prefs.databases.move_up"),
			move |app: &mut Tern| move_type(app, i, i.wrapping_sub(1)),
		);
		let down = kit::EditableList::action(
			ui,
			row,
			Icon::Chev,
			&stencil_i18n::tr!("prefs.databases.move_down"),
			&stencil_i18n::tr!("prefs.databases.move_down"),
			move |app: &mut Tern| move_type(app, i, i + 1),
		);
		ui.set_attr(up, "disabled", i == 0);
		ui.set_attr(down, "disabled", i == last);
		kit::EditableList::action(
			ui,
			row,
			Icon::Trash,
			&stencil_i18n::tr!("prefs.databases.remove"),
			&stencil_i18n::tr!("prefs.databases.remove"),
			move |app: &mut Tern| {
				let types = &mut app.session.settings.sqlite.file_types;
				if i < types.len() {
					types.remove(i);
					kit::refresh(app);
					kit::save(app, At::Client);
				}
			},
		);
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
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.database"));
	select(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.default_encoding"),
		&stencil_i18n::tr!("prefs.databases.the_text_encoding_new_databases_get"),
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
		&stencil_i18n::tr!("prefs.databases.foreign_keys"),
		&stencil_i18n::tr!("prefs.databases.turn_on_foreign_key_checks_when_a"),
		|s| s.sqlite.foreign_keys,
		|s, v| s.sqlite.foreign_keys = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.remove_line_breaks_in_schema"),
		&stencil_i18n::tr!("prefs.databases.the_structure_shows_each_create_statement_on"),
		|s| s.sqlite.hide_line_breaks,
		|s, v| s.sqlite.hide_line_breaks = v,
	);
	number(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.prefetch_block_size"),
		&stencil_i18n::tr!("prefs.databases.rows_the_data_browser_fetches_at_a"),
		|s| s.sqlite.prefetch,
		|s, v| s.sqlite.prefetch = v,
		1,
		10_000_000,
	);
	select(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.default_field_type"),
		&stencil_i18n::tr!("prefs.databases.the_type_new_fields_get_in_edit"),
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
		&stencil_i18n::tr!("prefs.databases.structure_font_size"),
		&stencil_i18n::tr!("prefs.databases.the_size_of_the_structure_s_text"),
		|s| i64::from(s.sqlite.structure_font),
		|s, v| s.sqlite.structure_font = font(v),
		font_steps(),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.refresh_read_only_databases"),
		&stencil_i18n::tr!("prefs.databases.a_database_opened_read_only_reloads_when"),
		|s| s.sqlite.watch_read_only,
		|s, v| s.sqlite.watch_read_only = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.don_t_ask_about_collations"),
		&stencil_i18n::tr!("prefs.databases.a_database_using_a_collation_sqlite_doesn"),
		|s| s.sqlite.dont_ask_collation,
		|s, v| s.sqlite.dont_ask_collation = v,
	);
	let ctl = row(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.sql_to_run_after_opening"),
		&stencil_i18n::tr!("prefs.databases.runs_on_every_database_opened_for_writing"),
	);
	stack(app, ctl);
	let sql = app.session.settings.sqlite.startup_sql.clone();
	let ui = &mut app.ui;
	let area = stencil_ui::Component::mount(
		stencil_kit::TextArea::default()
			.value(sql)
			.placeholder("PRAGMA journal_mode = WAL;")
			.label(stencil_i18n::tr!("prefs.databases.sql_to_run_after_opening"))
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
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.data_browser"));
	kit::font(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.font"),
		&stencil_i18n::tr!("prefs.databases.the_grid_s_font_family_empty_uses"),
		&stencil_i18n::tr!("prefs.databases.monospace"),
		FONTS,
		|s| s.sqlite.browse_font.clone(),
		|s, v| s.sqlite.browse_font = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.font_size"),
		&stencil_i18n::tr!("prefs.databases.the_size_of_the_grid_s_and"),
		|s| i64::from(s.sqlite.browse_font_size),
		|s, v| s.sqlite.browse_font_size = font(v),
		font_steps(),
	);
	number(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.row_limit"),
		&stencil_i18n::tr!("prefs.databases.most_rows_a_table_or_query_shows"),
		|s| u32::try_from(s.sqlite.rows_limit).unwrap_or(u32::MAX),
		|s, v| s.sqlite.rows_limit = usize::try_from(v).unwrap_or(usize::MAX),
		1,
		u32::MAX,
	);
	number(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.symbol_limit_in_cell"),
		&stencil_i18n::tr!("prefs.databases.characters_a_cell_shows_before_it_cuts"),
		|s| s.sqlite.symbol_limit,
		|s, v| s.sqlite.symbol_limit = v,
		1,
		10_000_000,
	);
	number(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.completion_threshold"),
		&stencil_i18n::tr!("prefs.databases.past_this_many_rows_filters_stop_completing"),
		|s| s.sqlite.complete_threshold,
		|s, v| s.sqlite.complete_threshold = v,
		1,
		10_000_000,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.show_images_in_cells"),
		&stencil_i18n::tr!("prefs.databases.cells_holding_an_image_show_it"),
		|s| s.sqlite.image_preview,
		|s, v| s.sqlite.image_preview = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.wrap_text_in_cells"),
		&stencil_i18n::tr!("prefs.databases.long_text_wraps_onto_more_lines_in"),
		|s| s.sqlite.cell_word_wrap,
		|s, v| s.sqlite.cell_word_wrap = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.filter_delay"),
		&stencil_i18n::tr!("prefs.databases.how_long_after_typing_stops_a_filter"),
		|s| i64::from(s.sqlite.filter_delay_ms),
		|s, v| s.sqlite.filter_delay_ms = u32::try_from(v).unwrap_or(0),
		Steps::new(0, 5_000, 50).unit(stencil_i18n::tr!("prefs.units.ms")),
	);
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.escape_character"),
		&stencil_i18n::tr!("prefs.databases.put_before_or_in_a_filter_to"),
		"\\",
		|s| s.sqlite.filter_escape.clone(),
		|s, v| s.sqlite.filter_escape = v,
	);
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.null_text"),
		&stencil_i18n::tr!("prefs.databases.what_cells_holding_null_read"),
		&stencil_i18n::tr!("prefs.databases.null"),
		|s| s.sqlite.null_text.clone(),
		|s, v| s.sqlite.null_text = v,
	);
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.blob_text"),
		&stencil_i18n::tr!("prefs.databases.what_cells_holding_binary_data_read"),
		&stencil_i18n::tr!("prefs.databases.blob"),
		|s| s.sqlite.blob_text.clone(),
		|s, v| s.sqlite.blob_text = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.databases.cell_colors"));
	colors(app, sec, ("prefs.databases.null_cells", "prefs.databases.null_cells_about"), [
		(|s| s.sqlite.null_colors.fg.clone(), |s, v| s.sqlite.null_colors.fg = v),
		(|s| s.sqlite.null_colors.bg.clone(), |s, v| s.sqlite.null_colors.bg = v),
	]);
	colors(app, sec, ("prefs.databases.blob_cells", "prefs.databases.blob_cells_about"), [
		(|s| s.sqlite.blob_colors.fg.clone(), |s, v| s.sqlite.blob_colors.fg = v),
		(|s| s.sqlite.blob_colors.bg.clone(), |s, v| s.sqlite.blob_colors.bg = v),
	]);
	colors(app, sec, ("prefs.databases.regular_cells", "prefs.databases.regular_cells_about"), [
		(|s| s.sqlite.regular_colors.fg.clone(), |s, v| s.sqlite.regular_colors.fg = v),
		(|s| s.sqlite.regular_colors.bg.clone(), |s, v| s.sqlite.regular_colors.bg = v),
	]);
	colors(
		app,
		sec,
		("prefs.databases.formatted_cells", "prefs.databases.formatted_cells_about"),
		[
			(|s| s.sqlite.formatted_colors.fg.clone(), |s, v| s.sqlite.formatted_colors.fg = v),
			(|s| s.sqlite.formatted_colors.bg.clone(), |s, v| s.sqlite.formatted_colors.bg = v),
		],
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.databases.edit_cell"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.compact_indent"),
		&stencil_i18n::tr!("prefs.databases.json_and_xml_indent_with_fewer_spaces"),
		|s| s.sqlite.indent_compact,
		|s, v| s.sqlite.indent_compact = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.sort_json_keys"),
		&stencil_i18n::tr!("prefs.databases.formatting_json_orders_each_object_s_keys"),
		|s| s.sqlite.sort_keys,
		|s, v| s.sqlite.sort_keys = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.switch_mode_automatically"),
		&stencil_i18n::tr!("prefs.databases.the_editor_picks_text_json_xml_or"),
		|s| s.sqlite.auto_switch_mode,
		|s, v| s.sqlite.auto_switch_mode = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.wrap_text"),
		&stencil_i18n::tr!("prefs.databases.long_lines_wrap_in_the_cell_editor"),
		|s| s.sqlite.editor_word_wrap,
		|s, v| s.sqlite.editor_word_wrap = v,
	);

	let sec = section(app, &stencil_i18n::tr!("prefs.databases.dragging_from_the_structure"));
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.write_a_select"),
		&stencil_i18n::tr!("prefs.databases.dropping_a_table_or_its_columns_writes"),
		|s| s.sqlite.drop.select_query,
		|s, v| s.sqlite.drop.select_query = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.write_an_insert"),
		&stencil_i18n::tr!("prefs.databases.dropping_writes_an_insert_of_them"),
		|s| s.sqlite.drop.insert,
		|s, v| s.sqlite.drop.insert = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.qualified_names"),
		&stencil_i18n::tr!("prefs.databases.names_come_with_their_schema_main_users"),
		|s| s.sqlite.drop.qualified,
		|s, v| s.sqlite.drop.qualified = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.quoted_names"),
		&stencil_i18n::tr!("prefs.databases.names_come_quoted_as_the_sql_page"),
		|s| s.sqlite.drop.quoted,
		|s, v| s.sqlite.drop.quoted = v,
	);
}

/// SQL: the editor's text, indenting and wrapping, quoting, completion and
/// layout.
fn sql(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.sql_editor"));
	kit::font(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.font"),
		&stencil_i18n::tr!("prefs.databases.the_sql_editor_s_font_family_empty"),
		&stencil_i18n::tr!("prefs.databases.monospace"),
		FONTS,
		|s| s.sqlite.editor_font.clone(),
		|s, v| s.sqlite.editor_font = v,
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.font_size"),
		&stencil_i18n::tr!("prefs.databases.the_size_of_the_sql_editor_s"),
		|s| i64::from(s.sqlite.editor_font_size),
		|s, v| s.sqlite.editor_font_size = font(v),
		font_steps(),
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.results_font_size"),
		&stencil_i18n::tr!("prefs.databases.the_size_of_query_messages_and_the"),
		|s| i64::from(s.sqlite.results_font_size),
		|s, v| s.sqlite.results_font_size = font(v),
		font_steps(),
	);
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.tab_size"),
		&stencil_i18n::tr!("prefs.databases.columns_per_tab_stop"),
		|s| i64::from(s.sqlite.tab_size),
		|s, v| s.sqlite.tab_size = u8::try_from(v).unwrap_or(4),
		Steps::new(1, 16, 1),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.indent_with_tabs"),
		&stencil_i18n::tr!("prefs.databases.tab_inserts_a_tab_off_it_inserts"),
		|s| s.sqlite.indent_tabs,
		|s, v| s.sqlite.indent_tabs = v,
	);
	let labels = Wrap::ALL.map(Wrap::localized_label);
	let wraps =
		std::array::from_fn::<_, { Wrap::ALL.len() }, _>(|i| (Wrap::ALL[i], labels[i].as_ref()));
	select(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.wrap_lines"),
		&stencil_i18n::tr!("prefs.databases.how_long_lines_in_the_sql_editor"),
		&wraps,
		|s| s.sqlite.wrap,
		|s, v| s.sqlite.wrap = v,
	);
	let labels = Quotes::ALL.map(quotes_label);
	let options = std::array::from_fn::<_, 3, _>(|i| (Quotes::ALL[i], labels[i].as_ref()));
	select(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.identifier_quotes"),
		&stencil_i18n::tr!("prefs.databases.how_generated_sql_quotes_table_and_column"),
		&options,
		|s| s.sqlite.quotes,
		|s, v| s.sqlite.quotes = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.code_completion"),
		&stencil_i18n::tr!("prefs.databases.the_editor_completes_keywords_tables_and_columns"),
		|s| s.sqlite.completion,
		|s, v| s.sqlite.completion = v,
	);
	segmented(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.keyword_case"),
		&stencil_i18n::tr!("prefs.databases.how_completion_writes_keywords"),
		&[
			(KeywordCase::Upper, &stencil_i18n::tr!("prefs.databases.select")),
			(KeywordCase::Lower, "select"),
		],
		|s| s.sqlite.keyword_case,
		|s, v| s.sqlite.keyword_case = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.error_indicators"),
		&stencil_i18n::tr!("prefs.databases.the_editor_marks_the_statement_that_failed"),
		|s| s.sqlite.error_indicators,
		|s, v| s.sqlite.error_indicators = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.side_by_side_results"),
		&stencil_i18n::tr!("prefs.databases.the_editor_and_its_results_sit_side"),
		|s| s.sqlite.horizontal_tiling,
		|s, v| s.sqlite.horizontal_tiling = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.close_buttons_on_tabs"),
		&stencil_i18n::tr!("prefs.databases.sql_tabs_show_a_close_button"),
		|s| s.sqlite.close_buttons,
		|s, v| s.sqlite.close_buttons = v,
	);
}

/// Extensions: the libraries every database loads, `REGEXP`, and
/// `load_extension()`.
fn extensions(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.databases.extensions"));
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.extensions"),
		&stencil_i18n::tr!("prefs.databases.libraries_loaded_into_every_database_opened"),
	);
	let paths = app.session.settings.sqlite.extensions.clone();
	let ui = &mut app.ui;
	kit::EditableList::add(ui, ctl, Icon::Plus, "Add…", |app: &mut Tern| {
		let dialog = OpenDialog {
			title: Some(stencil_i18n::tr!("prefs.databases.add_extensions").into_owned()),
			button: Some(stencil_i18n::tr!("prefs.databases.add").into_owned()),
			multiple: true,
			filters: vec![FileFilter {
				name:       stencil_i18n::tr!("prefs.databases.sqlite_extensions").into_owned(),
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
		&stencil_i18n::tr!("prefs.databases.no_extensions_databases_open_with_sqlite_s"),
	);
	ui.add_class(list.root, "pf-db-list");
	for (i, path) in paths.into_iter().enumerate() {
		let row = list.row(ui, "");
		ui!(ui, row => <i:puzzle/>);
		ui!(ui, row => <span title={path.clone()}>{path}</span>);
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
		&stencil_i18n::tr!("prefs.databases.disable_regexp"),
		&stencil_i18n::tr!("prefs.databases.databases_get_no_regexp_function_so_an"),
		|s| s.sqlite.disable_regex,
		|s, v| s.sqlite.disable_regex = v,
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.databases.allow_load_extension_from_sql"),
		&stencil_i18n::tr!("prefs.databases.sql_may_load_extension_libraries_itself_only"),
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
		<input class="pf-in pf-db-num" autocomplete="off" spellcheck="false"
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
fn colors(app: &mut Tern, sec: NodeId, (label, about): (&str, &str), fields: [ColorField; 2]) {
	let label = stencil_i18n::tr!(label);
	if super::super::phone::on(app) {
		let about = stencil_i18n::tr!(about);
		phone_colors(app, sec, &label, &about, fields);
		return;
	}
	let ctl = row(
		app,
		sec,
		&label,
		&stencil_i18n::tr!("prefs.databases.text_and_background_as_rrggbb_empty_keeps"),
	);
	stack(app, ctl);
	for ((get, set), what) in fields.into_iter().zip(color_parts()) {
		color(app, ctl, &color_label(&label, &what), &what, get, set);
	}
}

/// The phone's row for a cell kind's colors: a swatch of its text on its
/// background, its name, what it colors and the text's hex (else Theme);
/// a tap opens the editor under it (the `#rrggbb` fields).
fn phone_colors(app: &mut Tern, sec: NodeId, label: &str, about: &str, fields: [ColorField; 2]) {
	let group = stencil_i18n::tr!("prefs.databases.cell_type_colors", label = label);
	let ui = &mut app.ui;
	let r = ui!(ui, sec =>
		<div class="pf-db-crow" data-q={format!("{group} {about}").to_lowercase()}>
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
				<i ref=sw class="pf-db-big" aria-hidden="true">{stencil_i18n::tr!("prefs.databases.aa")}</i>
				<span class="tx">
					<span class="t">{label.to_owned()}</span>
					<span class="d">{about}</span>
				</span>
				<span ref=hex class="hex"/>
				<i:chev-r/>
			</button>
			<div ref=ed class="pf-db-ced" role="group" aria-label={group}/>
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
		let shown = f.or(b).map_or_else(
			|| stencil_i18n::tr!("prefs.databases.theme").into_owned(),
			|c| c.to_uppercase(),
		);
		ui.set_text(hex, &shown);
	};
	paint(app);
	let theme = stencil_i18n::tr!("prefs.databases.theme");
	for ((get, set), what) in fields.into_iter().zip(color_parts()) {
		let field = ui!(&mut app.ui, r.ed =>
			<label class="pf-db-cf"><span class="pf-db-cl">{what.as_ref()}</span></label>
		)
		.root;
		color(app, field, &color_label(label, &what), &theme, get, set);
	}
	app.ui
		.on(r.ed, EventKind::Input, move |app: &mut Tern, _: &mut Event| paint(app));
}

fn color_parts() -> [std::borrow::Cow<'static, str>; 2] {
	[
		stencil_i18n::tr!("prefs.databases.color_text"),
		stencil_i18n::tr!("prefs.databases.color_background"),
	]
}

fn color_label(label: &str, part: &str) -> String {
	stencil_i18n::tr!("prefs.databases.cell_color_label", label = label, part = part.to_lowercase())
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
			<input ref=input class="pf-in" placeholder={placeholder.to_owned()} autocomplete="off"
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
