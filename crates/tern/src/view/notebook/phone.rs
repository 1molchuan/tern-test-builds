//! A notebook on the phone (`styles/notebook-phone.css`): the desktop's
//! toolbar, gutter and side sheet give way to what a thumb reaches.
//!
//! ```text
//! .tn-nb [.nb-typing .lifting]
//!   .nb-pchips    (● Python 3.15.2)  (☰ Outline)  ({} Variables)
//!   .nb-scroll    prose in the Reader column; code cells as code cards
//!                 (.nb-ch: [12] · ≡ · Run · ⋯), outputs under them
//!   .nb-scrim     dims the page under a lifted cell and its menu
//!   .bp           the action pill: + Cell · ↑ · ↓ · Run (Interrupt)
//!   .nb-keys      while a code cell is edited: completion chips, then
//!                 Tab ( ) [ ] : = ' " and Run
//! ```
//!
//! - **Chips.** The kernel chip (its state as a dot) opens the kernel sheet:
//!   Interrupt, Restart…, Restart and run all…, Change kernel…, Shut down.
//!   Outline and Variables open the inspector sheet ([`inspector`]) on their
//!   pane: Outline · Variables · Cell in one segmented sheet, replacing the
//!   side sheet. A variable pushes its value inside the sheet (a frame as its
//!   table), evaluated by the kernel on its own ([`kernel::peek`]).
//! - **The action pill** ([`block_pill`]): + Cell (Code / Markdown below the
//!   selection), ↑ ↓ move the selected cell (the ≡ drag's twins,
//!   [`super::drag`]), and the white Run that runs the selection and selects
//!   the next cell; while anything runs it is Interrupt in the same slot. A
//!   long press on Run offers Run all, Run above, Run below and Restart and run
//!   all.
//! - **The cell menu** ([`cell_menu`]): a long press on a cell (or its ⋯) lifts
//!   it over a dimmed page and opens Run / Run above / Run below as tiles, then
//!   Insert, Turn into, Move up / down, Copy, Clear output, Tags… and Delete
//!   (with an Undo toast).
//! - **The code key row** rides the keyboard while a code cell is edited: the
//!   kernel's completions as chips (they ask while typing here), the keys
//!   Python needs that a phone keyboard hides, and Run.
//!
//! Haptics: impact light as a run starts, the error notification when one
//! fails, a selection tick per ↑ ↓ move and segment, impact medium as a
//! cell lifts for its menu, success when a restarted kernel is back.

use stencil_i18n::tr;
use stencil_kit::{MenuItem, Segmented, SegmentedHandle, ToastLevel};
use stencil_notebook::{CellKind, kernel::RequestId};
use stencil_platform::Key;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, InputEvent, NodeId, Physical, Ui, ui};

use super::{
	NotebookView, Phase, chord_in, contents, kernel,
	keymap_notebook::Chord,
	model::Run,
	ops::{self, Place},
	output::{self, OutputArea},
	properties, variables,
};
use crate::{
	session::notebook::Sheet,
	view::{
		Tern,
		block_pill::{self, Act},
		menus, phone,
		phone_sheet::{self, Detent, Row, Spec},
		touch::{self, Haptic},
	},
};

/// The most completions the key row shows.
const CHIPS: usize = 8;

/// The code key row's keys: what each shows, its name, what it types
/// (`None`: Tab, pressed as the key).
fn keys() -> [(&'static str, std::borrow::Cow<'static, str>, Option<char>); 9] {
	[
		("Tab", tr!("blocks.notebook.tab"), None),
		("(", tr!("blocks.notebook.left_parenthesis"), Some('(')),
		(")", tr!("blocks.notebook.right_parenthesis"), Some(')')),
		("[", tr!("blocks.notebook.left_bracket"), Some('[')),
		("]", tr!("blocks.notebook.right_bracket"), Some(']')),
		(":", tr!("blocks.notebook.colon"), Some(':')),
		("=", tr!("blocks.notebook.equals"), Some('=')),
		("'", tr!("blocks.notebook.quote"), Some('\'')),
		("\"", tr!("blocks.notebook.double_quote"), Some('"')),
	]
}

/// A notebook block's phone chrome (a field of [`NotebookView`]).
pub struct Phone {
	/// The kernel chip.
	kernel:     NodeId,
	/// Its label.
	label:      NodeId,
	/// The action pill.
	pill:       block_pill::Pill,
	/// What the pill and the chip show.
	shown:      Option<Shown>,
	/// `.nb-keys`.
	keys:       NodeId,
	/// Its completion chips.
	completes:  NodeId,
	/// The completions the chips show.
	chips:      Vec<String>,
	/// The cell lifted under its menu.
	lifted:     Option<u32>,
	/// Failed runs seen (the error haptic plays as the count grows).
	failures:   u64,
	/// A restart was asked from the kernel sheet: success plays once the
	/// kernel is back.
	restarting: bool,
	/// The open inspector sheet.
	inspector:  Option<Inspector>,
}

/// What the chip and the pill show, to skip unchanged syncs.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The kernel chip.
	chip:   (kernel::Chip, String),
	/// The notebook loaded with cells.
	ready:  bool,
	/// Something runs or waits.
	busy:   bool,
	/// The selection starts at the first cell.
	first:  bool,
	/// The selection ends at the last cell.
	last:   bool,
	/// A code cell is edited (the key row shows instead of the pill).
	typing: bool,
}

/// The inspector sheet's panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
	/// The headings.
	Outline,
	/// The kernel's variables.
	Variables,
	/// The selected cell: kind, id, tags, metadata.
	Cell,
}

