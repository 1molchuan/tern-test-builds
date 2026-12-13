//! The Properties sheet: `JupyterLab`'s property inspector for the selected
//! cells and the notebook.
//!
//! ```text
//! .nb-pane.nb-props
//!   .nb-pp-sec   Cell                       (or "3 cells selected")
//!     Type  Code          Id  a1b2c3d4
//!     Tags  [data ×] [summary ×]  [Add a tag]
//!     Raw format  [None ▾]                       (raw cells)
//!     Metadata    { … JSON editor … }  error     (one cell)
//!   .nb-pp-sec   Notebook
//!     Metadata    { … JSON editor … }  error
//! ```
//!
//! Tags, the raw format and cell metadata change the selected cells
//! through undoable cell operations; the notebook's metadata through an
//! undoable notebook operation. Both JSON editors apply when they lose
//! focus or on ⌘⏎, only while they hold a JSON object; otherwise the parse
//! error shows under them and the text stays for fixing. With several
//! cells selected the sheet shows their common kind and tags (adding or
//! removing a tag changes every one) and a note instead of the metadata.

use serde_json::{Map, Value};
use stencil_code::{CodeView, Document, Layout, WrapMode};
use stencil_filetype::notebook::RawFormat;
use stencil_i18n::tr;
use stencil_kit::{Select, SelectHandle, SelectOption};
use stencil_notebook::CellKind;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Ui, ui};

use super::{CODE_KEYS, NotebookView, code_id, model};
use crate::view::Tern;

/// The editor key of the cell metadata editor (cell keys never get here).
const CELL_KEY: u32 = CODE_KEYS - 1;

/// The editor key of the notebook metadata editor.
const NOTEBOOK_KEY: u32 = CODE_KEYS - 2;

/// The localized name of a raw-cell format.
fn raw_label(format: RawFormat) -> std::borrow::Cow<'static, str> {
	match format {
		RawFormat::Unspecified => tr!("blocks.notebook.none"),
		RawFormat::Latex => tr!("blocks.notebook.latex"),
		RawFormat::Rest => tr!("blocks.notebook.rest"),
		RawFormat::Html => tr!("blocks.notebook.html"),
		RawFormat::Markdown => tr!("blocks.notebook.markdown"),
		RawFormat::Python => tr!("blocks.notebook.python"),
		RawFormat::AsciiDoc => tr!("blocks.notebook.asciidoc"),
	}
}

/// Whether editor key `key` is one of the sheet's JSON editors.
pub const fn owns(key: u32) -> bool {
	key >= NOTEBOOK_KEY
}

/// Metadata JSON `text` as an object, or why not (serde's message, with
/// its line and column).
pub fn parse_metadata(text: &str) -> Result<Map<String, Value>, String> {
	if text.trim().is_empty() {
		return Ok(Map::new());
	}
	match serde_json::from_str::<Value>(text) {
		Ok(Value::Object(map)) => Ok(map),
		Ok(_) => Err(tr!("blocks.notebook.metadata_must_be_a_json_object", example = "{ … }")),
		Err(e) => Err(e.to_string()),
	}
}

/// `map` as the editors show it (two-space indents).
fn pretty(map: &Map<String, Value>) -> String {
	serde_json::to_string_pretty(map).unwrap_or_default()
}

/// Tags typed into the field: split at commas and spaces.
pub fn typed_tags(text: &str) -> Vec<String> {
	text
		.split([',', ' ', '\t'])
		.map(str::trim)
		.filter(|t| !t.is_empty())
		.map(str::to_owned)
		.collect()
}

/// What a JSON editor edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
	/// Cell `key`'s metadata.
	Cell(u32),
	/// The notebook's.
	Notebook,
}

/// A metadata JSON editor.
struct Editor {
	/// `.nb-pp-json`.
	wrap:    NodeId,
	/// The error line.
	err:     NodeId,
	/// The editor.
	code:    CodeView,
	/// Its text.
	doc:     Document,
	/// What it edits.
	target:  Option<Target>,
	/// The metadata its text was loaded from or last applied.
	applied: Map<String, Value>,
	/// The parse error of the last apply.
	error:   Option<String>,
	/// The block.
	block:   u64,
	/// Its editor key.
	key:     u32,
	/// Wakes the window when highlighting lands.
	waker:   stencil_thread::Wake,
}

