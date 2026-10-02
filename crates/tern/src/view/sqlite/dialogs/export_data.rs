//! Export data as CSV / JSON (DB4S `ExportDataDialog`): tables and views
//! of every schema, or one query's result (Browse's filtered view,
//! Execute's results), written by `stencil_sqlite::export`.
//!
//! The tables are a checkable list (main's first, then each attached
//! schema's, each sorted; a tri-state head selects all or none) beside
//! the format's options: CSV's header line, field separator, quote
//! character and line break (each with DB4S's presets and an Other
//! field), JSON's pretty printing. One table or a query asks where to
//! save the file (`<name>.csv|.json` proposed); several ask for a folder
//! and each goes to `<folder>/<name>.<ext>`. The export runs as the
//! block's job (progress strip, Stop); the options are remembered
//! (`DialogMemory.export_*`, `json_pretty`) once it starts.
//!
//! World words (`sqlite dialogs …` while it is open): `select NAME on|off`
//! (`aux.t` outside main), `all`, `none`, `header on|off`, `separator
//! ,|;|tab|"|"|other [C]`, `quote "|'|none|other [C]`, `newline
//! crlf|lf|other [TEXT]` (`\r`, `\n`, `\t` escapes in quotes), `pretty
//! on|off`; `accept PATH` exports to PATH (the folder when several
//! tables are selected) without asking.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_icons::Icon;
use stencil_kit::{
	CheckState, Checkbox, CheckboxHandle, Dialog, DialogHandle, DialogSize, FieldHandle, Select,
	SelectHandle, SelectOption, TextField, ToastLevel, form, toast_level,
};
use stencil_sqlite::{
	Error, Value,
	csv::{CsvOptions, Progress},
	export::{self, DataFormat, TableExport},
	ident::ObjectId,
	schema::Schema,
};
use stencil_ui::{Component, NodeId, Ui, ui};
use stencil_window::{DialogResult, FileFilter, OpenDialog, Pick, SaveDialog};

use super::{Kind, Open};
use crate::{settings::sqlite::DialogMemory, view::Tern};

/// CSV or JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataKind {
	/// Comma-separated values (DB4S `ExportFormatCsv`).
	Csv,
	/// An array of objects (DB4S `ExportFormatJson`).
	Json,
}

impl DataKind {
	/// Its name in `state`.
	const fn code(self) -> &'static str {
		match self {
			Self::Csv => "csv",
			Self::Json => "json",
		}
	}

	/// The default file extension, with its dot.
	const fn extension(self) -> &'static str {
		match self {
			Self::Csv => ".csv",
			Self::Json => ".json",
		}
	}
}

/// What is exported: tables and views (preselected; empty: the browsed
/// table, else the first), or a query's result under a suggested name.
pub(super) enum Source {
	/// Tables and views to preselect.
	Tables(Vec<ObjectId>),
	/// A query and the file name it suggests (without extension).
	Query {
		/// The `SELECT`.
		sql:  String,
		/// The suggested file name.
		name: String,
	},
	/// Rows already fetched (Execute's `RETURNING` results, which running
	/// again would change the data), written as they are.
	Rows {
		/// The columns' names.
		columns: Vec<String>,
		/// The rows.
		rows:    Vec<Vec<Value>>,
		/// The suggested file name.
		name:    String,
	},
}

/// One result exported as is: a query run again, or rows held.
#[derive(Clone)]
enum Given {
	/// The `SELECT` to run.
	Sql(String),
	/// The columns' names and the rows.
	Rows(Arc<(Vec<String>, Vec<Vec<Value>>)>),
}

// The options as the dialog holds them.

/// DB4S's Field separator presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sep {
	/// `,`.
	Comma,
	/// `;`.
	Semicolon,
	/// A tab.
	Tab,
	/// `|`.
	Pipe,
	/// The Other field's first character (none while empty).
	Other,
}

impl Sep {
	/// The preset's character (`None` for Other).
	const fn char(self) -> Option<char> {
		match self {
			Self::Comma => Some(','),
			Self::Semicolon => Some(';'),
			Self::Tab => Some('\t'),
			Self::Pipe => Some('|'),
			Self::Other => None,
		}
	}

	/// Its name in `state` and world words.
	const fn code(self) -> &'static str {
		match self {
			Self::Comma => "comma",
			Self::Semicolon => "semicolon",
			Self::Tab => "tab",
			Self::Pipe => "pipe",
			Self::Other => "other",
		}
	}

	/// The Select's choices.
	fn options() -> Vec<SelectOption<Self>> {
		vec![
			SelectOption::new(Self::Comma, "Comma").detail(","),
			SelectOption::new(Self::Semicolon, "Semicolon").detail(";"),
			SelectOption::new(Self::Tab, "Tab").detail("\\t"),
			SelectOption::new(Self::Pipe, "Pipe").detail("|"),
			SelectOption::new(Self::Other, "Other"),
		]
	}
}

/// DB4S's Quote character presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Quote {
	/// `"`.
	Double,
	/// `'`.
	Single,
	/// No quoting.
	None,
	/// The Other field's first character (none while empty).
	Other,
}

impl Quote {
	/// Its name in `state` and world words.
	const fn code(self) -> &'static str {
		match self {
			Self::Double => "double",
			Self::Single => "single",
			Self::None => "none",
			Self::Other => "other",
		}
	}

	/// The Select's choices.
	fn options() -> Vec<SelectOption<Self>> {
		vec![
			SelectOption::new(Self::Double, "Double quote").detail("\""),
			SelectOption::new(Self::Single, "Single quote").detail("'"),
			SelectOption::new(Self::None, "None"),
			SelectOption::new(Self::Other, "Other"),
		]
	}
}

/// DB4S's New line characters presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Newline {
	/// `\r\n`.
	Crlf,
	/// `\n`.
	Lf,
	/// The Other field's text, as typed.
	Other,
}

impl Newline {
	/// Its name in `state` and world words.
	const fn code(self) -> &'static str {
		match self {
			Self::Crlf => "crlf",
			Self::Lf => "lf",
			Self::Other => "other",
		}
	}

	/// The Select's choices.
	fn options() -> Vec<SelectOption<Self>> {
		vec![
			SelectOption::new(Self::Crlf, "Windows: CR+LF").detail("\\r\\n"),
			SelectOption::new(Self::Lf, "Unix: LF").detail("\\n"),
			SelectOption::new(Self::Other, "Other"),
		]
	}
}