impl Pane {
	/// Its segment's value.
	const fn code(self) -> &'static str {
		match self {
			Self::Outline => "outline",
			Self::Variables => "variables",
			Self::Cell => "cell",
		}
	}

	/// The pane a segment value names.
	fn from_code(code: &str) -> Option<Self> {
		[Self::Outline, Self::Variables, Self::Cell]
			.into_iter()
			.find(|p| p.code() == code)
	}

	/// The pane standing for a desktop side sheet (`None`: Help, which the
	/// phone has no pane for).
	pub const fn of(sheet: Sheet) -> Option<Self> {
		match sheet {
			Sheet::Contents => Some(Self::Outline),
			Sheet::Properties => Some(Self::Cell),
			Sheet::Variables => Some(Self::Variables),
			Sheet::Help => None,
		}
	}
}

/// The open inspector sheet.
struct Inspector {
	/// The pane showing.
	pane:    Pane,
	/// The segmented switch.
	seg:     SegmentedHandle,
	/// Refresh (the variables).
	refresh: NodeId,
	/// The pane's rows.
	body:    NodeId,
	/// What the body shows.
	shown:   Option<String>,
	/// What the variables listing was last asked after
	/// ([`variables::stamp`]).
	asked:   Option<(Option<u32>, Option<u32>)>,
	/// The listing asked for.
	pending: Option<RequestId>,
	/// A variable's value pushed over the pane.
	value:   Option<Value>,
}

/// A variable's value page, pushed in the inspector sheet.
struct Value {
	/// Its state line (evaluating, nothing shown).
	status: NodeId,
	/// The value as it displays.
	area:   OutputArea,
	/// The outputs and the answer it shows.
	shown:  Option<(usize, bool)>,
}

/// Mounts block `id`'s phone chrome into its root `root`: the chips before
/// `before`, the action pill, the key row and the scrim. The desktop hides
/// them all (`notebook-phone.css`).
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, before: NodeId, id: u64) -> Phone {
	let c = ui!(ui, root =>
		<div class="nb-pchips" role="toolbar" aria-label={tr!("blocks.notebook.notebook")}>
			<button ref=kernel class="nb-pc nb-pc-k tp-press tp-btn" type="button" aria-haspopup="dialog"
				on:click={move |app: &mut Tern, _| kernel_sheet(app, id)}>
				<span class="nb-pc-dot" aria-hidden="true"/><span ref=label class="nb-pc-l"/>
			</button>
			<button class="nb-pc nb-pc-o tp-press tp-btn" type="button" aria-haspopup="dialog"
				on:click={move |app: &mut Tern, _| inspector(app, id, Pane::Outline)}>
				<i:list/><span class="nb-pc-l">{tr!("blocks.notebook.outline")}</span>
			</button>
			<button class="nb-pc nb-pc-v tp-press tp-btn" type="button" aria-haspopup="dialog"
				on:click={move |app: &mut Tern, _| inspector(app, id, Pane::Variables)}>
				<i:braces/><span class="nb-pc-l">{tr!("blocks.notebook.variables")}</span>
			</button>
		</div>
	);
	ui.insert_before(root, c.root, Some(before));
	ui!(ui, root => <div class="nb-scrim" aria-hidden="true"/>);
	let pill = block_pill::mount(ui, root);
	// A press on the key row leaves the editor focused: the keyboard stays.
	let k = ui!(ui, root =>
		<div class="nb-keys" role="toolbar" aria-label={tr!("blocks.notebook.code_keys")} hidden
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.keep_focus()}>
			<div ref=completes class="nb-kcmp" role="group" aria-label={tr!("blocks.notebook.completions")}/>
			<div ref=row class="nb-krow"><div ref=scroll class="nb-kscroll"/></div>
		</div>
	);
	// The keys scroll sideways under a narrow width; Run stays pinned.
	for (label, name, typed) in keys() {
		ui!(ui, k.scroll =>
			<button class="nb-k tp-press tp-btn" type="button" aria-label={name}
				on:click={move |app: &mut Tern, _| key(app, typed)}>{label}</button>
		);
	}
	ui!(ui, k.row =>
		<button class="nb-k nb-k-run tp-press tp-btn" type="button" aria-label={tr!("blocks.notebook.run_cell")}
			on:click={move |app: &mut Tern, _| run_edited(app, id)}><i:play/>{tr!("blocks.notebook.run")}</button>
	);
	Phone {
		kernel: c.kernel,
		label: c.label,
		pill,
		shown: None,
		keys: k.root,
		completes: k.completes,
		chips: Vec::new(),
		lifted: None,
		failures: 0,
		restarting: false,
		inspector: None,
	}
}

impl Phone {
	/// The kernel chip (the interpreter picker opens under it).
	pub const fn kernel_chip(&self) -> NodeId {
		self.kernel
	}

	/// The cell lifted under its menu.
	pub const fn lifted(&self) -> Option<u32> {
		self.lifted
	}
}

/// Brings block `id`'s phone chrome up to date: the chip, the pill, the key
/// row, the inspector sheet; plays the haptics of runs that ended.
pub fn sync(app: &mut Tern, id: u64) {
	if !phone::on(app) {
		return;
	}
	unlift(app, id);
	let mut feel = None;
	{
		let Tern { ui, stage, .. } = &mut *app;
		let Some(view) = stage.notebook_mut(id) else {
			return;
		};
		let editing = view.editing(ui);
		let model = view.model.as_ref();
		let selected = model.map(|m| m.selected());
		let count = model.map_or(0, |m| m.cells.len());
		let (chip, label, _) = view.kernel.chip();
		let shown = Shown {
			chip:   (chip, label),
			ready:  view.phase == Phase::Ready && count > 0,
			busy:   view.busy(),
			first:  selected.as_ref().is_none_or(|s| s.start == 0),
			last:   selected.as_ref().is_none_or(|s| s.end >= count),
			typing: editing.is_some_and(|key| {
				model
					.and_then(|m| m.get(key))
					.is_some_and(|c| c.kind == CellKind::Code)
			}),
		};
		if view.phone.failures != view.kernel.failures {
			if view.kernel.failures > view.phone.failures {
				feel = Some(Haptic::Error);
			}
			view.phone.failures = view.kernel.failures;
		}
		if view.phone.restarting && chip == kernel::Chip::Idle {
			view.phone.restarting = false;
			feel = Some(Haptic::Success);
		}
		if view.phone.shown.as_ref() != Some(&shown) {
			sync_chrome(ui, view, id, &shown);
			view.phone.shown = Some(shown);
		}
		sync_chips(ui, view, id);
	}
	sync_inspector(app, id);
	if let Some(h) = feel {
		touch::haptic(app, h);
	}
}

