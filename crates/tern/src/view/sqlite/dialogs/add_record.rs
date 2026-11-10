//! Add Record / Insert Values (DB4S `AddRecordDialog`): one row per column
//! of a table or view (name, type, value) and the `INSERT` it runs, live.
//!
//! Names carry what DB4S marks: a key for primary-key columns (a view's
//! pseudo primary key), a link for foreign keys, bold for `NOT NULL`; the
//! type and value say the rest in their tooltip (auto-increment, unique,
//! check, foreign key, default). A value is one of three things: left
//! blank, the column is left out of the `INSERT` so SQLite applies its
//! default (shown italic as the placeholder); typed text, written as a
//! number when it reads as one and the column has no TEXT affinity, else
//! as a string; or an explicit `NULL` (⌥⌫, or the row's ⋯ menu; typing
//! clears it). With every value blank it is `INSERT … DEFAULT VALUES`.
//! Generated columns can't be written and stay blank.
//!
//! Insert sets an undo point, runs the statement and closes; a failure
//! keeps the dialog open with SQLite's message. Restore Defaults (after a
//! confirmation when something was entered) blanks every value.
//!
//! World words (`sqlite dialogs …` while it is open) are `Verb`'s;
//! `restore` asks no confirmation.

#[cfg(not(target_arch = "wasm32"))]
use std::num::NonZero;

use stencil_db::sqlite::{
	ident::{self, ObjectId},
	ops::{Op, Reply},
	schema::{Affinity, Relation},
};
use stencil_kit::{Dialog, DialogHandle, DialogSize, Empty, EmptySize, MenuItem, Side, ToastLevel};
use stencil_system::{DialogResult, MessageBox, MessageKind};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, NodeId, PointerButton, Ui, ui};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::grammar::Grammar;

#[cfg(not(target_arch = "wasm32"))]
use super::Words;
use crate::view::{
	Tern,
	keymap::{self, sqlite::dialogs::Key as Chord},
	keys, menus,
};

/// What Add Record asked a native dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// Restore every value to its default?
	RestoreDefaults,
}

/// One column the record gets a value for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Column {
	/// Its name.
	name:          String,
	/// Its declared type.
	ty:            String,
	/// Its affinity (TEXT ones get every value quoted).
	affinity:      Option<Affinity>,
	/// The `DEFAULT` as written.
	default:       Option<String>,
	/// Part of the primary key (a view's pseudo primary key).
	pk:            bool,
	/// The single-column `INTEGER PRIMARY KEY` of a rowid table: SQLite
	/// numbers it.
	rowid_alias:   bool,
	/// The table's `AUTOINCREMENT` key.
	autoincrement: bool,
	/// What its foreign key references (DB4S `ForeignKeyClause::toString`).
	fk:            Option<String>,
	/// `NOT NULL`.
	not_null:      bool,
	/// Its own `UNIQUE`.
	unique:        bool,
	/// Its `CHECK` expression.
	check:         Option<String>,
	/// `GENERATED ALWAYS AS …`: never written.
	generated:     bool,
}

/// A column's value.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
	/// Blank: left out, SQLite applies the default.
	Default,
	/// An explicit `NULL`.
	Null,
	/// Text as entered (empty: an empty string, set from the menu).
	Text(String),
}

/// The open Add Record dialog.
pub(super) struct AddRecord {
	/// The kit dialog.
	pub(super) handle: DialogHandle,
	/// The table or view.
	table:             ObjectId,
	/// Whether it is a view.
	view:              bool,
	/// Its columns.
	columns:           Vec<Column>,
	/// Their values.
	entries:           Vec<Entry>,
	/// The value inputs.
	inputs:            Vec<NodeId>,
	/// The SQL preview.
	sql:               NodeId,
}

// Pure logic.

