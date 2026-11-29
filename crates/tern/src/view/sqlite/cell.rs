//! The Edit Cell sheet (DB4S's Edit Database Cell dock): the current
//! cell's value as text, right-to-left text, bytes, an image, JSON, XML,
//! SVG or an SQL expression, editable when the cell is.
//!
//! The grids hand their current cell over ([`follow`]; a double-click
//! [`open`]s the sheet on it); Apply (⌘⏎) writes the edited value back
//! through Browse Data (`browse::apply_cell`, an `UPDATE` in the block's
//! savepoints). Cells of query results, views without a key and read-only
//! databases are shown read-only, as in DB4S.
//!
//! ```text
//! .sq-cell
//!   .sq-ce-head   [Mode ▾]  albums · row 3 · meta        read-only
//!   .sq-ce-bar    Auto-switch · Wrap · Format · Sort keys   ⤓ ⤒ ↗ ∅ ⋯
//!   .sq-ce-body   code view | RTL text | hex editor | image (SVG: both)
//!   .sq-ce-ext    the external-app banner (Apply from file / Cancel)
//!   .sq-ce-foot   Type: Valid JSON; Size: 112 characters     [Apply ⌘⏎]
//! ```
//!
//! Modes follow DB4S (`EditDialog`): the data's kind picks one when
//! Auto-switch is on (`data::kind_of`: image → Image, SVG → SVG, bytes →
//! Binary, JSON, XML, right-to-left text, text); switching modes carries
//! the edited buffer over. JSON and XML pretty-print on load and compact
//! on Apply when Auto-format is on (JSON keys sorted with Sort keys);
//! invalid data is underlined where it breaks and Apply asks before
//! writing it anyway. Evaluation runs `SELECT <text>` and stores the
//! result (as a blob unless it is text). Set as NULL empties the editor
//! and writes `NULL` on Apply; Esc discards the edits. Import reads a file
//! into the editor (Save file reference: its path as text), Export writes
//! the buffer (Binary mode: also as a hex dump), Open in external
//! application writes it to a temporary file, opens that, watches it and
//! offers to apply the saved file; Open in default application opens the
//! text as a URL or path (relative to the database's folder). Insert (or
//! the foot's chip) switches every editor between inserting (the start)
//! and overwriting.
//!
//! Unapplied edits are resolved before anything replaces them: switching
//! to another cell, the editor turning read-only, or a caller of
//! [`resolve_then`] asks Apply or Discard first. Apply writes to the
//! edited cell even while its invalid-data box or evaluation is pending;
//! the next cell shows, and what waited runs, only once the edits are
//! written or discarded (Cancel keeps them and runs nothing).

mod hex;

use std::{
	fmt::{self, Write as _},
	num::ParseIntError,
	path::{Path, PathBuf},
	str::FromStr,
	sync::Arc,
};

use stencil_code::{
	CodeMut, CodeView, Diagnostic, DocMut, Document, FileMeta, Layout, MenuContext,
};
use stencil_db::sqlite::{
	ObjectId, Value,
	data::{self, Kind, json, xml},
	ops::{Op, Reply, Ticket},
};
use stencil_editor::{EditorHost, ImageMut, ImageView, Zoom};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_kit::{
	Chip, Empty, Kbds, MenuItem, Select, SelectHandle, SelectOption, SubmitPolicy, TextArea,
	TextAreaHandle, ToastLevel, Toolbar,
};
use stencil_system::{DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, SaveDialog};
use stencil_tern_icons::Icon;
use stencil_textbuf::{Rope, Transaction};
use stencil_ui::{Component, Event, FieldBehavior, Key, NodeId, Ui, css::Length, ui};
use stencil_window::grammar::{Arg, Grammar, OnOff};

use self::hex::HexEditor;
use super::SqliteView;
use crate::{
	session::{
		Pane,
		sqlite::{Area, Sheet, SqliteBlock},
	},
	settings::sqlite::SqliteSettings,
	view::{Tern, keymap::sqlite::cell::Key as Chord},
};

/// The editor slot of the sheet's code, hex and image views
/// (`super::code_id(block, SLOT)`).
pub const SLOT: u32 = 0xffff;
/// How often an externally edited file is checked (ms).
const WATCH_MS: f64 = 1000.0;
/// Whether the sheet names this window's paths (a file reference, the
/// external editor): not in a browser tab, whose pages name none (import
/// and export go through the browser's chooser and downloads there).
const WINDOW_PATHS: bool = cfg!(native);

/// The grid a cell comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
	/// Browse Data's table grid (editable when the table is).
	Browse,
	/// Execute SQL's results grid (read-only).
	Execute,
}

/// The cell Edit Cell shows: where it is, what it holds, whether it may
/// change. The grids hand it over through [`follow`] and [`open`]; Apply
/// hands it back to `browse::apply_cell` with the new value.
#[derive(Clone, Debug, PartialEq)]
pub struct CellRef {
	/// Its grid.
	pub source:   Source,
	/// The browsed table (`None` for results).
	pub table:    Option<ObjectId>,
	/// The model row, 0-based.
	pub row:      usize,
	/// The model column, 0-based (the rowid column excluded).
	pub column:   usize,
	/// The column's name.
	pub name:     String,
	/// The row's identity for writing back (the grid's rowid value;
	/// `NULL` for results); opaque here.
	pub key:      Value,
	/// The value.
	pub value:    Value,
	/// Whether Apply may write it (an editable table, not read-only).
	pub editable: bool,
}

impl CellRef {
	/// Whether `other` is the same cell (perhaps with another value).
	fn same(&self, other: &Self) -> bool {
		self.source == other.source
			&& self.table == other.table
			&& self.column == other.column
			&& if self.source == Source::Browse {
				self.key == other.key
			} else {
				self.row == other.row
			}
	}
}

/// An editor mode (DB4S's Mode combo, plus SVG: a preview over its XML).
/// Scenarios spell it by its [`Mode::code`] (`sqlite cell mode json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Grammar)]
pub enum Mode {
	/// Plain text.
	#[op("text")]
	Text,
	/// Right-to-left text.
	#[op("rtl")]
	RtlText,
	/// Bytes in the hex editor.
	#[op("binary")]
	Binary,
	/// An image.
	#[op("image")]
	Image,
	/// JSON, validated and formatted.
	#[op("json")]
	Json,
	/// XML, validated and formatted.
	#[op("xml")]
	Xml,
	/// An SVG image with its source.
	#[op("svg")]
	Svg,
	/// An SQL expression, evaluated on Apply.
	#[op("evaluation")]
	Evaluation,
}

impl Mode {
	/// Every mode, in the combo's order.
	pub const ALL: [Self; 8] = [
		Self::Text,
		Self::RtlText,
		Self::Binary,
		Self::Image,
		Self::Json,
		Self::Xml,
		Self::Svg,
		Self::Evaluation,
	];

	/// What the combo calls it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Text => tr!("sqlite.cell.text"),
			Self::RtlText => tr!("sqlite.cell.rtl_text"),
			Self::Binary => tr!("sqlite.cell.binary"),
			Self::Image => tr!("sqlite.cell.image"),
			Self::Json => tr!("sqlite.cell.json"),
			Self::Xml => tr!("sqlite.cell.xml"),
			Self::Svg => tr!("sqlite.cell.svg"),
			Self::Evaluation => tr!("sqlite.cell.evaluation"),
		}
	}

	/// Its word (`data-mode`, `state`), as scenarios spell it (`Display`)
	/// without allocating.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Text => "text",
			Self::RtlText => "rtl",
			Self::Binary => "binary",
			Self::Image => "image",
			Self::Json => "json",
			Self::Xml => "xml",
			Self::Svg => "svg",
			Self::Evaluation => "evaluation",
		}
	}

	/// The mode Auto-switch picks for `kind` (DB4S `updateCellInfoAndMode`;
	/// SVG gets its own mode here).
	pub const fn for_kind(kind: Kind) -> Self {
		match kind {
			Kind::Null | Kind::Text => Self::Text,
			Kind::RtlText => Self::RtlText,
			Kind::Json => Self::Json,
			Kind::Xml => Self::Xml,
			Kind::Svg { .. } => Self::Svg,
			Kind::Image(_) => Self::Image,
			Kind::Binary => Self::Binary,
		}
	}

	/// Whether the code view edits it.
	const fn coded(self) -> bool {
		matches!(self, Self::Text | Self::Json | Self::Xml | Self::Svg | Self::Evaluation)
	}

	/// The file name its highlighting is chosen by.
	const fn grammar_path(self) -> &'static str {
		match self {
			Self::Json => "cell.json",
			Self::Xml | Self::Svg => "cell.xml",
			Self::Evaluation => "cell.sql",
			_ => "cell.txt",
		}
	}

	/// Its icon.
	const fn icon(self) -> Icon {
		match self {
			Self::Text => Icon::Type,
			Self::RtlText => Icon::AlignRight,
			Self::Binary => Icon::Binary,
			Self::Image => Icon::Image,
			Self::Json => Icon::Braces,
			Self::Xml => Icon::Code,
			Self::Svg => Icon::Vector,
			Self::Evaluation => Icon::Run,
		}
	}
}

/// A native dialog the sheet opened.
pub enum Asked {
	/// "Apply the edited data?" before the sheet moves on (button 0
	/// applies, 1 discards, 2 cancels when offered).
	Unsaved,
	/// "Invalid data for this mode": button 0 writes `value` anyway to
	/// the edited cell; Cancel keeps the edits.
	Invalid(Value),
	/// Import a file (`reference`: its path as text).
	Import {
		/// Save file reference.
		reference: bool,
	},
	/// Export the buffer (`dump`: as a readable hex dump).
	Export {
		/// A hex dump.
		dump: bool,
	},
	/// The buffer offered as a download (a browser tab).
	Saved,
}

/// A cell open in another application.
struct External {
	/// The temporary file.
	path:    PathBuf,
	/// Its modification time when written.
	written: Option<std::time::SystemTime>,
	/// The file changed since.
	changed: bool,
	/// When to look again (ms).
	next:    f64,
}

/// An op the sheet waits on.
enum Job {
	/// A cell read by `sqlite cell load`: the cell, its value and row to
	/// come.
	#[cfg(native)]
	Load(Ticket, CellRef),
	/// An evaluation for `cell`.
	Eval(Ticket, CellRef),
}

/// What runs once unapplied edits are applied or discarded.
type Then = Box<dyn FnOnce(&mut Tern)>;

/// Unapplied edits being resolved before the sheet moves on (DB4S
/// resolves the old buffer before a cell switch): an "apply the edited
/// data?" box, an "apply invalid data anyway?" box or an evaluation is
/// pending.
struct Resolving {
	/// The edited cell: Apply writes here, whatever the grids show
	/// meanwhile.
	cell: CellRef,
	/// The cell the grids moved to meanwhile, followed once the edits are
	/// applied or discarded.
	next: Next,
	/// What runs after Apply's write or Discard, in order; Cancel drops it.
	then: Vec<Then>,
}

/// Where the grids moved while edits were being resolved.
enum Next {
	/// They did not move.
	Stay,
	/// They moved to this cell (`None`: no cell).
	To(Option<CellRef>),
}

/// The Edit Cell sheet.
pub struct CellView {
	/// `.sq-sheet-pane.sq-cell`.
	pub root:   NodeId,
	/// The empty state.
	empty:      NodeId,
	/// Everything else.
	main:       NodeId,
	/// Where the cell is.
	place:      NodeId,
	/// The read-only chip.
	ro:         NodeId,
	/// The mode combo.
	mode_sel:   SelectHandle<Tern, Mode>,
	/// The toggles: auto-switch, wrap, format, sort keys.
	toggles:    [NodeId; 4],
	/// Buttons that change the value: import, set NULL.
	mutators:   [NodeId; 2],
	/// The image view's tools slot.
	tools:      NodeId,
	/// The code view's box.
	code_box:   NodeId,
	/// The code view.
	code:       CodeView,
	/// Its document.
	doc:        Option<Document>,
	/// The right-to-left text field.
	rtl:        TextAreaHandle,
	/// The hex editor.
	hex:        HexEditor,
	/// The image's box.
	image_box:  NodeId,
	/// The image view.
	image:      ImageView,
	/// The note over the body (data the mode can't show).
	note:       NodeId,
	/// Its title.
	note_t:     NodeId,
	/// Its detail.
	note_s:     NodeId,
	/// The `NULL` mark.
	null_mark:  NodeId,
	/// The external-app banner.
	ext:        NodeId,
	/// Its text.
	ext_t:      NodeId,
	/// The info line.
	info:       NodeId,
	/// The validation message.
	error:      NodeId,
	/// The insert/overwrite chip.
	ovr:        NodeId,
	/// Apply.
	apply_btn:  NodeId,
	/// The cell.
	cell:       Option<CellRef>,
	/// The mode.
	mode:       Mode,
	/// The editor holds `NULL`.
	null:       bool,
	/// The byte order mark removed from the text.
	bom:        Vec<u8>,
	/// The bytes the editors were filled with (the image's, unchanged
	/// text the mode can't show).
	data:       Vec<u8>,
	/// The editor shows a note instead of the data.
	unshown:    bool,
	/// Edits not applied yet.
	modified:   bool,
	/// Apply is refused.
	read_only:  bool,
	/// Why, for the refusal.
	why:        std::borrow::Cow<'static, str>,
	/// The cell needs loading once the sheet shows.
	stale:      bool,
	/// The JSON or XML error Apply found.
	invalid:    Option<data::Invalid>,
	/// Jobs.
	jobs:       Vec<Job>,
	/// The external edit.
	external:   Option<External>,
	/// Unapplied edits being resolved (a box or an evaluation is pending).
	resolving:  Option<Resolving>,
	/// Becoming read-only waits for the unapplied edits to be resolved.
	ro_due:     bool,
	/// Apply's write is running (its own follow refreshes the value).
	writing:    bool,
	/// Typing replaces instead of inserting, in every editor (DB4S:
	/// Insert; insertion at first).
	overwrite:  bool,
	/// The window's waker (the code view's highlighting, the image).
	waker:      stencil_thread::Wake,
	/// The settings last applied (wrap, font size), and whether the phone
	/// shell showed (it hides the line-number gutter).
	applied:    Option<(bool, u8, bool)>,
	/// The shown info line (skip unchanged).
	shown_info: String,
}