/// The chip, the pill and the key row's showing.
fn sync_chrome(ui: &mut Ui<Tern>, view: &NotebookView, id: u64, shown: &Shown) {
	let phone = &view.phone;
	let (chip, label) = &shown.chip;
	for (class, on) in [
		("off", *chip == kernel::Chip::NotStarted),
		("starting", *chip == kernel::Chip::Starting),
		("idle", *chip == kernel::Chip::Idle),
		("busy", *chip == kernel::Chip::Busy),
		("dead", *chip == kernel::Chip::Dead),
	] {
		ui.toggle_class(phone.kernel, class, on);
	}
	ui.set_text(phone.label, label);
	ui.set_attr(
		phone.kernel,
		"aria-label",
		tr!("blocks.notebook.kernel_label_state", label = label, state = state(*chip)),
	);
	let run = if shown.busy {
		Act::new(tr!("blocks.notebook.interrupt"))
			.primary()
			.key("interrupt")
			.on_click(move |app| chord_in(app, id, Chord::Interrupt))
	} else {
		Act::new(tr!("blocks.notebook.run"))
			.icon(Icon::Play)
			.primary()
			.key("run")
			.off(!shown.ready)
			.on_click(move |app| run_next(app, id))
			.on_hold(move |app| run_menu(app, id))
	};
	block_pill::set(ui, phone.pill, vec![
		Act::new(tr!("blocks.notebook.cell"))
			.icon(Icon::Plus)
			.key("cell")
			.off(view.phase != Phase::Ready)
			.on_click(move |app| add_menu(app, id)),
		Act::new(tr!("blocks.notebook.move_cell_up"))
			.icon(Icon::ArrowUp)
			.bare()
			.key("up")
			.off(!shown.ready || shown.first)
			.on_click(move |app| move_cell(app, id, Chord::MoveUp)),
		Act::new(tr!("blocks.notebook.move_cell_down"))
			.icon(Icon::ArrowDown)
			.bare()
			.key("down")
			.off(!shown.ready || shown.last)
			.on_click(move |app| move_cell(app, id, Chord::MoveDown)),
		run,
	]);
	ui.toggle_class(view.root, "nb-typing", shown.typing);
	ui.set_attr(phone.keys, "hidden", !shown.typing);
}

/// What the kernel chip's state is called.
fn state(chip: kernel::Chip) -> std::borrow::Cow<'static, str> {
	match chip {
		kernel::Chip::NotStarted => tr!("blocks.notebook.not_started_starts_on_the_first_run_2"),
		kernel::Chip::Starting => tr!("blocks.notebook.starting_3"),
		kernel::Chip::Idle => tr!("blocks.notebook.idle_2"),
		kernel::Chip::Busy => tr!("blocks.notebook.busy_2"),
		kernel::Chip::Dead => tr!("blocks.notebook.dead_2"),
	}
}

/// The key row's completion chips: the open completion's matches.
fn sync_chips(ui: &mut Ui<Tern>, view: &mut NotebookView, id: u64) {
	let chips = view.complete.matches(CHIPS);
	if chips == view.phone.chips {
		return;
	}
	ui.clear_children(view.phone.completes);
	for (i, text) in chips.iter().enumerate() {
		ui!(ui, view.phone.completes =>
			<button class="nb-kc tp-press tp-btn" type="button"
				on:click={move |app: &mut Tern, _| super::complete::pick(app, id, i)}>{text.clone()}</button>
		);
	}
	ui.toggle_class(view.phone.keys, "cmp", !chips.is_empty());
	view.phone.chips = chips;
}

/// The action pill's Run: runs the selection and selects the cell after
/// it (impact light as it starts).
fn run_next(app: &mut Tern, id: u64) {
	chord_in(app, id, Chord::RunSelectBelow);
	touch::haptic(app, Haptic::Light);
}

/// A card's Run: runs cell `key` alone (Stop while it runs or waits:
/// interrupts the kernel).
pub fn run_cell(app: &mut Tern, id: u64, key: u32) {
	let waiting = app
		.stage
		.notebook(id)
		.and_then(|v| v.model.as_ref()?.get(key))
		.is_some_and(|c| c.run != Run::Idle);
	if waiting {
		chord_in(app, id, Chord::Interrupt);
		return;
	}
	select(app, id, key);
	chord_in(app, id, Chord::Run);
	touch::haptic(app, Haptic::Light);
}

/// The key row's Run: runs the edited cell; the keyboard goes down so its
/// output shows.
fn run_edited(app: &mut Tern, id: u64) {
	chord_in(app, id, Chord::Run);
	touch::haptic(app, Haptic::Light);
}

/// ↑ or ↓ in the pill: the selected cell moves (on snappy), a selection
/// tick.
fn move_cell(app: &mut Tern, id: u64, chord: Chord) {
	chord_in(app, id, chord);
	touch::haptic(app, Haptic::Selection);
}

/// Makes cell `key` of block `id` the selection.
fn select(app: &mut Tern, id: u64, key: u32) {
	if let Some(view) = app.stage.notebook_mut(id)
		&& let Some(model) = &mut view.model
		&& let Some(index) = model.index(key)
	{
		model.select(index);
	}
}