/// The columns of `relation` (DB4S `populateFields`); a view's primary key
/// is `pseudo_pk`.
fn columns(relation: Relation<'_>, pseudo_pk: &[String]) -> Vec<Column> {
	let table = match relation {
		Relation::Table(t) => Some(t),
		Relation::View(_) => None,
	};
	relation
		.fields()
		.iter()
		.map(|f| {
			let pk = match table {
				Some(t) => t.is_pk(&f.name),
				None => pseudo_pk.iter().any(|p| p.eq_ignore_ascii_case(&f.name)),
			};
			let rowid_alias = table.is_some_and(|t| {
				!t.without_rowid
					&& f.ty.eq_ignore_ascii_case("INTEGER")
					&& matches!(t.primary_key_columns(), [one] if one.is_column(&f.name))
			});
			Column {
				name: f.name.clone(),
				ty: f.ty.clone(),
				affinity: Some(f.affinity()),
				default: f.default_value().map(str::to_owned),
				pk,
				rowid_alias,
				autoincrement: table.is_some_and(|t| t.is_autoincrement(&f.name)),
				fk: table
					.and_then(|t| t.foreign_key_for(&f.name))
					.map(|fk| fk.target_sql()),
				not_null: f.is_not_null(),
				unique: f.is_unique(),
				check: f.check_expr().map(str::to_owned),
				generated: f.generated.is_some(),
			}
		})
		.collect()
}

/// Whether `text` reads as a number (Qt's `QString::toDouble`, which
/// DB4S asks: optional sign, digits, a point, an exponent; spaces around
/// it are fine; no `inf` or `nan`).
fn numeric(text: &str) -> bool {
	let t = text.trim();
	!t.is_empty()
		&& t
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
		&& t.parse::<f64>().is_ok_and(f64::is_finite)
}

/// `text` as the value of `column` (DB4S `updateSqlText`): bare when it is
/// numeric and the column has no TEXT affinity, else a string literal.
fn value_sql(text: &str, column: &Column) -> String {
	if numeric(text) && column.affinity != Some(Affinity::Text) {
		text.to_owned()
	} else {
		ident::string(text)
	}
}

/// The `INSERT` statement (DB4S `updateSqlText`): blank values are left
/// out so their defaults apply; none left: `DEFAULT VALUES`.
fn insert_sql(table: &ObjectId, columns: &[Column], entries: &[Entry]) -> String {
	let mut names = Vec::new();
	let mut values = Vec::new();
	for (column, entry) in columns.iter().zip(entries) {
		let value = match entry {
			_ if column.generated => continue,
			Entry::Default => continue,
			Entry::Null => String::from("NULL"),
			Entry::Text(text) => value_sql(text, column),
		};
		names.push(ident::quote(&column.name));
		values.push(value);
	}
	if names.is_empty() {
		format!("INSERT INTO {} DEFAULT VALUES;", table.qualified())
	} else {
		format!(
			"INSERT INTO {}\n({})\nVALUES ({});",
			table.qualified(),
			names.join(", "),
			values.join(", ")
		)
	}
}

/// The tooltip of a column's type and value (DB4S's lines, then the key
/// and `NOT NULL` it also marks).
fn tooltip(column: &Column) -> String {
	let mut lines = Vec::new();
	if column.pk {
		lines.push(String::from("Primary key"));
	}
	if column.autoincrement {
		lines.push(String::from("Auto-increment"));
	}
	if column.not_null {
		lines.push(String::from("Not null"));
	}
	if column.unique {
		lines.push(String::from("Unique constraint"));
	}
	if let Some(check) = &column.check {
		lines.push(format!("Check constraint · {check}"));
	}
	if let Some(fk) = &column.fk {
		lines.push(format!("Foreign key · {fk}"));
	}
	if let Some(default) = &column.default {
		lines.push(format!("Default value · {default}"));
	}
	if column.generated {
		lines.push(String::from("Generated: SQLite computes it"));
	}
	lines.join("\n")
}

/// What a blank value shows: the default it gets.
fn placeholder(column: &Column) -> String {
	if column.generated {
		String::from("generated")
	} else if let Some(d) = &column.default {
		d.clone()
	} else if column.rowid_alias {
		String::from("auto")
	} else {
		String::from("NULL")
	}
}

// Opening.