impl Editor {
	/// A fresh code view over `doc` in `wrap`.
	fn view(ui: &mut Ui<Tern>, wrap: NodeId, block: u64, key: u32, doc: &Document) -> CodeView {
		let mut code = CodeView::mount(ui, wrap, code_id(block, key), 0, Layout::Inline);
		let label = if key == CELL_KEY {
			tr!("blocks.notebook.cell_metadata")
		} else {
			tr!("blocks.notebook.notebook_metadata")
		};
		ui.set_attr(code.root(), "aria-label", label);
		code.set_font(ui, 12);
		code.set_line_height(ui, 1.45);
		code.set_tab_width(ui, doc, 2);
		code.set_wrap(ui, doc, WrapMode::Word);
		code.set_range(ui, doc, 0..doc.text.len());
		code.show(ui, doc);
		code
	}

	/// Shows `text`: a new document (and its own undo history) in a new
	/// view.
	fn reload(&mut self, ui: &mut Ui<Tern>, text: &str) {
		ui.remove(self.code.root());
		self.doc = model::named_document("metadata.json", text, &self.waker);
		self.code = Self::view(ui, self.wrap, self.block, self.key, &self.doc);
	}
}

/// What the cell part shows, compared before touching the DOM.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// Selected cells.
	count: usize,
	/// Their common kind.
	kind:  Option<CellKind>,
	/// The active cell's id (one selected).
	id:    Option<String>,
	/// Their common tags.
	tags:  Vec<String>,
	/// The raw format.
	raw:   Raw,
}

/// The raw format row of the selection.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Raw {
	/// Not every selected cell is raw: no row.
	Off,
	/// Raw cells of different formats.
	Mixed,
	/// Their format ("" none).
	Format(String),
}

/// The mounted pane.
pub struct Pane {
	/// `.nb-props`.
	pub root:  NodeId,
	/// The cell section's title.
	title:     NodeId,
	/// The type value.
	kind:      NodeId,
	/// The id row.
	id_row:    NodeId,
	/// The id value.
	id_value:  NodeId,
	/// The tag chips.
	chips:     NodeId,
	/// The tag field.
	tag_field: NodeId,
	/// The raw format row.
	raw_row:   NodeId,
	/// The raw format select.
	raw:       SelectHandle<Tern, String>,
	/// The cell metadata row.
	meta_row:  NodeId,
	/// The note in its place (several cells).
	note:      NodeId,
	/// The cell metadata editor.
	cell_json: Editor,
	/// The notebook metadata editor.
	nb_json:   Editor,
	/// What the cell part shows.
	shown:     Option<Shown>,
}

/// Mounts a JSON editor (key `key`) into `parent`.
fn mount_editor(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	id: u64,
	key: u32,
	waker: &stencil_thread::Wake,
) -> Editor {
	let r = ui!(ui, parent =>
		<div class="nb-pp-jsonbox">
			<div ref=wrap class="nb-pp-json"/>
			<div ref=err class="nb-pp-err" role="alert"/>
		</div>
	);
	let doc = model::named_document("metadata.json", "{}", waker);
	let code = Editor::view(ui, r.wrap, id, key, &doc);
	ui.on(r.wrap, EventKind::FocusOut, move |app: &mut Tern, _| {
		apply(app, id, key);
		app.render();
	});
	Editor {
		wrap: r.wrap,
		err: r.err,
		code,
		doc,
		target: None,
		applied: Map::new(),
		error: None,
		block: id,
		key,
		waker: waker.clone(),
	}
}

