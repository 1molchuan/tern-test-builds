//! Notebook blocks: a pane holding a Jupyter notebook (`.ipynb`) the way
//! Jupyter Notebook and `JupyterLab` do — cells edited in place and run
//! against a Python kernel — among the terminals.
//!
//! The session keeps what a block is ([`NotebookBlock`]: the file, the
//! interpreter chosen for it, the right sheet); every window mounting one
//! owns the rest: the cells as loaded from disk ([`model::Model`]: one
//! editor document per cell, the outputs, the selection, the cell undo
//! stack), the kernel ([`kernel::Runner`], a plain `python` running
//! Tern's own stdlib kernel, started on the first run) and the views.
//! Closing the block, its tab or the window with unsaved changes asks Save
//! / Don't Save / Cancel ([`guard_close`]); its kernel ends with its view.
//!
//! ```text
//! .tn-pane.notebook
//!   .tn-body
//!     .nb-bar      [py] dir/name ●  + ✂ ⧉ ▤ ↑ ↓ ▶ ■ ⟲ ⏩ [Code ▾]  (● Python 3.14 · .venv) ⋯
//!     .tn-nb
//!       .nb-main
//!         .nb-scroll     the cells (.nb-cells, see `cells`), the "+ Code + Markdown" end
//!         .nb-sheet      the right sheet (Contents, Properties, Variables, Help), resizable
//!       .nb-state        loading and error cards over the rest
//! ```
//!
//! **Modes.** Command mode: no cell editor has focus (the cell list does),
//! the selected cells take Jupyter's single-letter keys
//! (`crate::view::keymap::notebook`). Edit mode: a cell's editor has focus;
//! Esc goes back, ↑ on its first line and ↓ on its last move to the
//! neighbour cell's editor, ⇧⏎ ⌃⏎ ⌥⏎ ⌘⏎ run. Jupyter's double presses
//! (D,D I,I 0,0) arm on the first press and run on a second within
//! [`TWICE_MS`]: the keymap's `>` sequences would make their first key a
//! global prefix, stalling a plain `d` typed into a terminal.
//!
//! **Editors.** Every code cell keeps an inline code view (its rows
//! virtualized, so long cells cost what shows); markdown and raw cells
//! mount one while edited and otherwise show rendered markdown or their
//! text. The `EditorHost` callbacks reach a cell's view through its editor
//! id ([`code_id`]: the block and the cell's key under the top two bits).

#[cfg(native)]
pub(crate) mod api;
pub mod output;
#[cfg(native)]
pub mod world;

mod cells;
mod complete;
mod contents;
mod drag;
mod find;
mod help;
mod inspect;
mod io;
mod kernel;
mod model;
mod next_input;
mod ops;
mod phone;
mod properties;
mod sheets;
mod variables;
mod views;

use std::{
	collections::HashMap,
	path::{Path, PathBuf},
};

use stencil_i18n::tr;
use stencil_kit::{MenuItem, Segmented, SegmentedHandle, Select, SelectHandle};
use stencil_notebook::{CellKind, store::Export};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBehavior, Ui, css::Length, ui,
};

pub(crate) use self::io::reattach;
pub use self::io::{new_notebook, open_dialog};
use self::{
	keymap_notebook::{Mode, Twice},
	model::{Model, Run},
	views::Views,
};
/// The keymap's notebook module, by a name that reads here.
use super::keymap::notebook as keymap_notebook;
use super::{
	Tern, guard,
	keymap::{self, NotebookChord},
	menus,
};
use crate::{
	session::{
		Pane,
		file::{FileRef, Where},
		hosts::{self, HostId},
		notebook::{MAX_SHEET_WIDTH, MIN_SHEET_WIDTH, NotebookBlock, Sheet},
	},
	settings::DEFAULT_FONT,
};

/// Below this width (the toolbar's px) it drops its secondary buttons.
const NARROW: f32 = 640.0;

/// How long a double press's second press may wait (ms).
pub const TWICE_MS: f64 = 500.0;

/// Bits of an editor id holding the block's index
/// ([`crate::view::editor_block_index`]; the cell key sits above them).
const CODE_BLOCK_BITS: u32 = 40;

/// The most cell keys an editor id holds.
const CODE_KEYS: u32 = 1 << 22;

/// Smallest and largest notebook text sizes (px).
const FONT_RANGE: (u16, u16) = (9, 28);

/// The window's side of every notebook block: the wake kernels report
/// through, the outputs' image cache and the cell clipboard.
#[derive(Default)]
pub struct Notebooks {
	/// The window's wake (`Doc::waker`).
	wake:        stencil_thread::Wake,
	/// Decoded output and markdown images, shared by every block.
	pub images:  output::Images,
	/// Cells copied or cut (pasted with V), with the text the system
	/// clipboard got for them.
	clip:        Option<(Vec<stencil_notebook::Cell>, String)>,
	/// Where V or ⇧V pastes once the clipboard was read.
	paste_at:    Option<(u64, ops::Place)>,
	/// A close goes on after its question was answered.
	continuing:  bool,
	/// The folder dialogs used last, on its host.
	last_dir:    Option<FileRef>,
	/// Exports writing on workers: the file and its result.
	exports:     Vec<(PathBuf, flume::Receiver<std::io::Result<()>>)>,
	/// Each other host's session for one-off asks (interpreters, exports,
	/// removals, names), opened on the first.
	hosts:       HashMap<HostId, crate::daemon::client::NotebookSession>,
	/// The host asks waiting for answers, by ticket.
	tickets:     HashMap<u64, io::HostAsk>,
	/// The last ticket given.
	ticket:      u64,
	/// A close or quit waiting for these blocks' saves to end.
	after_saves: Option<(Vec<u64>, io::Then)>,
}

impl Notebooks {
	/// Hands the window's wake to the kernels and the image cache.
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.images.set_wake(wake.clone());
		self.wake = wake;
	}

	/// The wake for worker threads (a no-op before the window gave one).
	#[cfg(desktop)]
	fn wake(&self) -> stencil_thread::Wake {
		self.wake.clone()
	}
}

/// Where a block's notebook stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
	/// Not read yet.
	Loading,
	/// Loaded: the cells show.
	Ready,
	/// The file couldn't be read or parsed: the message.
	Failed(String),
}

/// One notebook block's mounted view.
pub struct NotebookView {
	/// The block.
	pub id:         u64,
	/// `.tn-nb`.
	root:           NodeId,
	/// `.nb-bar`.
	bar:            NodeId,
	/// The location.
	loc:            NodeId,
	/// Its folder part.
	dir:            NodeId,
	/// Its name part.
	name:           NodeId,
	/// The unsaved-changes dot.
	dot:            NodeId,
	/// The cell type chooser.
	kind_select:    SelectHandle<Tern, CellKind>,
	/// Run and interrupt (disabled while there's nothing to do).
	run_btn:        NodeId,
	/// Interrupt.
	stop_btn:       NodeId,
	/// The kernel chip.
	chip:           NodeId,
	/// Its label.
	chip_label:     NodeId,
	/// The sheet toggles, by [`Sheet::ALL`].
	sheet_toggles:  [NodeId; 4],
	/// `.nb-scroll`, the scroll container (command mode's focus).
	pub scroll:     NodeId,
	/// `.nb-cells`.
	list:           NodeId,
	/// The sheet's switch.
	sheet_modes:    SegmentedHandle,
	/// The sheet's body: the side tools mount their panes here.
	pub sheet_body: NodeId,
	/// The state card.
	state_card:     NodeId,
	/// The bar under the toolbar saying why cells can't run.
	note:           NodeId,
	/// Its headline.
	note_title:     NodeId,
	/// Its detail.
	note_detail:    NodeId,
	/// The cells, once loaded.
	pub model:      Option<Model>,
	/// Where the file stands.
	pub phase:      Phase,
	/// The file as a block document, once opened (`None`: untitled).
	file:           Option<io::File>,
	/// A question about the file changing on disk is open.
	asking_disk:    bool,
	/// The kernel.
	pub kernel:     kernel::Runner,
	/// The cells' views, by key.
	views:          Views,
	/// The [`model::Cells::rev`] the views and the list last followed.
	synced:         u64,
	/// The folds of the cells' collapsed headings.
	folds:          ops::FoldCache,
	/// The text size ⌘+ ⌘− set in this block (px; `None`: the font size,
	/// followed as it changes).
	font:           Option<u16>,
	/// What the chrome last showed.
	shown:          Option<Shown>,
	/// A double press's first press and when.
	twice:          Option<(Twice, f64)>,
	/// When the next autosave is due (document ms).
	autosave_at:    Option<f64>,
	/// Closing was settled (saved, or its loss accepted).
	settled:        bool,
	/// A close waits on this block's question.
	closing:        Option<io::Then>,
	/// A gutter drag.
	drag:           Option<drag::Drag>,
	/// The width the toolbar last fitted.
	width:          f32,
	/// The sheet grip's drag: pointer x and width at the press.
	grip:           Option<(f32, f32)>,
	/// Where keyboard focus goes after the next sync (a command moved
	/// between modes or cells).
	refocus:        Option<Focus>,
	/// The active cell scrolls into view after the next sync.
	reveal:         bool,
	/// Find & replace across the cells.
	find:           find::Find,
	/// The right sheet's panes.
	sheets:         sheets::Sheets,
	/// Kernel completion in the edited cell.
	complete:       complete::Completer,
	/// The ⇧⇥ inspection tooltip.
	tip:            inspect::Tooltip,
	/// The Help sheet.
	help:           help::Help,
	/// The phone's chips, action pill, key row and inspector sheet.
	phone:          phone::Phone,
}

/// Where keyboard focus goes after a sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
	/// The cell list (command mode).
	List,
	/// Cell `key`'s editor (edit mode), its caret placed so.
	Editor(u32, Caret),
}

/// Where an editor taking focus puts its caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Caret {
	/// Where it was.
	Keep,
	/// At the start (coming from above).
	Start,
	/// At the end (coming from below).
	End,
}

/// What the chrome shows, to skip unchanged syncs.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The file.
	path:  PathBuf,
	/// Unsaved changes.
	dirty: bool,
	/// The phase.
	phase: Phase,
	/// The kernel chip.
	chip:  (kernel::Chip, String, String),
	/// The selection's kind (`None`: mixed).
	kind:  Option<CellKind>,
	/// Something runs or waits.
	busy:  bool,
	/// The sheet and its width.
	sheet: (Option<Sheet>, u16),
	/// No cells.
	empty: bool,
	/// The text size.
	font:  u16,
	/// Why cells can't run (title, detail).
	note:  Option<(String, String)>,
}