/// The CSV options as chosen: each preset with its Other text (kept
/// while another preset is chosen, as DB4S's fields are).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CsvChoices {
	/// Column names in the first line.
	pub(super) header:        bool,
	/// The field separator preset.
	pub(super) sep:           Sep,
	/// The Other separator's text.
	pub(super) sep_other:     String,
	/// The quote preset.
	pub(super) quote:         Quote,
	/// The Other quote's text.
	pub(super) quote_other:   String,
	/// The line break preset.
	pub(super) newline:       Newline,
	/// The Other line break's text.
	pub(super) newline_other: String,
}

impl CsvChoices {
	/// The choices DB4S's `setSeparatorChar`/`setQuoteChar`/
	/// `setNewLineString` show for the remembered options: a preset when
	/// the value is one, else Other holding it.
	pub(super) fn remembered(memory: &DialogMemory) -> Self {
		let (sep, sep_other) = match memory.export_separator {
			Some(',') => (Sep::Comma, String::new()),
			Some(';') => (Sep::Semicolon, String::new()),
			Some('\t') => (Sep::Tab, String::new()),
			Some('|') => (Sep::Pipe, String::new()),
			Some(c) => (Sep::Other, c.to_string()),
			None => (Sep::Other, String::new()),
		};
		let (quote, quote_other) = match memory.export_quote {
			Some('"') => (Quote::Double, String::new()),
			Some('\'') => (Quote::Single, String::new()),
			Some(c) => (Quote::Other, c.to_string()),
			None => (Quote::None, String::new()),
		};
		let (newline, newline_other) = match memory.export_newline.as_str() {
			"\r\n" => (Newline::Crlf, String::new()),
			"\n" => (Newline::Lf, String::new()),
			other => (Newline::Other, other.to_owned()),
		};
		Self {
			header: memory.export_header,
			sep,
			sep_other,
			quote,
			quote_other,
			newline,
			newline_other,
		}
	}

	/// The separator written (DB4S `currentSeparatorChar`: Other's first
	/// character, none while it is empty).
	pub(super) fn separator(&self) -> Option<char> {
		match self.sep {
			Sep::Other => self.sep_other.chars().next(),
			preset => preset.char(),
		}
	}

	/// The quote written (DB4S `currentQuoteChar`).
	pub(super) fn quote_char(&self) -> Option<char> {
		match self.quote {
			Quote::Double => Some('"'),
			Quote::Single => Some('\''),
			Quote::None => None,
			Quote::Other => self.quote_other.chars().next(),
		}
	}

	/// The line break written (DB4S `currentNewLineString`).
	pub(super) fn line_break(&self) -> String {
		match self.newline {
			Newline::Crlf => String::from("\r\n"),
			Newline::Lf => String::from("\n"),
			Newline::Other => self.newline_other.clone(),
		}
	}

	/// The engine's options.
	pub(super) fn options(&self) -> CsvOptions {
		CsvOptions {
			header:    self.header,
			separator: self.separator(),
			quote:     self.quote_char(),
			newline:   self.line_break(),
		}
	}

	/// Writes them to the dialogs' memory (DB4S `exportcsv/*`).
	pub(super) fn remember(&self, memory: &mut DialogMemory) {
		memory.export_header = self.header;
		memory.export_separator = self.separator();
		memory.export_quote = self.quote_char();
		memory.export_newline = self.line_break();
	}
}

/// The engine's format for `kind` with the options chosen.
pub(super) fn format(kind: DataKind, csv: &CsvChoices, pretty: bool) -> DataFormat {
	match kind {
		DataKind::Csv => DataFormat::Csv(csv.options()),
		DataKind::Json => DataFormat::Json { pretty },
	}
}

/// Each table's file in `dir` (DB4S: `<dir>/<display name>.<ext>`).
pub(super) fn files(
	dir: &Path,
	tables: &[ObjectId],
	format: &DataFormat,
) -> Vec<(ObjectId, PathBuf)> {
	tables
		.iter()
		.map(|t| (t.clone(), dir.join(export::file_name(t, format))))
		.collect()
}

/// `n rows` (`1 row`).
pub(super) fn rows_text(n: u64) -> String {
	if n == 1 {
		String::from("1 row")
	} else {
		format!("{n} rows")
	}
}

/// What held rows show where a query would: their count and columns.
fn held_text(columns: &[String], rows: usize) -> String {
	format!(
		"{rows} row{} as fetched · {}",
		if rows == 1 { "" } else { "s" },
		columns.join(", ")
	)
}

/// The destination line under the options for `names` (the files the
/// export writes).
fn destination(names: &[String]) -> String {
	match names {
		[] => String::from("Select at least one table to export."),
		[one] => format!("Saves {one} where you choose."),
		[a, b] => format!("Saves {a} and {b} into the folder you choose."),
		[a, b, rest @ ..] => {
			format!("Saves {a}, {b} and {} more into the folder you choose.", rest.len())
		},
	}
}

// The table list both exports share.

/// One table or view in a [`Picker`].
struct Entry {
	/// The object.
	oid:      ObjectId,
	/// A view (else a table).
	view:     bool,
	/// Checked.
	selected: bool,
	/// Its checkbox.
	check:    CheckboxHandle,
}

/// The checkable list of tables an export starts from (DB4S's
/// `listTables` with Select All / Deselect All, here a tri-state head).
pub(super) struct Picker {
	/// The head's select-all checkbox.
	all:     CheckboxHandle,
	/// The `n of m` count.
	count:   NodeId,
	/// The rows' container.
	list:    NodeId,
	/// Shown while there is nothing to pick.
	empty:   &'static str,
	/// The rows.
	entries: Vec<Entry>,
}

/// A dialog holding a [`Picker`]: the picker's rows reach it through
/// [`super::with`].
pub(super) trait Picks: Kind {
	/// The kit dialog.
	fn handle(&self) -> DialogHandle;
	/// Its picker.
	fn picker(&mut self) -> Option<&mut Picker>;
	/// The selection changed: counts, previews and file names follow.
	fn picked(ui: &mut Ui<Tern>, d: &mut Self);
}

/// Runs `f` on block `id`'s picker of dialog `D`, then `D::picked`.
fn pick<D: Picks>(app: &mut Tern, id: u64, f: impl FnOnce(&mut Ui<Tern>, &mut Picker)) {
	super::with::<D, _>(app, id, |ui, d| {
		if let Some(p) = d.picker() {
			f(ui, p);
		}
		d.handle().set_error(ui, None);
		D::picked(ui, d);
	});
	app.render();
}