/// Mounts the pane into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, waker: &stencil_thread::Wake) -> Pane {
	let r = ui!(ui, parent =>
		<div class="nb-pane nb-props" role="region" aria-label={tr!("blocks.notebook.properties")}>
			<div class="nb-pp-sec">
				<div ref=title class="nb-pp-h">{tr!("blocks.notebook.cell")}</div>
				<div class="nb-pp-row">
					<span class="nb-pp-l">{tr!("blocks.notebook.type")}</span>
					<span ref=kind class="nb-pp-v"/>
				</div>
				<div ref=id_row class="nb-pp-row">
					<span class="nb-pp-l">{tr!("blocks.notebook.id")}</span>
					<span ref=id_value class="nb-pp-v nb-pp-id"/>
				</div>
				<div class="nb-pp-row top">
					<span class="nb-pp-l">{tr!("blocks.notebook.tags_2")}</span>
					<div class="nb-pp-tags">
						<span ref=chips class="nb-pp-chips"/>
						<input ref=tag_field class="nb-pp-tag-f" placeholder={tr!("blocks.notebook.add_a_tag")} aria-label={tr!("blocks.notebook.add_a_tag")}
							spellcheck="false" autocomplete="off"
							on:keydown={move |app: &mut Tern, ev| tag_key(app, id, ev)}/>
					</div>
				</div>
				<div ref=raw_row class="nb-pp-row">
					<span class="nb-pp-l">{tr!("blocks.notebook.raw_format")}</span>
					<span ref=raw class="nb-pp-v"/>
				</div>
				<div ref=meta_row class="nb-pp-stack">
					<span class="nb-pp-l">{tr!("blocks.notebook.metadata")}</span>
					<span ref=meta class="nb-pp-slot"/>
				</div>
				<div ref=note class="nb-pp-note">{tr!("blocks.notebook.select_a_single_cell_to_edit_its_metadata")}</div>
			</div>
			<div class="nb-pp-sec">
				<div class="nb-pp-h">{tr!("blocks.notebook.notebook")}</div>
				<div class="nb-pp-stack">
					<span class="nb-pp-l">{tr!("blocks.notebook.metadata")}</span>
					<span ref=nbmeta class="nb-pp-slot"/>
				</div>
			</div>
		</div>
	);
	let raw = Select::default()
		.options(
			RawFormat::ALL
				.into_iter()
				.map(|format| SelectOption::new(format.key().to_owned(), raw_label(format)))
				.collect(),
		)
		.value(String::new())
		.placeholder(tr!("blocks.notebook.mixed"))
		.label(tr!("blocks.notebook.raw_format"))
		.sm(true)
		.on_change(move |app: &mut Tern, mime: &String| set_raw_format(app, id, mime))
		.mount(ui, r.raw);
	let cell_json = mount_editor(ui, r.meta, id, CELL_KEY, waker);
	let nb_json = mount_editor(ui, r.nbmeta, id, NOTEBOOK_KEY, waker);
	Pane {
		root: r.root,
		title: r.title,
		kind: r.kind,
		id_row: r.id_row,
		id_value: r.id_value,
		chips: r.chips,
		tag_field: r.tag_field,
		raw_row: r.raw_row,
		raw,
		meta_row: r.meta_row,
		note: r.note,
		cell_json,
		nb_json,
		shown: None,
	}
}

/// The cell part as `model`'s selection has it.
fn shown(model: &model::Model) -> Shown {
	let cells = &model.cells[model.selected()];
	let kind = cells
		.first()
		.map(|c| c.kind)
		.filter(|k| cells.iter().all(|c| c.kind == *k));
	let mut tags = cells.first().map_or_default(model::Cell::tags);
	for c in cells.iter().skip(1) {
		let theirs = c.tags();
		tags.retain(|t| theirs.contains(t));
	}
	let raw = if kind == Some(CellKind::Raw) {
		let formats: Vec<String> = cells.iter().map(raw_format).collect();
		formats
			.first()
			.filter(|f| formats.iter().all(|x| x == *f))
			.map_or(Raw::Mixed, |f| Raw::Format(f.clone()))
	} else {
		Raw::Off
	};
	Shown {
		count: cells.len(),
		kind,
		id: (cells.len() == 1).then(|| cells[0].id.clone()),
		tags,
		raw,
	}
}

/// A raw cell's `raw_mimetype` ("" none).
fn raw_format(cell: &model::Cell) -> String {
	cell
		.metadata
		.get("raw_mimetype")
		.and_then(Value::as_str)
		.unwrap_or_default()
		.to_owned()
}