impl Drop for NotebookView {
	/// The kernel ends with the view (pane or window closed).
	fn drop(&mut self) {
		self.kernel.shutdown();
	}
}

impl NotebookView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused().is_some_and(|f| {
			[self.root, self.bar]
				.iter()
				.any(|&r| f == r || ui.ancestors(f).any(|a| a == r))
		})
	}

	/// Command mode: the cell list takes the keys.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.scroll);
	}

	/// The key of the cell whose editor has focus (edit mode).
	pub fn editing(&self, ui: &Ui<Tern>) -> Option<u32> {
		self.views.values().find(|v| v.editing(ui)).map(|v| v.key)
	}

	/// The text size the cells show (px): this block's own, else the font
	/// size `base`.
	fn text_size(&self, base: u16) -> u16 {
		self.font.unwrap_or(base).clamp(FONT_RANGE.0, FONT_RANGE.1)
	}

	/// Sets this block's text size to `px`; the font size `base` itself
	/// sets none, so the block follows it again.
	fn set_text_size(&mut self, px: u16, base: u16) {
		let px = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
		self.font = (px != base).then_some(px);
	}

	/// Whether the notebook has unsaved changes.
	pub fn dirty(&self) -> bool {
		self.model.as_ref().is_some_and(Model::dirty)
	}

	/// Whether the kernel runs or waits on something (world commands wait
	/// for it).
	pub fn busy(&self) -> bool {
		self.kernel.busy()
			|| self
				.model
				.as_ref()
				.is_some_and(|m| m.cells.iter().any(|c| c.run != Run::Idle))
	}
}

/// Mounts notebook block `id`'s view into its pane body: the toolbar, the
/// cell list, the sheet and the state card. The file loads on the first
/// sync.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &NotebookBlock) -> NotebookView {
	let bar = ui!(ui, body =>
		<div class="nb-bar" aria-label={tr!("blocks.notebook.notebook")}>
			<span class="nb-ic" aria-hidden="true"><i:app-python/></span>
			<span ref=loc class="nb-loc"><span ref=dir class="nb-dir"/><span ref=name class="nb-name"/></span>
			<span ref=dot class="nb-dot" role="img" aria-label={tr!("blocks.notebook.unsaved_changes")} title={tr!("blocks.notebook.unsaved_changes_s")}/>
			<span class="nb-sp"/>
			<span class="nb-acts" on:pointerdown={|_app: &mut Tern, ev| ev.stop()}>
				<button ref=insert class="icon-btn nb-hb" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::InsertBelow)}><i:plus/></button>
				<span class="nb-div"/>
				<button ref=cut class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::Cut)}><i:scissors/></button>
				<button ref=copy class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::Copy)}><i:copy/></button>
				<button ref=paste class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::PasteBelow)}><i:clipboard/></button>
				<span class="nb-div nb-x"/>
				<button ref=up class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::MoveUp)}><i:arrow-up/></button>
				<button ref=down class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::MoveDown)}><i:arrow-down/></button>
				<span class="nb-div nb-x"/>
				<button ref=run class="icon-btn nb-hb nb-run" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::RunSelectBelow)}><i:play/></button>
				<button ref=stop class="icon-btn nb-hb" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::Interrupt)}><i:stop/></button>
				<button ref=restart class="icon-btn nb-hb" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::Restart)}><i:repeat/></button>
				<button ref=again class="icon-btn nb-hb nb-x" on:click={move |app: &mut Tern, _| chord_in(app, id, NotebookChord::RestartRunAll)}><i:fast-forward/></button>
				<span class="nb-div"/>
				<span ref=kind class="nb-kind"/>
				<button ref=chip class="nb-chip" aria-haspopup="menu"
					on:click={move |app: &mut Tern, ev| kernel::chip_menu(app, id, ev)}>
					<span class="nb-chip-dot"/><span ref=label/>
				</button>
				<span class="nb-div nb-x"/>
				<button ref=contents class="icon-btn nb-hb nb-tg nb-x" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Contents)}><i:list/></button>
				<button ref=props class="icon-btn nb-hb nb-tg nb-x" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Properties)}><i:sliders/></button>
				<button ref=vars class="icon-btn nb-hb nb-tg nb-x" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Variables)}><i:braces/></button>
				<button ref=help class="icon-btn nb-hb nb-tg nb-x" aria-pressed="false"
					on:click={move |app: &mut Tern, _| toggle_sheet(app, id, Sheet::Help)}><i:help/></button>
				<button class="icon-btn nb-hb" aria-label={tr!("blocks.notebook.notebook_menu")} title={tr!("blocks.notebook.notebook")}
					on:click={move |app: &mut Tern, ev| more_menu(app, id, ev)}><i:more/></button>
			</span>
		</div>
	);
	stencil_kit::Toolbar::attach(ui, bar.root);
	let chip_label = stencil_kit::Chip::default()
		.class("nb-chip-l")
		.mount(ui, bar.label);
	for (node, chord) in [
		(bar.insert, NotebookChord::InsertBelow),
		(bar.cut, NotebookChord::Cut),
		(bar.copy, NotebookChord::Copy),
		(bar.paste, NotebookChord::PasteBelow),
		(bar.up, NotebookChord::MoveUp),
		(bar.down, NotebookChord::MoveDown),
		(bar.run, NotebookChord::RunSelectBelow),
		(bar.stop, NotebookChord::Interrupt),
		(bar.restart, NotebookChord::Restart),
		(bar.again, NotebookChord::RestartRunAll),
		(bar.contents, NotebookChord::Sheet(Sheet::Contents)),
		(bar.props, NotebookChord::Sheet(Sheet::Properties)),
		(bar.vars, NotebookChord::Sheet(Sheet::Variables)),
		(bar.help, NotebookChord::Sheet(Sheet::Help)),
	] {
		ui.set_attr(node, "title", chord_title(chord));
		let label = match chord.label() {
			std::borrow::Cow::Borrowed(text) => std::borrow::Cow::Borrowed(text.trim_end_matches('…')),
			std::borrow::Cow::Owned(mut text) => {
				text.truncate(text.trim_end_matches('…').len());
				std::borrow::Cow::Owned(text)
			},
		};
		ui.set_attr(node, "aria-label", label);
	}
	let kind_select = Select::default()
		.options(vec![
			stencil_kit::SelectOption::new(CellKind::Code, tr!("blocks.notebook.code")),
			stencil_kit::SelectOption::new(CellKind::Markdown, tr!("blocks.notebook.markdown")),
			stencil_kit::SelectOption::new(CellKind::Raw, tr!("blocks.notebook.raw")),
		])
		.value(CellKind::Code)
		.placeholder("—")
		.label(tr!("blocks.notebook.cell_type"))
		.sm(true)
		.on_change(move |app: &mut Tern, kind: &CellKind| ops::set_kind(app, id, *kind))
		.mount(ui, bar.kind);
	let r = ui!(ui, body =>
		<div class="tn-nb" role="region" aria-label={tr!("blocks.notebook.notebook")}
			on:pointerdown={move |app: &mut Tern, ev| pressed(app, id, ev)}
			on:keydown={move |app: &mut Tern, ev| assist_key(app, id, ev)}>
			<div ref=note class="nb-note" role="status" hidden>
				<span class="nb-note-ic" aria-hidden="true"><i:warn/></span>
				<span class="nb-note-text"><span ref=note_title class="nb-note-t"/><span ref=note_detail class="nb-note-d"/></span>
			</div>
			<div ref=main class="nb-main">
				<div ref=scroll class="nb-scroll" tabindex="0" role="list" aria-label={tr!("blocks.notebook.cells")}>
					<div ref=list class="nb-cells"/>
					<div ref=empty/>
					<div class="nb-end">
						<button class="nb-add" title={tr!("blocks.notebook.add_a_code_cell_at_the_end")}
							on:click={move |app: &mut Tern, _| ops::append(app, id, CellKind::Code)}><i:plus/>{tr!("blocks.notebook.code")}</button>
						<button class="nb-add" title={tr!("blocks.notebook.add_a_markdown_cell_at_the_end")}
							on:click={move |app: &mut Tern, _| ops::append(app, id, CellKind::Markdown)}><i:plus/>{tr!("blocks.notebook.markdown")}</button>
					</div>
				</div>
				<aside ref=sheet class="nb-sheet" aria-label={tr!("blocks.notebook.sheet")}
					on:keydown={move |app: &mut Tern, ev| sheets::key(app, id, ev)}>
					<div class="nb-grip" title={tr!("blocks.notebook.drag_to_resize")}
						on:pointerdown={move |app: &mut Tern, ev| grip_down(app, id, ev)}
						on:pointermove={move |app: &mut Tern, ev| grip_move(app, id, ev)}
						on:pointerup={move |app: &mut Tern, ev| grip_up(app, id, ev)}/>
					<div class="nb-sheet-head">
						<span ref=sheet_modes class="nb-sheet-modes"/>
						<span class="nb-sp"/>
						<button class="icon-btn nb-hb" aria-label={tr!("blocks.notebook.close_sheet")} title={tr!("blocks.notebook.close_sheet")}
							on:click={move |app: &mut Tern, _| set_sheet(app, id, None)}><i:x/></button>
					</div>
					<div ref=sheet_body class="nb-sheet-body"/>
				</aside>
			</div>
			<div ref=state class="nb-state"/>
		</div>
	);
	let empty = stencil_kit::Empty::default()
		.icon(Icon::AppPython)
		.title(tr!("blocks.notebook.an_empty_notebook"))
		.body(tr!("blocks.notebook.add_a_cell_to_start_code_runs_in_the"))
		.skin(stencil_kit::EmptySkin {
			root: "nb-empty",
			icon: "nb-ring",
			title: "nb-empty-t",
			body: "nb-empty-s",
			actions: "nb-empty-acts",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	ui!(ui, empty.actions =>
		<button class="btn" on:click={move |app: &mut Tern, _| ops::append(app, id, CellKind::Code)}><i:plus/>{tr!("blocks.notebook.code")}</button>
	);
	ui!(ui, empty.actions =>
		<button class="btn quiet" on:click={move |app: &mut Tern, _| ops::append(app, id, CellKind::Markdown)}><i:plus/>{tr!("blocks.notebook.markdown")}</button>
	);
	// The toolbar is the block's top row, over the note and the cells.
	ui.insert_before(r.root, bar.root, Some(r.note));
	let phone = phone::mount(ui, r.root, r.note, id);
	ui.on(r.scroll, EventKind::Scroll, move |app: &mut Tern, _| page_scrolled(app, id));
	let sheet_modes = Segmented::default()
		.options(
			Sheet::ALL
				.iter()
				.map(|s| (s.code().to_owned(), s.label().to_owned()))
				.collect(),
		)
		.value(block.sheet.unwrap_or(Sheet::Contents).code())
		.on_change(move |app: &mut Tern, value| {
			if let Some(sheet) = Sheet::from_code(value) {
				set_sheet(app, id, Some(sheet));
			}
		})
		.mount(ui, r.sheet_modes);
	ui.add_class(sheet_modes.root, "mode-seg");
	ui.set_attr(sheet_modes.root, "aria-label", tr!("blocks.notebook.sheet"));
	ui.observe_size(r.root, resized);
	NotebookView {
		id,
		root: r.root,
		bar: bar.root,
		loc: bar.loc,
		dir: bar.dir,
		name: bar.name,
		dot: bar.dot,
		kind_select,
		run_btn: bar.run,
		stop_btn: bar.stop,
		chip: bar.chip,
		chip_label: chip_label.label,
		sheet_toggles: [bar.contents, bar.props, bar.vars, bar.help],
		scroll: r.scroll,
		list: r.list,
		sheet_modes,
		sheet_body: r.sheet_body,
		state_card: r.state,
		note: r.note,
		note_title: r.note_title,
		note_detail: r.note_detail,
		model: None,
		phase: Phase::Loading,
		file: None,
		asking_disk: false,
		kernel: kernel::Runner::default(),
		views: Views::default(),
		synced: 0,
		folds: ops::FoldCache::default(),
		font: None,
		shown: None,
		twice: None,
		autosave_at: None,
		settled: false,
		closing: None,
		drag: None,
		width: 0.0,
		grip: None,
		refocus: None,
		reveal: false,
		find: find::Find::default(),
		sheets: sheets::Sheets::default(),
		complete: complete::Completer::default(),
		tip: inspect::Tooltip::default(),
		help: help::Help::default(),
		phone,
	}
}

/// A chord's tooltip: its label and keys (`Run cell, select below  ⇧⏎`).
fn chord_title(chord: NotebookChord) -> String {
	let caps = keymap::shown_caps(&keymap::Action::Notebook(chord));
	let label = chord.label();
	if caps.is_empty() {
		label.into_owned()
	} else {
		format!("{label}  {}", caps.concat())
	}
}

/// The keycaps a menu row shows for `chord`.
fn chord_sub(chord: NotebookChord) -> stencil_ui::Fragment<Tern> {
	crate::view::menus::chord(&keymap::shown_caps(&keymap::Action::Notebook(chord)))
}

/// Applies what landed since the last poll: kernel events, finished
/// starts, decoded images, the files' loads, saves and changes on disk;
/// re-renders when anything did.
pub fn poll(app: &mut Tern) {
	let ids: Vec<u64> = app.stage.notebook_views_ref().map(|v| v.id).collect();
	let mut landed = false;
	for id in ids {
		landed |= kernel::poll(app, id);
		landed |= io::poll_file(app, id);
		landed |= complete::poll(app, id);
		landed |= inspect::poll(app, id);
		landed |= next_input::apply(app, id);
	}
	landed |= io::poll_exports(app);
	landed |= io::poll_hosts(app);
	landed |= io::poll_close(app);
	fetch_images(app);
	if app.notebooks.images.poll() {
		let Tern { ui, stage, .. } = app;
		for view in stage.notebook_views() {
			for cell in view.views.ordered_mut() {
				cell.refresh_images(ui);
			}
		}
		landed = true;
	}
	if landed {
		app.render();
	}
}

/// Reads the image files other hosts' panes name through their hubs, and
/// hands the cache what arrived.
///
/// A pane asks as itself, whether a notebook's Markdown or a chat's
/// ([`crate::view::surface::Cx::images`]): the bytes come back under the pane
/// and show in whatever names them, panes out of sight included.
fn fetch_images(app: &mut Tern) {
	// The pane's other file reads (a surface's) come back under it too:
	// the images' keys say which are theirs.
	const IMAGE: &str = "image:";
	for (block, path) in app.notebooks.images.wanted() {
		let key = format!("{IMAGE}{}", path.to_string_lossy());
		let file = FileRef { host: hosts::host_of(block), path };
		super::file::fetch_bytes(app, block, &file, key);
	}
	let panes: Vec<u64> = app.session.panes.iter().map(|p| p.id).collect();
	for id in panes {
		for (key, bytes) in super::file::fetched_bytes_under(app, id, IMAGE) {
			let path = &key[IMAGE.len()..];
			app.notebooks
				.images
				.arrived(hosts::host_of(id), path, bytes);
		}
	}
	// A browser tab decodes in the cooperative work queue.
	stencil_code::work::drive(&mut app.ui);
}

/// Brings every notebook block's view up to date: loads files not read
/// yet, then the chrome and the cells.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("notebook_sync").entered();
	let loading: Vec<u64> = app
		.stage
		.notebook_views_ref()
		.filter(|v| v.phase == Phase::Loading)
		.map(|v| v.id)
		.collect();
	for id in loading {
		io::load(app, id);
	}
	let ids: Vec<u64> = app.stage.notebook_views_ref().map(|v| v.id).collect();
	for id in ids {
		find::prepare(app, id);
		sync_view(app, id);
		phone::sync(app, id);
		find::sync(app, id);
		sheets::sync(app, id);
		complete::sync(app, id);
		inspect::sync(app, id);
	}
	app.notebooks.images.sweep(&mut app.ui);
	schedule_autosaves(app);
}