/// Mounts block `id`'s Edit Cell sheet into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> CellView {
	let r = ui!(ui, parent =>
		<section class="sq-sheet-pane sq-cell" aria-label={tr!("sqlite.cell.edit_cell")}
			on:keydown={move |app: &mut Tern, ev| key_down(app, id, ev)}>
			<div ref=empty/>
			<div ref=main class="sq-ce">
				<div ref=head class="sq-ce-head">
					<span ref=mode_slot class="sq-ce-mode"/>
					<span ref=place class="sq-ce-place"/>
					<span class="sq-sp"/>
				</div>
				<div ref=bar class="sq-ce-bar" aria-label={tr!("sqlite.cell.edit_cell_2")}>
					<button ref=auto class="sq-ce-tg" role="switch" aria-checked="false"
						title={tr!("sqlite.cell.automatically_adjust_the_editor_mode_to_the")}
						on:click={move |app: &mut Tern, _| toggle(app, id, Toggle::AutoSwitch)}><i:check/>{tr!("sqlite.cell.auto")}</button>
					<button ref=wrap class="sq-ce-tg" role="switch" aria-checked="false" title={tr!("sqlite.cell.word_wrap")}
						on:click={move |app: &mut Tern, _| toggle(app, id, Toggle::Wrap)}><i:check/>{tr!("sqlite.cell.wrap")}</button>
					<button ref=fmt class="sq-ce-tg" role="switch" aria-checked="false"
						title={tr!("sqlite.cell.auto_format_pretty_print_on_loading_compact")}
						on:click={move |app: &mut Tern, _| toggle(app, id, Toggle::Format)}><i:check/>{tr!("sqlite.cell.format")}</button>
					<button ref=sort class="sq-ce-tg" role="switch" aria-checked="false"
						title={tr!("sqlite.cell.sort_keys_when_pretty_print_is_on")}
						on:click={move |app: &mut Tern, _| toggle(app, id, Toggle::SortKeys)}><i:check/>{tr!("sqlite.cell.sort_keys")}</button>
					<span class="sq-sp"/>
					<span ref=tools class="sq-ce-tools"/>
					<button ref=import class="icon-btn sq-hb" aria-label={tr!("sqlite.cell.import_from_file")}
						on:click={move |app: &mut Tern, _| ask_import(app, id, false)}><i:download/></button>
					<button ref=export class="icon-btn sq-hb" aria-label={tr!("sqlite.cell.export_to_file")}
						on:click={move |app: &mut Tern, _| ask_export(app, id, false)}><i:share/></button>
					<button ref=null class="icon-btn sq-hb" aria-label={tr!("sqlite.cell.set_as_null")}
						on:click={move |app: &mut Tern, _| set_null(app, id)}><i:slash-circle/></button>
					<button class="icon-btn sq-hb" aria-label={tr!("sqlite.cell.more_cell_actions")} title={tr!("sqlite.cell.more_cell_actions")}
						on:click={move |app: &mut Tern, ev| more(app, id, ev)}><i:more/></button>
				</div>
				<div ref=body class="sq-ce-body">
					<div ref=code_box class="sq-ce-code"/>
					<div ref=image_box class="sq-ce-image"/>
					<div ref=note class="sq-ce-note" role="note">
						<span class="sq-ring"><i:eye-off/></span>
						<div ref=note_t class="sq-empty-t"/>
						<div ref=note_s class="sq-empty-s"/>
					</div>
					<span ref=null_mark class="sq-ce-null" aria-hidden="true">"NULL"</span>
				</div>
				<div ref=ext class="sq-ce-ext" role="status">
					<i:open/>
					<span ref=ext_t class="sq-ce-ext-t"/>
					<button class="btn sm" on:click={move |app: &mut Tern, _| external_apply(app, id)}>{tr!("sqlite.cell.apply_from_file")}</button>
					<button class="btn sm quiet" on:click={move |app: &mut Tern, _| external_cancel(app, id)}>{tr!("sqlite.cell.cancel")}</button>
				</div>
				<div class="sq-ce-foot">
					<span class="sq-ce-msgs">
						<span ref=info class="sq-ce-info"/>
						<span ref=error class="sq-ce-err" role="alert"/>
					</span>
					<button ref=ovr class="sq-chip sq-ce-ovr" title={tr!("sqlite.cell.typing_inserts_click_or_press_insert_to")}
						on:click={move |app: &mut Tern, _| toggle_overwrite(app, id)}>{tr!("sqlite.cell.insert")}</button>
					<button ref=apply class="btn sm sq-ce-apply"
						on:click={move |app: &mut Tern, _| apply(app, id)}>
						<span class="lbl">{tr!("sqlite.cell.apply")}</span><Kbds keys={&["⌘", "⏎"]}/>
					</button>
				</div>
			</div>
		</section>
	);
	Empty::default()
		.icon(Icon::Pen)
		.title(tr!("sqlite.cell.no_cell_selected"))
		.body(tr!("sqlite.cell.select_a_cell_in_browse_or_in"))
		.skin(stencil_kit::EmptySkin {
			root: "sq-empty",
			icon: "sq-ring",
			title: "sq-empty-t",
			body: "sq-empty-s",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	let ro = Chip::default()
		.label(tr!("sqlite.cell.read_only"))
		.class("sq-chip")
		.mount(ui, r.head)
		.root;
	ui.add_class(ro, "ro");
	Toolbar::attach(ui, r.bar);
	let rtl = TextArea::default()
		.label(tr!("sqlite.cell.right_to_left_text"))
		.spellcheck(false)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, _| rtl_input(app, id))
		.mount(ui, r.body);
	ui.add_class(rtl.root, "sq-ce-rtl");
	ui.set_attr(rtl.input, "dir", "rtl");
	ui.insert_before(r.body, rtl.root, Some(r.image_box));
	let mode_sel = Select::default()
		.options(
			Mode::ALL
				.iter()
				.map(|m| SelectOption::new(*m, m.label()).icon(m.icon()))
				.collect(),
		)
		.value(Mode::Text)
		.label(tr!("sqlite.cell.mode"))
		.sm(true)
		.on_change(move |app: &mut Tern, mode: &Mode| set_mode(app, id, *mode))
		.mount(ui, r.mode_slot);
	ui.set_attr(mode_sel.root(), "title", tr!("sqlite.cell.editor_mode"));
	let editor_id = super::code_id(id, SLOT);
	let code = CodeView::mount(ui, r.code_box, editor_id, 0, Layout::Block);
	let hex = HexEditor::mount(ui, r.body, id);
	let image = ImageView::mount(ui, r.image_box, r.tools, editor_id);
	for (node, chord) in [
		(r.import, Chord::Import),
		(r.export, Chord::Export),
		(r.null, Chord::SetNull),
		(r.apply, Chord::Apply),
	] {
		ui.set_attr(node, "title", title(chord));
	}
	ui.set_attr(r.apply, "title", tr!("sqlite.cell.apply_data_to_cell"));
	CellView {
		root: r.root,
		empty: r.empty,
		main: r.main,
		place: r.place,
		ro,
		mode_sel,
		toggles: [r.auto, r.wrap, r.fmt, r.sort],
		mutators: [r.import, r.null],
		tools: r.tools,
		code_box: r.code_box,
		code,
		doc: None,
		rtl,
		hex,
		image_box: r.image_box,
		image,
		note: r.note,
		note_t: r.note_t,
		note_s: r.note_s,
		null_mark: r.null_mark,
		ext: r.ext,
		ext_t: r.ext_t,
		info: r.info,
		error: r.error,
		ovr: r.ovr,
		apply_btn: r.apply,
		cell: None,
		mode: Mode::Text,
		null: false,
		bom: Vec::new(),
		data: Vec::new(),
		unshown: false,
		modified: false,
		read_only: true,
		why: tr!("sqlite.cell.no_cell_is_selected"),
		stale: false,
		invalid: None,
		jobs: Vec::new(),
		external: None,
		resolving: None,
		ro_due: false,
		writing: false,
		overwrite: false,
		waker: stencil_thread::Wake::Noop,
		applied: None,
		shown_info: String::new(),
	}
}

impl CellView {
	/// Whether jobs run (a cell read, an evaluation).
	pub const fn busy(&self) -> bool {
		!self.jobs.is_empty()
	}

	/// Whether the shown sheet waits for its picture: Image or SVG mode
	/// with the image view still decoding, parsing or not yet drawn sharp
	/// (its `settled`), which [`tick`] lands. A live SVG edit waiting for
	/// typing to pause comes due on the app's clock, not by waiting.
	pub fn picture_pending(&self, ui: &Ui<Tern>) -> bool {
		ui.has_class(self.root, "on")
			&& self.cell.is_some()
			&& matches!(self.mode, Mode::Image | Mode::Svg)
			&& !self.unshown
			&& !self.null
			&& !self.image.debouncing()
			&& !self.image.settled()
	}

	/// The editor's mode.
	pub const fn mode(&self) -> Mode {
		self.mode
	}

	/// Whether edits wait to be applied or resolved.
	pub const fn pending(&self) -> bool {
		self.modified || self.resolving.is_some()
	}