/// A key of the code key row: types its character into the edited cell, or
/// presses Tab (indent, or the kernel's completions after a word).
fn key(app: &mut Tern, typed: Option<char>) {
	if let Some(c) = typed {
		Ui::handle_input(app, InputEvent::Text(c.to_string()));
	} else {
		let (code, unshifted) = Key::Tab.us_physical();
		let physical = Physical { code, unshifted };
		let mods = stencil_ui::Modifiers::default();
		Ui::handle_input(app, InputEvent::KeyDown { key: Key::Tab, mods, repeat: false, physical });
		Ui::handle_input(app, InputEvent::KeyUp { key: Key::Tab, mods, physical });
	}
}

/// The pill's action named `key` (its `data-key`), in block `id`.
fn pill_button(app: &Tern, id: u64, key: &str) -> Option<NodeId> {
	let pill = app.stage.notebook(id)?.phone.pill.pill;
	app.ui.children(pill).iter().copied().find(|&b| {
		app.ui
			.attr(b, "data-key")
			.and_then(|v| v.text())
			.is_some_and(|v| v == key)
	})
}

/// Opens `items` over `anchor` (a control of the pill), its left edge (or
/// its right with `right`) on the anchor's.
fn menu_above(app: &mut Tern, anchor: Option<NodeId>, items: Vec<MenuItem<Tern>>, right: bool) {
	let r = anchor.map_or_default(|a| app.ui.rect(a));
	let menu = menus::open_at(app, r.x, r.y, items);
	app.ui.add_class(menu.root, "nb-pmenu");
	let size = {
		app.ui.rect(menu.root);
		app.ui.box_size(menu.root)
	};
	let x = if right { r.x + r.w - size.w } else { r.x };
	stencil_kit::place_at(&mut app.ui, menu.root, x.max(8.0), (r.y - size.h - 8.0).max(8.0));
}

/// + Cell: Code or Markdown, inserted below the selection.
fn add_menu(app: &mut Tern, id: u64) {
	let anchor = pill_button(app, id, "cell");
	let insert = move |kind: CellKind| {
		move |app: &mut Tern| {
			ops::insert(app, id, Place::Below, kind, false);
			app.render();
		}
	};
	let items = vec![
		MenuItem::new(tr!("blocks.notebook.code"))
			.lead(Icon::Code)
			.on_click(insert(CellKind::Code)),
		MenuItem::new(tr!("blocks.notebook.markdown"))
			.lead(Icon::Markdown)
			.on_click(insert(CellKind::Markdown)),
	];
	menu_above(app, anchor, items, false);
}

/// A long press on Run: the other runs.
fn run_menu(app: &mut Tern, id: u64) {
	let anchor = pill_button(app, id, "run");
	touch::haptic(app, Haptic::Medium);
	let run = move |chord: Chord| {
		move |app: &mut Tern| {
			chord_in(app, id, chord);
			touch::haptic(app, Haptic::Light);
		}
	};
	let items = vec![
		MenuItem::new(tr!("blocks.notebook.run_all"))
			.lead(Icon::Play)
			.on_click(run(Chord::RunAll)),
		MenuItem::new(tr!("blocks.notebook.run_above")).on_click(run(Chord::RunAbove)),
		MenuItem::new(tr!("blocks.notebook.run_below")).on_click(run(Chord::RunBelow)),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.notebook.restart_and_run_all"))
			.lead(Icon::FastForward)
			.on_click(move |app: &mut Tern| restart(app, id, kernel::After::RunAll)),
	];
	menu_above(app, anchor, items, true);
}

/// A secondary press (a long press on touch) in block `id` on the phone:
/// on a cell, its menu; whether it took it.
pub fn held(app: &mut Tern, id: u64, ev: &Event) -> bool {
	if !phone::on(app) || app.ui.closest(ev.target, "input,textarea").is_some() {
		return false;
	}
	let Some(cell) = app.ui.closest(ev.target, ".nb-cell") else {
		return false;
	};
	// In the editor being edited a long press is the text's (selection).
	if app.ui.has_class(cell, "edit") && app.ui.closest(ev.target, ".ed-code").is_some() {
		return false;
	}
	let key = app
		.stage
		.notebook(id)
		.and_then(|v| v.views.values().find(|cv| cv.root == cell))
		.map(|cv| cv.key);
	let Some(key) = key else {
		return false;
	};
	cell_menu(app, id, key, true);
	true
}