/// Arms an autosave on each notebook that turned dirty (the interval
/// setting; 0 never), and disarms clean ones.
fn schedule_autosaves(app: &mut Tern) {
	let secs = app.session.settings.notebook.autosave_secs;
	let now = app.ui.now;
	let mut armed = Vec::new();
	let Tern { session, stage, .. } = app;
	for view in stage.notebook_views() {
		// An untitled notebook has no file to autosave to.
		let untitled = session
			.pane(view.id)
			.and_then(Pane::notebook)
			.is_some_and(|b| b.untitled);
		let dirty = view.dirty() && !untitled;
		if !dirty || secs == 0 {
			view.autosave_at = None;
		} else if view.autosave_at.is_none() {
			let ms = f64::from(secs) * 1000.0;
			view.autosave_at = Some(now + ms);
			armed.push((view.id, ms));
		}
	}
	for (id, ms) in armed {
		app.ui.after(ms, move |app: &mut Tern| autosave(app, id));
	}
}

/// An armed autosave of block `id` came due: saves it (no checkpoint) if
/// still dirty.
fn autosave(app: &mut Tern, id: u64) {
	let now = app.ui.now;
	let due = app
		.stage
		.notebook(id)
		.is_some_and(|v| v.dirty() && v.autosave_at.is_some_and(|at| now + 1.0 >= at));
	if let Some(view) = app.stage.notebook_mut(id) {
		view.autosave_at = None;
	}
	if due {
		tracing::debug!(id, "notebook autosave");
		io::save(app, id, false);
	}
}

/// Brings block `id`'s view up to date.
fn sync_view(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::notebook).cloned() else {
		return;
	};
	let settings = app.session.settings.notebook.clone();
	let base = app.session.settings.font_size;
	let images = app.notebooks.images.clone();
	// Web pages are written here on process targets; a browser tab makes
	// `blob:` pages instead, and iOS shows interactive output as static HTML.
	#[cfg(desktop)]
	let runtime = crate::notebook::host::runtime_dir();
	#[cfg(not(desktop))]
	let runtime = PathBuf::new();
	let interactive = settings.interactive_html && cfg!(hosts);
	let note = kernel::note(app, id);
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let font = view.text_size(base);
	let dir = block.path.parent().map_or_default(Path::to_path_buf);
	let editing = view.editing(ui);
	let shown = Shown {
		path: block.path.clone(),
		dirty: view.dirty(),
		phase: view.phase.clone(),
		chip: view.kernel.chip(),
		kind: view.model.as_ref().and_then(|m| {
			let kinds: Vec<CellKind> = m.cells[m.selected()].iter().map(|c| c.kind).collect();
			kinds
				.first()
				.copied()
				.filter(|k| kinds.iter().all(|x| x == k))
		}),
		busy: view.busy(),
		sheet: (block.sheet, block.sheet_width),
		empty: view.model.as_ref().is_some_and(|m| m.cells.is_empty()),
		font,
		note,
	};
	if view.shown.as_ref() != Some(&shown) {
		sync_chrome(ui, view, &block, &shown);
		view.shown = Some(shown);
	}
	let Some(model) = &view.model else {
		return;
	};
	if view.synced != model.cells.rev() {
		view.synced = model.cells.rev();
		// Cells gone or rebuilt (a type change, an undo) drop their views.
		view.views.rebuild(ui, view.list, id, model);
		// DOM order follows the model; a rebuilt cell's view mounted last.
		let roots: Vec<NodeId> = view.views.values().map(|cv| cv.root).collect();
		if ui.children(view.list) != roots.as_slice() {
			for root in roots {
				ui.append(view.list, root);
			}
		}
	}
	let selected = model.selected();
	let folds = view.folds.refresh(model);
	let input = view
		.kernel
		.input
		.as_ref()
		.map(|i| (i.cell, i.prompt.clone(), i.password));
	// The cells' text: the editors take the px, the rest zooms by the ratio
	// (notebook.css).
	let zoom = f32::from(font) / f32::from(DEFAULT_FONT);
	ui.style(view.root)
		.var("--nb-fs", Length::Px(f32::from(font)))
		.var("--nb-zoom", zoom);
	for (i, ((cell, cv), fold)) in model
		.cells
		.iter()
		.zip(view.views.ordered_mut())
		.zip(folds)
		.enumerate()
	{
		let cx = cells::Cx {
			block: id,
			dir: &dir,
			images: &images,
			runtime: &runtime,
			interactive,
			scroll: settings.scroll_outputs_lines,
			numbers: settings.line_numbers,
			wrap: settings.wrap_code,
			font,
			sel: selected.contains(&i),
			active: model.selection.active == cell.key,
			edit: editing == Some(cell.key),
			folded: fold.hidden,
			hides: fold.hides,
			input: input
				.as_ref()
				.filter(|(key, ..)| *key == cell.key)
				.map(|(_, p, pw)| (p.clone(), *pw)),
		};
		cv.sync(ui, id, cell, &cx);
	}
	let reveal = std::mem::take(&mut view.reveal);
	match view.refocus.take() {
		Some(Focus::List) => ui.focus(view.scroll),
		Some(Focus::Editor(key, caret)) => {
			if let (Some(cv), Some(cell)) = (view.views.get_mut(key), model.get(key)) {
				let cx = cells::Cx {
					block: id,
					dir: &dir,
					images: &images,
					runtime: &runtime,
					interactive,
					scroll: settings.scroll_outputs_lines,
					numbers: settings.line_numbers,
					wrap: settings.wrap_code,
					font,
					sel: true,
					active: true,
					edit: true,
					folded: false,
					hides: 0,
					input: None,
				};
				cv.focus_editor(ui, id, cell, &cx);
				if let Some(code) = &mut cv.code {
					match caret {
						Caret::Keep => {},
						Caret::Start => code.set_caret(ui, &cell.doc, 0),
						Caret::End => code.set_caret(ui, &cell.doc, cell.doc.text.len()),
					}
				}
				cv.sync(ui, id, cell, &cx);
			}
		},
		None => {},
	}
	if reveal && let Some(cv) = view.views.get(model.selection.active) {
		ui.scroll_into_view(cv.root, stencil_ui::ScrollBlock::Nearest);
	}
}