/// Opens Add Record on table or view `table`.
pub(super) fn open(app: &mut Tern, id: u64, table: &ObjectId) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	if !view.writable() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"The database is read-only",
			"Records can't be added.",
		);
		return;
	}
	let schema = std::sync::Arc::clone(&view.schema);
	let Some(relation) = schema.relation(table) else {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "No such table", &table.to_string());
		return;
	};
	let is_view = matches!(relation, Relation::View(_));
	let pseudo_pk: Vec<String> = if is_view {
		super::block(app, id)
			.and_then(|b| b.project.settings(table))
			.map_or_default(|s| {
				s.unlock_view_pk
					.split(',')
					.filter(|c| !c.is_empty())
					.map(str::to_owned)
					.collect()
			})
	} else {
		Vec::new()
	};
	let cols = columns(relation, &pseudo_pk);
	let n = cols.len();
	let dialog = Dialog::<Tern>::new("Add record")
		.subtitle(format!(
			"Into {}{table} · {n} column{}",
			if is_view { "view " } else { "" },
			if n == 1 { "" } else { "s" }
		))
		.icon(Icon::Plus)
		.size(DialogSize::Lg)
		.primary("Insert", move |app: &mut Tern| accept(app, id))
		.button_titled(
			"Restore defaults",
			"Blank every value so each column gets its default",
			Side::Lead,
			move |app: &mut Tern| ask_restore(app, id),
		);
	let Some(handle) = super::open_dialog(app, id, dialog) else {
		return;
	};
	let (inputs, sql) = mount(&mut app.ui, handle, id, &cols);
	let d = AddRecord {
		handle,
		table: table.clone(),
		view: is_view,
		entries: vec![Entry::Default; n],
		columns: cols,
		inputs,
		sql,
	};
	super::put(app, id, super::Open::Record(Box::new(d)));
	super::with::<AddRecord, _>(app, id, |ui, d| {
		for row in 0..d.columns.len() {
			paint_row(ui, d, row);
		}
		paint_sql(ui, d);
	});
	handle.focus_first(&mut app.ui);
	app.render();
}