/// Cell `key`'s menu: the cell becomes the selection and lifts over the
/// dimmed page (from a long press `held`, with an impact), its menu
/// beside it: the runs as tiles first, then the cell's operations.
pub fn cell_menu(app: &mut Tern, id: u64, key: u32, held: bool) {
	app.session.focus(id);
	select(app, id, key);
	// The press may have put the caret in the cell's editor: the menu
	// closes back to the cells, not to the keyboard.
	if let Some(scroll) = app.stage.notebook(id).map(|v| v.scroll) {
		app.ui.focus(scroll);
	}
	app.render();
	let Some((root, cell, kind, prompt)) = app.stage.notebook(id).and_then(|v| {
		let cv = v.views.get(key)?;
		let c = v.model.as_ref()?.get(key)?;
		Some((v.root, cv.root, c.kind, super::cells::prompt(c)))
	}) else {
		return;
	};
	if held {
		touch::haptic(app, Haptic::Medium);
	}
	app.ui.add_class(cell, "nb-lift");
	app.ui.add_class(root, "lifting");
	if let Some(view) = app.stage.notebook_mut(id) {
		view.phone.lifted = Some(key);
	}
	let act = move |chord: Chord| {
		move |app: &mut Tern| {
			select(app, id, key);
			chord_in(app, id, chord);
		}
	};
	let ui = &mut app.ui;
	let tiles = ui.create(stencil_ui::Tag::Span);
	ui.add_class(tiles, "nb-tiles");
	for (label, icon, chord) in [
		(tr!("blocks.notebook.run"), Icon::Play, Chord::Run),
		(tr!("blocks.notebook.run_above"), Icon::ArrowUp, Chord::RunAbove),
		(tr!("blocks.notebook.run_below"), Icon::ArrowDown, Chord::RunBelow),
	] {
		let run = act(chord);
		let tile = ui!(ui, tiles =>
			<button class="nb-tile tp-press" type="button" role="menuitem"
				on:click={move |app: &mut Tern, _| { run(app); touch::haptic(app, Haptic::Light); }}>
				<span class="nb-tile-l">{label}</span>
			</button>
		)
		.root;
		let lead = ui.children(tile)[0];
		let glyph = ui.create(stencil_ui::Tag::Span);
		ui.insert_before(tile, glyph, Some(lead));
		stencil_kit::decorative_icon(ui, icon, glyph);
	}
	let insert = move |kind: CellKind| {
		move |app: &mut Tern| {
			select(app, id, key);
			ops::insert(app, id, Place::Below, kind, false);
			app.render();
		}
	};
	let (turn, into) = if kind == CellKind::Code {
		(tr!("blocks.notebook.turn_into_markdown"), Chord::ToMarkdown)
	} else {
		(tr!("blocks.notebook.turn_into_code"), Chord::ToCode)
	};
	let mut items = vec![
		MenuItem::bare_row(tr!("blocks.notebook.run"), tiles),
		MenuItem::submenu(tr!("blocks.notebook.insert_cell_below"), vec![
			MenuItem::new(tr!("blocks.notebook.code"))
				.lead(Icon::Code)
				.on_click(insert(CellKind::Code)),
			MenuItem::new(tr!("blocks.notebook.markdown"))
				.lead(Icon::Markdown)
				.on_click(insert(CellKind::Markdown)),
		]),
		MenuItem::new(turn)
			.lead(if kind == CellKind::Code {
				Icon::Markdown
			} else {
				Icon::Code
			})
			.on_click(act(into)),
		MenuItem::new(tr!("blocks.notebook.move_up"))
			.lead(Icon::ArrowUp)
			.on_click(move |app: &mut Tern| {
				select(app, id, key);
				move_cell(app, id, Chord::MoveUp);
			}),
		MenuItem::new(tr!("blocks.notebook.move_down"))
			.lead(Icon::ArrowDown)
			.on_click(move |app: &mut Tern| {
				select(app, id, key);
				move_cell(app, id, Chord::MoveDown);
			}),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.notebook.copy"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| {
				select(app, id, key);
				if ops::copy(app, id, false) {
					stencil_kit::toast_level(
						&mut app.ui,
						ToastLevel::Info,
						&tr!("blocks.notebook.copied_the_cell"),
						"",
					);
				}
			}),
	];
	if kind == CellKind::Code {
		items.push(
			MenuItem::new(tr!("blocks.notebook.clear_output"))
				.lead(Icon::Eraser)
				.on_click(act(Chord::ClearOutput)),
		);
	}
	let what = match kind {
		CellKind::Code => format!("cell {}", prompt.trim_end_matches(':')),
		CellKind::Markdown => tr!("blocks.notebook.markdown_cell").into_owned(),
		CellKind::Raw => tr!("blocks.notebook.raw_cell_2").into_owned(),
	};
	items.extend([
		MenuItem::new(tr!("blocks.notebook.tags"))
			.lead(Icon::Tag)
			.on_click(move |app: &mut Tern| {
				select(app, id, key);
				inspector(app, id, Pane::Cell);
			}),
		MenuItem::new(tr!("blocks.notebook.delete_cell"))
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| {
				select(app, id, key);
				chord_in(app, id, Chord::Delete);
				touch::haptic(app, Haptic::Light);
				phone_sheet::undo_toast(
					app,
					&tr!("blocks.notebook.deleted_what", what = stencil_i18n::Arg::display(&what)),
					move |app| {
						chord_in(app, id, Chord::Undo);
					},
				);
			}),
	]);
	let mut r = app.ui.rect(cell);
	let menu = menus::open_at(app, r.x + 16.0, r.y + r.h + 8.0, items);
	app.ui.add_class(menu.root, "nb-cmenu");
	// Beside the cell: under it where it fits, else over it; where neither
	// fits the cell scrolls to the top first, then the menu goes under it
	// (or at the screen's foot over its lower part).
	let size = {
		app.ui.rect(menu.root);
		app.ui.box_size(menu.root)
	};
	let vh = app.ui.viewport.h;
	if r.y + r.h + 8.0 + size.h > vh - 16.0 && r.y - 8.0 - size.h < 8.0 {
		app.ui
			.scroll_into_view(cell, stencil_ui::ScrollBlock::Start);
		r = app.ui.rect(cell);
	}
	let y = if r.y + r.h + 8.0 + size.h <= vh - 16.0 {
		r.y + r.h + 8.0
	} else if r.y - 8.0 - size.h >= 8.0 {
		r.y - 8.0 - size.h
	} else {
		vh - 16.0 - size.h
	};
	stencil_kit::place_at(&mut app.ui, menu.root, r.x + 16.0, y.max(8.0));
}

/// Settles block `id`'s lifted cell back once its menu closed.
pub fn unlift(app: &mut Tern, id: u64) {
	if menus::is_open(app) {
		return;
	}
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let Some(key) = view.phone.lifted.take() else {
		return;
	};
	let root = view.root;
	let cell = view.views.get(key).map(|cv| cv.root);
	app.ui.remove_class(root, "lifting");
	if let Some(cell) = cell {
		app.ui.remove_class(cell, "nb-lift");
	}
}