/// The toolbar, the containers and the state card.
fn sync_chrome(ui: &mut Ui<Tern>, view: &NotebookView, block: &NotebookBlock, shown: &Shown) {
	let dir = block
		.path
		.parent()
		.map_or_default(|p| format!("{}/", crate::session::display_path(p)));
	ui.set_text(view.dir, &dir);
	ui.set_text(view.name, block.name());
	ui.set_attr(view.loc, "title", block.path.to_string_lossy().into_owned());
	ui.toggle_class(view.dot, "on", shown.dirty);
	let (chip, label, title) = &shown.chip;
	for (class, on) in [
		("off", *chip == kernel::Chip::NotStarted),
		("starting", *chip == kernel::Chip::Starting),
		("idle", *chip == kernel::Chip::Idle),
		("busy", *chip == kernel::Chip::Busy),
		("dead", *chip == kernel::Chip::Dead),
	] {
		ui.toggle_class(view.chip, class, on);
	}
	ui.set_text(view.chip_label, label);
	ui.set_attr(view.chip, "title", title.clone());
	ui.set_attr(
		view.chip,
		"aria-label",
		tr!("blocks.notebook.kernel_title", title = stencil_i18n::Arg::display(&title)),
	);
	view.kind_select.set_value(ui, shown.kind);
	let ready = shown.phase == Phase::Ready;
	let can = |ui: &mut Ui<Tern>, node: NodeId, on: bool| {
		if on {
			ui.remove_attr(node, "disabled");
			ui.remove_attr(node, "aria-disabled");
		} else {
			ui.set_attr(node, "disabled", "");
			ui.set_attr(node, "aria-disabled", "true");
		}
		ui.toggle_class(node, "dis", !on);
	};
	can(ui, view.run_btn, ready && !shown.empty);
	can(ui, view.stop_btn, shown.busy);
	for (node, sheet) in view.sheet_toggles.iter().zip(Sheet::ALL) {
		let on = shown.sheet.0 == Some(sheet);
		ui.toggle_class(*node, "on", on);
		ui.set_attr(*node, "aria-pressed", if on { "true" } else { "false" });
	}
	if let Some(sheet) = shown.sheet.0 {
		view.sheet_modes.set_value(ui, sheet.code());
	}
	ui.toggle_class(view.root, "sheeted", shown.sheet.0.is_some());
	ui.style(view.root)
		.var("--nb-sheet-w", Length::Px(f32::from(shown.sheet.1)));
	ui.toggle_class(view.root, "empty", ready && shown.empty);
	ui.set_attr(view.root, "aria-label", tr!("blocks.notebook.notebook_name", name = block.name()));
	match &shown.note {
		Some((title, detail)) => {
			ui.set_text(view.note_title, title);
			ui.set_text(view.note_detail, detail);
			ui.remove_attr(view.note, "hidden");
		},
		None => ui.set_attr(view.note, "hidden", ""),
	}
	sync_state(ui, view, block, &shown.phase);
}

/// The card over the body while the notebook isn't loaded: loading
/// (skeleton) or failed (the parser's message, Retry, Open another).
fn sync_state(ui: &mut Ui<Tern>, view: &NotebookView, block: &NotebookBlock, phase: &Phase) {
	let card = view.state_card;
	ui.clear_children(card);
	ui.toggle_class(view.root, "noted", *phase != Phase::Ready);
	let id = view.id;
	let name = block.name().to_owned();
	match phase {
		Phase::Ready => {},
		Phase::Loading => {
			let state = stencil_kit::Empty::default()
				.icon(Icon::AppPython)
				.title(tr!("blocks.notebook.opening_name", name = stencil_i18n::Arg::display(&name)))
				.kind(stencil_kit::EmptyKind::Loading)
				.skin(stencil_kit::EmptySkin {
					root: "nb-card",
					icon: "nb-ring",
					title: "nb-card-t",
					..Default::default()
				})
				.mount(ui, card);
			ui.add_class(state.root, "loading");
			ui!(ui, state.actions => <div class="nb-skel"><i/><i/><i/></div>);
		},
		Phase::Failed(message) => {
			let state = stencil_kit::Empty::default()
				.icon(Icon::Warn)
				.title(tr!(
					"blocks.notebook.couldn_t_open_name",
					name = stencil_i18n::Arg::display(&name)
				))
				.kind(stencil_kit::EmptyKind::Error)
				.skin(stencil_kit::EmptySkin {
					root: "nb-card",
					icon: "nb-ring",
					title: "nb-card-t",
					actions: "nb-card-acts",
					..Default::default()
				})
				.mount(ui, card);
			let detail = ui!(ui, state.root => <pre class="nb-card-err">{message.clone()}</pre>).root;
			ui.insert_before(state.root, detail, Some(state.actions));
			ui!(ui, state.actions =>
				<button class="btn" on:click={move |app: &mut Tern, _| io::retry(app, id)}>
					<i:repeat/>"Try again"
				</button>
			);
			ui!(ui, state.actions =>
				<button class="btn quiet" on:click={|app: &mut Tern, _| open_dialog(app)}>
					{tr!("blocks.notebook.open_another")}
				</button>
			);
		},
	}
}

/// Fits the toolbar of the notebook block whose root is `root` to its width
/// (`narrow` drops the secondary buttons) as its pane resizes or the font
/// size changes (its size observer, [`stencil_ui::Ui::observe_size`]).
fn resized(app: &mut Tern, root: NodeId, size: stencil_ui::gfx::Size) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_views().find(|v| v.root == root) else {
		return;
	};
	// The room in the toolbar's own px: it follows the font size.
	let width = size.w / ui.node(view.bar).style().computed.zoom();
	if width <= 0.0 || (width - view.width).abs() < 1.0 {
		return;
	}
	view.width = width;
	ui.toggle_class(view.bar, "narrow", width < NARROW);
}

/// Every frame: the cells' editors (highlighting, blink, wrap) and the
/// double press window; whether frames are still needed.
pub fn tick(app: &mut Tern, window: bool) -> bool {
	// A light-dismissed cell menu doesn't render: its cell settles here.
	let lifted: Vec<u64> = app
		.stage
		.notebook_views_ref()
		.filter(|v| v.phone.lifted().is_some())
		.map(|v| v.id)
		.collect();
	for id in lifted {
		phone::unlift(app, id);
	}
	let now = app.ui.now;
	let mut frames = false;
	let Tern { ui, stage, .. } = app;
	for view in stage.notebook_views() {
		frames |= view.sheets.tick(ui, now, window);
		let Some(model) = &mut view.model else {
			continue;
		};
		if ui.box_size(view.scroll).h <= 0.0 {
			continue;
		}
		let port = ui.rect(view.scroll);
		for cell in &mut model.cells {
			let Some(cv) = view.views.get_mut(cell.key) else {
				continue;
			};
			let Some(code) = &mut cv.code else {
				continue;
			};
			// Views off screen tick once laid out (their height must be
			// right for the scroll); after that only what shows, and the
			// focused one, keeps frames.
			let r = ui.rect(cv.root);
			let near = r.y + r.h >= port.y - port.h && r.y <= port.y + port.h * 2.0;
			if near || !code.laid_out() || code.focused(ui) {
				frames |= code.tick(ui, &mut cell.doc, now, window);
			}
		}
	}
	frames
}

/// The notebook scrolled: long editors and outputs fill what shows.
fn page_scrolled(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let Some(model) = &view.model else {
		return;
	};
	for cell in &model.cells {
		if let Some(cv) = view.views.get_mut(cell.key) {
			cv.page_scrolled(ui, cell);
		}
	}
}

/// The focused pane, when it is a notebook block.
pub fn focused(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.notebook().is_some())
		.map(|p| p.id)
}

/// Whether a notebook cell's editor has keyboard focus (edit mode).
pub fn editor_focused(app: &Tern) -> bool {
	focused(app)
		.and_then(|id| app.stage.notebook(id))
		.is_some_and(|v| v.editing(&app.ui).is_some())
}

/// The mode of the focused block: `None` outside one, or while focus is in
/// a field (the stdin row, a dialog) or its toolbar.
fn mode(app: &Tern) -> Option<Mode> {
	let view = focused(app).and_then(|id| app.stage.notebook(id))?;
	if view.phase != Phase::Ready {
		return None;
	}
	if view.editing(&app.ui).is_some() {
		return Some(Mode::Edit);
	}
	let f = app.ui.focused()?;
	let in_list = f == view.scroll || app.ui.ancestors(f).any(|a| a == view.scroll);
	let field = app.ui.closest(f, "input,textarea,button").is_some();
	(in_list && !field).then_some(Mode::Command)
}