impl Picker {
	/// Mounts the list into `parent` (`label` names it) with `items`
	/// (object, whether a view), those `selected` checked.
	pub(super) fn mount<D: Picks>(
		ui: &mut Ui<Tern>,
		parent: NodeId,
		id: u64,
		label: &str,
		items: Vec<(ObjectId, bool)>,
		selected: &dyn Fn(&ObjectId) -> bool,
		empty: &'static str,
	) -> Self {
		let r = ui!(ui, parent =>
			<div class="sq-ex-pick">
				<div ref=head class="sq-ex-pick-head"><span ref=count class="sq-ex-pick-n mono"/></div>
				<div ref=list class="sq-ex-pick-list" role="group" aria-label={label.to_owned()}/>
			</div>
		);
		let all = Component::mount(
			Checkbox::<Tern>::default()
				.label(label)
				.title("Select all or none")
				.on_change(move |app: &mut Tern, on| pick::<D>(app, id, |ui, p| p.set_all(ui, on))),
			ui,
			r.head,
		);
		ui.insert_before(r.head, all.root, Some(r.count));
		let mut picker = Self { all, count: r.count, list: r.list, empty, entries: Vec::new() };
		picker.fill::<D>(ui, id, items, selected);
		picker
	}

	/// Rebuilds the rows for `items`, `selected` checked.
	fn fill<D: Picks>(
		&mut self,
		ui: &mut Ui<Tern>,
		id: u64,
		items: Vec<(ObjectId, bool)>,
		selected: &dyn Fn(&ObjectId) -> bool,
	) {
		ui.clear_children(self.list);
		self.entries.clear();
		if items.is_empty() {
			ui!(ui, self.list => <div class="sq-lt-empty">{self.empty}</div>);
		}
		for (i, (oid, view)) in items.into_iter().enumerate() {
			let on = selected(&oid);
			let row = ui!(ui, self.list => <div class="sq-ex-it"/>);
			ui.set_style_prop(row.root, "--i", &i.min(12).to_string());
			let name = oid.to_string();
			let target = oid.clone();
			let check = Component::mount(
				Checkbox::<Tern>::default()
					.label(name)
					.checked(on)
					.on_change(move |app: &mut Tern, on| {
						pick::<D>(app, id, |ui, p| {
							p.set(ui, &target, on);
						});
					}),
				ui,
				row.root,
			);
			let kind = ui!(ui, row.root => <span class="k" aria-hidden="true"/>);
			Component::<Tern>::mount(if view { Icon::Eye } else { Icon::Grid }, ui, kind.root);
			if view {
				ui.append_text(kind.root, "view");
			}
			self.entries.push(Entry { oid, view, selected: on, check });
		}
		self.show_head(ui);
	}

	/// Re-lists `items` after the schema changed, keeping what stayed
	/// checked.
	pub(super) fn relist<D: Picks>(
		&mut self,
		ui: &mut Ui<Tern>,
		id: u64,
		items: Vec<(ObjectId, bool)>,
	) {
		let kept: Vec<ObjectId> = self.selected();
		self.fill::<D>(ui, id, items, &|o| kept.contains(o));
	}

	/// The head's state and count.
	fn show_head(&self, ui: &mut Ui<Tern>) {
		let n = self.entries.iter().filter(|e| e.selected).count();
		let all = self.entries.len();
		let state = if n == 0 {
			CheckState::Off
		} else if n == all {
			CheckState::On
		} else {
			CheckState::Mixed
		};
		self.all.set_state(ui, state);
		self.all.set_disabled(ui, all == 0);
		ui.set_text(self.count, &format!("{n} of {all}"));
	}

	/// Checks or unchecks `oid`; false when it isn't listed.
	pub(super) fn set(&mut self, ui: &mut Ui<Tern>, oid: &ObjectId, on: bool) -> bool {
		let Some(e) = self.entries.iter_mut().find(|e| e.oid == *oid) else {
			return false;
		};
		e.selected = on;
		e.check.set_state(ui, on);
		self.show_head(ui);
		true
	}

	/// Checks or unchecks every row (Select All / Deselect All).
	pub(super) fn set_all(&mut self, ui: &mut Ui<Tern>, on: bool) {
		for e in &mut self.entries {
			e.selected = on;
			e.check.set_state(ui, on);
		}
		self.show_head(ui);
	}

	/// The checked objects, in list order.
	pub(super) fn selected(&self) -> Vec<ObjectId> {
		self
			.entries
			.iter()
			.filter(|e| e.selected)
			.map(|e| e.oid.clone())
			.collect()
	}

	/// How many rows it lists.
	pub(super) const fn len(&self) -> usize {
		self.entries.len()
	}

	/// The listed object shown as `name` (`t`, `aux.t`).
	pub(super) fn find(&self, name: &str) -> Option<ObjectId> {
		self
			.entries
			.iter()
			.find(|e| e.oid.to_string() == name)
			.map(|e| e.oid.clone())
	}

	/// The rows for `state`.
	pub(super) fn state(&self) -> serde_json::Value {
		self
			.entries
			.iter()
			.map(|e| {
				serde_json::json!({
					"name": e.oid.to_string(),
					"schema": e.oid.schema,
					"kind": if e.view { "view" } else { "table" },
					"selected": e.selected,
				})
			})
			.collect()
	}

	/// Parses and runs the picker's world words (`select NAME on|off`,
	/// `all`, `none`); `None` when `words` aren't the picker's.
	pub(super) fn command(
		&mut self,
		ui: &mut Ui<Tern>,
		words: &[&str],
	) -> Option<Result<(), String>> {
		match words.first().copied() {
			Some("all") => {
				self.set_all(ui, true);
				Some(Ok(()))
			},
			Some("none") => {
				self.set_all(ui, false);
				Some(Ok(()))
			},
			Some("select") => Some((|| {
				let name = words
					.get(1)
					.ok_or_else(|| String::from("select takes a table name, then on or off"))?;
				let on = super::on_off(words.get(2)).map_err(|e| format!("select {name} {e}"))?;
				let oid = self
					.find(name)
					.ok_or_else(|| format!("{name:?} isn't listed"))?;
				self.set(ui, &oid, on);
				Ok(())
			})()),
			_ => None,
		}
	}
}

// The dialog.

/// The CSV options' controls.
struct CsvControls {
	/// Column names in first line.
	header:        CheckboxHandle,
	/// Field separator.
	sep:           SelectHandle<Tern, Sep>,
	/// Its Other field.
	sep_other:     FieldHandle,
	/// Quote character.
	quote:         SelectHandle<Tern, Quote>,
	/// Its Other field.
	quote_other:   FieldHandle,
	/// New line characters.
	newline:       SelectHandle<Tern, Newline>,
	/// Its Other field.
	newline_other: FieldHandle,
}