	/// Whether keyboard focus is inside the sheet.
	fn focused(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// The code view's text.
	fn text(&self) -> String {
		self.doc.as_ref().map_or_default(|d| d.text.to_string())
	}

	/// The edited value's bytes (`None`: `NULL`).
	fn bytes(&self, ui: &Ui<Tern>) -> Option<Vec<u8>> {
		if self.null {
			return None;
		}
		if self.unshown {
			return Some(self.data.clone());
		}
		Some(match self.mode {
			Mode::Binary => self.hex.bytes().to_vec(),
			Mode::Image => self.data.clone(),
			Mode::RtlText => [self.bom.as_slice(), ui.input_value(self.rtl.input).as_bytes()].concat(),
			Mode::Svg => self.text().into_bytes(),
			_ => [self.bom.as_slice(), self.text().as_bytes()].concat(),
		})
	}
}

/// A chord's tooltip: its label and keys.
fn title(chord: Chord) -> String {
	let caps = crate::view::keymap::shown_caps(&crate::view::keymap::Action::Sqlite(
		crate::view::keymap::SqliteChord::Cell(chord),
	));
	if caps.is_empty() {
		chord.label().into_owned()
	} else {
		format!("{}  {}", chord.label(), caps.concat())
	}
}

/// A chord's keycaps for a menu's `.sub`.
fn caps(chord: Chord) -> stencil_ui::Fragment<Tern> {
	let caps = crate::view::keymap::shown_caps(&crate::view::keymap::Action::Sqlite(
		crate::view::keymap::SqliteChord::Cell(chord),
	));
	crate::view::menus::chord(&caps)
}

/// Block `id`'s sheet with the UI and the settings.
fn parts(app: &mut Tern, id: u64) -> Option<(&mut Ui<Tern>, &mut CellView, &SqliteSettings)> {
	let Tern { ui, stage, session, .. } = app;
	let view = stage.sqlite_mut(id)?;
	Some((ui, &mut view.cell, &session.settings.sqlite))
}

/// Remembers the window's waker for the views.
fn keep_waker(app: &mut Tern, id: u64) {
	let waker = EditorHost::waker(app);
	if let Some(view) = app.stage.sqlite_mut(id)
		&& matches!(view.cell.waker, stencil_thread::Wake::Noop)
	{
		view.cell.waker = waker;
	}
}

/// The current cell of block `id`'s grid moved to `cell` (or there is none).
///
/// Also called when its value changed after a fetch: the grids call it. Moving
/// away from unapplied edits asks to apply them first (DB4S
/// `promptSaveData`).
pub fn follow(app: &mut Tern, id: u64, cell: Option<CellRef>) {
	keep_waker(app, id);
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if let Some(resolving) = cv.resolving.as_mut() {
		if cv.writing {
			// Apply's own write hands the stored value back.
			if let Some(new) = cell.as_ref().filter(|new| resolving.cell.same(new)) {
				resolving.cell.clone_from(new);
				if let Some(old) = cv.cell.as_mut().filter(|old| old.same(new)) {
					old.clone_from(new);
				}
			}
		} else {
			resolving.next = Next::To(cell);
		}
		return;
	}
	match (&mut cv.cell, &cell) {
		(Some(old), Some(new)) if old.same(new) => {
			let changed = old.value != new.value || old.editable != new.editable;
			*old = new.clone();
			if changed && !cv.modified {
				reload(ui, cv, settings);
			}
			app.render();
			return;
		},
		(None, None) => return,
		_ => {},
	}
	// Whatever the sheet's read-only state became since the edit, the
	// edits are resolved first (DB4S `setCurrentIndex`).
	if cv.modified && cv.cell.is_some() {
		ask_unsaved(app, id, Next::To(cell), None, true);
		return;
	}
	cv.cell = cell;
	reload(ui, cv, settings);
	app.render();
}

/// Runs `then` once block `id`'s unapplied cell edits are resolved.
///
/// At once when there are none (returns false); else after asking Apply,
/// Discard or Cancel (returns true), `then` running after Apply's write
/// finished or after Discard, never after Cancel or a refused write. The
/// grids, Browse's filters and the close chain call it before replacing
/// what the sheet edits.
pub fn resolve_then(app: &mut Tern, id: u64, then: impl FnOnce(&mut Tern) + 'static) -> bool {
	let Some(cv) = app.stage.sqlite_mut(id).map(|v| &mut v.cell) else {
		then(app);
		return false;
	};
	if let Some(resolving) = cv.resolving.as_mut() {
		resolving.then.push(Box::new(then));
		return true;
	}
	if !cv.modified || cv.cell.is_none() {
		then(app);
		return false;
	}
	ask_unsaved(app, id, Next::Stay, Some(Box::new(then)), true);
	true
}

/// Asks whether to apply the unapplied edits before going on (DB4S
/// `promptSaveData`).
///
/// Keeps the edited cell as Apply's target: `next`
/// is the cell to follow afterwards, `then` what runs; `cancel` offers
/// Cancel (keep editing, nothing runs).
fn ask_unsaved(app: &mut Tern, id: u64, next: Next, then: Option<Then>, cancel: bool) {
	let Some(cv) = app.stage.sqlite_mut(id).map(|v| &mut v.cell) else {
		return;
	};
	let Some(cell) = cv.cell.clone() else {
		return;
	};
	let at = format!("row={}, column={}", cell.row + 1, cell.name);
	cv.resolving = Some(Resolving { cell, next, then: then.into_iter().collect() });
	tracing::debug!(block = id, cancel, "cell edits: asking apply or discard");
	let mut buttons =
		vec![tr!("sqlite.cell.apply").into_owned(), tr!("sqlite.cell.discard").into_owned()];
	if cancel {
		buttons.push(tr!("sqlite.cell.cancel").into_owned());
	}
	let message = MessageBox {
		kind: MessageKind::Question,
		title: Some(tr!("sqlite.cell.unsaved_data_in_the_cell_editor").into_owned()),
		message: tr!("sqlite.cell.unsaved_data_in_the_cell_editor").into_owned(),
		detail: Some(format!(
			"The cell editor contains data not yet applied to the database.\nDo you want to apply \
			 the edited data to {at}?"
		)),
		buttons,
		default: 0,
		cancel: cancel.then_some(2),
		checkbox: None,
	};
	super::message_box_then(app, message, move |app, result| {
		answer(app, id, Asked::Unsaved, result);
	});
}

/// Apply in the "apply the edited data?" box: the buffer goes to the
/// edited cell.
fn apply_resolving(app: &mut Tern, id: u64) {
	let Some(cell) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.cell.resolving.as_ref())
		.map(|r| r.cell.clone())
	else {
		return;
	};
	apply_to(app, id, cell);
}

/// Discard in the "apply the edited data?" box: the cell shows again,
/// then the sheet moves on.
fn discard_resolving(app: &mut Tern, id: u64) {
	if let Some((ui, cv, settings)) = parts(app, id) {
		load(ui, cv, settings);
	}
	tracing::debug!(block = id, "cell edits discarded");
	resolved(app, id);
}

/// Cancel (or a refused write): the edits stay, nothing waiting runs and
/// the sheet keeps its cell.
fn cancel_resolving(app: &mut Tern, id: u64) {
	if let Some((ui, cv, settings)) = parts(app, id)
		&& cv.resolving.take().is_some()
	{
		tracing::debug!(block = id, "cell edits kept");
		show(ui, cv, settings);
	}
	app.render();
}

/// The edits are applied or discarded: the cell the grids moved to
/// meanwhile shows, then what waited runs.
fn resolved(app: &mut Tern, id: u64) {
	let Some(resolving) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.cell.resolving.take())
	else {
		return;
	};
	tracing::debug!(block = id, waiting = resolving.then.len(), "cell edits resolved");
	if let Next::To(next) = resolving.next {
		follow(app, id, next);
	}
	for then in resolving.then {
		then(app);
	}
}

/// Edits `cell` (a double-click, the grid's Edit cell): shows the sheet
/// with it loaded and the editor focused (DB4S `doubleClickTable`).
pub fn open(app: &mut Tern, id: u64, cell: CellRef) {
	super::set_sheet(app, id, Some(Sheet::Cell));
	follow(app, id, Some(cell));
	focus_editor(app, id);
}

/// Loads the cell now when the sheet shows, else once it does.
fn reload(ui: &mut Ui<Tern>, cv: &mut CellView, settings: &SqliteSettings) {
	if ui.has_class(cv.root, "on") {
		load(ui, cv, settings);
	} else {
		cv.stale = true;
	}
}

/// Fills the editors from the cell (DB4S `loadData`): Auto-switch picks
/// the mode, edits are gone.
fn load(ui: &mut Ui<Tern>, cv: &mut CellView, settings: &SqliteSettings) {
	cv.stale = false;
	cv.modified = false;
	cv.invalid = None;
	let Some(cell) = cv.cell.clone() else {
		show(ui, cv, settings);
		return;
	};
	cv.null = cell.value.is_null();
	let bytes = cell.value.bytes().into_owned();
	if settings.auto_switch_mode {
		cv.mode = Mode::for_kind(data::kind_of(&cell.value));
	}
	fill(ui, cv, settings, bytes);
}

/// Puts `bytes` (ignored while the editor holds `NULL`) in the editor of
/// the current mode (DB4S `setDataInBuffer`).
fn fill(ui: &mut Ui<Tern>, cv: &mut CellView, settings: &SqliteSettings, bytes: Vec<u8>) {
	let kind = if cv.null {
		Kind::Null
	} else {
		data::kind(&bytes)
	};
	cv.unshown = false;
	cv.bom.clear();
	let (bom, rest) = data::split_bom(&bytes);
	let note = |cv: &mut CellView, ui: &mut Ui<Tern>, t: &str, s: &str| {
		cv.unshown = true;
		ui.set_text(cv.note_t, t);
		ui.set_text(cv.note_s, s);
	};
	match cv.mode {
		Mode::Binary => cv
			.hex
			.set_bytes(ui, if cv.null { Vec::new() } else { bytes.clone() }),
		Mode::Image => match kind {
			Kind::Image(image) => load_image(ui, cv, &bytes, image.format.extension()),
			Kind::Svg { .. } => load_image(ui, cv, &bytes, "svg"),
			Kind::Null => note(cv, ui, "NULL", &tr!("sqlite.cell.import_an_image_file_to_set_one")),
			_ => note(
				cv,
				ui,
				&tr!("sqlite.cell.not_an_image"),
				&tr!("sqlite.cell.this_data_isn_t_an_image_tern"),
			),
		},
		Mode::Svg if matches!(kind, Kind::Image(_) | Kind::Binary) => {
			note(
				cv,
				ui,
				&tr!("sqlite.cell.not_svg"),
				&tr!("sqlite.cell.this_data_isn_t_text_try_switching"),
			);
		},
		Mode::RtlText | Mode::Text | Mode::Json | Mode::Xml | Mode::Evaluation
			if matches!(kind, Kind::Image(_)) =>
		{
			note(
				cv,
				ui,
				&tr!("sqlite.cell.image_data_can_t_be_viewed_in"),
				&tr!("sqlite.cell.try_switching_to_image_or_binary_mode"),
			);
		},
		Mode::RtlText | Mode::Text | Mode::Json | Mode::Xml | Mode::Evaluation
			if kind == Kind::Binary =>
		{
			note(
				cv,
				ui,
				&tr!("sqlite.cell.binary_data_can_t_be_viewed_in"),
				&tr!("sqlite.cell.try_switching_to_binary_mode"),
			);
		},
		Mode::RtlText => {
			cv.bom = bom.to_vec();
			cv.rtl.set_value(ui, &String::from_utf8_lossy(rest));
		},
		Mode::Text | Mode::Json | Mode::Xml | Mode::Evaluation | Mode::Svg => {
			cv.bom = if cv.mode == Mode::Svg {
				Vec::new()
			} else {
				bom.to_vec()
			};
			let raw =
				String::from_utf8_lossy(if cv.mode == Mode::Svg { &bytes } else { rest }).into_owned();
			let text = if settings.indent_compact {
				match cv.mode {
					Mode::Json => json::pretty(&raw, 4, keys(settings)).unwrap_or(raw),
					Mode::Xml => xml::pretty(&raw, usize::from(settings.tab_size.max(1))).unwrap_or(raw),
					_ => raw,
				}
			} else {
				raw
			};
			set_doc(ui, cv, &text);
			if cv.mode == Mode::Svg && !cv.null {
				load_image(ui, cv, text.as_bytes(), "svg");
			}
		},
	}
	cv.data = bytes;
	if let Some(doc) = cv.doc.as_ref() {
		cv.code.set_diagnostics(ui, doc, Vec::new());
	}
	show(ui, cv, settings);
}

/// JSON key order for the settings.
const fn keys(settings: &SqliteSettings) -> json::Keys {
	if settings.sort_keys {
		json::Keys::Sorted
	} else {
		json::Keys::Document
	}
}

/// Shows `bytes` in the image view.
fn load_image(ui: &mut Ui<Tern>, cv: &mut CellView, bytes: &[u8], ext: &str) {
	let waker = cv.waker.clone();
	cv.image.load(
		ui,
		Arc::from(bytes),
		&tr!("sqlite.cell.cell_ext", ext = stencil_i18n::Arg::display(&(ext))),
		&waker,
	);
	cv.image.zoom(ui, Zoom::Fit, None);
}

/// Replaces the code view's text (a new document when the grammar
/// changes; the view starts over either way).
fn set_doc(ui: &mut Ui<Tern>, cv: &mut CellView, text: &str) {
	let path = cv.mode.grammar_path();
	let read_only = cv.read_only.then(|| cv.why.to_string());
	match cv.doc.as_mut() {
		Some(doc) if doc.meta.path == path => {
			doc.reset(Rope::from(text));
			doc.meta.read_only = read_only;
		},
		_ => {
			let waker = cv.waker.clone();
			let mut meta = FileMeta::new(
				path,
				stencil_code::Kind::Code,
				text.len() as u64,
				Default::default(),
				false,
			);
			meta.read_only = read_only;
			meta.indent = stencil_textbuf::encoding::Indent::Spaces(4);
			let mut doc = Document::new(Rope::from(text), meta, &waker);
			// A new document reads as lost to the view: it starts over.
			doc.version = cv.doc.as_ref().map_or(1, |d| d.version + 1);
			cv.doc = Some(doc);
		},
	}
	if let Some(doc) = cv.doc.as_ref() {
		cv.code.show(ui, doc);
	}
}