/// Whether `chord`'s keys run it now: in the focused notebook block, in
/// the mode its keys belong to.
pub fn applies(app: &Tern, chord: NotebookChord) -> bool {
	if chord == NotebookChord::ApplyMetadata {
		return focused(app).is_some_and(|id| properties::json_focused(app, id));
	}
	if chord == NotebookChord::Complete {
		return complete::wants_tab(app);
	}
	if chord == NotebookChord::Inspect {
		return inspect::applies(app);
	}
	let Some(mode) = mode(app) else {
		return false;
	};
	match chord.mode() {
		Mode::Any => true,
		m => m == mode,
	}
}

/// Runs `chord` in the focused block (keys, the palette, menus).
pub fn run_chord(app: &mut Tern, chord: NotebookChord) {
	let Some(id) = focused(app) else {
		return;
	};
	chord_in(app, id, chord);
}

/// Runs `chord` in block `id`.
fn chord_in(app: &mut Tern, id: u64, chord: NotebookChord) {
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
	}
	let _span = tracing::debug_span!("notebook_chord", id, chord = %chord.id()).entered();
	match chord {
		NotebookChord::Twice(twice) => {
			let now = app.ui.now;
			let Some(view) = app.stage.notebook_mut(id) else {
				return;
			};
			match view.twice {
				Some((t, at)) if t == twice && now - at <= TWICE_MS => {
					view.twice = None;
					chord_in(app, id, twice.chord());
				},
				_ => view.twice = Some((twice, now)),
			}
			return;
		},
		NotebookChord::Interrupt => kernel::interrupt(app, id),
		NotebookChord::Restart => kernel::ask_restart(app, id, kernel::After::Nothing),
		NotebookChord::RestartClear => kernel::ask_restart(app, id, kernel::After::Clear),
		NotebookChord::RestartRunAll => kernel::ask_restart(app, id, kernel::After::RunAll),
		NotebookChord::Shutdown => kernel::shut_down(app, id),
		NotebookChord::Interpreter => kernel::open_picker(app, id),
		NotebookChord::Save | NotebookChord::SaveKey => io::save(app, id, true),
		NotebookChord::SaveAs => io::ask_save_as(app, id, false),
		NotebookChord::Rename => io::ask_save_as(app, id, true),
		NotebookChord::RevertCheckpoint => io::ask_revert(app, id),
		NotebookChord::Reload => io::ask_reload(app, id),
		NotebookChord::ExportPython => io::ask_export(app, id, Export::Python),
		NotebookChord::ExportMarkdown => io::ask_export(app, id, Export::Markdown),
		NotebookChord::ExportHtml => io::ask_export(app, id, Export::Html),
		NotebookChord::Sheet(sheet) => toggle_sheet(app, id, sheet),
		NotebookChord::Shortcuts => {
			super::prefs::open(app, Some(super::prefs::Page::Keyboard));
			stencil_kit::prefs::set_query(app, "notebook");
			return;
		},
		NotebookChord::ZoomIn => zoom(app, id, 1),
		NotebookChord::ZoomOut => zoom(app, id, -1),
		NotebookChord::ZoomReset => zoom(app, id, 0),
		NotebookChord::FindReplace => find::open(app, id, true),
		NotebookChord::ApplyMetadata => properties::apply_focused(app, id),
		NotebookChord::Complete => {
			complete::tab(app, id);
			return;
		},
		NotebookChord::Inspect => {
			inspect::toggle(app, id);
			return;
		},
		other => ops::chord(app, id, other),
	}
	app.render();
}

/// The chords the palette lists while a notebook block has focus (the
/// double presses' keys aside: their chords are listed).
pub fn palette_chords(app: &Tern) -> Vec<NotebookChord> {
	let Some(view) = focused(app).and_then(|id| app.stage.notebook(id)) else {
		return Vec::new();
	};
	if view.phase != Phase::Ready {
		return vec![NotebookChord::Reload];
	}
	NotebookChord::all()
		.into_iter()
		.filter(|c| {
			!matches!(
				c,
				NotebookChord::Twice(_)
					| NotebookChord::SaveKey
					| NotebookChord::ApplyMetadata
					| NotebookChord::Complete
					| NotebookChord::Inspect
			)
		})
		.collect()
}

/// A menu item running `chord` in block `id`.
fn chord_item(id: u64, chord: NotebookChord, icon: Option<Icon>, disabled: bool) -> MenuItem<Tern> {
	let mut item = MenuItem::new(chord.label())
		.sub(chord_sub(chord))
		.disabled(disabled)
		.on_click(move |app: &mut Tern| {
			chord_in(app, id, chord);
		});
	if let Some(icon) = icon {
		item = item.lead(icon);
	}
	item
}

/// The pane menu's notebook rows for block `id`: run, the cell
/// operations, the kernel.
pub fn pane_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.notebook(id) else {
		return Vec::new();
	};
	if view.phase != Phase::Ready {
		return vec![
			chord_item(id, NotebookChord::Reload, Some(Icon::Revert), false),
			MenuItem::separator(),
		];
	}
	let can_undo = view.model.as_ref().is_some_and(Model::can_undo);
	let busy = view.busy();
	vec![
		chord_item(id, NotebookChord::Run, Some(Icon::Play), false),
		chord_item(id, NotebookChord::RunAll, None, false),
		MenuItem::separator(),
		chord_item(id, NotebookChord::InsertAbove, None, false),
		chord_item(id, NotebookChord::InsertBelow, Some(Icon::Plus), false),
		chord_item(id, NotebookChord::Cut, Some(Icon::Scissors), false),
		chord_item(id, NotebookChord::Copy, Some(Icon::Copy), false),
		chord_item(id, NotebookChord::PasteBelow, Some(Icon::Clipboard), false),
		chord_item(id, NotebookChord::Delete, Some(Icon::Trash), false),
		chord_item(id, NotebookChord::Undo, Some(Icon::Undo), !can_undo),
		MenuItem::separator(),
		chord_item(id, NotebookChord::Interrupt, Some(Icon::Stop), !busy),
		chord_item(id, NotebookChord::Restart, Some(Icon::Repeat), false),
		MenuItem::separator(),
	]
}

/// The ⋯ menu's rows: every notebook command, grouped.
fn more_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let view = app.stage.notebook(id);
	let model = view.and_then(|v| v.model.as_ref());
	let ready = model.is_some();
	let dirty = view.is_some_and(NotebookView::dirty);
	let has_kernel = view.is_some_and(|v| v.kernel.started());
	let row = |chord: NotebookChord, icon: Option<Icon>, enabled: bool| {
		chord_item(id, chord, icon, !enabled)
	};
	vec![
		row(NotebookChord::Save, Some(Icon::Save), ready),
		row(NotebookChord::SaveAs, None, ready),
		row(NotebookChord::Rename, None, ready),
		row(
			NotebookChord::RevertCheckpoint,
			Some(Icon::Revert),
			ready && io::has_checkpoint(app, id),
		),
		row(NotebookChord::Reload, None, true),
		MenuItem::submenu(tr!("blocks.notebook.export_as"), vec![
			row(NotebookChord::ExportPython, Some(Icon::FileCode), ready),
			row(NotebookChord::ExportMarkdown, Some(Icon::Markdown), ready),
			row(NotebookChord::ExportHtml, Some(Icon::Globe), ready),
		]),
		MenuItem::separator(),
		row(NotebookChord::RunAll, Some(Icon::Play), ready),
		row(NotebookChord::RunAbove, None, ready),
		row(NotebookChord::RunBelow, None, ready),
		MenuItem::separator(),
		row(NotebookChord::ClearOutput, None, ready),
		row(NotebookChord::ClearAll, Some(Icon::Eraser), ready),
		row(NotebookChord::CollapseInput, None, ready),
		row(NotebookChord::CollapseOutput, None, ready),
		row(NotebookChord::AllLineNumbers, Some(Icon::Hash), ready),
		MenuItem::separator(),
		row(NotebookChord::Interrupt, Some(Icon::Stop), has_kernel),
		row(NotebookChord::Restart, Some(Icon::Repeat), ready),
		row(NotebookChord::RestartClear, None, ready),
		row(NotebookChord::RestartRunAll, Some(Icon::FastForward), ready),
		row(NotebookChord::Shutdown, Some(Icon::Power), has_kernel),
		row(NotebookChord::Interpreter, Some(Icon::AppPython), true),
		MenuItem::separator(),
		MenuItem::submenu(
			tr!("blocks.notebook.sheets"),
			Sheet::ALL
				.iter()
				.map(|&s| {
					let on = app
						.session
						.pane(id)
						.and_then(Pane::notebook)
						.is_some_and(|b| b.sheet == Some(s));
					MenuItem::new(NotebookChord::Sheet(s).label())
						.sub(chord_sub(NotebookChord::Sheet(s)))
						.checked(on)
						.on_click(move |app: &mut Tern| toggle_sheet(app, id, s))
				})
				.collect(),
		),
		row(NotebookChord::Shortcuts, Some(Icon::Keyboard), true),
		MenuItem::separator(),
		MenuItem::new(if dirty {
			tr!("blocks.notebook.close_notebook")
		} else {
			tr!("blocks.notebook.close_notebook_2")
		})
		.lead(Icon::X)
		.on_click(move |app: &mut Tern| {
			guard::close(app, guard::Target::Pane(id));
		}),
	]
}

/// The ⋯ button's menu under it.
fn more_menu(app: &mut Tern, id: u64, ev: &Event) {
	app.session.focus(id);
	let items = more_items(app, id);
	menus::toggle_below(app, ev.current, items);
}

/// A press anywhere in block `id`: the secondary button off the outputs'
/// own menus opens the pane menu.
fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary && phone::held(app, id, ev) {
		ev.prevent();
		ev.stop();
		return;
	}
	if secondary && app.ui.closest(ev.target, "input,textarea").is_none() {
		ev.prevent();
		ev.stop();
		menus::pane_menu(app, id, stencil_termview::GridMenu {
			x: ev.x,
			y: ev.y,
			..Default::default()
		});
	}
}