/// Mounts the column rows, the legend and the SQL preview; the value
/// inputs and the preview.
fn mount(
	ui: &mut Ui<Tern>,
	handle: DialogHandle,
	id: u64,
	columns: &[Column],
) -> (Vec<NodeId>, NodeId) {
	ui.add_class(handle.card, "sq-ar");
	let r = ui!(ui, handle.body =>
		<div class="sq-lt sq-ar-list" role="grid" aria-label="Values"
			style="--sq-cols:minmax(130px,.9fr) minmax(64px,.55fr) minmax(0,1.7fr) 28px">
			<div class="sq-lt-head" role="row">
				<span role="columnheader">"Column"</span>
				<span role="columnheader">"Type"</span>
				<span role="columnheader">"Value"</span>
				<span/>
			</div>
		</div>
	);
	if columns.is_empty() {
		Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body("No columns: the record gets SQLite's defaults."),
			ui,
			r.root,
		);
	}
	let caps = keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(
		keymap::SqliteChord::Dialogs(Chord::SetNull),
	)));
	let mut inputs = Vec::with_capacity(columns.len());
	for (i, column) in columns.iter().enumerate() {
		let row = ui!(ui, r.root =>
			<div class="sq-lt-row sq-ar-row" role="row">
				<span ref=name class="sq-ar-name" role="rowheader"/>
				<span ref=ty class="sq-ar-type mono">{column.ty.clone()}</span>
				<input ref=value class="sq-in mono sq-ar-v" spellcheck="false" autocomplete="off"
					aria-label={format!("Value of {}", column.name)}
					on:input={move |app: &mut Tern, ev: &mut Event| {
						let text = app.ui.input_value(ev.current).to_owned();
						let entry = if text.is_empty() { Entry::Default } else { Entry::Text(text) };
						set_entry(app, id, i, entry, false);
					}}
					on:keydown={move |app: &mut Tern, ev: &mut Event| {
						if is_set_null(ev) {
							ev.prevent();
							ev.stop();
							set_entry(app, id, i, Entry::Null, true);
						}
					}}
					on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
						let secondary = ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
						if secondary {
							ev.prevent();
							ev.stop();
							row_menu(app, id, i, None, ev.x, ev.y);
						}
					}}/>
				<button ref=more class="icon-btn sq-ar-more" aria-label={format!("Value options for {}", column.name)}
					title="Value options"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						let b = app.ui.rect(ev.current);
						row_menu(app, id, i, Some(ev.current), b.x, b.y + b.h + 4.0);
					}}><i:more/></button>
			</div>
		);
		let icon = if column.pk {
			Some(Icon::Key)
		} else if column.fk.is_some() {
			Some(Icon::Link)
		} else {
			None
		};
		let mark = ui!(ui, row.name => <span class="sq-ar-ic"/>);
		if let Some(icon) = icon {
			let svg = Component::<Tern>::mount(icon, ui, mark.root);
			ui.set_attr(svg.root, "aria-hidden", "true");
			ui.add_class(mark.root, if column.pk { "pk" } else { "fk" });
		}
		ui!(ui, row.name => <span class="sq-ar-n">{column.name.clone()}</span>);
		ui.toggle_class(row.name, "nn", column.not_null);
		let tip = tooltip(column);
		if tip.is_empty() {
			ui.set_attr(row.value, "title", format!("Set NULL  {caps}"));
		} else {
			ui.set_attr(row.ty, "title", tip.clone());
			ui.set_attr(row.value, "title", format!("{tip}\nSet NULL  {caps}"));
			ui.set_attr(row.name, "title", tip);
		}
		if column.generated {
			ui.set_attr(row.value, "disabled", true);
			ui.set_attr(row.more, "disabled", true);
			ui.add_class(row.root, "gen");
		}
		inputs.push(row.value);
	}
	let legend = ui!(ui, handle.body =>
		<div class="sq-ar-legend" aria-hidden="true">
			<span class="pk"><i:key/>"Primary key"</span>
			<span class="fk"><i:link/>"Foreign key"</span>
			<span class="nn">"Bold: not null"</span>
			<span class="df">"Italic: blank, gets its default"</span>
			<span class="sp"/>
			<span>"Set NULL"<span ref=kbd class="kbd"/></span>
		</div>
	);
	ui.set_text(legend.kbd, &caps);
	if caps.is_empty() {
		ui.set_attr(legend.kbd, "hidden", "");
	}
	let s = ui!(ui, handle.body =>
		<div class="sq-ar-foot">
			<div class="sq-sql-label">"SQL"</div>
			<pre ref=sql class="sq-sql" aria-label="SQL to run"/>
		</div>
	);
	(inputs, s.sql)
}

// Painting.

/// Shows row `row`'s value: its text, or the placeholder of a blank or
/// `NULL` value.
fn paint_row(ui: &mut Ui<Tern>, d: &AddRecord, row: usize) {
	let (Some(column), Some(entry), Some(&input)) =
		(d.columns.get(row), d.entries.get(row), d.inputs.get(row))
	else {
		return;
	};
	let text = match entry {
		Entry::Text(t) => t.as_str(),
		Entry::Default | Entry::Null => "",
	};
	if ui.input_value(input) != text {
		ui.set_input_value(input, text);
	}
	let hint = match entry {
		Entry::Default => placeholder(column),
		Entry::Null => String::from("NULL"),
		Entry::Text(t) if t.is_empty() => String::from("empty string"),
		Entry::Text(_) => String::new(),
	};
	ui.set_attr(input, "placeholder", hint);
	ui.toggle_class(input, "dflt", *entry == Entry::Default);
	ui.toggle_class(input, "null", *entry == Entry::Null);
	ui.toggle_class(input, "empty", *entry == Entry::Text(String::new()));
}

/// Shows the `INSERT`.
fn paint_sql(ui: &mut Ui<Tern>, d: &AddRecord) {
	ui.set_text(d.sql, &insert_sql(&d.table, &d.columns, &d.entries));
}