/// Brings the chrome up to date with the sheet's state.
fn show(ui: &mut Ui<Tern>, cv: &mut CellView, settings: &SqliteSettings) {
	let has = cv.cell.is_some();
	ui.toggle_class(cv.empty, "off", has);
	ui.toggle_class(cv.main, "on", has);
	let Some(cell) = cv.cell.as_ref() else {
		return;
	};
	let place = match (&cell.table, cell.source) {
		(Some(t), _) => tr!(
			"sqlite.cell.value_1_row_value_2_value_3",
			value_1 = stencil_i18n::Arg::display(&(t.name)),
			value_2 = stencil_i18n::Arg::display(&(cell.row + 1)),
			value_3 = stencil_i18n::Arg::display(&(cell.name))
		),
		(None, _) => tr!(
			"sqlite.cell.result_row_value_1_value_2",
			value_1 = stencil_i18n::Arg::display(&(cell.row + 1)),
			value_2 = stencil_i18n::Arg::display(&(cell.name))
		),
	};
	ui.set_text(cv.place, &place);
	ui.set_attr(
		cv.place,
		"title",
		tr!(
			"sqlite.cell.editing_row_value_1_column_value_2",
			value_1 = stencil_i18n::Arg::display(&(cell.row + 1)),
			value_2 = stencil_i18n::Arg::display(&(cell.name))
		),
	);
	ui.toggle_class(cv.ro, "on", cv.read_only);
	ui.set_attr(cv.ro, "title", cv.why.clone());
	cv.mode_sel.set_value(ui, Some(cv.mode));
	let mode = cv.mode;
	ui.set_attr(cv.main, "data-mode", mode.code());
	let code = mode.coded() && !cv.unshown;
	ui.toggle_class(cv.code_box, "on", code);
	ui.toggle_class(cv.rtl.root, "on", mode == Mode::RtlText && !cv.unshown);
	ui.toggle_class(cv.hex.root, "on", mode == Mode::Binary);
	ui.toggle_class(cv.image_box, "on", matches!(mode, Mode::Image | Mode::Svg) && !cv.unshown);
	ui.toggle_class(cv.tools, "on", matches!(mode, Mode::Image | Mode::Svg) && !cv.unshown);
	ui.toggle_class(cv.note, "on", cv.unshown);
	ui.toggle_class(cv.null_mark, "on", cv.null && !cv.unshown);
	ui.set_text(
		cv.null_mark,
		if settings.null_text.is_empty() {
			"NULL"
		} else {
			&settings.null_text
		},
	);
	ui.toggle_class(cv.ovr, "on", mode != Mode::Image && !cv.unshown && !cv.read_only);
	ui.toggle_class(cv.ovr, "ovr", cv.overwrite);
	let (label, title) = if cv.overwrite {
		("Overwrite", "Typing overwrites; click (or press Insert) to insert instead")
	} else {
		("Insert", "Typing inserts; click (or press Insert) to overwrite instead")
	};
	ui.set_text(cv.ovr, label);
	ui.set_attr(cv.ovr, "title", title);
	ui.set_attr(cv.ovr, "aria-pressed", if cv.overwrite { "true" } else { "false" });
	if cv.read_only {
		ui.set_attr(cv.rtl.input, "readonly", "");
	} else {
		ui.remove_attr(cv.rtl.input, "readonly");
	}
	cv.hex.set_read_only(ui, cv.read_only);
	for node in cv.mutators.into_iter().chain([cv.apply_btn]) {
		if cv.read_only {
			ui.set_attr(node, "disabled", "");
		} else {
			ui.remove_attr(node, "disabled");
		}
	}
	ui.toggle_class(cv.apply_btn, "dirty", cv.modified);
	let on = [
		settings.auto_switch_mode,
		settings.editor_word_wrap,
		settings.indent_compact,
		settings.sort_keys,
	];
	for (node, on) in cv.toggles.iter().zip(on) {
		ui.toggle_class(*node, "on", on);
		ui.set_attr(*node, "aria-checked", if on { "true" } else { "false" });
	}
	// Sort keys only while formatting (DB4S).
	if settings.indent_compact {
		ui.remove_attr(cv.toggles[3], "disabled");
	} else {
		ui.set_attr(cv.toggles[3], "disabled", "");
	}
	ui.toggle_class(
		cv.toggles[1],
		"off",
		!matches!(
			mode,
			Mode::Text | Mode::RtlText | Mode::Json | Mode::Xml | Mode::Svg | Mode::Evaluation
		),
	);
	update_info(ui, cv);
	let err = cv.invalid.as_ref().map_or_default(ToString::to_string);
	ui.set_text(cv.error, &err);
	ui.toggle_class(cv.error, "on", !err.is_empty());
	match &cv.external {
		Some(ext) => {
			ui.toggle_class(cv.ext, "on", true);
			ui.toggle_class(cv.ext, "changed", ext.changed);
			let name = ext
				.path
				.file_name()
				.map_or_default(|n| n.to_string_lossy().into_owned());
			ui.set_text(
				cv.ext_t,
				&if ext.changed {
					tr!(
						"sqlite.cell.name_changed_apply_the_saved_data_to",
						name = stencil_i18n::Arg::display(&(name))
					)
				} else {
					tr!(
						"sqlite.cell.opened_name_in_its_default_app_edit",
						name = stencil_i18n::Arg::display(&(name))
					)
				},
			);
			ui.set_attr(cv.ext_t, "title", ext.path.to_string_lossy().into_owned());
		},
		None => ui.toggle_class(cv.ext, "on", false),
	}
}

/// The info line for the edited data (DB4S `updateCellInfoAndMode`).
fn update_info(ui: &mut Ui<Tern>, cv: &mut CellView) {
	let text = match cv.bytes(ui) {
		None => data::info_text(Kind::Null, b""),
		Some(bytes) => {
			let kind = data::kind(&bytes);
			let mut line = data::info_text(kind, &bytes);
			if cv.mode == Mode::Binary {
				let (at, _) = cv.hex.caret();
				let sel = cv.hex.selection();
				if sel.is_empty() {
					write!(line, " · offset {at:#x}").ok();
				} else {
					write!(line, " · {} selected at {:#x}", sel.len(), sel.start).ok();
				}
			}
			if cv.jobs.iter().any(|j| matches!(j, Job::Eval(..))) {
				line.push_str(" · evaluating…");
			}
			line
		},
	};
	if text != cv.shown_info {
		ui.set_text(cv.info, &text);
		ui.set_attr(cv.info, "title", text.clone());
		cv.shown_info = text;
	}
}

/// Brings the sheet up to date with the view and its block: read-only
/// state, the settings, a cell waiting to load.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let _span = tracing::trace_span!("sqlite_cell_sync").entered();
	let writable = view.writable();
	let cv = &mut view.cell;
	let (read_only, why) = match &cv.cell {
		None => (true, tr!("sqlite.cell.no_cell_is_selected")),
		Some(c) if c.source == Source::Execute => {
			(true, tr!("sqlite.cell.query_results_are_read_only"))
		},
		Some(_) if block.area != Area::Browse => {
			(true, tr!("sqlite.cell.show_browse_data_to_edit_its_cells"))
		},
		Some(_) if !writable => (true, tr!("sqlite.cell.the_database_is_open_read_only")),
		Some(c) if !c.editable => (true, tr!("sqlite.cell.this_table_or_view_can_t_be")),
		Some(_) => (false, std::borrow::Cow::Borrowed("")),
	};
	// DB4S `setReadOnly`: unapplied edits are applied or discarded before
	// the editor turns read-only (`tick` asks); until then it stays as it
	// was.
	let hold = read_only && !cv.read_only && cv.modified && cv.cell.is_some();
	if hold != cv.ro_due {
		cv.ro_due = hold;
		if hold {
			let now = ui.now;
			ui.wake_at(now);
		}
	}
	if !hold && (read_only, &why) != (cv.read_only, &cv.why) {
		tracing::debug!(block = view.id, read_only, why = %why, "cell editor access");
		cv.read_only = read_only;
		if let Some(doc) = cv.doc.as_mut() {
			doc.meta.read_only = read_only.then(|| why.to_string());
		}
		cv.why = why;
	}
	let phone = super::phone_query::on(ui);
	let key = (settings.editor_word_wrap, settings.browse_font_size, phone);
	if cv.applied != Some(key) {
		cv.applied = Some(key);
		cv.code.set_line_numbers(ui, !phone);
		let points = settings.browse_font_size.max(8);
		cv.code.set_font(ui, super::code_font_px(points));
		ui.style(cv.main)
			.var("--sq-ce-font", Length::Px(super::font_px(points)));
		ui.toggle_class(cv.main, "wrap", settings.editor_word_wrap);
		if let Some(doc) = cv.doc.as_ref() {
			let wrap = if settings.editor_word_wrap {
				stencil_code::WrapMode::Whitespace
			} else {
				stencil_code::WrapMode::Never
			};
			cv.code.set_wrap(ui, doc, wrap);
		}
	}
	if cv.stale {
		load(ui, cv, settings);
	} else {
		show(ui, cv, settings);
	}
	if cv.mode == Mode::Binary {
		cv.hex.render(ui);
	}
}

/// Advances block `id`'s sheet: the code view, the image, the external
/// file's watch; whether frames are needed.
pub fn tick(app: &mut Tern, id: u64, window: bool) -> bool {
	let _span = tracing::trace_span!("sqlite_cell_tick").entered();
	watch(app, id);
	let ask = app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.cell.ro_due && v.cell.modified && v.cell.resolving.is_none());
	if ask {
		ask_unsaved(app, id, Next::Stay, None, false);
	}
	let now = app.ui.now;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return false;
	};
	let cv = &mut view.cell;
	if !ui.has_class(cv.root, "on") || cv.cell.is_none() {
		return false;
	}
	let mut frames = false;
	if cv.mode.coded()
		&& !cv.unshown
		&& let Some(doc) = cv.doc.as_mut()
	{
		frames |= cv.code.tick(ui, doc, now, window);
	}
	if matches!(cv.mode, Mode::Image | Mode::Svg) && !cv.unshown {
		frames |= cv.image.tick(ui, now);
	}
	frames
}

/// Code view `SLOT` of block `id` with its document
/// (`CodeHost::code`).
pub fn code(app: &mut Tern, id: u64) -> Option<CodeMut<'_, Tern>> {
	let Tern { ui, stage, .. } = app;
	let cv = &mut stage.sqlite_mut(id)?.cell;
	let doc = cv.doc.as_mut()?;
	Some(CodeMut { ui, view: &mut cv.code, doc: DocMut::Ref(doc) })
}

/// Whether keyboard focus is in an Edit Cell sheet's code view (Tern's
/// editor chords apply there).
pub fn editor_focused(app: &Tern) -> bool {
	app.stage
		.sqlite_views_ref()
		.any(|v| v.cell.mode.coded() && v.cell.code.focused(&app.ui))
}

/// The image view of block `id`'s sheet (`EditorHost::image`).
pub fn image(app: &mut Tern, id: u64) -> Option<ImageMut<'_, Tern>> {
	let Tern { ui, stage, .. } = app;
	let cv = &mut stage.sqlite_mut(id)?.cell;
	Some(ImageMut { ui, view: &mut cv.image })
}

/// The code view applied an edit (`CodeHost::edited`): the buffer is
/// modified; an SVG's preview follows.
pub fn edited(app: &mut Tern, id: u64, _tx: &Transaction) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	cv.modified = true;
	cv.null = false;
	if cv.invalid.take().is_some() {
		ui.set_text(cv.error, "");
		ui.toggle_class(cv.error, "on", false);
	}
	if cv.mode == Mode::Svg {
		let waker = cv.waker.clone();
		let text = cv.text();
		cv.image.set_svg_source(ui, &text, &waker);
	}
	show(ui, cv, settings);
}

/// The code view's selection moved (`CodeHost::selection_changed`):
/// nothing in the sheet depends on it.
pub const fn selection_changed(_app: &mut Tern, _id: u64) {}

/// The user tried to edit a read-only cell (`CodeHost::refused`): says
/// why.
pub fn refused(app: &mut Tern, id: u64) {
	let why = app.stage.sqlite(id).map_or("", |v| v.cell.why.as_ref());
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Info,
		&tr!("sqlite.cell.this_cell_is_read_only"),
		why,
	);
}

/// The code view's context menu (`CodeHost::menu`).
pub fn menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &MenuContext) {
	let (selection, read_only) = match at {
		MenuContext::Text { selection, read_only, .. } => (*selection, *read_only),
		_ => (false, true),
	};
	let editor = super::code_id(id, SLOT);
	let command =
		|label: &str, icon: Icon, keys: &str, cmd: stencil_ui::EditCommand, disabled: bool| {
			MenuItem::new(label)
				.lead(icon)
				.sub(crate::view::menus::glyphs(keys))
				.disabled(disabled)
				.on_click(move |app: &mut Tern| stencil_code::command(app, editor, 0, cmd))
		};
	let mut items = vec![
		command("Cut", Icon::Slash, "⌘X", stencil_ui::EditCommand::Cut, !selection || read_only),
		command("Copy", Icon::Copy, "⌘C", stencil_ui::EditCommand::Copy, !selection),
		MenuItem::new(tr!("sqlite.cell.paste"))
			.lead(Icon::Clipboard)
			.sub(crate::view::menus::glyphs("⌘V"))
			.disabled(read_only)
			.on_click(move |app: &mut Tern| {
				EditorHost::request_paste(app, editor);
			}),
		command("Select All", Icon::Selection, "⌘A", stencil_ui::EditCommand::SelectAll, false),
		MenuItem::separator(),
	];
	items.extend(cell_items(app, id));
	crate::view::menus::open_at(app, x, y, items);
}