/// A press on cell `key` outside its editor: it becomes the selection
/// (⇧ extends it) and command mode takes the keys; a press in its editor
/// selects it too and leaves the editor the caret.
fn cell_press(app: &mut Tern, id: u64, key: u32, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let in_editor = app.ui.closest(ev.target, ".ed-code").is_some();
	let in_output = app.ui.closest(ev.target, ".nbo,.nb-stdin").is_some();
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let Some(model) = &mut view.model else {
		return;
	};
	let Some(index) = model.index(key) else {
		return;
	};
	if ev.mods.shift && !in_editor {
		model.extend(index);
	} else {
		model.select(index);
	}
	if !in_editor && !in_output {
		view.refocus = Some(Focus::List);
	}
	app.render();
}

/// A double click on cell `key`: a rendered markdown or raw cell opens its
/// editor (Jupyter's double-click to edit).
fn cell_double(app: &mut Tern, id: u64, key: u32, ev: &Event) {
	if app.ui.closest(ev.target, ".ed-code,.nbo").is_some() {
		return;
	}
	ops::edit(app, id, key);
	app.render();
}

/// Shows `sheet` (or none) in block `id`.
pub fn set_sheet(app: &mut Tern, id: u64, sheet: Option<Sheet>) {
	// The phone has no side sheet: its panes open as the inspector sheet.
	if super::phone::on(app) {
		if let Some(pane) = sheet.and_then(phone::Pane::of) {
			phone::inspector(app, id, pane);
		}
		return;
	}
	// Focus follows the sheet: into it when it opens from elsewhere, back
	// to the cells when it closes holding focus (never left on a hidden
	// node); switching panes from inside it keeps focus there.
	let inside = sheets::holds_focus(app, id);
	app.session.set_notebook_sheet(id, sheet);
	app.render();
	match sheet {
		Some(_) if !inside => sheets::enter(app, id),
		None if inside => {
			if let Some(view) = app.stage.notebook(id) {
				let scroll = view.scroll;
				app.ui.focus(scroll);
			}
		},
		_ => {},
	}
}

/// Shows `sheet` in block `id`, or hides it when it shows.
pub fn toggle_sheet(app: &mut Tern, id: u64, sheet: Sheet) {
	let now = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.and_then(|b| b.sheet);
	set_sheet(app, id, (now != Some(sheet)).then_some(sheet));
}

/// Starts dragging block `id`'s sheet edge.
fn grip_down(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let width = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map_or_default(|b| b.sheet_width);
	app.ui.add_class(ev.current, "dragging");
	if let Some(view) = app.stage.notebook_mut(id) {
		view.grip = Some((ev.x, f32::from(width)));
	}
}

/// Follows the pointer with block `id`'s sheet edge, within the block.
fn grip_move(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let Some((x0, w0)) = view.grip else {
		return;
	};
	let room = (app.ui.box_size(view.root).w - 320.0).max(f32::from(MIN_SHEET_WIDTH));
	let raw =
		(w0 + x0 - ev.x).clamp(f32::from(MIN_SHEET_WIDTH), room.min(f32::from(MAX_SHEET_WIDTH)));
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to the sheet's px range"
	)]
	let width = raw.round() as u16;
	let root = view.root;
	app.ui
		.style(root)
		.var("--nb-sheet-w", Length::Px(f32::from(width)));
	app.session.set_notebook_sheet_width(id, width);
}

/// Ends block `id`'s sheet drag.
fn grip_up(app: &mut Tern, id: u64, ev: &Event) {
	app.ui.remove_class(ev.current, "dragging");
	if let Some(view) = app.stage.notebook_mut(id) {
		view.grip = None;
	}
	app.render();
}

/// ⌘+ (`step` 1), ⌘− (−1) or ⌘0 (0) in block `id`: the notebook's text
/// size.
fn zoom(app: &mut Tern, id: u64, step: i8) {
	let base = app.session.settings.font_size;
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let now = view.text_size(base);
	match step {
		0 => view.font = None,
		s if s > 0 => view.set_text_size(now.saturating_add(1), base),
		_ => view.set_text_size(now.saturating_sub(1), base),
	}
}

/// Copies block `id`'s selected cells (command mode; an editor copies its
/// own text); whether it did.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	if editor_focused(app) || mode(app) != Some(Mode::Command) {
		return false;
	}
	ops::copy(app, id, false)
}

/// Pastes clipboard `text` into the focused block in command mode: our own
/// copied cells (the text the clipboard got with them) paste as cells,
/// other text as a new code cell; whether it took it.
pub fn paste(app: &mut Tern, text: &str) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	let place = match app.notebooks.paste_at.take() {
		Some((block, place)) if block == id => place,
		_ if mode(app) == Some(Mode::Command) => ops::Place::Below,
		_ => return false,
	};
	ops::paste(app, id, text, place);
	true
}

/// Whether a paste into the focused block may take an image: a markdown
/// cell's editor has focus (it becomes an attachment).
pub fn wants_image(app: &Tern) -> bool {
	let Some(view) = focused(app).and_then(|id| app.stage.notebook(id)) else {
		return false;
	};
	view.editing(&app.ui).is_some_and(|key| {
		view
			.model
			.as_ref()
			.and_then(|m| m.get(key))
			.is_some_and(|c| c.kind == CellKind::Markdown)
	})
}

/// Pastes the clipboard's image into the edited markdown cell as an
/// attachment (`![image.png](attachment:image.png)` at the caret); whether
/// it took it.
pub fn paste_data(app: &mut Tern, data: stencil_window::ClipboardData) -> bool {
	if !wants_image(app) {
		return false;
	}
	let Some(id) = focused(app) else {
		return false;
	};
	match data.image {
		Some(image) => ops::attach_image(app, id, &image),
		None => false,
	}
}

/// ⌘F in the focused block: the notebook's find bar (every cell); whether
/// it took it.
pub fn find(app: &mut Tern) -> bool {
	let Some(id) = focused(app).filter(|&id| {
		app.stage
			.notebook(id)
			.is_some_and(|v| v.phase == Phase::Ready)
	}) else {
		return false;
	};
	find::open(app, id, false);
	app.render();
	true
}

/// The guard's notebook part: asks Save / Don't Save / Cancel before
/// closing `target` drops unsaved changes. True while it asks (the answer
/// goes on with the close).
pub fn guard_close(app: &mut Tern, target: guard::Target) -> bool {
	let blocks = io::blocks_of(app, target);
	io::ask_close(app, &blocks, io::Then::Close(target))
}

/// [`guard_close`] for quitting: true while it asks (the answer quits).
pub fn guard_quit(app: &mut Tern) -> bool {
	let blocks: Vec<u64> = app.stage.notebook_views_ref().map(|v| v.id).collect();
	io::ask_close(app, &blocks, io::Then::Quit)
}

/// File menu item ids.
const NEW_ITEM: &str = "notebook.new";
/// Open Notebook….
const OPEN_ITEM: &str = "notebook.open";
/// Save Notebook As… (the focused block's).
const SAVE_AS_ITEM: &str = "notebook.save_as";
/// Export as Python….
const EXPORT_ITEM: &str = "notebook.export_python";

/// `menu` with the File menu's notebook items after it, their ids routed
/// back through [`menu_action`].
pub fn file_menu(_app: &Tern, menu: stencil_window::Menu) -> stencil_window::Menu {
	use stencil_window::Action;
	// The menu bar isn't rebuilt as focus moves: the block items say why
	// when no notebook has focus.
	menu
		.item(Action::new(NEW_ITEM, tr!("blocks.notebook.new_notebook")))
		.item(Action::new(OPEN_ITEM, tr!("blocks.notebook.open_notebook_2")))
		.item(Action::new(SAVE_AS_ITEM, tr!("blocks.notebook.save_notebook_as")))
		.item(Action::new(EXPORT_ITEM, tr!("blocks.notebook.export_notebook_as_python")))
}

/// A File menu item chosen; whether it was one of these.
pub fn menu_action(app: &mut Tern, id: &str) -> bool {
	let block = |app: &mut Tern| {
		let block = focused(app);
		if block.is_none() {
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Info,
				&tr!("blocks.notebook.no_notebook_has_focus"),
				&tr!("blocks.notebook.click_into_a_notebook_block_first"),
			);
		}
		block
	};
	match id {
		NEW_ITEM => new_notebook(app),
		OPEN_ITEM => open_dialog(app),
		SAVE_AS_ITEM => {
			if let Some(id) = block(app) {
				io::ask_save_as(app, id, false);
			}
		},
		EXPORT_ITEM => {
			if let Some(id) = block(app) {
				io::ask_export(app, id, Export::Python);
			}
		},
		_ => return false,
	}
	app.render();
	true
}

/// Whether `path` is a notebook Tern opens in a notebook block (`.ipynb`).
pub fn opens(path: &Path) -> bool {
	path
		.extension()
		.is_some_and(|e| e.eq_ignore_ascii_case("ipynb"))
}

/// Opens notebook `file` in a notebook block on its host where `how` says.
///
/// A block already showing it takes focus; returns the block, `None`
/// when the host is not attached. Only this machine's paths are made
/// canonical here: a host's hub names its own.
pub fn open_file(app: &mut Tern, file: FileRef, how: Where) -> Option<u64> {
	#[cfg(native)]
	let file = if hosts::on_this_machine(file.host) {
		FileRef { path: std::fs::canonicalize(&file.path).unwrap_or(file.path), host: file.host }
	} else {
		file
	};
	let id = app.session.new_notebook(file, how);
	app.render();
	id
}