/// Restarts block `id`'s kernel (asking first, as the settings say), then
/// `after`; success plays once it is back.
fn restart(app: &mut Tern, id: u64, after: kernel::After) {
	if let Some(view) = app.stage.notebook_mut(id) {
		view.phone.restarting = view.kernel.started();
	}
	kernel::ask_restart(app, id, after);
	app.render();
}

// ------------------------------------------------------------------ kernel

/// The kernel chip's sheet: what the kernel is doing and what to do to it.
pub fn kernel_sheet(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	let (chip, label, _) = view.kernel.chip();
	let started = view.kernel.started();
	let busy = view.busy();
	let python = view
		.kernel
		.python
		.as_ref()
		.and_then(|p| p.file_name())
		.map_or_else(
			|| tr!("blocks.notebook.automatic").into_owned(),
			|n| n.to_string_lossy().into_owned(),
		);
	let sub = match chip {
		kernel::Chip::NotStarted => tr!("blocks.notebook.starts_on_the_first_run").into_owned(),
		kernel::Chip::Starting => tr!("blocks.notebook.starting").into_owned(),
		kernel::Chip::Idle => tr!("blocks.notebook.idle").into_owned(),
		kernel::Chip::Busy => tr!("blocks.notebook.busy").into_owned(),
		kernel::Chip::Dead => view
			.kernel
			.dead
			.clone()
			.unwrap_or_else(|| tr!("blocks.notebook.dead").into_owned()),
	};
	let spec = Spec::new(label)
		.sub(sub)
		.at(Detent::Medium)
		.class("nb-ksheet");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let g = phone_sheet::group(ui, parts.page, &tr!("blocks.notebook.kernel"));
		Row::new(tr!("blocks.notebook.interrupt"))
			.icon(Icon::Stop)
			.key("interrupt")
			.disabled(!busy)
			.on_click(move |app| {
				phone_sheet::close(app);
				chord_in(app, id, Chord::Interrupt);
			})
			.mount(ui, g);
		Row::new(tr!("blocks.notebook.restart"))
			.icon(Icon::Repeat)
			.key("restart")
			.disabled(!started)
			.on_click(move |app| {
				phone_sheet::close(app);
				restart(app, id, kernel::After::Nothing);
			})
			.mount(ui, g);
		Row::new(tr!("blocks.notebook.restart_and_run_all"))
			.icon(Icon::FastForward)
			.key("restart-run")
			.on_click(move |app| {
				phone_sheet::close(app);
				restart(app, id, kernel::After::RunAll);
			})
			.mount(ui, g);
		let g = phone_sheet::group(ui, parts.page, &tr!("blocks.notebook.interpreter"));
		Row::new(tr!("blocks.notebook.change_kernel"))
			.icon(Icon::AppPython)
			.key("change")
			.value(python)
			.chevron()
			.on_click(move |app| {
				phone_sheet::close(app);
				kernel::open_picker(app, id);
			})
			.mount(ui, g);
		Row::new(tr!("blocks.notebook.shut_down"))
			.icon(Icon::Power)
			.key("shutdown")
			.destructive()
			.disabled(!started)
			.on_click(move |app| {
				phone_sheet::close(app);
				chord_in(app, id, Chord::Shutdown);
			})
			.mount(ui, g);
	});
}

// ------------------------------------------------------------------ inspector

/// Opens block `id`'s inspector sheet on `pane`: Outline · Variables ·
/// Cell, one sheet on demand in place of the desktop's side sheet.
pub fn inspector(app: &mut Tern, id: u64, pane: Pane) {
	if !phone::on(app) {
		return;
	}
	app.session.focus(id);
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	let name = app
		.session
		.pane(id)
		.and_then(crate::session::Pane::notebook)
		.map_or_default(|b| b.name().to_owned());
	let (_, label, _) = view.kernel.chip();
	let after = view
		.model
		.as_ref()
		.and_then(|m| m.cells.iter().filter_map(|c| c.count).max());
	let sub = match after {
		Some(n) => {
			tr!("blocks.notebook.label_after_n", label = stencil_i18n::Arg::display(&label), n = n)
		},
		None => label,
	};
	let spec = Spec::new(name)
		.sub(sub)
		.at(Detent::Medium)
		.class("nb-insp")
		.on_close(move |app| {
			if let Some(view) = app.stage.notebook_mut(id) {
				view.phone.inspector = None;
				view.kernel.peek = None;
			}
		});
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let head = ui!(ui, parts.page => <div class="nb-insp-head"/>).root;
		let seg = Segmented::default()
			.options(vec![
				(Pane::Outline.code().to_owned(), tr!("blocks.notebook.outline").into_owned()),
				(Pane::Variables.code().to_owned(), tr!("blocks.notebook.variables").into_owned()),
				(Pane::Cell.code().to_owned(), tr!("blocks.notebook.cell").into_owned()),
			])
			.value(pane.code())
			.on_change(move |app: &mut Tern, value| {
				if let Some(pane) = Pane::from_code(value) {
					switch(app, id, pane);
				}
			})
			.mount(ui, head);
		ui.add_class(seg.root, "mode-seg");
		ui.set_attr(seg.root, "aria-label", tr!("blocks.notebook.inspector"));
		let refresh = ui!(ui, head =>
			<button class="nb-insp-refresh tp-press tp-btn" type="button" aria-label={tr!("blocks.notebook.refresh_variables")}
				on:click={move |app: &mut Tern, _| refresh(app, id)}><i:refresh/></button>
		)
		.root;
		let body = ui!(ui, parts.page => <div class="nb-insp-body"/>).root;
		if let Some(view) = app.stage.notebook_mut(id) {
			view.phone.inspector = Some(Inspector {
				pane,
				seg,
				refresh,
				body,
				shown: None,
				asked: None,
				pending: None,
				value: None,
			});
		}
	});
	app.render();
}