/// The hex editor's context menu at viewport (`x`, `y`).
fn hex_menu(app: &mut Tern, id: u64, x: f32, y: f32) {
	let selection = app
		.stage
		.sqlite(id)
		.is_some_and(|v| !v.cell.hex.selection().is_empty());
	let mut items = vec![
		MenuItem::new(tr!("sqlite.cell.copy"))
			.lead(Icon::Copy)
			.sub(crate::view::menus::glyphs("⌘C"))
			.disabled(!selection)
			.on_click(move |app: &mut Tern| hex::copy_selection(app, id)),
		MenuItem::new(tr!("sqlite.cell.select_all"))
			.lead(Icon::Selection)
			.sub(crate::view::menus::glyphs("⌘A"))
			.on_click(move |app: &mut Tern| hex::select_all(app, id)),
		MenuItem::separator(),
	];
	items.extend(cell_items(app, id));
	crate::view::menus::open_at(app, x, y, items);
}

/// The sheet's own actions as menu rows.
fn cell_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.sqlite(id) else {
		return Vec::new();
	};
	let cv = &view.cell;
	let s = &app.session.settings.sqlite;
	let ro = cv.read_only;
	let item = |chord: Chord, icon: Icon, disabled: bool| {
		MenuItem::new(chord.label().trim_start_matches("Edit cell: "))
			.lead(icon)
			.sub(caps(chord))
			.disabled(disabled)
			.on_click(move |app: &mut Tern| self::chord(app, id, chord))
	};
	let check = |chord: Chord, on: bool, disabled: bool| {
		MenuItem::new(chord.label().trim_start_matches("Edit cell: "))
			.checked(on)
			.sub(caps(chord))
			.disabled(disabled)
			.on_click(move |app: &mut Tern| self::chord(app, id, chord))
	};
	let hex = cv.mode == Mode::Binary;
	let mut items = vec![
		item(Chord::Apply, Icon::Check, ro || !cv.modified),
		item(Chord::SetNull, Icon::SlashCircle, ro),
		item(Chord::Discard, Icon::Revert, !cv.modified),
		MenuItem::separator(),
	];
	items.push(item(Chord::Import, Icon::Download, ro));
	if WINDOW_PATHS {
		items.push(item(Chord::ImportReference, Icon::Link, ro));
	}
	items.extend([
		item(Chord::Export, Icon::Share, cv.null),
		item(Chord::ExportDump, Icon::Binary, cv.null || !hex),
	]);
	if WINDOW_PATHS {
		items.push(item(Chord::OpenExternal, Icon::Open, cv.null));
	}
	items.extend([
		item(
			Chord::OpenDefault,
			Icon::Globe,
			cv.null || !matches!(cv.mode, Mode::Text | Mode::RtlText),
		),
		MenuItem::separator(),
		item(Chord::CopyHexAscii, Icon::Copy, !hex),
		check(Chord::Overwrite, cv.overwrite, ro),
		MenuItem::separator(),
		check(Chord::AutoSwitch, s.auto_switch_mode, false),
		check(Chord::WordWrap, s.editor_word_wrap, false),
		check(Chord::AutoFormat, s.indent_compact, false),
		check(Chord::SortKeys, s.sort_keys, !s.indent_compact),
	]);
	items
}

/// The ⋯ menu under its button.
fn more(app: &mut Tern, id: u64, ev: &Event) {
	let items = cell_items(app, id);
	crate::view::menus::toggle_below(app, ev.current, items);
}

/// Focuses the editor of the current mode.
pub(super) fn focus_editor(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let cv = &mut view.cell;
	match cv.mode {
		Mode::Binary => cv.hex.focus(ui),
		Mode::RtlText => cv.rtl.focus(ui),
		Mode::Image => cv.image.focus(ui),
		_ => cv.code.focus(ui),
	}
}

/// A settings toggle in the bar, spelled by its word in scenarios
/// (`sqlite cell wrap on`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Toggle {
	/// Auto-switch the mode by the data.
	#[op("auto-switch")]
	AutoSwitch,
	/// Word wrap.
	#[op("wrap")]
	Wrap,
	/// Auto-format JSON and XML.
	#[op("format")]
	Format,
	/// Sort JSON keys.
	#[op("sort-keys")]
	SortKeys,
}

/// Flips `which` (a persisted preference). Formatting toggles re-format
/// the buffer when it was edited, else reload the cell (DB4S).
pub fn toggle(app: &mut Tern, id: u64, which: Toggle) {
	let s = &mut app.session.settings.sqlite;
	match which {
		Toggle::AutoSwitch => s.auto_switch_mode = !s.auto_switch_mode,
		Toggle::Wrap => s.editor_word_wrap = !s.editor_word_wrap,
		Toggle::Format => s.indent_compact = !s.indent_compact,
		Toggle::SortKeys => {
			if !s.indent_compact {
				return;
			}
			s.sort_keys = !s.sort_keys;
		},
	}
	app.session.save_settings();
	if matches!(which, Toggle::Format | Toggle::SortKeys) {
		reformat(app, id);
	}
	app.render();
}

/// Re-formats the edited buffer, or reloads the cell when unedited.
fn reformat(app: &mut Tern, id: u64) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if !matches!(cv.mode, Mode::Json | Mode::Xml) {
		return;
	}
	if !cv.modified {
		load(ui, cv, settings);
		return;
	}
	let text = cv.text();
	let formatted = match (cv.mode, settings.indent_compact) {
		(Mode::Json, true) => json::pretty(&text, 4, keys(settings)).ok(),
		(Mode::Json, false) => json::compact(&text, json::Keys::Document).ok(),
		(_, true) => xml::pretty(&text, usize::from(settings.tab_size.max(1))).ok(),
		(_, false) => xml::compact(&text).ok(),
	};
	if let Some(formatted) = formatted {
		set_doc(ui, cv, &formatted);
		show(ui, cv, settings);
	}
}

/// Switches the editor to `mode`, carrying the buffer over.
pub fn set_mode(app: &mut Tern, id: u64, mode: Mode) {
	keep_waker(app, id);
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if cv.mode == mode {
		return;
	}
	let bytes = cv.bytes(ui).unwrap_or_default();
	let modified = cv.modified;
	cv.mode = mode;
	cv.invalid = None;
	fill(ui, cv, settings, bytes);
	cv.modified = modified;
	show(ui, cv, settings);
	app.render();
}

/// The right-to-left field changed.
fn rtl_input(app: &mut Tern, id: u64) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	cv.modified = true;
	cv.null = false;
	show(ui, cv, settings);
}

/// The hex editor changed its bytes.
fn hex_edited(app: &mut Tern, id: u64) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	cv.modified = true;
	cv.null = false;
	show(ui, cv, settings);
}

/// The hex editor's caret moved: the info line follows.
fn hex_moved(app: &mut Tern, id: u64) {
	if let Some((ui, cv, _)) = parts(app, id) {
		update_info(ui, cv);
	}
}

/// Switches every editor (text, right-to-left text, bytes) between
/// inserting and overwriting (DB4S `toggleOverwriteMode`); refused while
/// the cell is read-only.
pub fn toggle_overwrite(app: &mut Tern, id: u64) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if cv.read_only {
		refused(app, id);
		return;
	}
	cv.overwrite = !cv.overwrite;
	tracing::debug!(block = id, overwrite = cv.overwrite, "cell editor typing mode");
	cv.hex.set_overwrite(ui, cv.overwrite);
	cv.code.set_overwrite(cv.overwrite);
	let rtl = cv
		.overwrite
		.then(|| Box::new(Overwrite) as Box<dyn FieldBehavior>);
	ui.set_field_behavior(cv.rtl.input, rtl);
	show(ui, cv, settings);
}

/// The right-to-left text field's overwrite mode: typing replaces the
/// grapheme after the caret, never a line break; pastes and compositions
/// still insert.
struct Overwrite;

impl FieldBehavior for Overwrite {
	fn overwrite(&self) -> bool {
		true
	}
}

/// A key in the sheet: Insert switches between inserting and overwriting
/// in every editor mode.
fn key_down(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.key == Some(Key::Other(stencil_ui::Code::Insert)) {
		toggle_overwrite(app, id);
		ev.prevent();
		ev.stop();
	}
}

/// Set as NULL: empties the editors; Apply writes `NULL`.
pub fn set_null(app: &mut Tern, id: u64) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if cv.read_only || cv.cell.is_none() {
		return;
	}
	cv.null = true;
	cv.invalid = None;
	fill(ui, cv, settings, Vec::new());
	cv.modified = true;
	show(ui, cv, settings);
	focus_editor(app, id);
	app.render();
}

/// Esc: drops the edits and shows the cell again (DB4S `reject`).
pub fn discard(app: &mut Tern, id: u64) {
	if let Some((ui, cv, settings)) = parts(app, id) {
		load(ui, cv, settings);
	}
	app.render();
}

/// Replaces the buffer with `bytes` from elsewhere (an import, the
/// external file): Auto-switch picks the mode, the buffer is modified.
fn take_bytes(app: &mut Tern, id: u64, bytes: Vec<u8>) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	cv.null = false;
	cv.invalid = None;
	if settings.auto_switch_mode {
		cv.mode = Mode::for_kind(data::kind(&bytes));
	}
	fill(ui, cv, settings, bytes);
	cv.modified = true;
	show(ui, cv, settings);
}

/// Apply (⌘⏎): writes the edited value to the cell (DB4S `accept`);
/// nothing while an earlier Apply still asks or evaluates.
pub fn apply(app: &mut Tern, id: u64) {
	let Some((_, cv, _)) = parts(app, id) else {
		return;
	};
	if cv.resolving.is_some() {
		return;
	}
	let Some(cell) = cv.cell.clone() else {
		return;
	};
	if cv.read_only {
		refused(app, id);
		return;
	}
	apply_to(app, id, cell);
}

/// Writes the edited buffer to `cell`, the edited cell even if the grids
/// moved on. An "apply invalid data anyway?" box or an evaluation keeps
/// the edits resolving (follows wait) until it is answered or lands.
fn apply_to(app: &mut Tern, id: u64, cell: CellRef) {
	let Some((ui, cv, settings)) = parts(app, id) else {
		return;
	};
	if cv.null {
		write(app, id, &cell, Value::Null);
		return;
	}
	let bytes = cv.bytes(ui).unwrap_or_default();
	let old = cell.value.bytes().into_owned();
	if cv.unshown {
		// Data the mode can't show is written as it was.
		if cell.value.is_null() {
			write(app, id, &cell, Value::Blob(bytes));
		} else {
			done(app, id);
		}
		return;
	}
	let text = || String::from_utf8_lossy(&bytes).into_owned();
	match cv.mode {
		Mode::Text | Mode::RtlText => {
			if cell.value.is_null() || old != bytes {
				let value = match String::from_utf8(bytes) {
					Ok(text) => Value::Text(text),
					Err(e) => Value::Blob(e.into_bytes()),
				};
				write(app, id, &cell, value);
			} else {
				done(app, id);
			}
		},
		Mode::Json | Mode::Xml => {
			let body = cv.text();
			let checked = if cv.mode == Mode::Json {
				json::check(&body)
			} else {
				xml::check(&body)
			};
			if let Err(invalid) = checked {
				let what = if cv.mode == Mode::Json { "JSON" } else { "XML" };
				if let Some(doc) = cv.doc.as_ref() {
					let at = invalid.offset.min(doc.text.len());
					let end = (at + 1).min(doc.text.len());
					cv.code.set_diagnostics(ui, doc, vec![Diagnostic::error(
						at..end,
						invalid.message.clone(),
					)]);
				}
				let reason = invalid.to_string();
				cv.invalid = Some(invalid);
				show(ui, cv, settings);
				let value = Value::Text(format!("{}{body}", String::from_utf8_lossy(&cv.bom)));
				if cell.value.text() == body {
					// Nothing to write; the error stays underlined.
					unmodified(app, id);
					return;
				}
				// The edited cell stays the target while the box is up.
				cv.resolving.get_or_insert_with(|| Resolving {
					cell: cell.clone(),
					next: Next::Stay,
					then: Vec::new(),
				});
				let message = MessageBox {
					kind:     MessageKind::Warning,
					title:    Some(tr!("sqlite.cell.invalid_data_for_this_mode").into_owned()),
					message:  tr!("sqlite.cell.invalid_data_for_this_mode").into_owned(),
					detail:   Some(format!(
						"The cell contains invalid {what} data. Reason: {reason}. Do you really want to \
						 apply it to the cell?"
					)),
					buttons:  vec![
						tr!("sqlite.cell.apply").into_owned(),
						tr!("sqlite.cell.cancel").into_owned(),
					],
					default:  1,
					cancel:   Some(1),
					checkbox: None,
				};
				super::message_box_then(app, message, move |app, result| {
					answer(app, id, Asked::Invalid(value), result);
				});
			} else {
				let new = if settings.indent_compact {
					let compact = if cv.mode == Mode::Json {
						json::compact(&body, keys(settings))
					} else {
						xml::compact(&body)
					};
					compact.unwrap_or(body)
				} else {
					body
				};
				let new = [cv.bom.as_slice(), new.as_bytes()].concat();
				if cell.value.is_null() || old != new {
					write(app, id, &cell, Value::Text(String::from_utf8_lossy_owned(new)));
				} else {
					done(app, id);
				}
			}
		},
		Mode::Evaluation => {
			let expr = text();
			let Some(ticket) = app
				.stage
				.sqlite(id)
				.and_then(|v| v.db.as_ref())
				.map(|db| db.submit(Op::Value { sql: format!("SELECT {expr}") }))
			else {
				cancel_resolving(app, id);
				return;
			};
			if let Some((ui, cv, _)) = parts(app, id) {
				// The edited cell stays the target until the result lands.
				cv.resolving.get_or_insert_with(|| Resolving {
					cell: cell.clone(),
					next: Next::Stay,
					then: Vec::new(),
				});
				tracing::debug!(block = id, "cell expression evaluating");
				cv.jobs.push(Job::Eval(ticket, cell));
				update_info(ui, cv);
			}
		},
		Mode::Binary | Mode::Image => {
			if cell.value.is_null() || old != bytes {
				write(app, id, &cell, Value::Blob(bytes));
			} else {
				done(app, id);
			}
		},
		Mode::Svg => {
			if cell.value.is_null() || old != bytes {
				let value = if matches!(cell.value, Value::Blob(_)) {
					Value::Blob(bytes)
				} else {
					Value::Text(text())
				};
				write(app, id, &cell, value);
			} else {
				done(app, id);
			}
		},
	}
}