/// Brings the pane up to date with block `view`'s selection.
pub fn sync(ui: &mut Ui<Tern>, pane: &mut Pane, view: &NotebookView) {
	let id = view.id;
	let Some(model) = &view.model else {
		return;
	};
	let now = shown(model);
	if pane.shown.as_ref() != Some(&now) {
		let title = if now.count > 1 {
			tr!(
				"blocks.notebook.count_plural_one_cell_selected_other_cells_selected",
				count = now.count
			)
		} else {
			tr!("blocks.notebook.cell").into_owned()
		};
		ui.set_text(pane.title, &title);
		let kind = match now.kind {
			Some(CellKind::Code) => tr!("blocks.notebook.code"),
			Some(CellKind::Markdown) => tr!("blocks.notebook.markdown"),
			Some(CellKind::Raw) => tr!("blocks.notebook.raw"),
			None => tr!("blocks.notebook.mixed"),
		};
		ui.set_text(pane.kind, &kind);
		ui.toggle_class(pane.id_row, "off", now.id.is_none());
		ui.set_text(pane.id_value, now.id.as_deref().unwrap_or_default());
		ui.set_attr(pane.id_value, "title", now.id.clone().unwrap_or_default());
		ui.clear_children(pane.chips);
		for tag in &now.tags {
			let t = tag.clone();
			let chip = stencil_kit::Chip::default()
				.class("nb-tag")
				.label(tag)
				.on_dismiss(
					tr!("blocks.notebook.remove_tag_tag", tag = stencil_i18n::Arg::display(&tag)),
					move |app: &mut Tern| {
						remove_tag(app, id, &t);
					},
				)
				.mount(ui, pane.chips);
			ui.add_class(chip.root, "nb-pp-tag");
		}
		ui.toggle_class(pane.raw_row, "off", now.raw == Raw::Off);
		match &now.raw {
			Raw::Format(f) => pane.raw.set_value(ui, Some(f.clone())),
			Raw::Mixed => pane.raw.set_value(ui, None),
			Raw::Off => {},
		}
		ui.toggle_class(pane.meta_row, "off", now.count != 1);
		ui.toggle_class(pane.note, "off", now.count == 1);
		pane.shown = Some(now);
	}
	let active = model.get(model.selection.active);
	let cell_target = (pane.shown.as_ref().is_some_and(|s| s.count == 1))
		.then_some(active)
		.flatten();
	if let Some(cell) = cell_target {
		load(ui, &mut pane.cell_json, Target::Cell(cell.key), &cell.metadata);
	}
	load(ui, &mut pane.nb_json, Target::Notebook, &model.metadata);
	for e in [&pane.cell_json, &pane.nb_json] {
		ui.set_text(e.err, e.error.as_deref().unwrap_or_default());
		ui.toggle_class(e.wrap, "bad", e.error.is_some());
	}
}

/// Loads `metadata` into editor `e` when it edits something else now, or
/// its target changed elsewhere (an undo, a tag) while it holds no
/// unapplied error; never while focused.
fn load(ui: &mut Ui<Tern>, e: &mut Editor, target: Target, metadata: &Map<String, Value>) {
	if e.code.focused(ui) {
		return;
	}
	let moved = e.target != Some(target);
	if !moved && (e.applied == *metadata || e.error.is_some()) {
		return;
	}
	e.target = Some(target);
	e.applied.clone_from(metadata);
	e.error = None;
	let text = pretty(metadata);
	if e.doc.text != text.as_str() {
		e.reload(ui, &text);
	}
}

/// Applies editor `key`'s JSON of block `id` when it parses (an undoable
/// operation, dirtying the notebook), else shows why not.
fn apply(app: &mut Tern, id: u64, key: u32) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let NotebookView { model: Some(model), sheets, .. } = view else {
		return;
	};
	let Some(pane) = sheets.properties.as_mut() else {
		return;
	};
	let e = if key == CELL_KEY {
		&mut pane.cell_json
	} else {
		&mut pane.nb_json
	};
	let text = e.doc.text.to_string();
	let map = match parse_metadata(&text) {
		Ok(map) => map,
		Err(err) => {
			e.error = Some(err);
			return;
		},
	};
	e.error = None;
	match e.target {
		Some(Target::Cell(cell)) => {
			if let Some(index) = model.index(cell)
				&& model.cells[index].metadata != map
			{
				model.rewrite(index..index + 1, |_, c| c.metadata.clone_from(&map));
			}
		},
		Some(Target::Notebook) => {
			model.set_metadata(map.clone());
		},
		None => return,
	}
	e.applied = map;
	// The shown chips and format follow the new metadata.
	pane.shown = None;
}

/// Whether one of block `id`'s JSON editors has focus (⌘⏎ applies).
pub fn json_focused(app: &Tern, id: u64) -> bool {
	app.stage
		.notebook(id)
		.and_then(|v| v.sheets.properties.as_ref())
		.is_some_and(|p| p.cell_json.code.focused(&app.ui) || p.nb_json.code.focused(&app.ui))
}

/// ⌘⏎ in a JSON editor of block `id`: applies it.
pub fn apply_focused(app: &mut Tern, id: u64) {
	let focused = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.properties.as_ref())
		.and_then(|p| {
			if p.cell_json.code.focused(&app.ui) {
				Some(CELL_KEY)
			} else if p.nb_json.code.focused(&app.ui) {
				Some(NOTEBOOK_KEY)
			} else {
				None
			}
		});
	if let Some(key) = focused {
		apply(app, id, key);
	}
}