/// Sets row `row`'s value; `show` puts it into the field too (not while
/// typing in it).
fn set_entry(app: &mut Tern, id: u64, row: usize, entry: Entry, show: bool) {
	super::with::<AddRecord, _>(app, id, |ui, d| {
		if d.columns.get(row).is_none_or(|c| c.generated) {
			return;
		}
		d.entries[row] = entry;
		if show {
			paint_row(ui, d, row);
		} else if let (Some(column), Some(&input)) = (d.columns.get(row), d.inputs.get(row)) {
			// Typing: only the marks and the placeholder change.
			let blank = d.entries[row] == Entry::Default;
			ui.toggle_class(input, "dflt", blank);
			ui.toggle_class(input, "null", false);
			ui.toggle_class(input, "empty", false);
			ui.set_attr(
				input,
				"placeholder",
				if blank {
					placeholder(column)
				} else {
					String::new()
				},
			);
		}
		paint_sql(ui, d);
	});
	app.render();
}

/// The row's ⋯ menu (and the value's context menu): Set to NULL, an
/// empty string, back to the default. The ⋯ button (`invoker`) toggles it.
fn row_menu(app: &mut Tern, id: u64, row: usize, invoker: Option<NodeId>, x: f32, y: f32) {
	let Some(d) = super::get::<AddRecord>(app, id) else {
		return;
	};
	let (Some(column), Some(entry)) = (d.columns.get(row), d.entries.get(row)) else {
		return;
	};
	if column.generated {
		return;
	}
	let caps =
		keymap::shown_caps(&keymap::Action::Sqlite(keymap::SqliteChord::Dialogs(Chord::SetNull)));
	let default = match &column.default {
		Some(v) => format!("Use the default ({v})"),
		None => String::from("Leave blank (default)"),
	};
	let mut null = MenuItem::new("Set to NULL")
		.disabled(*entry == Entry::Null)
		.on_click(move |app: &mut Tern| set_entry(app, id, row, Entry::Null, true));
	if !caps.is_empty() {
		null = null.sub(crate::view::menus::chord(&caps));
	}
	let items = vec![
		null,
		MenuItem::new("Empty string")
			.disabled(*entry == Entry::Text(String::new()))
			.on_click(move |app: &mut Tern| set_entry(app, id, row, Entry::Text(String::new()), true)),
		MenuItem::new(default)
			.disabled(*entry == Entry::Default)
			.on_click(move |app: &mut Tern| set_entry(app, id, row, Entry::Default, true)),
	];
	match invoker {
		Some(invoker) => {
			menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			menus::open_at(app, x, y, items);
		},
	}
}

// Keys, accept, restore.

/// Whether key event `ev` is bound to Set NULL (⌥⌫ by default). Text
/// fields keep keys without ⌘ or ⌃ from the app's keymap, so the value
/// inputs look the chord up themselves (rebinding it still applies).
fn is_set_null(ev: &Event) -> bool {
	let Some(press) = ev.key_press() else {
		return false;
	};
	keys::binds(&press, &keymap::Action::Sqlite(keymap::SqliteChord::Dialogs(Chord::SetNull)))
}

/// The focused value input's row, if one is focused.
fn focused_row(app: &Tern, id: u64) -> Option<usize> {
	let focused = app.ui.focused()?;
	super::get::<AddRecord>(app, id)?
		.inputs
		.iter()
		.position(|&n| n == focused)
}

/// Whether focus is in one of the value inputs (Set NULL ⌥⌫ applies).
pub(super) fn value_focused(app: &Tern, id: u64) -> bool {
	focused_row(app, id).is_some()
}

/// Set NULL ⌥⌫ on the focused value (DB4S `NullLineEdit`'s Alt+Del).
pub(super) fn set_null_focused(app: &mut Tern, id: u64) {
	if let Some(row) = focused_row(app, id) {
		set_entry(app, id, row, Entry::Null, true);
	}
}