/// Writes `value` to `cell` through Browse Data; the edits are applied.
/// A read-only database refuses it: the edits stay and nothing waiting
/// runs.
fn write(app: &mut Tern, id: u64, cell: &CellRef, value: Value) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if !view.writable() {
		tracing::warn!(block = id, "cell write refused: the database is read-only");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.cell.read_only_database"),
			&tr!("sqlite.cell.reopen_it_writable_to_edit"),
		);
		cancel_resolving(app, id);
		return;
	}
	tracing::debug!(block = id, column = %cell.name, "cell value written");
	view.cell.writing = true;
	super::browse::apply_cell(app, id, cell, value);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.cell.writing = false;
	}
	done(app, id);
}

/// The edits are applied (or there was nothing to write).
fn done(app: &mut Tern, id: u64) {
	if let Some((ui, cv, _)) = parts(app, id) {
		cv.invalid = None;
		if let Some(doc) = cv.doc.as_ref() {
			cv.code.set_diagnostics(ui, doc, Vec::new());
		}
	}
	unmodified(app, id);
}

/// The buffer stands as the cell's value now: the edits are no longer
/// pending, and what waited on them goes on.
fn unmodified(app: &mut Tern, id: u64) {
	if let Some((ui, cv, settings)) = parts(app, id) {
		cv.modified = false;
		show(ui, cv, settings);
	}
	resolved(app, id);
	app.render();
}

/// Takes the sheet's landed jobs; whether any did.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let mut landed: Vec<Result<Result<CellRef, String>, _>> = Vec::new();
	let mut i = 0;
	while i < view.cell.jobs.len() {
		#[cfg(native)]
		let (Job::Load(ticket, _) | Job::Eval(ticket, _)) = view.cell.jobs[i];
		#[cfg(wasm)]
		let Job::Eval(ticket, _) = view.cell.jobs[i];
		let Some(reply) = view.inbox.take_ticket(ticket) else {
			i += 1;
			continue;
		};
		landed.push(match (view.cell.jobs.remove(i), reply) {
			#[cfg(native)]
			(Job::Load(_, cell), Reply::Cell(read)) => Ok(read.map(|read| CellRef {
				value: read.value,
				row: usize::try_from(read.row).unwrap_or(usize::MAX),
				..cell
			})),
			(Job::Eval(_, cell), Reply::Value(value)) => Err(Box::new((cell, value))),
			#[cfg(native)]
			(Job::Load(..), other) => {
				Ok(Err(tr!("sqlite.cell.unexpected_reply_other", other = format!("{:?}", other))))
			},
			(Job::Eval(_, cell), other) => Err(Box::new((
				cell,
				Err(tr!("sqlite.cell.unexpected_reply_other", other = format!("{:?}", other))),
			))),
		});
	}
	let any = !landed.is_empty();
	for result in landed {
		match result {
			Ok(Ok(cell)) => follow(app, id, Some(cell)),
			Ok(Err(message)) => stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.cell.couldn_t_read_the_cell"),
				&message,
			),
			Err(eval) => match *eval {
				(cell, Ok(value)) => {
					// Stored as a blob unless the result is text (DB4S
					// `evaluateText`).
					let value = match value {
						Value::Blob(b) if data::is_text_only(&b, None, data::Check::Full) => {
							Value::Text(String::from_utf8_lossy_owned(b))
						},
						Value::Text(t) if !data::is_text_only(t.as_bytes(), None, data::Check::Full) => {
							Value::Blob(t.into_bytes())
						},
						other => other,
					};
					write(app, id, &cell, value);
				},
				(_, Err(message)) => {
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Error,
						&tr!("sqlite.cell.couldn_t_evaluate_the_expression"),
						&message,
					);
					tracing::warn!(block = id, "cell expression failed to evaluate");
					if let Some((ui, cv, _)) = parts(app, id) {
						update_info(ui, cv);
					}
					// The edits stay; what waited on them doesn't run.
					cancel_resolving(app, id);
				},
			},
		}
	}
	any
}

/// Reads `column` of the row with rowid `rowid` in `table` into the sheet
/// (`sqlite cell load`), as Browse Data's grid would hand it over.
#[cfg(native)]
fn load_cell(
	app: &mut Tern,
	id: u64,
	table: ObjectId,
	rowid: i64,
	column: String,
) -> Result<(), String> {
	let view = app
		.stage
		.sqlite_mut(id)
		.ok_or_else(|| tr!("sqlite.cell.no_sqlite_block").into_owned())?;
	let db = view
		.db
		.as_ref()
		.ok_or_else(|| tr!("sqlite.cell.the_database_isn_t_open").into_owned())?;
	let found = view.schema.table(&table).ok_or_else(|| {
		tr!("sqlite.cell.no_table_is_called_value", value = format!("{:?}", table.name))
	})?;
	let index = found
		.fields
		.iter()
		.position(|f| f.name == column)
		.ok_or_else(|| {
			tr!(
				"sqlite.cell.value_has_no_column_column",
				value = stencil_i18n::Arg::display(&(table.name)),
				column = format!("{:?}", column)
			)
		})?;
	let editable = view.writable() && !found.without_rowid;
	let ticket = db.submit(Op::LoadCell { table: table.clone(), column: column.clone(), rowid });
	let cell = CellRef {
		source: Source::Browse,
		table: Some(table),
		row: 0,
		column: index,
		name: column,
		key: Value::Integer(rowid),
		value: Value::Null,
		editable,
	};
	tracing::debug!(block = id, rowid, "cell read queued");
	view.cell.jobs.push(Job::Load(ticket, cell));
	Ok(())
}

/// The import filters, the mode's first (DB4S `importData`).
fn import_filters(mode: Mode) -> Vec<FileFilter> {
	let f = |name: &str, ext: &[&str]| FileFilter {
		name:       name.to_owned(),
		extensions: ext.iter().map(|e| (*e).to_owned()).collect(),
	};
	let text = f("Text files (*.txt)", &["txt"]);
	let json = f("JSON files (*.json *.js)", &["json", "js"]);
	let xml = f("XML files (*.xml)", &["xml"]);
	let image = f("Image files (*.png *.jpg *.gif *.webp *.bmp *.ico *.tiff *.svg)", &[
		"png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "svg",
	]);
	let binary = f("Binary files (*.bin *.dat)", &["bin", "dat"]);
	let all = f("All files (*)", &["*"]);
	let first = match mode {
		Mode::Json => 1,
		Mode::Xml => 2,
		Mode::Image | Mode::Svg => 3,
		Mode::Binary => 4,
		_ => 0,
	};
	let mut list = vec![text, json, xml, image, binary];
	let chosen = list.remove(first);
	list.insert(0, chosen);
	list.push(all);
	list
}

/// Import from file… (`reference`: Save file reference…, which loads the
/// path as text).
pub fn ask_import(app: &mut Tern, id: u64, reference: bool) {
	let Some(cv) = app.stage.sqlite(id).map(|v| &v.cell) else {
		return;
	};
	if cv.read_only || cv.cell.is_none() {
		return;
	}
	let filters = if reference {
		Vec::new()
	} else {
		import_filters(cv.mode)
	};
	let dialog = OpenDialog {
		title: Some(String::from(if reference {
			"Choose a file to reference"
		} else {
			"Choose a file to import"
		})),
		button: Some(String::from(if reference { "Reference" } else { "Import" })),
		filters,
		..OpenDialog::default()
	};
	super::open_dialog_then(app, dialog, move |app, result| {
		answer(app, id, Asked::Import { reference }, result);
	});
}

/// Reads `path` into the buffer (`reference`: its path as text).
pub fn import(app: &mut Tern, id: u64, path: &Path, reference: bool) {
	if reference {
		let text = path.to_string_lossy().into_owned();
		if let Some((ui, cv, settings)) = parts(app, id) {
			cv.null = false;
			if !matches!(cv.mode, Mode::Text | Mode::RtlText | Mode::Evaluation) {
				cv.mode = Mode::Text;
			}
			fill(ui, cv, settings, text.into_bytes());
			cv.modified = true;
			show(ui, cv, settings);
		}
		app.render();
		return;
	}
	let _span = tracing::debug_span!("sqlite.cell_import", path = %path.display()).entered();
	match std::fs::read(path) {
		Ok(bytes) => take_contents(app, id, &path.display().to_string(), bytes),
		Err(e) => {
			tracing::warn!(block = id, path = %path.display(), error = %e, "cell import failed");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.cell.couldn_t_import_the_file"),
				&e.to_string(),
			);
		},
	}
	app.render();
}

/// Puts `bytes` of the file shown as `shown` into the buffer.
fn take_contents(app: &mut Tern, id: u64, shown: &str, bytes: Vec<u8>) {
	tracing::info!(block = id, file = shown, bytes = bytes.len(), "cell imported a file");
	let size = data::human_size(bytes.len() as u64);
	take_bytes(app, id, bytes);
	stencil_kit::toast(
		&mut app.ui,
		&tr!("sqlite.cell.imported_into_the_cell"),
		&tr!(
			"sqlite.cell.shown_size_apply_to_write_it",
			shown = stencil_i18n::Arg::display(&(shown)),
			size = stencil_i18n::Arg::display(&(size))
		),
	);
	app.render();
}

/// The extension the buffer's kind suggests.
fn extension(kind: Kind, mode: Mode) -> &'static str {
	match kind {
		Kind::Image(image) => image.format.extension(),
		Kind::Svg { .. } => "svg",
		Kind::Binary => "bin",
		Kind::Json => "json",
		Kind::Xml => "xml",
		_ if mode == Mode::Xml => "xml",
		_ if mode == Mode::Json => "json",
		_ => "txt",
	}
}