/// The format's controls.
enum Controls {
	/// CSV's.
	Csv(Box<CsvControls>),
	/// JSON's Pretty print.
	Json(CheckboxHandle),
}

/// The open Export CSV / JSON dialog.
pub(super) struct ExportData {
	/// The kit dialog.
	pub(super) handle: DialogHandle,
	/// The block.
	id:                u64,
	/// CSV or JSON.
	kind:              DataKind,
	/// The result and its suggested name, when exporting one.
	query:             Option<(Given, String)>,
	/// The table list (none for a query).
	picker:            Option<Picker>,
	/// CSV options.
	csv:               CsvChoices,
	/// JSON: indented.
	pretty:            bool,
	/// The format's controls.
	controls:          Controls,
	/// The destination line's text.
	dest:              NodeId,
	/// The schema version the list shows.
	seq:               u64,
}

impl Picks for ExportData {
	fn handle(&self) -> DialogHandle {
		self.handle
	}

	fn picker(&mut self) -> Option<&mut Picker> {
		self.picker.as_mut()
	}

	fn picked(ui: &mut Ui<Tern>, d: &mut Self) {
		d.show_dest(ui);
	}
}

impl ExportData {
	/// The engine's format with the options chosen.
	fn format(&self) -> DataFormat {
		format(self.kind, &self.csv, self.pretty)
	}

	/// The tables checked (empty for a query).
	fn tables(&self) -> Vec<ObjectId> {
		self
			.picker
			.as_ref()
			.map(Picker::selected)
			.unwrap_or_default()
	}

	/// The file names the export writes (the query's suggested one).
	fn names(&self) -> Vec<String> {
		let format = self.format();
		match &self.query {
			Some((_, name)) => vec![format!("{name}{}", self.kind.extension())],
			None => self
				.tables()
				.iter()
				.map(|t| export::file_name(t, &format))
				.collect(),
		}
	}

	/// Updates the destination line.
	fn show_dest(&self, ui: &mut Ui<Tern>) {
		ui.set_text(self.dest, &destination(&self.names()));
	}

	/// Shows the CSV options in their controls (after a world command);
	/// `fields`: the Other fields' texts too.
	fn show_csv(&self, ui: &mut Ui<Tern>, fields: bool) {
		let Controls::Csv(c) = &self.controls else {
			return;
		};
		c.header.set_state(ui, self.csv.header);
		c.sep.set_value(ui, Some(self.csv.sep));
		c.quote.set_value(ui, Some(self.csv.quote));
		c.newline.set_value(ui, Some(self.csv.newline));
		for (field, other, text) in [
			(c.sep_other, self.csv.sep == Sep::Other, &self.csv.sep_other),
			(c.quote_other, self.csv.quote == Quote::Other, &self.csv.quote_other),
			(c.newline_other, self.csv.newline == Newline::Other, &self.csv.newline_other),
		] {
			show(ui, field.root, other);
			if fields {
				field.set_value(ui, text);
			}
		}
	}
}

/// Shows or hides `node`.
fn show(ui: &mut Ui<Tern>, node: NodeId, shown: bool) {
	if shown {
		ui.remove_attr(node, "hidden");
	} else {
		ui.set_attr(node, "hidden", true);
	}
}

/// Changes block `id`'s Export data dialog with `f`, then its destination
/// line.
fn edit(app: &mut Tern, id: u64, f: impl FnOnce(&mut Ui<Tern>, &mut ExportData)) {
	super::with::<ExportData, _>(app, id, |ui, d| {
		f(ui, d);
		d.show_dest(ui);
	});
	app.render();
}

/// The objects Export data lists: every schema's tables and views (main
/// first, each schema sorted), whether each is a view.
fn listed(schema: &Schema) -> Vec<(ObjectId, bool)> {
	schema
		.browsables()
		.into_iter()
		.map(|o| {
			let view = schema.view(&o).is_some();
			(o, view)
		})
		.collect()
}

/// Opens Export data as `kind` for `source` in block `id`.
pub(super) fn open(app: &mut Tern, id: u64, kind: DataKind, source: Source) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.is_open()) else {
		return;
	};
	let schema = std::sync::Arc::clone(&view.schema);
	let seq = view.schema_seq;
	let memory = &app.session.settings.sqlite.dialogs;
	let csv = CsvChoices::remembered(memory);
	let pretty = memory.json_pretty;
	let browsed = super::block(app, id)
		.and_then(|b| b.project.browse_tabs.get(b.project.current_browse_tab))
		.map(|t| t.table.clone());
	let database = super::block(app, id)
		.map(|b| b.name().to_owned())
		.unwrap_or_default();
	let title = match kind {
		DataKind::Csv => "Export data as CSV",
		DataKind::Json => "Export data as JSON",
	};
	let (items, query) = match source {
		Source::Tables(tables) => (Some((listed(&schema), tables)), None),
		Source::Query { sql, name } => (None, Some((Given::Sql(sql), name))),
		Source::Rows { columns, rows, name } => {
			(None, Some((Given::Rows(Arc::new((columns, rows))), name)))
		},
	};
	// The query itself shows in full above the options.
	let subtitle = if query.is_some() {
		format!("Query result · {database}")
	} else {
		database
	};
	let dialog = Dialog::<Tern>::new(title)
		.subtitle(subtitle)
		.icon(Icon::Download)
		.size(if query.is_some() {
			DialogSize::Md
		} else {
			DialogSize::Lg
		})
		.primary("Export…", move |app: &mut Tern| accept(app, id, None));
	let Some(handle) = super::open_dialog(app, id, dialog) else {
		return;
	};
	let ui = &mut app.ui;
	let root = ui!(ui, handle.body => <div class="sq-ex"/>).root;
	let picker = items.map(|(items, given)| {
		let preselect: Vec<ObjectId> = if given.is_empty() {
			browsed
				.filter(|b| items.iter().any(|(o, _)| o == b))
				.or_else(|| items.first().map(|(o, _)| o.clone()))
				.into_iter()
				.collect()
		} else {
			given
		};
		Picker::mount::<ExportData>(
			ui,
			root,
			id,
			"Tables and views",
			items,
			&|o| preselect.contains(o),
			"No tables or views to export",
		)
	});
	let opts = ui!(ui, root => <div class="sq-ex-opts"/>).root;
	match &query {
		Some((Given::Sql(sql), _)) => {
			ui!(ui, opts =>
				<div class="sq-ex-q">
					<span class="sq-sql-label">"Query"</span>
					<pre class="sq-sql">{sql.clone()}</pre>
				</div>
			);
			ui.add_class(root, "query");
		},
		Some((Given::Rows(held), _)) => {
			let (columns, rows) = &**held;
			ui!(ui, opts =>
				<div class="sq-ex-q">
					<span class="sq-sql-label">"Result"</span>
					<pre class="sq-sql">{held_text(columns, rows.len())}</pre>
				</div>
			);
			ui.add_class(root, "query");
		},
		None => {},
	}
	let rows = form::section(
		ui,
		opts,
		Some(match kind {
			DataKind::Csv => "CSV",
			DataKind::Json => "JSON",
		}),
	);
	let controls = match kind {
		DataKind::Csv => Controls::Csv(Box::new(mount_csv(ui, rows, id, &csv))),
		DataKind::Json => {
			let row = form::bare(ui, rows);
			let check = Component::mount(
				Checkbox::<Tern>::default()
					.label("Pretty print")
					.checked(pretty)
					.title("Indent by four spaces; off writes one compact line")
					.on_change(move |app: &mut Tern, on| edit(app, id, |_, d| d.pretty = on)),
				ui,
				row.control,
			);
			form::help(
				ui,
				rows,
				"Integers and reals as numbers, text as strings, blobs as Base64, NULL as null.",
			);
			Controls::Json(check)
		},
	};
	let dest = ui!(ui, opts => <div class="sq-ex-dest"><i:folder/><span ref=text/></div>).text;
	let d = ExportData { handle, id, kind, query, picker, csv, pretty, controls, dest, seq };
	d.show_csv(ui, false);
	d.show_dest(ui);
	handle.focus_first(ui);
	super::put(app, id, Open::Data(Box::new(d)));
	app.render();
}