/// Insert: sets an undo point and runs the `INSERT` (DB4S `accept`).
pub(super) fn accept(app: &mut Tern, id: u64) {
	let Some(d) = super::get::<AddRecord>(app, id) else {
		return;
	};
	let sql = insert_sql(&d.table, &d.columns, &d.entries);
	let table = d.table.to_string();
	let handle = d.handle;
	super::error(app, id, None);
	handle.set_busy(&mut app.ui, true);
	super::query(app, id, Op::Insert { sql }, move |app: &mut Tern, id: u64, reply: Reply| {
		let failed = match reply {
			Reply::Landed(landed) => landed.result.err(),
			other => Some(format!("unexpected reply: {other:?}")),
		};
		match failed {
			None => {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Success,
					&format!("Inserted a record into {table}"),
					"",
				);
				super::close(app, id);
				super::refresh(app, id);
			},
			Some(e) => super::error(app, id, Some(&format!("Error adding record: {e}"))),
		}
	});
	app.render();
}

/// Restore Defaults: asks first when something was entered (DB4S always
/// asks; with nothing entered there is nothing to lose).
fn ask_restore(app: &mut Tern, id: u64) {
	let Some(d) = super::get::<AddRecord>(app, id) else {
		return;
	};
	if d.entries.iter().all(|e| *e == Entry::Default) {
		return;
	}
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Restore defaults")),
		message:  String::from(
			"Are you sure you want to restore all the entered values to their defaults?",
		),
		detail:   Some(String::from(
			"Every value goes back to blank, so each column gets its default.",
		)),
		buttons:  vec![String::from("Restore Defaults"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	super::ask_message(app, id, message, super::Asked::Record(Asked::RestoreDefaults));
}

/// Blanks every value (DB4S `populateFields` again).
fn restore(ui: &mut Ui<Tern>, d: &mut AddRecord) {
	d.entries.fill(Entry::Default);
	for row in 0..d.columns.len() {
		paint_row(ui, d, row);
	}
	paint_sql(ui, d);
}

/// A native dialog Add Record opened was answered.
pub(super) fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	match asked {
		Asked::RestoreDefaults => {
			if matches!(result, DialogResult::Message { button: 0, .. }) {
				super::with::<AddRecord, _>(app, id, restore);
				app.render();
			}
		},
	}
}

// World commands and state.

/// A `sqlite dialogs …` verb for the open dialog (module docs).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn command(app: &mut Tern, id: u64, words: &Words) -> Result<(), String> {
	let verb: Verb = words.read()?;
	let d = super::get::<AddRecord>(app, id).ok_or_else(|| String::from("Add Record isn't open"))?;
	let (row, entry) = match verb {
		Verb::Restore => {
			super::with::<AddRecord, _>(app, id, restore);
			return Ok(());
		},
		Verb::Value(row, text) if text.is_empty() => (row, Entry::Default),
		Verb::Value(row, text) => (row, Entry::Text(text)),
		Verb::Null(row) => (row, Entry::Null),
		Verb::Empty(row) => (row, Entry::Text(String::new())),
		Verb::Default(row) => (row, Entry::Default),
	};
	let row = super::row(row, d.columns.len())?;
	if d.columns[row].generated {
		return Err(format!("{} is a generated column", d.columns[row].name));
	}
	set_entry(app, id, row, entry, true);
	Ok(())
}

/// The dialog's world words: the words after `sqlite dialogs` while it is
/// open. Fields are numbered from 1.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum Verb {
	/// Sets every field back to its default entry.
	#[op("restore")]
	Restore,
	/// Types a field's value (the rest of the line; none: its default).
	#[op("value {row} {text...}")]
	Value(NonZero<usize>, String),
	/// Sets a field to NULL.
	#[op("null {row}")]
	Null(NonZero<usize>),
	/// Sets a field to the empty text.
	#[op("empty {row}")]
	Empty(NonZero<usize>),
	/// Leaves a field to its default.
	#[op("default {row}")]
	Default(NonZero<usize>),
}