/// Export to file… (`dump`: as the hex editor's readable dump).
pub fn ask_export(app: &mut Tern, id: u64, dump: bool) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let cv = &view.cell;
	let Some(bytes) = cv.bytes(&app.ui) else {
		return;
	};
	let kind = data::kind(&bytes);
	let f = |name: &str, ext: &[&str]| FileFilter {
		name:       name.to_owned(),
		extensions: ext.iter().map(|e| (*e).to_owned()).collect(),
	};
	let mut filters = if dump {
		vec![f("Hex dump files (*.dat *.bin)", &["dat", "bin"])]
	} else {
		match kind {
			Kind::Image(image) => {
				vec![f(&format!("{} image (*.{})", image.format.label(), image.format.extension()), &[
					image.format.extension(),
				])]
			},
			Kind::Svg { .. } => vec![f("SVG files (*.svg)", &["svg"])],
			Kind::Binary => vec![f("Binary files (*.bin)", &["bin"])],
			Kind::Json => vec![f("JSON files (*.json *.js)", &["json", "js"])],
			Kind::Xml => vec![f("XML files (*.xml)", &["xml"])],
			_ if cv.mode == Mode::Xml => {
				vec![f("XML files (*.xml)", &["xml"]), f("Text files (*.txt)", &["txt"])]
			},
			_ => vec![f("Text files (*.txt)", &["txt"]), f("XML files (*.xml)", &["xml"])],
		}
	};
	filters.push(f("All files (*)", &["*"]));
	let ext = if dump {
		"dat"
	} else {
		extension(kind, cv.mode)
	};
	let name = cv
		.cell
		.as_ref()
		.map_or_else(|| String::from("cell"), |c| c.name.clone());
	let dialog = SaveDialog {
		title: Some(tr!("sqlite.cell.choose_a_filename_to_export_data").into_owned()),
		button: Some(tr!("sqlite.cell.export").into_owned()),
		name: Some(format!("{name}.{ext}")),
		filters,
		..SaveDialog::default()
	};
	// A browser tab downloads what the buffer holds now.
	if !WINDOW_PATHS {
		let Some(out) = export_bytes(app, id, dump) else {
			return;
		};
		super::save_file_then(app, dialog, std::sync::Arc::from(out), move |app, result| {
			answer(app, id, Asked::Saved, result);
		});
		return;
	}
	super::save_dialog_then(app, dialog, move |app, result| {
		answer(app, id, Asked::Export { dump }, result);
	});
}

/// What exporting block `id`'s buffer writes (`dump`: its hex dump).
fn export_bytes(app: &Tern, id: u64, dump: bool) -> Option<Vec<u8>> {
	let cv = &app.stage.sqlite(id)?.cell;
	let bytes = cv.bytes(&app.ui)?;
	Some(if dump {
		let sel = cv.hex.selection();
		if cv.mode == Mode::Binary && !sel.is_empty() {
			cv.hex.dump()
		} else {
			data::hex_dump(&bytes)
		}
		.into_bytes()
	} else {
		bytes
	})
}

/// Writes the buffer (or its hex dump) to `path`.
pub fn export(app: &mut Tern, id: u64, path: &Path, dump: bool) {
	let Some(out) = export_bytes(app, id, dump) else {
		return;
	};
	let _span = tracing::debug_span!("sqlite.cell_export", path = %path.display(), dump).entered();
	match std::fs::write(path, &out) {
		Ok(()) => {
			tracing::info!(block = id, path = %path.display(), bytes = out.len(), "cell exported");
			stencil_kit::toast(
				&mut app.ui,
				&tr!("sqlite.cell.exported_the_cell"),
				&format!("{} · {}", path.display(), data::human_size(out.len() as u64)),
			);
		},
		Err(e) => {
			tracing::warn!(block = id, path = %path.display(), error = %e, "cell export failed");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.cell.couldn_t_export_the_cell"),
				&e.to_string(),
			);
		},
	}
}

/// Open in external application: the buffer goes to a temporary file the
/// system opens; the sheet watches it and offers to apply it (DB4S
/// `openDataWithExternal`).
pub fn open_external(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let cv = &view.cell;
	let Some(bytes) = cv.bytes(&app.ui) else {
		return;
	};
	let ext = extension(data::kind(&bytes), cv.mode);
	let stamp = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map_or_default(|d| d.as_nanos() % 1_000_000);
	let path = std::env::temp_dir().join(format!("Tern-cell-{id}-{stamp:06}.{ext}"));
	if let Err(e) = std::fs::write(&path, &bytes) {
		tracing::warn!(block = id, path = %path.display(), error = %e, "cell temp file failed");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.cell.couldn_t_write_a_temporary_file"),
			&e.to_string(),
		);
		return;
	}
	let written = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
	tracing::info!(block = id, path = %path.display(), "cell opened in its default app");
	app.system.open_path(path.clone());
	let now = app.ui.now;
	if let Some(view) = app.stage.sqlite_mut(id)
		&& let Some(old) = view.cell.external.replace(External {
			path,
			written,
			changed: false,
			next: now + WATCH_MS,
		}) {
		let _ = std::fs::remove_file(old.path);
	}
	app.ui.wake_at(now + WATCH_MS);
	app.render();
}

/// Looks at the external file once a second: a save shows in the banner.
fn watch(app: &mut Tern, id: u64) {
	let now = app.ui.now;
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(ext) = view.cell.external.as_mut() else {
		return;
	};
	if now < ext.next {
		return;
	}
	ext.next = now + WATCH_MS;
	let modified = std::fs::metadata(&ext.path).and_then(|m| m.modified()).ok();
	let changed = modified.is_some() && modified != ext.written;
	let flipped = changed && !ext.changed;
	ext.changed |= changed;
	if flipped {
		tracing::debug!(block = id, path = %ext.path.display(), "cell external file changed");
	}
	app.ui.wake_at(now + WATCH_MS);
	if flipped {
		app.render();
	}
}

/// Apply from file: reads the external file back into the buffer and
/// applies it; the temporary file goes.
pub fn external_apply(app: &mut Tern, id: u64) {
	let Some(ext) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.cell.external.take())
	else {
		return;
	};
	match std::fs::read(&ext.path) {
		Ok(bytes) => {
			tracing::info!(block = id, path = %ext.path.display(), "cell applied its external file");
			take_bytes(app, id, bytes);
			apply(app, id);
		},
		Err(e) => {
			tracing::warn!(block = id, path = %ext.path.display(), error = %e, "cell external read failed");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.cell.couldn_t_read_the_file_back"),
				&e.to_string(),
			);
		},
	}
	let _ = std::fs::remove_file(&ext.path);
	app.render();
}

/// Cancel: forgets the external file (and deletes it).
pub fn external_cancel(app: &mut Tern, id: u64) {
	if let Some(ext) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.cell.external.take())
	{
		let _ = std::fs::remove_file(&ext.path);
	}
	app.render();
}

/// What text names when opened: a URL, or a path (relative ones against
/// `base`, the database's folder).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
	/// A URL with a scheme.
	Url(String),
	/// A file or folder.
	Path(PathBuf),
}

/// The URL or existing path `text` names (DB4S `openUrlOrFile`).
fn target_of(text: &str, base: Option<&Path>) -> Option<Target> {
	let t = text.trim();
	if t.is_empty() || t.contains('\n') {
		return None;
	}
	let scheme = t.split_once(':').map(|(s, _)| s);
	if let Some(s) = scheme
		&& s.len() > 1
		&& s
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
		&& s.starts_with(|c: char| c.is_ascii_alphabetic())
	{
		return Some(Target::Url(t.to_owned()));
	}
	if t.starts_with("www.") {
		return Some(Target::Url(format!("https://{t}")));
	}
	let p = Path::new(t);
	let path = if p.is_absolute() {
		p.to_path_buf()
	} else {
		base?.join(p)
	};
	path.exists().then_some(Target::Path(path))
}

/// Open in default application or browser: the text as a URL or path.
pub fn open_default(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(bytes) = view.cell.bytes(&app.ui) else {
		return;
	};
	let text = String::from_utf8_lossy_owned(bytes);
	let base = app.session.pane(id).and_then(Pane::sqlite).and_then(|b| {
		b.target
			.path()
			.and_then(Path::parent)
			.map(Path::to_path_buf)
	});
	match target_of(&text, base.as_deref()) {
		Some(target) => {
			let shown = match &target {
				Target::Url(u) => u.clone(),
				Target::Path(p) => p.display().to_string(),
			};
			match target {
				Target::Url(u) => app.system.open_url(u),
				Target::Path(p) => app.system.open_path(p),
			}
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("Opening '{shown}'..."),
				"",
			);
		},
		None => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.cell.value_is_not_a_valid_url_or"),
			text.trim(),
		),
	}
}

/// Copy Hex and ASCII: the selection (or everything) as a readable dump.
pub fn copy_hex_ascii(app: &mut Tern, id: u64) {
	let Some(dump) = app
		.stage
		.sqlite(id)
		.filter(|v| v.cell.mode == Mode::Binary)
		.map(|v| v.cell.hex.dump())
	else {
		return;
	};
	let lines = xutf::lines_str(&dump, xutf::LineEnds::Lf).count();
	app.system
		.set_clipboard(stencil_window::ClipboardData { text: Some(dump), ..Default::default() });
	stencil_kit::toast(
		&mut app.ui,
		&tr!("sqlite.cell.copied_hex_and_ascii"),
		&tr!(
			"sqlite.cell.lines_line_value",
			lines = stencil_i18n::Arg::display(&(lines)),
			value = stencil_i18n::Arg::display(&(if lines == 1 { "" } else { "s" }))
		),
	);
}

/// ⌘C in the sheet: the hex editor's selection (the code view copies its
/// own); whether it did.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let Tern { ui, stage, system, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return false;
	};
	let cv = &mut view.cell;
	if !cv.focused(ui) {
		return false;
	}
	if cv.mode == Mode::Binary && cv.hex.focused(ui) {
		if let Some(text) = cv.hex.copied() {
			system.set_clipboard(stencil_window::ClipboardData {
				text: Some(text),
				..Default::default()
			});
		}
		return true;
	}
	if cv.mode.coded() && cv.code.focused(ui) {
		if let Some(doc) = cv.doc.as_ref() {
			cv.code.copy(ui, doc);
		}
		return true;
	}
	false
}

/// A paste while the hex editor has focus goes into it; whether it did.
pub fn paste(app: &mut Tern, id: u64, text: &str) -> bool {
	let focused = app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.cell.mode == Mode::Binary && v.cell.hex.focused(&app.ui));
	if focused {
		stencil_ui::Ui::handle_input(app, stencil_ui::InputEvent::Paste(text.to_owned()));
	}
	focused
}

/// A native dialog the sheet opened answered.
fn answer(app: &mut Tern, id: u64, asked: Asked, result: DialogResult) {
	match (asked, result) {
		(Asked::Unsaved, DialogResult::Message { button: 0, .. }) => apply_resolving(app, id),
		(Asked::Unsaved, DialogResult::Message { button: 1, .. }) => discard_resolving(app, id),
		(Asked::Invalid(value), DialogResult::Message { button: 0, .. }) => {
			// Written to the cell that was edited, not whichever the grids
			// show now.
			let cell = app
				.stage
				.sqlite(id)
				.and_then(|v| v.cell.resolving.as_ref())
				.map(|r| r.cell.clone());
			match cell {
				Some(cell) => write(app, id, &cell, value),
				None => cancel_resolving(app, id),
			}
		},
		(Asked::Unsaved | Asked::Invalid(_), _) => cancel_resolving(app, id),
		(Asked::Import { reference }, DialogResult::Open { files, blobs }) => {
			if let Some(path) = files.first() {
				import(app, id, path, reference);
			} else if let Some(blob) = blobs.first() {
				take_contents(app, id, &blob.name, blob.bytes.to_vec());
			}
		},
		(Asked::Export { dump }, DialogResult::Save(Some(path))) => export(app, id, &path, dump),
		(Asked::Saved, DialogResult::Written(Ok(true))) => {
			stencil_kit::toast(&mut app.ui, &tr!("sqlite.cell.exported_the_cell"), "");
		},
		(Asked::Saved, DialogResult::Written(Err(e))) => {
			tracing::warn!(block = id, error = %e, "cell export failed");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.cell.couldn_t_export_the_cell"),
				&e,
			);
		},
		_ => {},
	}
}

/// Whether `chord` can run.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	let shown = app
		.session
		.pane(view.id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.sheet == Some(Sheet::Cell));
	let cv = &view.cell;
	if !shown || cv.cell.is_none() {
		return false;
	}
	let inside = cv.focused(&app.ui);
	let hex = cv.mode == Mode::Binary;
	match chord {
		Chord::Apply => inside && !cv.read_only,
		Chord::Discard => inside && cv.modified,
		Chord::CopyHexAscii => inside && hex,
		Chord::SetNull | Chord::Overwrite | Chord::Import => !cv.read_only,
		Chord::ImportReference => WINDOW_PATHS && !cv.read_only,
		Chord::Export => !cv.null,
		Chord::OpenExternal => WINDOW_PATHS && !cv.null,
		Chord::ExportDump => hex && !cv.null,
		Chord::OpenDefault => !cv.null && matches!(cv.mode, Mode::Text | Mode::RtlText),
		Chord::WordWrap | Chord::AutoFormat | Chord::AutoSwitch | Chord::Focus => true,
		Chord::SortKeys => app.session.settings.sqlite.indent_compact,
		Chord::ModeText
		| Chord::ModeRtl
		| Chord::ModeBinary
		| Chord::ModeImage
		| Chord::ModeJson
		| Chord::ModeXml
		| Chord::ModeSvg
		| Chord::ModeEvaluation => mode_of(chord).is_some_and(|m| m != cv.mode),
	}
}