/// Mounts the CSV rows into `rows`.
fn mount_csv(ui: &mut Ui<Tern>, rows: NodeId, id: u64, c: &CsvChoices) -> CsvControls {
	let head = form::bare(ui, rows);
	let header = Component::mount(
		Checkbox::<Tern>::default()
			.label("Column names in first line")
			.checked(c.header)
			.on_change(move |app: &mut Tern, on| edit(app, id, |_, d| d.csv.header = on)),
		ui,
		head.control,
	);
	let other = |ui: &mut Ui<Tern>,
	             row: NodeId,
	             label: &str,
	             placeholder: &str,
	             text: &str,
	             set: fn(&mut CsvChoices, &str)| {
		Component::mount(
			TextField::<Tern>::default()
				.sm(true)
				.mono(true)
				.label(label)
				.placeholder(placeholder)
				.value(text)
				.on_input(move |app: &mut Tern, t: &str| edit(app, id, |_, d| set(&mut d.csv, t))),
			ui,
			row,
		)
	};
	let row = form::row(ui, rows, "Field separator");
	let sep = Component::mount(
		Select::<Tern, Sep>::default()
			.label("Field separator")
			.options(Sep::options())
			.value(c.sep)
			.on_change(move |app: &mut Tern, v: &Sep| choose(app, id, |csv| csv.sep = *v)),
		ui,
		row.control,
	);
	let sep_other = other(ui, row.control, "Other field separator", "Char", &c.sep_other, |c, t| {
		t.clone_into(&mut c.sep_other);
	});
	ui.add_class(sep_other.root, "sq-ex-char");
	let row = form::row(ui, rows, "Quote character");
	let quote = Component::mount(
		Select::<Tern, Quote>::default()
			.label("Quote character")
			.options(Quote::options())
			.value(c.quote)
			.on_change(move |app: &mut Tern, v: &Quote| choose(app, id, |csv| csv.quote = *v)),
		ui,
		row.control,
	);
	let quote_other =
		other(ui, row.control, "Other quote character", "Char", &c.quote_other, |c, t| {
			t.clone_into(&mut c.quote_other);
		});
	ui.add_class(quote_other.root, "sq-ex-char");
	let row = form::row(ui, rows, "New lines");
	let newline = Component::mount(
		Select::<Tern, Newline>::default()
			.label("New line characters")
			.options(Newline::options())
			.value(c.newline)
			.on_change(move |app: &mut Tern, v: &Newline| choose(app, id, |csv| csv.newline = *v)),
		ui,
		row.control,
	);
	let newline_other =
		other(ui, row.control, "Other new line characters", "Text", &c.newline_other, |c, t| {
			t.clone_into(&mut c.newline_other);
		});
	ui.add_class(newline_other.root, "sq-ex-text");
	CsvControls { header, sep, sep_other, quote, quote_other, newline, newline_other }
}

/// A preset was chosen: its Other field shows (focused) or hides.
fn choose(app: &mut Tern, id: u64, f: impl FnOnce(&mut CsvChoices)) {
	edit(app, id, |ui, d| {
		let before = d.csv.clone();
		f(&mut d.csv);
		d.show_csv(ui, false);
		if let Controls::Csv(c) = &d.controls {
			let opened = [
				(c.sep_other, before.sep != Sep::Other && d.csv.sep == Sep::Other),
				(c.quote_other, before.quote != Quote::Other && d.csv.quote == Quote::Other),
				(c.newline_other, before.newline != Newline::Other && d.csv.newline == Newline::Other),
			];
			if let Some((field, _)) = opened.into_iter().find(|(_, o)| *o) {
				field.focus(ui);
			}
		}
	});
}

/// Re-lists the tables when the schema changed (`seq` is the view's).
pub(super) fn sync(ui: &mut Ui<Tern>, d: &mut ExportData, schema: &Schema, seq: u64) {
	if d.seq == seq {
		return;
	}
	d.seq = seq;
	let id = d.id;
	if let Some(p) = d.picker.as_mut() {
		p.relist::<ExportData>(ui, id, listed(schema));
	}
	d.show_dest(ui);
}

/// Where a native dialog's answer goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// The file for one table or the query.
	File,
	/// The folder for several tables.
	Folder,
}