/// What `state.sqlite_blocks.blocks[].dialogs.dialog` shows of it.
pub(super) fn state(d: &AddRecord) -> serde_json::Value {
	let fields: Vec<serde_json::Value> = d
		.columns
		.iter()
		.zip(&d.entries)
		.map(|(c, e)| {
			let (entry, value) = match e {
				Entry::Default => ("default", None),
				Entry::Null => ("null", None),
				Entry::Text(t) => ("text", Some(t.as_str())),
			};
			serde_json::json!({
				"name": c.name,
				"type": c.ty,
				"entry": entry,
				"value": value,
				"null": *e == Entry::Null,
				"default": c.default,
				"pk": c.pk,
				"fk": c.fk,
				"not_null": c.not_null,
				"generated": c.generated,
			})
		})
		.collect();
	serde_json::json!({
		"table": d.table.to_string(),
		"view": d.view,
		"fields": fields,
		"sql": insert_sql(&d.table, &d.columns, &d.entries),
	})
}

#[cfg(test)]
mod tests {
	use stencil_db::sqlite::{ident::ObjectId, schema::Affinity};

	use super::{Column, Entry, insert_sql, numeric};

	/// A column `name` of type `ty`.
	fn col(name: &str, ty: &str) -> Column {
		Column {
			name: name.to_owned(),
			ty: ty.to_owned(),
			affinity: Some(Affinity::of(ty)),
			..Column::default()
		}
	}

	#[test]
	fn insert_preview_quotes_by_affinity_and_leaves_blanks_out() {
		let t = ObjectId::main("genres");
		let cols = [
			col("id", "INTEGER"),
			col("name", "TEXT"),
			col("rate", "REAL"),
			col("code", "VARCHAR(5)"),
			col("x", ""),
		];
		let entries = [
			Entry::Text(String::from("7")),
			Entry::Text(String::from("42")),
			Entry::Text(String::from("1e3")),
			Entry::Text(String::from("it's")),
			Entry::Default,
		];
		assert_eq!(
			insert_sql(&t, &cols, &entries),
			"INSERT INTO \"main\".\"genres\"\n(\"id\", \"name\", \"rate\", \"code\")\nVALUES (7, \
			 '42', 1e3, 'it''s');"
		);
		// Not numbers: inf/nan, hex, empty strings; a NULL is a literal.
		let entries = [
			Entry::Text(String::from("inf")),
			Entry::Null,
			Entry::Text(String::from("0x1F")),
			Entry::Text(String::new()),
			Entry::Text(String::from(" -2.5 ")),
		];
		assert_eq!(
			insert_sql(&t, &cols, &entries),
			"INSERT INTO \"main\".\"genres\"\n(\"id\", \"name\", \"rate\", \"code\", \"x\")\nVALUES \
			 ('inf', NULL, '0x1F', '',  -2.5 );"
		);
	}

	#[test]
	fn insert_preview_with_nothing_entered_uses_default_values() {
		let t = ObjectId::new("aux", "t");
		let mut generated = col("g", "INTEGER");
		generated.generated = true;
		let cols = [col("a", "TEXT"), generated];
		assert_eq!(
			insert_sql(&t, &cols, &[Entry::Default, Entry::Default]),
			"INSERT INTO \"aux\".\"t\" DEFAULT VALUES;"
		);
		// Generated columns are never written.
		assert_eq!(
			insert_sql(&t, &cols, &[Entry::Default, Entry::Text(String::from("1"))]),
			"INSERT INTO \"aux\".\"t\" DEFAULT VALUES;"
		);
		assert_eq!(insert_sql(&t, &[], &[]), "INSERT INTO \"aux\".\"t\" DEFAULT VALUES;");
	}

	#[test]
	fn numbers_read_like_qt_to_double() {
		for yes in ["0", "-1", "+3.5", ".5", "5.", "1E-3", " 12 "] {
			assert!(numeric(yes), "{yes}");
		}
		for no in ["", "1,5", "nan", "infinity", "1e", "--1", "12abc", "0x10"] {
			assert!(!numeric(no), "{no}");
		}
	}
}