/// The mode a mode chord picks.
const fn mode_of(chord: Chord) -> Option<Mode> {
	Some(match chord {
		Chord::ModeText => Mode::Text,
		Chord::ModeRtl => Mode::RtlText,
		Chord::ModeBinary => Mode::Binary,
		Chord::ModeImage => Mode::Image,
		Chord::ModeJson => Mode::Json,
		Chord::ModeXml => Mode::Xml,
		Chord::ModeSvg => Mode::Svg,
		Chord::ModeEvaluation => Mode::Evaluation,
		_ => return None,
	})
}

/// Runs `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	if let Some(mode) = mode_of(chord) {
		set_mode(app, id, mode);
		return;
	}
	match chord {
		Chord::Apply => apply(app, id),
		Chord::Discard => discard(app, id),
		Chord::SetNull => set_null(app, id),
		Chord::Import => ask_import(app, id, false),
		Chord::ImportReference => ask_import(app, id, true),
		Chord::Export => ask_export(app, id, false),
		Chord::ExportDump => ask_export(app, id, true),
		Chord::OpenExternal => open_external(app, id),
		Chord::OpenDefault => open_default(app, id),
		Chord::CopyHexAscii => copy_hex_ascii(app, id),
		Chord::Overwrite => toggle_overwrite(app, id),
		Chord::WordWrap => toggle(app, id, Toggle::Wrap),
		Chord::AutoFormat => toggle(app, id, Toggle::Format),
		Chord::SortKeys => toggle(app, id, Toggle::SortKeys),
		Chord::AutoSwitch => toggle(app, id, Toggle::AutoSwitch),
		Chord::Focus => focus_editor(app, id),
		_ => {},
	}
}

/// The sheet's `state`.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let cv = &view.cell;
	let text = cv.text();
	serde_json::json!({
		"cell": cv.cell.as_ref().map(|c| serde_json::json!({
			"source": if c.source == Source::Browse { "browse" } else { "execute" },
			"table": c.table.as_ref().map(|t| t.name.clone()),
			"row": c.row,
			"column": c.name,
			"key": c.key.to_string(),
			"class": format!("{:?}", c.value.class()).to_lowercase(),
		})),
		"mode": cv.mode.code(),
		"read_only": cv.read_only,
		"why": cv.why,
		"modified": cv.modified,
		"null": cv.null,
		"unshown": cv.unshown,
		"info": cv.shown_info,
		"text": text.chars().take(4000).collect::<String>(),
		"invalid": cv.invalid.as_ref().map(|i| serde_json::json!({ "message": i.message, "line": i.line, "column": i.column, "offset": i.offset })),
		"diagnostics": cv.code.diagnostics().iter().map(|d| serde_json::json!({ "start": d.range.start, "end": d.range.end, "message": d.message })).collect::<Vec<_>>(),
		"hex": serde_json::json!({
			"len": cv.hex.bytes().len(),
			"caret": cv.hex.caret().0,
			"selection": [cv.hex.selection().start, cv.hex.selection().end],
		}),
		"overwrite": cv.overwrite,
		"evaluating": cv.jobs.iter().any(|j| matches!(j, Job::Eval(..))),
		"external": cv.external.as_ref().map(|e| serde_json::json!({ "path": e.path, "changed": e.changed })),
		"asking": cv.resolving.is_some(),
	})
}

/// A byte offset in the hex editor: decimal, or hexadecimal after `0x`
/// (`sqlite cell hex-goto 0x13`). Spelled back in decimal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offset(pub usize);

impl FromStr for Offset {
	type Err = ParseIntError;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		s.strip_prefix("0x")
			.map_or_else(|| s.parse(), |hex| usize::from_str_radix(hex, 16))
			.map(Self)
	}
}

impl fmt::Display for Offset {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl Arg for Offset {}

/// A `sqlite cell …` world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Edits a cell of a table's row, as Browse Data hands it over.
	#[op("sqlite cell load {table} {rowid} {column}")]
	Load(String, i64, String),
	/// Switches the editor mode.
	#[op("sqlite cell mode {mode}")]
	Mode(Mode),
	/// Replaces the text editor's content.
	#[op("sqlite cell type {text...}")]
	Type(String),
	/// Moves the hex editor's caret to a byte offset.
	#[op("sqlite cell hex-goto {offset}")]
	HexGoto(Offset),
	/// Types hex digits into the hex editor.
	#[op("sqlite cell hex-type {digits...}")]
	HexType(String),
	/// Writes the edited value to the cell.
	#[op("sqlite cell apply")]
	Apply,
	/// Sets the value to NULL (Apply writes it).
	#[op("sqlite cell null")]
	Null,
	/// Drops the edits and shows the cell again.
	#[op("sqlite cell discard")]
	Discard,
	/// Imports a file's content as the value.
	#[op("sqlite cell import {path}")]
	Import(String),
	/// Sets the value to a file's path.
	#[op("sqlite cell import-ref {path}")]
	ImportReference(String),
	/// Exports the value to a file.
	#[op("sqlite cell export {path}")]
	Export(String),
	/// Exports the value's hex dump to a file.
	#[op("sqlite cell export-dump {path}")]
	ExportDump(String),
	/// Opens the value in an external app and watches its file.
	#[op("sqlite cell external")]
	External,
	/// Reads the externally edited file back and applies it.
	#[op("sqlite cell external-apply")]
	ExternalApply,
	/// Forgets the externally edited file and deletes it.
	#[op("sqlite cell external-cancel")]
	ExternalCancel,
	/// Opens the URL or path the value names in its default app.
	#[op("sqlite cell open-default")]
	OpenDefault,
	/// Copies the hex editor's bytes as hex and ASCII.
	#[op("sqlite cell copy-hex")]
	CopyHex,
	/// Turns the editors' overwrite mode on or off.
	#[op("sqlite cell overwrite {on}")]
	Overwrite(OnOff),
	/// Turns a bar toggle on or off.
	#[op("sqlite cell {toggle} {on}")]
	Toggle(Toggle, OnOff),
}

impl Script {
	/// Runs it on block `id`.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let has_cell = app.stage.sqlite(id).is_some_and(|v| v.cell.cell.is_some());
		if !matches!(self, Self::Load(..)) && !has_cell {
			return Err(CommandError::Failed(
				tr!("sqlite.cell.the_edit_cell_sheet_has_no_cell").into_owned(),
			));
		}
		match self {
			Self::Load(table, rowid, column) => {
				super::set_sheet(app, id, Some(Sheet::Cell));
				load_cell(app, id, ObjectId::main(table.clone()), *rowid, column.clone())
					.map_err(CommandError::Failed)?;
			},
			Self::Mode(mode) => set_mode(app, id, *mode),
			Self::Type(text) => {
				let Some((ui, cv, settings)) = parts(app, id) else {
					return Err(CommandError::Failed(tr!("sqlite.cell.no_sheet").into_owned()));
				};
				if cv.read_only {
					return Err(CommandError::Failed(format!("read-only: {}", cv.why)));
				}
				match cv.mode {
					Mode::RtlText => cv.rtl.set_value(ui, text),
					m if m.coded() => {
						cv.unshown = false;
						set_doc(ui, cv, text);
						if m == Mode::Svg {
							let waker = cv.waker.clone();
							cv.image.set_svg_source(ui, text, &waker);
						}
					},
					_ => {
						return Err(CommandError::Failed(
							tr!("sqlite.cell.the_mode_has_no_text_editor").into_owned(),
						));
					},
				}
				cv.modified = true;
				cv.null = false;
				cv.invalid = None;
				show(ui, cv, settings);
			},
			Self::HexGoto(offset) => {
				let Some((ui, cv, _)) = parts(app, id) else {
					return Err(CommandError::Failed(tr!("sqlite.cell.no_sheet").into_owned()));
				};
				cv.hex.goto(ui, offset.0);
				update_info(ui, cv);
			},
			Self::HexType(digits) => {
				let Some((ui, cv, settings)) = parts(app, id) else {
					return Err(CommandError::Failed(tr!("sqlite.cell.no_sheet").into_owned()));
				};
				if cv.mode != Mode::Binary || cv.read_only {
					return Err(CommandError::Failed(
						tr!("sqlite.cell.the_hex_editor_isn_t_editable").into_owned(),
					));
				}
				cv.hex.type_text(ui, digits);
				cv.modified = true;
				cv.null = false;
				show(ui, cv, settings);
			},
			Self::Apply => apply(app, id),
			Self::Null => set_null(app, id),
			Self::Discard => discard(app, id),
			Self::Import(path) => import(app, id, Path::new(path), false),
			Self::ImportReference(path) => import(app, id, Path::new(path), true),
			Self::Export(path) => export(app, id, Path::new(path), false),
			Self::ExportDump(path) => export(app, id, Path::new(path), true),
			Self::External => open_external(app, id),
			Self::ExternalApply => external_apply(app, id),
			Self::ExternalCancel => external_cancel(app, id),
			Self::OpenDefault => open_default(app, id),
			Self::CopyHex => copy_hex_ascii(app, id),
			Self::Toggle(which, on) => {
				let s = &app.session.settings.sqlite;
				let now = match which {
					Toggle::AutoSwitch => s.auto_switch_mode,
					Toggle::Wrap => s.editor_word_wrap,
					Toggle::Format => s.indent_compact,
					Toggle::SortKeys => s.sort_keys,
				};
				if now != on.on() {
					toggle(app, id, *which);
				}
			},
			Self::Overwrite(on) => {
				if app
					.stage
					.sqlite(id)
					.is_some_and(|v| v.cell.overwrite != on.on())
				{
					toggle_overwrite(app, id);
				}
			},
		}
		app.render();
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use stencil_db::sqlite::data::{Image, ImageFormat, Kind};

	use super::{Mode, Offset, Script, Target, target_of};

	#[test]
	fn auto_switch_maps_kinds_like_db4s() {
		assert_eq!(Mode::for_kind(Kind::Null), Mode::Text);
		assert_eq!(Mode::for_kind(Kind::Text), Mode::Text);
		assert_eq!(Mode::for_kind(Kind::RtlText), Mode::RtlText);
		assert_eq!(Mode::for_kind(Kind::Json), Mode::Json);
		assert_eq!(Mode::for_kind(Kind::Xml), Mode::Xml);
		assert_eq!(Mode::for_kind(Kind::Binary), Mode::Binary);
		assert_eq!(Mode::for_kind(Kind::Svg { width: 1.0, height: 1.0 }), Mode::Svg);
		let png = Image { format: ImageFormat::Png, width: 4, height: 4 };
		assert_eq!(Mode::for_kind(Kind::Image(png)), Mode::Image);
	}

	#[test]
	fn values_open_as_urls_or_existing_paths() {
		assert_eq!(
			target_of(" https://example.com/x ", None),
			Some(Target::Url(String::from("https://example.com/x")))
		);
		assert_eq!(target_of("mailto:a@b.c", None), Some(Target::Url(String::from("mailto:a@b.c"))));
		assert_eq!(
			target_of("www.example.com", None),
			Some(Target::Url(String::from("https://www.example.com")))
		);
		let dir = std::env::temp_dir();
		let file = dir.join("tern-cell-target-test.txt");
		std::fs::write(&file, b"x").unwrap();
		assert_eq!(
			target_of("tern-cell-target-test.txt", Some(&dir)),
			Some(Target::Path(file.clone()))
		);
		assert_eq!(target_of(&file.to_string_lossy(), None), Some(Target::Path(file.clone())));
		std::fs::remove_file(&file).unwrap();
		assert_eq!(target_of("missing-file.txt", Some(Path::new("/"))), None);
		assert_eq!(target_of("two\nlines", None), None);
		assert_eq!(target_of("", None), None);
	}

	#[test]
	fn scripts_round_trip() {
		for line in [
			"sqlite cell load \"albums\" 3 \"meta\"",
			"sqlite cell mode json",
			"sqlite cell type \"{\\\"a\\\": 1,\\n  \\\"b\\\": [2 3]\\n}\"",
			"sqlite cell hex-goto 0x13",
			"sqlite cell hex-type 4142",
			"sqlite cell apply",
			"sqlite cell null",
			"sqlite cell export-dump \"/tmp/x y.dat\"",
			"sqlite cell format off",
			"sqlite cell overwrite on",
		] {
			let script: Script = line.parse().unwrap_or_else(|e| panic!("{line}: {e}"));
			assert_eq!(script.to_string().parse::<Script>(), Ok(script), "{line}");
		}
		assert_eq!("sqlite cell hex-goto 0x13".parse::<Script>(), Ok(Script::HexGoto(Offset(19))));
		assert!("sqlite cell mode nope".parse::<Script>().is_err());
		for mode in Mode::ALL {
			assert_eq!(mode.to_string(), mode.code());
		}
	}
}