/// Export…: checks the selection, then asks where to (or exports to
/// `path`, the file or with several tables the folder).
pub(super) fn accept(app: &mut Tern, id: u64, path: Option<PathBuf>) {
	let Some(d) = super::get::<ExportData>(app, id) else {
		return;
	};
	let names = d.names();
	let kind = d.kind;
	if names.is_empty() {
		super::error(app, id, Some("Please select at least 1 table."));
		return;
	}
	let many = names.len() > 1;
	if let Some(path) = path {
		start(app, id, path);
		return;
	}
	if many {
		let dialog = OpenDialog {
			title: Some(String::from("Choose a directory")),
			message: Some(format!("Each of the {} tables goes to a file of its own.", names.len())),
			button: Some(String::from("Export")),
			pick: Pick::Directories,
			..OpenDialog::default()
		};
		super::ask_open(app, id, dialog, super::Asked::Data(Asked::Folder));
	} else {
		let filter = |name: &str, ext: &[&str]| FileFilter {
			name:       name.to_owned(),
			extensions: ext.iter().map(|e| (*e).to_owned()).collect(),
		};
		let filters = match kind {
			DataKind::Csv => vec![
				filter("Comma-Separated Values Files", &["csv"]),
				filter("Tab-Separated Values Files", &["tsv"]),
				filter("Delimiter-Separated Values Files", &["dsv"]),
				filter("Text Files", &["txt"]),
				filter("All Files", &["*"]),
			],
			DataKind::Json => vec![
				filter("JSON Files", &["json", "js"]),
				filter("Text Files", &["txt"]),
				filter("All Files", &["*"]),
			],
		};
		let dialog = SaveDialog {
			title: Some(String::from("Choose a filename to export data")),
			button: Some(String::from("Export")),
			name: names.into_iter().next(),
			filters,
			..SaveDialog::default()
		};
		super::ask_save(app, id, dialog, super::Asked::Data(Asked::File));
	}
}

/// The native dialog answered: the export starts (a cancel keeps the
/// dialog open to change the options).
pub(super) fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	if super::get::<ExportData>(app, id).is_none() {
		return;
	}
	let folder = asked == Asked::Folder;
	let path = match (asked, result) {
		(Asked::File, DialogResult::Save(Some(path))) => path.clone(),
		(Asked::Folder, DialogResult::Open { files, .. }) => match files.first() {
			Some(dir) => dir.clone(),
			None => return,
		},
		_ => return,
	};
	super::note_dir(
		app,
		if folder {
			&path
		} else {
			path.parent().unwrap_or(&path)
		},
	);
	start(app, id, path);
}

/// Remembers the options and runs the export to `path` (the folder when
/// several tables are checked).
fn start(app: &mut Tern, id: u64, path: PathBuf) {
	let Some(d) = super::get::<ExportData>(app, id) else {
		return;
	};
	let format = d.format();
	let tables = d.tables();
	let query = d.query.clone();
	let kind = d.kind;
	let (csv, pretty) = (d.csv.clone(), d.pretty);
	let memory = &mut app.session.settings.sqlite.dialogs;
	match kind {
		DataKind::Csv => csv.remember(memory),
		DataKind::Json => memory.json_pretty = pretty,
	}
	app.session.save_settings();
	super::error(app, id, None);
	let one = match (query, tables.as_slice()) {
		(Some((given, _)), _) => Some(given),
		(None, [table]) => Some(Given::Sql(export::table_query(table))),
		_ => None,
	};
	if let Some(given) = one {
		let file = path
			.file_name()
			.map(|n| n.to_string_lossy().into_owned())
			.unwrap_or_default();
		let title = format!("Exporting {file}…");
		super::job(app, id, &title, move |conn, meter| {
			let _span = tracing::debug_span!("sqlite.export_data", kind = kind.code()).entered();
			let mut tick = |p: Progress| meter.tick(p.done, p.total);
			let result = match &given {
				Given::Sql(sql) => export::export_to_file(conn, sql, &path, &format, &mut tick),
				Given::Rows(held) => {
					export::export_rows_to_file(conn, &held.0, &held.1, &path, &format, &mut tick)
				},
			};
			Box::new(move |app: &mut Tern, id: u64| landed_one(app, id, &path, result))
		});
	} else {
		let files = files(&path, &tables, &format);
		let title = format!("Exporting {} tables…", files.len());
		super::job(app, id, &title, move |conn, meter| {
			let _span =
				tracing::debug_span!("sqlite.export_tables", kind = kind.code(), files = files.len())
					.entered();
			let results = export::export_tables(conn, &files, &format, &mut |p: Progress| {
				meter.tick(p.done, p.total)
			});
			let asked = files.len();
			Box::new(move |app: &mut Tern, id: u64| landed_many(app, id, &path, asked, &results))
		});
	}
}

/// One file's export finished.
fn landed_one(app: &mut Tern, id: u64, path: &Path, result: stencil_sqlite::Result<u64>) {
	let file = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let shown = path.display().to_string();
	match result {
		Ok(rows) => {
			super::close(app, id);
			toast_level(
				&mut app.ui,
				ToastLevel::Success,
				&format!("Exported {} to {file}", rows_text(rows)),
				&shown,
			);
		},
		Err(Error::Interrupted) => {
			toast_level(&mut app.ui, ToastLevel::Info, "Export stopped", "Nothing was written.");
		},
		Err(e) => {
			tracing::warn!(path = %path.display(), "data export failed");
			let message = e.to_string();
			if super::get::<ExportData>(app, id).is_some() {
				super::error(app, id, Some(&message));
			} else {
				toast_level(
					&mut app.ui,
					ToastLevel::Error,
					&format!("Couldn't export {file}"),
					&message,
				);
			}
		},
	}
	app.render();
}

/// Several tables' exports finished (`asked`: how many were to go).
fn landed_many(app: &mut Tern, id: u64, dir: &Path, asked: usize, results: &[TableExport]) {
	let done: Vec<&TableExport> = results.iter().filter(|r| r.result.is_ok()).collect();
	let rows: u64 = results.iter().filter_map(|r| r.result.as_ref().ok()).sum();
	let stopped = results
		.iter()
		.any(|r| matches!(r.result, Err(Error::Interrupted)));
	let failed: Vec<String> = results
		.iter()
		.filter_map(|r| match &r.result {
			Err(Error::Interrupted) | Ok(_) => None,
			Err(e) => Some(format!("{}: {e}", r.table)),
		})
		.collect();
	let shown = dir.display().to_string();
	if stopped {
		let detail = format!("Exported {} of {asked} tables before the stop.", done.len());
		toast_level(&mut app.ui, ToastLevel::Info, "Export stopped", &detail);
	} else if failed.is_empty() {
		super::close(app, id);
		let title = format!("Exported {} tables ({})", done.len(), rows_text(rows));
		toast_level(&mut app.ui, ToastLevel::Success, &title, &shown);
	} else {
		super::close(app, id);
		toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Export finished with errors.",
			&failed.join(" · "),
		);
	}
	app.render();
}

/// The dialog's world words (see the module docs).
pub(super) fn command(app: &mut Tern, id: u64, words: &[&str]) -> Result<(), String> {
	let verb = Verb::parse(words)?;
	let done = super::with::<ExportData, _>(app, id, |ui, d| d.run(ui, verb))
		.ok_or_else(|| String::from("Export data isn't open"))?;
	app.render();
	done
}