/// The inspector's segment moved to `pane`.
fn switch(app: &mut Tern, id: u64, pane: Pane) {
	if let Some(ins) = app
		.stage
		.notebook_mut(id)
		.and_then(|v| v.phone.inspector.as_mut())
	{
		ins.pane = pane;
		ins.shown = None;
	}
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Refresh: asks the kernel for its variables again.
fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id)
		&& let Some(kernel) = view.kernel.kernel_mut()
	{
		let request = kernel.variables();
		if let Some(ins) = &mut view.phone.inspector {
			ins.pending = Some(request);
			ins.shown = None;
		}
	}
	app.render();
}

/// Brings the open inspector sheet up to date: asks for the variables on
/// showing them and after runs, refills the pane when what it shows
/// changed, and the pushed value as it arrives.
fn sync_inspector(app: &mut Tern, id: u64) {
	let images = app.notebooks.images.clone();
	let dir = app
		.session
		.pane(id)
		.and_then(crate::session::Pane::notebook)
		.and_then(|b| b.path.parent().map(std::path::Path::to_path_buf))
		.unwrap_or_default();
	let Tern { ui, stage, .. } = &mut *app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let Some(mut ins) = view.phone.inspector.take() else {
		return;
	};
	if !ui.contains(ins.body) {
		return;
	}
	ins.seg.set_value(ui, ins.pane.code());
	ui.set_attr(ins.refresh, "hidden", ins.pane != Pane::Variables);
	if ins.pane == Pane::Variables
		&& let Some(now) = variables::stamp(view)
		&& ins.asked != Some(now)
	{
		ins.asked = Some(now);
		if let Some(kernel) = view.kernel.kernel_mut() {
			ins.pending = Some(kernel.variables());
		}
	}
	let what = match ins.pane {
		Pane::Outline => outline_key(view),
		Pane::Variables => variables_key(view, &ins),
		Pane::Cell => cell_key(view),
	};
	if ins.shown.as_ref() != Some(&what) {
		ui.clear_children(ins.body);
		match ins.pane {
			Pane::Outline => fill_outline(ui, view, id, ins.body),
			Pane::Variables => fill_variables(ui, view, id, &ins),
			Pane::Cell => fill_cell(ui, view, id, ins.body),
		}
		ins.shown = Some(what);
	}
	if let Some(value) = &mut ins.value {
		let peek = view.kernel.peek.as_ref();
		let now = peek.map(|p| (p.outputs.items().len(), p.done));
		if value.shown != now {
			value.shown = now;
			let status = match peek {
				None => tr!("blocks.notebook.the_kernel_isn_t_running_run_a_cell_first"),
				Some(p) if !p.done => tr!("blocks.notebook.evaluating"),
				Some(p) if p.outputs.items().is_empty() => tr!("blocks.notebook.it_shows_nothing"),
				Some(_) => std::borrow::Cow::Borrowed(""),
			};
			ui.set_text(value.status, &status);
			ui.set_attr(value.status, "hidden", status.is_empty());
			if let Some(p) = peek {
				#[cfg(desktop)]
				let runtime = crate::notebook::host::runtime_dir();
				#[cfg(not(desktop))]
				let runtime = std::path::PathBuf::new();
				let mut cx = output::Context {
					block:            id,
					dir:              &dir,
					scroll:           output::Scroll::Off,
					interactive_html: false,
					images:           &images,
					runtime:          &runtime,
				};
				value.area.sync(ui, &p.outputs, &mut cx);
			}
		}
	}
	view.phone.inspector = Some(ins);
}

/// Whether block `view`'s inspector sheet waits on the kernel: for the
/// variables listing it asked, or for the value it pushed (world commands
/// wait for both, [`super::settled`]).
pub fn waiting(view: &NotebookView) -> bool {
	let listing = view.phone.inspector.as_ref().is_some_and(|ins| {
		ins.pending.is_some_and(|r| {
			view.kernel.started()
				&& view
					.kernel
					.variables
					.as_ref()
					.is_none_or(|(got, _)| *got < r)
		})
	});
	listing || view.kernel.peek.as_ref().is_some_and(|p| !p.done)
}

/// What the Outline pane shows.
fn outline_key(view: &NotebookView) -> String {
	view
		.model
		.as_ref()
		.map_or_default(|m| format!("{:?}", contents::model_entries(m)))
}

/// The headings, indented by depth; a press goes to one: the sheet drops
/// and the notebook scrolls there.
fn fill_outline(ui: &mut Ui<Tern>, view: &NotebookView, id: u64, body: NodeId) {
	let entries = view.model.as_ref().map_or_default(contents::model_entries);
	if entries.is_empty() {
		empty(
			ui,
			body,
			&tr!("blocks.notebook.no_headings"),
			&tr!("blocks.notebook.markdown_headings_list_here"),
		);
		return;
	}
	let g = phone_sheet::group(ui, body, &tr!("blocks.notebook.outline"));
	for entry in entries.into_iter().filter(|e| !e.hidden) {
		let cell = entry.cell;
		let row = Row::new(entry.heading.text.clone())
			.on_click(move |app| {
				phone_sheet::close(app);
				contents::go(app, id, cell);
			})
			.mount(ui, g);
		ui.add_class(row, "nb-ol");
		ui.toggle_class(row, "on", entry.current);
		ui.set_attr(row, "data-depth", entry.depth.min(5).to_string());
	}
}

/// What the Variables pane shows.
fn variables_key(view: &NotebookView, ins: &Inspector) -> String {
	let listing = view.kernel.variables.as_ref().map(|(r, _)| *r);
	format!("{}|{:?}|{:?}", view.kernel.started(), listing, ins.pending)
}