/// A JSON editor's code view and document (`CodeHost::code`).
pub fn code(app: &mut Tern, block: u64, key: u32) -> Option<stencil_code::CodeMut<'_, Tern>> {
	let Tern { ui, stage, .. } = app;
	let pane = stage.notebook_mut(block)?.sheets.properties.as_mut()?;
	let e = if key == CELL_KEY {
		&mut pane.cell_json
	} else {
		&mut pane.nb_json
	};
	Some(stencil_code::CodeMut {
		ui,
		view: &mut e.code,
		doc: stencil_code::DocMut::from(&mut e.doc),
	})
}

impl Pane {
	/// Every frame: the JSON editors (highlighting, caret); whether frames
	/// are still needed.
	pub fn tick(&mut self, ui: &mut Ui<Tern>, now: f64, window: bool) -> bool {
		let a = self
			.cell_json
			.code
			.tick(ui, &mut self.cell_json.doc, now, window);
		let b = self
			.nb_json
			.code
			.tick(ui, &mut self.nb_json.doc, now, window);
		a || b
	}

	/// The sheet scrolled: the editors fill what shows.
	pub fn page_scrolled(&mut self, ui: &mut Ui<Tern>) {
		self.cell_json.code.page_scrolled(ui, &self.cell_json.doc);
		self.nb_json.code.page_scrolled(ui, &self.nb_json.doc);
	}
}

/// Changes the selected cells' metadata through `edit` (one undoable
/// operation).
fn edit_selected(app: &mut Tern, id: u64, edit: impl Fn(&mut Map<String, Value>)) {
	let Some(model) = app.stage.notebook_mut(id).and_then(|v| v.model.as_mut()) else {
		return;
	};
	let range = model.selected();
	let changes = model.cells[range.clone()].iter().any(|c| {
		let mut m = c.metadata.clone();
		edit(&mut m);
		m != c.metadata
	});
	if changes {
		model.rewrite(range, |_, cell| edit(&mut cell.metadata));
	}
	app.render();
}

/// ⏎ in the tag field: its tags join every selected cell's.
fn tag_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.key != Some(Key::Enter) {
		if ev.key == Some(Key::Escape) {
			ev.prevent();
			ev.stop();
			if let Some(view) = app.stage.notebook(id) {
				let scroll = view.scroll;
				app.ui.focus(scroll);
			}
		}
		return;
	}
	ev.prevent();
	ev.stop();
	let Some(field) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.properties.as_ref())
		.map(|p| p.tag_field)
	else {
		return;
	};
	let tags = typed_tags(app.ui.input_value(field));
	app.ui.set_input_value(field, "");
	add_tags(app, id, &tags);
}

/// `tags` join every selected cell's (a tag it has stays once).
pub(super) fn add_tags(app: &mut Tern, id: u64, tags: &[String]) {
	if tags.is_empty() {
		return;
	}
	edit_selected(app, id, |meta| {
		let list = meta
			.entry("tags")
			.or_insert_with(|| Value::Array(Vec::new()));
		if !list.is_array() {
			*list = Value::Array(Vec::new());
		}
		if let Value::Array(list) = list {
			for tag in tags {
				if !list.iter().any(|t| t.as_str() == Some(tag)) {
					list.push(Value::String(tag.clone()));
				}
			}
		}
	});
}

/// A chip's ×: `tag` leaves every selected cell (an empty list goes).
pub(super) fn remove_tag(app: &mut Tern, id: u64, tag: &str) {
	edit_selected(app, id, |meta| {
		if let Some(Value::Array(list)) = meta.get_mut("tags") {
			list.retain(|t| t.as_str() != Some(tag));
			if list.is_empty() {
				meta.remove("tags");
			}
		}
	});
}

/// The raw format select: the selected raw cells' `raw_mimetype` ("" none).
fn set_raw_format(app: &mut Tern, id: u64, mime: &str) {
	edit_selected(app, id, |meta| {
		if mime.is_empty() {
			meta.remove("raw_mimetype");
		} else {
			meta.insert(String::from("raw_mimetype"), Value::String(mime.to_owned()));
		}
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn metadata_must_be_a_json_object() {
		assert_eq!(parse_metadata("{\"a\": [1, 2]}").map(|m| m.len()), Ok(1));
		assert_eq!(parse_metadata("  \n").map(|m| m.len()), Ok(0), "empty text clears it");
		assert!(parse_metadata("[1]").is_err());
		let err = parse_metadata("{\n  \"a\": 1,\n}").expect_err("trailing comma");
		assert!(err.contains("line 3"), "{err}");
	}

	#[test]
	fn typed_tags_split_at_commas_and_spaces() {
		assert_eq!(typed_tags(" a, b  c,,"), ["a", "b", "c"]);
		assert!(typed_tags(" , ").is_empty());
	}
}