/// A parsed world command for the options.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Verb {
	/// The picker's words (`select`, `all`, `none`).
	Pick(Vec<String>),
	/// `header on|off`.
	Header(bool),
	/// `separator …`, with the Other text.
	Sep(Sep, Option<String>),
	/// `quote …`.
	Quote(Quote, Option<String>),
	/// `newline …`.
	Newline(Newline, Option<String>),
	/// `pretty on|off`.
	Pretty(bool),
}

impl Verb {
	/// Parses the words after `sqlite dialogs`.
	fn parse(words: &[&str]) -> Result<Self, String> {
		let other = || {
			words
				.get(2)
				.map(|w| (*w).to_owned())
				.or_else(|| Some(String::new()))
		};
		match (words.first().copied(), words.get(1).copied()) {
			(Some("select" | "all" | "none"), _) => {
				Ok(Self::Pick(words.iter().map(|w| (*w).to_owned()).collect()))
			},
			(Some("header"), _) => super::on_off(words.get(1))
				.map(Self::Header)
				.map_err(|e| format!("header {e}")),
			(Some("pretty"), _) => super::on_off(words.get(1))
				.map(Self::Pretty)
				.map_err(|e| format!("pretty {e}")),
			(Some("separator"), Some(",")) => Ok(Self::Sep(Sep::Comma, None)),
			(Some("separator"), Some(";")) => Ok(Self::Sep(Sep::Semicolon, None)),
			(Some("separator"), Some("tab")) => Ok(Self::Sep(Sep::Tab, None)),
			(Some("separator"), Some("|")) => Ok(Self::Sep(Sep::Pipe, None)),
			(Some("separator"), Some("other")) => Ok(Self::Sep(Sep::Other, other())),
			(Some("separator"), _) => Err(String::from("separator takes , ; tab | or other [CHAR]")),
			(Some("quote"), Some("\"")) => Ok(Self::Quote(Quote::Double, None)),
			(Some("quote"), Some("'")) => Ok(Self::Quote(Quote::Single, None)),
			(Some("quote"), Some("none")) => Ok(Self::Quote(Quote::None, None)),
			(Some("quote"), Some("other")) => Ok(Self::Quote(Quote::Other, other())),
			(Some("quote"), _) => Err(String::from("quote takes \" ' none or other [CHAR]")),
			(Some("newline"), Some("crlf")) => Ok(Self::Newline(Newline::Crlf, None)),
			(Some("newline"), Some("lf")) => Ok(Self::Newline(Newline::Lf, None)),
			(Some("newline"), Some("other")) => Ok(Self::Newline(Newline::Other, other())),
			(Some("newline"), _) => Err(String::from("newline takes crlf, lf or other [TEXT]")),
			_ => Err(String::from(
				"Export data takes select NAME on|off, all, none, header, separator, quote, newline, \
				 pretty or accept PATH",
			)),
		}
	}
}

impl ExportData {
	/// Runs `verb`.
	fn run(&mut self, ui: &mut Ui<Tern>, verb: Verb) -> Result<(), String> {
		let csv_only = |what: &str| format!("the JSON export has no {what}");
		match verb {
			Verb::Pick(words) => {
				let words: Vec<&str> = words.iter().map(String::as_str).collect();
				let picker = self
					.picker
					.as_mut()
					.ok_or_else(|| String::from("a query export lists no tables"))?;
				picker
					.command(ui, &words)
					.unwrap_or_else(|| Err(String::from("unknown words")))?;
				self.handle.set_error(ui, None);
			},
			Verb::Pretty(on) => {
				let Controls::Json(check) = &self.controls else {
					return Err(String::from("the CSV export has no pretty printing"));
				};
				check.set_state(ui, on);
				self.pretty = on;
			},
			Verb::Header(_) if self.kind == DataKind::Json => return Err(csv_only("header line")),
			Verb::Sep(..) if self.kind == DataKind::Json => return Err(csv_only("field separator")),
			Verb::Quote(..) if self.kind == DataKind::Json => return Err(csv_only("quote character")),
			Verb::Newline(..) if self.kind == DataKind::Json => return Err(csv_only("line break")),
			Verb::Header(on) => self.csv.header = on,
			Verb::Sep(sep, text) => {
				self.csv.sep = sep;
				if let Some(t) = text {
					self.csv.sep_other = t;
				}
			},
			Verb::Quote(quote, text) => {
				self.csv.quote = quote;
				if let Some(t) = text {
					self.csv.quote_other = t;
				}
			},
			Verb::Newline(newline, text) => {
				self.csv.newline = newline;
				if let Some(t) = text {
					self.csv.newline_other = t;
				}
			},
		}
		self.show_csv(ui, true);
		self.show_dest(ui);
		Ok(())
	}
}

/// What `state` shows of the open dialog.
pub(super) fn state(d: &ExportData) -> serde_json::Value {
	let options = d.csv.options();
	serde_json::json!({
		"kind": d.kind.code(),
		"source": match &d.query {
			Some((Given::Sql(_), _)) => "query",
			Some((Given::Rows(_), _)) => "rows",
			None => "tables",
		},
		"query": match &d.query {
			Some((Given::Sql(sql), _)) => Some(sql.as_str()),
			_ => None,
		},
		"held_rows": match &d.query {
			Some((Given::Rows(held), _)) => Some(held.1.len()),
			_ => None,
		},
		"tables": d.picker.as_ref().map(Picker::state),
		"selected": d.tables().iter().map(ToString::to_string).collect::<Vec<_>>(),
		"files": d.names(),
		"header": d.csv.header,
		"separator_choice": d.csv.sep.code(),
		"separator": options.separator.map(String::from),
		"quote_choice": d.csv.quote.code(),
		"quote": options.quote.map(String::from),
		"newline_choice": d.csv.newline.code(),
		"newline": options.newline,
		"pretty": d.pretty,
	})
}

#[cfg(test)]
mod tests {
	use std::fs;

	use stencil_sqlite::{
		conn::{Conn, OpenOptions, Source, Target},
		csv::CsvOptions,
		export::{self, DataFormat},
		ident::ObjectId,
	};

	use super::{CsvChoices, DataKind, Newline, Quote, Sep, Verb, destination, files, format};
	use crate::settings::sqlite::DialogMemory;