/// The variables: name, type and size; a press pushes the value.
fn fill_variables(ui: &mut Ui<Tern>, view: &NotebookView, id: u64, ins: &Inspector) {
	if !view.kernel.started() {
		empty(
			ui,
			ins.body,
			&tr!("blocks.notebook.no_kernel_yet"),
			&tr!("blocks.notebook.run_a_cell_to_see_its_variables"),
		);
		return;
	}
	let Some((_, vars)) = view.kernel.variables.as_ref() else {
		empty(ui, ins.body, &tr!("blocks.notebook.listing_the_variables"), "");
		return;
	};
	if vars.is_empty() {
		empty(
			ui,
			ins.body,
			&tr!("blocks.notebook.no_variables"),
			&tr!("blocks.notebook.run_a_cell_that_defines_some"),
		);
		return;
	}
	let g = phone_sheet::group(ui, ins.body, &tr!("blocks.notebook.variables"));
	for v in vars {
		let name = v.name.clone();
		let value = match &v.size {
			Some(size) => format!("{} · {size}", v.kind),
			None => v.kind.clone(),
		};
		let row = Row::new(v.name.clone())
			.value(value)
			.chevron()
			.title(v.summary.clone())
			.on_click(move |app| push_value(app, id, &name))
			.mount(ui, g);
		ui.add_class(row, "nb-var");
		ui.set_attr(row, "data-key", v.name.clone());
	}
}

/// Pushes variable `name`'s value over the Variables pane, asking the
/// kernel for it.
fn push_value(app: &mut Tern, id: u64, name: &str) {
	kernel::peek(app, id, name);
	phone_sheet::push(app, name, move |app, page| {
		let ui = &mut app.ui;
		ui.add_class(page, "nb-val");
		let status = ui!(ui, page => <p class="nb-val-s" role="status"/>).root;
		let area = OutputArea::mount(ui, page, id, u32::MAX);
		if let Some(ins) = app
			.stage
			.notebook_mut(id)
			.and_then(|v| v.phone.inspector.as_mut())
		{
			ins.value = Some(Value { status, area, shown: None });
		}
	});
	phone_sheet::on_leave(app, move |app| {
		if let Some(view) = app.stage.notebook_mut(id) {
			view.kernel.peek = None;
			if let Some(ins) = &mut view.phone.inspector {
				ins.value = None;
			}
		}
	});
	app.render();
}

/// What the Cell pane shows.
fn cell_key(view: &NotebookView) -> String {
	view
		.model
		.as_ref()
		.and_then(|m| m.get(m.selection.active))
		.map_or_default(|c| format!("{}|{:?}|{}|{:?}", c.key, c.kind, c.id, c.metadata))
}

/// The selected cell: its kind and id, its tags (✕ removes one, the field
/// adds), its metadata.
fn fill_cell(ui: &mut Ui<Tern>, view: &NotebookView, id: u64, body: NodeId) {
	let Some(cell) = view.model.as_ref().and_then(|m| m.get(m.selection.active)) else {
		empty(ui, body, &tr!("blocks.notebook.no_cell_selected"), "");
		return;
	};
	let g = phone_sheet::group(ui, body, &tr!("blocks.notebook.cell"));
	let kind = match cell.kind {
		CellKind::Code => tr!("blocks.notebook.code"),
		CellKind::Markdown => tr!("blocks.notebook.markdown"),
		CellKind::Raw => tr!("blocks.notebook.raw"),
	};
	Row::new(tr!("blocks.notebook.type"))
		.value(kind)
		.mount(ui, g);
	let row = Row::new(tr!("blocks.notebook.id_2"))
		.value(cell.id.clone())
		.mount(ui, g);
	ui.add_class(row, "nb-id");
	phone_sheet::section(ui, body, &tr!("blocks.notebook.tags_2"));
	let g = phone_sheet::group(ui, body, &tr!("blocks.notebook.tags_2"));
	for tag in cell.tags() {
		let gone = tag.clone();
		let row = Row::new(tag)
			.on_click(move |app| properties::remove_tag(app, id, &gone))
			.mount(ui, g);
		ui.add_class(row, "nb-tag-row");
		let x = ui.create(stencil_ui::Tag::Span);
		ui.add_class(x, "nb-tag-x");
		ui.set_attr(x, "aria-label", tr!("blocks.notebook.remove"));
		stencil_kit::decorative_icon(ui, Icon::X, x);
		ui.append(row, x);
	}
	let add = phone_sheet::control_row(ui, g, &tr!("blocks.notebook.add"), Some(Icon::Tag));
	let field = ui!(ui, add =>
		<input class="nb-tag-f" placeholder={tr!("blocks.notebook.tag_another")} autocomplete="off" spellcheck="false"
			aria-label={tr!("blocks.notebook.add_tags")} enterkeyhint="done"/>
	)
	.root;
	ui.on(field, stencil_ui::EventKind::KeyDown, move |app: &mut Tern, ev| {
		if ev.key == Some(stencil_ui::Key::Enter) {
			ev.prevent();
			ev.stop();
			let tags = properties::typed_tags(app.ui.input_value(field));
			app.ui.set_input_value(field, "");
			properties::add_tags(app, id, &tags);
		}
	});
	if !cell.metadata.is_empty() {
		phone_sheet::section(ui, body, &tr!("blocks.notebook.metadata"));
		let text = serde_json::to_string_pretty(&cell.metadata).unwrap_or_default();
		ui!(ui, body => <pre class="nb-meta-json">{text}</pre>);
	}
}

/// A pane's empty state: `title` over `line`.
fn empty(ui: &mut Ui<Tern>, parent: NodeId, title: &str, line: &str) {
	ui!(ui, parent =>
		<div class="nb-insp-empty">
			<p class="nb-insp-et">{title.to_owned()}</p>
			<p class="nb-insp-es">{line.to_owned()}</p>
		</div>
	);
}