/// Reads loaded notebook cells, retaining source and textual output under the
/// read caps.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> serde_json::Value {
	use serde_json::json;
	use stencil_notebook::Output;
	let Some(view) = app.stage.notebook(id) else {
		return json!({ "phase": "loading", "cells": [] });
	};
	let block = app.session.pane(id).and_then(Pane::notebook);
	let mut value = json!({
		"path": block.map(|b| b.path.to_string_lossy()),
		"phase": match &view.phase {
			Phase::Loading => json!("loading"), Phase::Ready => json!("ready"),
			Phase::Failed(message) => json!({ "failed": message }),
		},
		"kernel": view.kernel.state(), "dirty": view.dirty(),
		"active": view.model.as_ref().and_then(Model::active), "cells": [],
	});
	let Some(model) = &view.model else {
		return value;
	};
	let from = caps
		.from
		.unwrap_or(1)
		.saturating_sub(1)
		.min(model.cells.len());
	let clipped = |text: &str| {
		let lines = xutf::lines_str(text, xutf::LineEnds::Lf).count();
		(
			super::read::prefix(text, caps.chars)
				.lines()
				.take(caps.lines)
				.collect::<Vec<_>>()
				.join("\n"),
			lines.saturating_sub(caps.lines),
		)
	};
	let selected = model.cells.iter().enumerate().skip(from).take(caps.rows);
	let cells: Vec<_> = selected
		.map(|(i, c)| {
			let end = if caps.lines >= c.doc.text.len_lines() {
				c.doc.text.len()
			} else {
				c.doc.text.line_to_byte(caps.lines)
			};
			let char_end: usize = c
				.doc
				.text
				.chars_at(0)
				.take(caps.chars.min(c.doc.text.byte_to_char(end)))
				.map(char::len_utf8)
				.sum();
			let source = c.doc.text.text(0..end.min(char_end));
			let outputs: Vec<_> = c
				.outputs
				.items()
				.iter()
				.take(caps.rows)
				.map(|item| {
					let mut output = match &item.output {
						Output::Error { ename, evalue, .. } => json!({
							"type": "error", "ename": super::read::prefix(ename, caps.chars),
							"evalue": super::read::prefix(evalue, caps.chars),
							"chars_clipped": super::read::prefix(ename, caps.chars).len() < ename.len()
								|| super::read::prefix(evalue, caps.chars).len() < evalue.len(),
						}),
						other => ops::output_kind(other),
					};
					match &item.output {
						Output::Stream { text, .. } => {
							output["chars_clipped"] =
								json!(super::read::prefix(text, caps.chars).len() < text.len());
							let (text, more) = clipped(text);
							output["text"] = json!(text);
							output["more"] = json!(more);
						},
						Output::DisplayData { data, .. } | Output::ExecuteResult { data, .. } => {
							output["mime"] = json!(data.0.keys().collect::<Vec<_>>());
							if let Some(text) =
								data.0.get("text/plain").and_then(serde_json::Value::as_str)
							{
								output["chars_clipped"] =
									json!(super::read::prefix(text, caps.chars).len() < text.len());
								let (text, more) = clipped(text);
								output["text"] = json!(text);
								output["more"] = json!(more);
							}
						},
						Output::Error { traceback, .. } => {
							let mut left = caps.lines;
							let mut chars = caps.chars;
							let mut text = String::new();
							let mut total = 0;
							let mut cut = false;
							for frame in traceback {
								total += xutf::lines_str(frame, xutf::LineEnds::Lf).count();
								for line in frame.lines().take(left) {
									if chars == 0 {
										cut = true;
										break;
									}
									if !text.is_empty() {
										text.push('\n');
										chars -= 1;
									}
									let prefix = super::read::prefix(line, chars);
									cut |= prefix.len() < line.len();
									text.push_str(prefix);
									chars -= prefix.chars().count();
									left -= 1;
								}
							}
							output["text"] = json!(text);
							output["more"] = json!(total.saturating_sub(caps.lines - left));
							output["chars_clipped"] =
								json!(cut || output["chars_clipped"].as_bool().unwrap_or(false));
						},
					}
					output
				})
				.collect();
			json!({
				"index": i, "kind": match c.kind {
					CellKind::Code => "code", CellKind::Markdown => "markdown", CellKind::Raw => "raw",
				},
				"count": c.count, "state": match c.run {
					Run::Idle => "idle", Run::Queued => "queued", Run::Running(_) => "running",
				},
				"source": source, "source_more": c.doc.text.len_lines().saturating_sub(caps.lines),
				"source_chars_clipped": char_end < end,
				"outputs_more": c.outputs.items().len().saturating_sub(outputs.len()),
				"outputs": outputs, "tags": c.tags(),
			})
		})
		.collect();
	value["first"] = json!(from + 1);
	value["total"] = json!(model.cells.len());
	value["more"] = json!(model.cells.len().saturating_sub(from + cells.len()));
	value["cells"] = json!(cells);
	value
}

/// Every notebook block's view for `state.notebook_blocks[]`.
pub fn state(app: &Tern) -> serde_json::Value {
	use serde_json::json;
	let focus = app.session.focus_id();
	let blocks: Vec<serde_json::Value> = app
		.stage
		.notebook_views_ref()
		.map(|view| {
			let block = app.session.pane(view.id).and_then(Pane::notebook);
			let editing = view.editing(&app.ui);
			let mode = if editing.is_some() { "edit" } else { "command" };
			let model = view.model.as_ref();
			let folds = model.map(ops::folds);
			let cells: Vec<serde_json::Value> = model
				.map_or_default(|m| {
					m.cells
						.iter()
						.enumerate()
						.map(|(i, c)| {
							let kind = match c.kind {
								CellKind::Code => "code",
								CellKind::Markdown => "markdown",
								CellKind::Raw => "raw",
							};
							let state = match c.run {
								Run::Idle => "idle",
								Run::Queued => "queued",
								Run::Running(_) => "running",
							};
							json!({
								"index": i,
								"id": c.id,
								"kind": kind,
								"count": c.count,
								"state": state,
								"prompt": cells::prompt(c),
								"lines": c.doc.text.len_lines(),
								"source": c.source().chars().take(80).collect::<String>(),
								"outputs": c.outputs.items().iter().map(|item| ops::output_kind(&item.output)).collect::<Vec<_>>(),
								"rendered": c.kind != CellKind::Code && c.rendered,
								"input_hidden": c.input_hidden(),
								"output_hidden": c.output_hidden(),
								"folded": folds.as_ref().is_some_and(|f| f.hidden.contains(&c.key)),
								"took_ms": c.took.map(|d| d.as_millis()),
								"tags": c.tags(),
								"edited": c.edited(),
							})
						})
						.collect()
				});
			let selected: Vec<usize> = model.map_or_default(|m| m.selected().collect());
			json!({
				"id": view.id,
				"focused": focus == Some(view.id),
				"path": block.map(|b| b.path.to_string_lossy().into_owned()),
				"python": block.and_then(|b| b.python.as_ref()).map(|p| p.to_string_lossy().into_owned()),
				"sheet": block.and_then(|b| b.sheet).map(Sheet::code),
				"phase": match &view.phase {
					Phase::Loading => json!("loading"),
					Phase::Ready => json!("ready"),
					Phase::Failed(e) => json!({ "failed": e }),
				},
				"dirty": view.dirty(),
				"mode": mode,
				"active": model.and_then(Model::active),
				"selected": selected,
				"editing": editing.and_then(|k| model.and_then(|m| m.index(k))),
				"can_undo": model.is_some_and(Model::can_undo),
				"can_redo": model.is_some_and(Model::can_redo),
				"font": view.text_size(app.session.settings.font_size),
				"kernel": view.kernel.state(),
				"completion": view.complete.state(),
				"tooltip": view.tip.state(&app.ui),
				"help": view.help.state(),
				"cells": cells,
			})
		})
		.collect();
	serde_json::Value::Array(blocks)
}

/// Whether every notebook block settled (world commands wait for it).
///
/// Loaded, nothing queued or running, no kernel starting, no listing or
/// value its sheets asked the kernel for still out, no image in their cache
/// still loading.
pub fn settled(app: &Tern) -> bool {
	app.stage.notebook_views_ref().all(|v| {
		v.phase != Phase::Loading
			&& !v.busy()
			// The process can answer side requests before announcing readiness.
			&& v.kernel.chip_state() != kernel::Chip::Starting
			&& !sheets::waiting(v)
			&& !phone::waiting(v)
			&& v.file.as_ref().is_none_or(io::File::idle)
	}) && !app.notebooks.images.loading()
}

/// The editor id of cell `key` of block `block`.
///
/// The id is `(0b11 << 62) | key << 40 | index`, with the block given by its
/// index ([`crate::view::editor_block_index`]), as its pane id may not fit.
/// The `EditorHost` callbacks carry only an id.
pub fn code_id(block: u64, key: u32) -> u64 {
	(0b11 << 62)
		| (u64::from(key % CODE_KEYS) << CODE_BLOCK_BITS)
		| (crate::view::editor_block_index(block) & ((1 << CODE_BLOCK_BITS) - 1))
}

/// The block and cell key editor id `id` stands for ([`code_id`]); `None`
/// for other ids.
pub fn code_of(id: u64) -> Option<(u64, u32)> {
	if id >> 62 != 0b11 {
		return None;
	}
	let key = u32::try_from((id >> CODE_BLOCK_BITS) & (u64::from(CODE_KEYS) - 1)).ok()?;
	Some((crate::view::editor_block(id & ((1 << CODE_BLOCK_BITS) - 1))?, key))
}

/// Cell editor `id`'s code view with its document (`CodeHost::code`).
pub fn code(app: &mut Tern, id: u64) -> Option<stencil_code::CodeMut<'_, Tern>> {
	let (block, key) = code_of(id)?;
	if properties::owns(key) {
		return properties::code(app, block, key);
	}
	let Tern { ui, stage, .. } = app;
	let view = stage.notebook_mut(block)?;
	let cell = view
		.model
		.as_mut()?
		.cells
		.iter_mut()
		.find(|c| c.key == key)?;
	let code = view.views.get_mut(key)?.code.as_mut()?;
	Some(stencil_code::CodeMut { ui, view: code, doc: stencil_code::DocMut::from(&mut cell.doc) })
}

/// An edit in cell editor `id` (`CodeHost::edited`): the notebook turns
/// dirty.
pub fn edited(app: &mut Tern, id: u64, tx: &stencil_textbuf::Transaction) {
	let Some((block, key)) = code_of(id) else {
		return;
	};
	if !properties::owns(key) {
		complete::edited(app, block, key, tx);
		inspect::caret_moved(app, block);
	}
	let was = app
		.stage
		.notebook(block)
		.and_then(|v| v.shown.as_ref())
		.is_some_and(|s| s.dirty);
	if !was {
		app.render();
	}
}

/// The caret moved in cell editor `id` (`CodeHost::selection_changed`):
/// the completion list and the tooltip close once it leaves their spot,
/// the Help sheet follows it.
pub fn selection_changed(app: &mut Tern, id: u64) {
	let Some((block, key)) = code_of(id) else {
		return;
	};
	if properties::owns(key) {
		return;
	}
	follow_caret(app, id);
	complete::caret_moved(app, block);
	inspect::caret_moved(app, block);
	help::follow(app, block);
}