	/// A memory database with values every option touches: separators,
	/// quotes and line breaks inside text, reals, blobs and NULL.
	fn db() -> Conn {
		let mut conn = Conn::new();
		conn.open(Target::Memory, &OpenOptions::default()).unwrap();
		conn
			.execute_clean(
				"CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, score REAL, data BLOB);
			INSERT INTO t VALUES(1, 'a;b|c', 1.5, NULL);
			INSERT INTO t VALUES(2, 'it''s \"q\"', 2.0, X'00FF');
			INSERT INTO t VALUES(3, 'two
lines', 1e300 * 1e300, 'x');",
				Source::App,
			)
			.unwrap();
		conn.reload_schema().unwrap();
		conn
	}

	fn memory(separator: Option<char>, quote: Option<char>, newline: &str) -> DialogMemory {
		DialogMemory {
			export_header: false,
			export_separator: separator,
			export_quote: quote,
			export_newline: newline.to_owned(),
			..DialogMemory::default()
		}
	}

	#[test]
	fn remembered_options_show_as_db4s_presets_or_other() {
		let c = CsvChoices::remembered(&memory(Some('\t'), Some('\''), "\r\n"));
		assert_eq!((c.sep, c.quote, c.newline), (Sep::Tab, Quote::Single, Newline::Crlf));
		let c = CsvChoices::remembered(&memory(Some('#'), Some('`'), "\r"));
		assert_eq!((c.sep, c.sep_other.as_str()), (Sep::Other, "#"));
		assert_eq!((c.quote, c.quote_other.as_str()), (Quote::Other, "`"));
		assert_eq!((c.newline, c.newline_other.as_str()), (Newline::Other, "\r"));
		// No separator is Other left empty; no quote is the None preset.
		let c = CsvChoices::remembered(&memory(None, None, "\n"));
		assert_eq!(
			(c.sep, c.sep_other.as_str(), c.quote, c.newline),
			(Sep::Other, "", Quote::None, Newline::Lf)
		);
	}

	#[test]
	fn choices_map_to_engine_options_and_back_to_memory() {
		for (sep, quote, newline) in [
			(Some(','), Some('"'), "\n"),
			(None, None, "\r\n"),
			(Some('#'), Some('`'), "||"),
			(Some('|'), Some('\''), ""),
		] {
			let remembered = memory(sep, quote, newline);
			let choices = CsvChoices::remembered(&remembered);
			assert_eq!(choices.options(), CsvOptions {
				header: false,
				separator: sep,
				quote,
				newline: newline.to_owned(),
			});
			let mut back = DialogMemory::default();
			choices.remember(&mut back);
			assert_eq!(
				(back.export_header, back.export_separator, back.export_quote, back.export_newline),
				(false, sep, quote, newline.to_owned())
			);
		}
		// Other takes its field's first character (DB4S currentSeparatorChar).
		let mut c = CsvChoices::remembered(&DialogMemory::default());
		c.sep = Sep::Other;
		c.sep_other = String::from("::");
		c.quote = Quote::Other;
		c.quote_other = String::new();
		assert_eq!((c.separator(), c.quote_char()), (Some(':'), None));
	}

	/// The dialog's mapping writes exactly what the engine writes with
	/// the same options spelled out.
	#[test]
	fn exported_files_match_the_engine_byte_for_byte() {
		let conn = db();
		let dir = tempfile::tempdir().unwrap();
		let mut c = CsvChoices::remembered(&DialogMemory::default());
		(c.sep, c.quote, c.newline, c.header) = (Sep::Semicolon, Quote::Single, Newline::Crlf, true);
		let cases = [
			(
				format(DataKind::Csv, &c, true),
				DataFormat::Csv(CsvOptions {
					header:    true,
					separator: Some(';'),
					quote:     Some('\''),
					newline:   String::from("\r\n"),
				}),
			),
			(format(DataKind::Json, &c, false), DataFormat::Json { pretty: false }),
			(format(DataKind::Json, &c, true), DataFormat::Json { pretty: true }),
		];
		let table = ObjectId::main("t");
		for (mapped, spelled) in cases {
			let plan = files(dir.path(), std::slice::from_ref(&table), &mapped);
			let results = export::export_tables(&conn, &plan, &mapped, &mut |_| true);
			assert_eq!(results.len(), 1);
			assert_eq!(*results[0].result.as_ref().unwrap(), 3);
			let mut expected = Vec::new();
			match &spelled {
				DataFormat::Csv(o) => export::export_csv(
					&conn,
					&export::table_query(&table),
					&mut expected,
					o,
					&mut |_| true,
				),
				DataFormat::Json { pretty } => export::export_json(
					&conn,
					&export::table_query(&table),
					&mut expected,
					*pretty,
					&mut |_| true,
				),
			}
			.unwrap();
			assert_eq!(fs::read(&plan[0].1).unwrap(), expected, "{spelled:?}");
		}
	}

	#[test]
	fn several_tables_go_to_their_display_names_in_the_folder() {
		let dir = std::path::Path::new("/out");
		let tables = [ObjectId::main("albums"), ObjectId::new("aux", "t")];
		let plan = files(dir, &tables, &DataFormat::Json { pretty: true });
		let names: Vec<_> = plan.iter().map(|(_, p)| p.display().to_string()).collect();
		assert_eq!(names, ["/out/albums.json", "/out/aux.t.json"]);
	}

	#[test]
	fn destination_line_counts_files() {
		let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		assert_eq!(destination(&[]), "Select at least one table to export.");
		assert_eq!(destination(&names(&["a.csv"])), "Saves a.csv where you choose.");
		assert_eq!(
			destination(&names(&["a.csv", "b.csv", "c.csv", "d.csv"])),
			"Saves a.csv, b.csv and 2 more into the folder you choose."
		);
	}

	#[test]
	fn world_words_parse_every_option() {
		let p = |w: &str| Verb::parse(&w.split(' ').collect::<Vec<_>>());
		assert_eq!(p("separator tab"), Ok(Verb::Sep(Sep::Tab, None)));
		assert_eq!(p("separator other #"), Ok(Verb::Sep(Sep::Other, Some(String::from("#")))));
		assert_eq!(p("separator other"), Ok(Verb::Sep(Sep::Other, Some(String::new()))));
		assert_eq!(p("quote none"), Ok(Verb::Quote(Quote::None, None)));
		assert_eq!(
			p("newline other ||"),
			Ok(Verb::Newline(Newline::Other, Some(String::from("||"))))
		);
		assert_eq!(p("header off"), Ok(Verb::Header(false)));
		assert_eq!(p("pretty on"), Ok(Verb::Pretty(true)));
		assert!(p("separator x").is_err());
		assert!(p("header maybe").is_err());
	}
}