/// Scrolls cell editor `id`'s block so its caret stays in view with a
/// margin (a cell's editor never scrolls vertically; the notebook does), as
/// typing past the bottom of the viewport does in `JupyterLab`.
fn follow_caret(app: &mut Tern, id: u64) {
	/// Room kept between the caret and the viewport's edges (px).
	const MARGIN: f32 = 24.0;
	let Some((block, _)) = code_of(id) else {
		return;
	};
	let Some(scroll) = app.stage.notebook(block).map(|v| v.scroll) else {
		return;
	};
	let Some(caret) = code(app, id).and_then(|c| c.view.caret_box(c.ui, &c.doc)) else {
		return;
	};
	let port = app.ui.rect(scroll);
	let (left, top) = {
		let s = app.ui.node(scroll).scroll;
		(s.x, s.y)
	};
	let delta = if caret.y < port.y + MARGIN {
		caret.y - port.y - MARGIN
	} else if caret.y + caret.h > port.y + port.h - MARGIN {
		caret.y + caret.h - (port.y + port.h - MARGIN)
	} else {
		return;
	};
	app.ui
		.scroll_to(scroll, left, top + delta, ScrollBehavior::Instant);
}

/// Whether the focused block keeps `press` from its cell editor
/// (`CodeHost::keeps`): the completion list's and the tooltip's keys
/// while they show.
pub fn keeps(app: &Tern, press: &stencil_ui::KeyPress) -> bool {
	complete::keeps(app, press) || inspect::keeps(app, press)
}

/// A key bubbling out of block `id`'s cell editors: the completion list's
/// and the tooltip's keys while they show.
fn assist_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if (ev.key == Some(Key::Escape) && drag::cancel(app, id))
		|| complete::key(app, id, ev)
		|| inspect::key(app, id, ev)
	{
		ev.prevent();
		ev.stop();
		return;
	}
	section_key(app, id, ev);
}

/// ← / → in command mode on a heading cell: collapses or expands its
/// section (the cell's caret, which takes no Tab stop).
fn section_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let m = ev.mods;
	let expand = match ev.key {
		Some(Key::Left) => false,
		Some(Key::Right) => true,
		_ => return,
	};
	if m.primary || m.secondary || m.alt || m.shift {
		return;
	}
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	if app.ui.focused() != Some(view.scroll) {
		return;
	}
	let Some(cell) = view
		.model
		.as_ref()
		.and_then(|m| Some(m.cells.get(m.active()?)?.key))
	else {
		return;
	};
	let Some(root) = view.views.get(cell).map(|cv| cv.root) else {
		return;
	};
	if !app.ui.has_class(root, "heading") || app.ui.has_class(root, "h-collapsed") != expand {
		return;
	}
	ev.prevent();
	ev.stop();
	ops::toggle_heading(app, id, cell);
}

/// Cell editor `id`'s context menu at (`x`, `y`): the text commands, then
/// the cell's run and split.
pub fn editor_menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &stencil_code::MenuContext) {
	let Some((block, _)) = code_of(id) else {
		return;
	};
	let stencil_code::MenuContext::Text { selection, read_only, .. } = *at else {
		return;
	};
	let cell = code_of(id).is_some_and(|(_, key)| !properties::owns(key));
	use stencil_code::keys::Chord as CodeChord;
	use stencil_ui::EditCommand;
	let item =
		|label: std::borrow::Cow<'static, str>, keys: &str, disabled: bool, cmd: EditCommand| {
			MenuItem::new(label)
				.sub(crate::view::menus::glyphs(keys))
				.disabled(disabled)
				.on_click(move |app: &mut Tern| stencil_code::command(app, id, 0, cmd))
		};
	let code_chord = |label: std::borrow::Cow<'static, str>, keys: &str, c: CodeChord| {
		MenuItem::new(label)
			.sub(crate::view::menus::glyphs(keys))
			.on_click(move |app: &mut Tern| stencil_code::run_chord(app, id, 0, c))
	};
	let mut items = vec![
		code_chord(tr!("blocks.notebook.undo"), &tr!("blocks.notebook.z"), CodeChord::Undo),
		code_chord(tr!("blocks.notebook.redo"), &tr!("blocks.notebook.z_2"), CodeChord::Redo),
		MenuItem::separator(),
		item(tr!("blocks.notebook.cut"), "⌘X", !selection || read_only, EditCommand::Cut),
		item(tr!("blocks.notebook.copy"), "⌘C", !selection, EditCommand::Copy),
		MenuItem::new(tr!("blocks.notebook.paste"))
			.sub(crate::view::menus::glyphs("⌘V"))
			.on_click(|app: &mut Tern| app.input.paste = Some(super::Paste::Text)),
		item(tr!("blocks.notebook.select_all"), "⌘A", false, EditCommand::SelectAll),
		MenuItem::separator(),
	];
	if cell {
		items.extend([
			MenuItem::new(tr!("blocks.notebook.find_in_notebook_2"))
				.sub(crate::view::menus::glyphs("⌘F"))
				.on_click(move |app: &mut Tern| {
					find::open(app, block, false);
					app.render();
				}),
			code_chord(tr!("blocks.notebook.toggle_comment"), "⌘/", CodeChord::Comment),
			MenuItem::separator(),
			chord_item(block, NotebookChord::Run, Some(Icon::Play), false),
			chord_item(block, NotebookChord::RunInsertBelow, None, false),
			chord_item(block, NotebookChord::Split, None, false),
		]);
	} else {
		items.pop();
	}
	menus::open_at(app, x, y, items);
}

/// Cell editor `id` asked for text size `px` (pinch, its own keys): the
/// notebook's size.
pub fn set_font_size(app: &mut Tern, id: u64, px: u16) {
	let base = app.session.settings.font_size;
	if let Some((block, _)) = code_of(id)
		&& let Some(view) = app.stage.notebook_mut(block)
	{
		view.set_text_size(px, base);
		app.render();
	}
}

/// Cell editor `id` took focus or a press: its cell becomes the selection
/// (edit mode).
pub fn activate(app: &mut Tern, id: u64) {
	let Some((block, key)) = code_of(id) else {
		return;
	};
	if let Some(model) = app.stage.notebook_mut(block).and_then(|v| v.model.as_mut())
		&& let Some(index) = model.index(key)
		&& model.selection.active != key
	{
		model.select(index);
		app.render();
	}
}

/// The caret leaves cell editor `id` (`CodeHost::code_exit`): Esc goes
/// to command mode; ↑ on its first row and ↓ on its last move to the
/// neighbour cell (its editor, or the selection for rendered markdown).
pub fn code_exit(app: &mut Tern, id: u64, exit: stencil_code::Exit) {
	let Some((block, key)) = code_of(id) else {
		return;
	};
	match exit {
		stencil_code::Exit::Escape | stencil_code::Exit::Leave => {
			if let Some(view) = app.stage.notebook_mut(block) {
				view.refocus = Some(Focus::List);
			}
		},
		stencil_code::Exit::Up => ops::step_editor(app, block, key, -1),
		stencil_code::Exit::Down => ops::step_editor(app, block, key, 1),
	}
	app.render();
}

#[cfg(test)]
mod tests {
	use super::{code_id, code_of};

	#[test]
	fn editor_ids_round_trip_and_stay_out_of_sqlite_s() {
		let id = code_id(42, 7);
		assert_eq!(code_of(id), Some((42, 7)));
		assert_eq!(id >> 62, 0b11);
		assert_eq!(code_of(1 << 63), None, "SQLite's ids are not ours");
		assert_eq!(code_of(5), None);
	}

	#[test]
	fn editor_ids_name_blocks_past_forty_bits() {
		// A window the daemon welcomed as its 300th, and a pane on host 2.
		for block in [1 + 300 * (1 << 32) + 5, (2 << 56) | 7] {
			assert_eq!(code_of(code_id(block, 3)), Some((block, 3)));
			let sqlite = crate::view::sqlite::code_id(block, 9);
			assert_eq!(crate::view::sqlite::code_of(sqlite), Some((block, 9)));
		}
	}

	/// A notebook on a host whose daemon predates notebook sessions loads
	/// through its hub but shows the too-old bar, and runs nothing there.
	#[cfg(desktop)]
	#[test]
	fn a_notebook_on_a_host_too_old_for_kernels_shows_the_too_old_bar() {
		use std::{path::PathBuf, time::Duration};

		use crate::{
			daemon::{client::Client, wire},
			session::{
				Session,
				file::{FileRef, Where},
			},
			settings::Settings,
			view::Tern,
		};

		let dir = tempfile::tempdir().expect("tmp");
		let socket = crate::daemon::private_socket(dir.path());
		let path = socket.clone();
		stencil_thread::Builder::new("tern-test-daemon", stencil_thread::Qos::User)
			.spawn(move || crate::daemon::serve(&path))
			.expect("daemon thread");
		let deadline = web_time::Instant::now() + Duration::from_secs(5);
		let (client, welcome) = loop {
			match Client::connect_to(&socket) {
				Ok(attached) => break attached,
				Err(error) => {
					assert!(web_time::Instant::now() < deadline, "no daemon: {error}");
					std::thread::sleep(Duration::from_millis(5));
				},
			}
		};
		client.pretend_level(wire::NOTEBOOK_LEVEL - 1);
		let mut app = Tern::new(Session::new(Settings::default(), dir.path().to_path_buf(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let host = app
			.session
			.attach_client("box", client, welcome)
			.expect("the host attaches");
		let file = FileRef { host, path: PathBuf::from("/srv/nb/a.ipynb") };
		let id = super::open_file(&mut app, file, Where::Default).expect("the block opens");
		app.render();
		let name = app
			.session
			.host(host)
			.map(|h| h.name.clone())
			.expect("the host");
		let (title, detail) = super::kernel::note(&app, id).expect("the too-old note");
		assert_eq!(title, format!("{name} runs an older Tern"));
		assert!(detail.ends_with("to run notebooks there."), "{detail}");
		let view = app.stage.notebook(id).expect("the view mounts");
		assert!(app.ui.attr(view.note, "hidden").is_none(), "the bar shows");
		super::kernel::start(&mut app, id);
		let view = app.stage.notebook(id).expect("the view");
		assert!(!view.kernel.started(), "nothing starts on the host");
		assert!(
			view
				.kernel
				.dead
				.as_deref()
				.is_some_and(|d| d.contains("older Tern"))
		);
	}
}
