//! Data grid: a virtualized, editable spreadsheet-style table over an app
//! model ([`GridModel`]), for result sets of any size (1M rows × 200
//! columns scroll at the cost of what is on screen).
//!
//! The app owns a [`Grid`] and implements [`GridHost`], which lends the grid,
//! its model and the UI to the grid's event handlers and receives
//! [`GridEvent`]s (header clicks to sort, commits, context menus, drops,
//! resizes). Configuration setters mark the grid dirty; [`Grid::refresh`]
//! applies them and re-reads the model, [`Grid::sync`] follows scrolling and
//! resizes cheaply.
//!
//! **Model.** Counts, header cells ([`Header`]: text, sort direction and
//! ordinal, underline/italic emphasis, title) and body cells ([`Cell`]:
//! display text the app already truncated, a [`CellKind`] class, an
//! optional [`CellStyle`] override, thumbnail and title). Rows the model
//! has not loaded answer [`Cell::loading`] (a skeleton bar);
//! [`GridModel::need`] tells it which rows are mounted, so it can load
//! pages lazily and call [`Grid::refresh_rows`] when they arrive.
//!
//! **Layout.** One scroller. A sticky header (labels, plus an optional
//! extra row of per-column app slots such as filter inputs) and, in every
//! row, a sticky leading part (row numbers and the first `N` frozen
//! columns) stay put at paint time while the rest scrolls, so nothing is
//! rewritten to follow the scroll offset. Rows are the items of an engine
//! virtual container (`div.gr-rows`, uniform `stride` px items): the
//! engine picks the rows in view and mounts or releases them through the
//! grid, each row holding a ring of cells over the shown columns in view
//! (`p mod Q`) rewritten only when what they show changes. Past
//! [`stencil_ui::MAX_EXTENT`] px of rows the engine maps the scroll range
//! ([`geom::Rows`] mirrors it for hits and reveals). Under a CSS `zoom`
//! the grid's px
//! (widths, row pitch, [`GridEvent::Resized`]) stay its own: measured
//! window px (pointer, scroll offsets, the client size) are divided by the
//! zoom.
//!
//! **Keys** (grid focused; the inline editor has its own):
//!
//! | key | does |
//! |---|---|
//! | ←→↑↓ | move the current cell (⇧ extends the selection) |
//! | ⌘↑ ⌘↓ / ⌘← ⌘→ | first/last row / first/last column (⇧ extends) |
//! | Home / End, ⌘Home / ⌘End | row start/end, first/last cell |
//! | `PgUp` / `PgDn` | a page up/down (⇧ extends) |
//! | Tab / ⇧Tab | next/previous cell, wrapping rows; past the last cell: [`GridEvent::TabPastEnd`] |
//! | ⌥Tab / ⌥⇧Tab | leave the grid: the next / previous control (in its dialog) |
//! | ⏎ | edit the current cell |
//! | typing (no ⌘/⌃) | edit, replacing the value with what was typed |
//! | ⌘A | select all |
//! | ⌃Space / ⇧Space | select the current column / row |
//! | Esc | collapse the selection to the current cell |
//!
//! In the editor: ⏎ commits (⇧⏎/⌥⏎ insert a newline in a multi-line
//! value), Tab/⇧Tab commit and move, Esc cancels, leaving it commits.
//!
//! **Mouse:** click selects (⇧ extends, ⌘ toggles the cell), drag selects
//! a range (auto-scrolling past the edges), double-click edits (or, with
//! [`Grid::set_activate`], reports [`GridEvent::Activated`]); ⌘⇧-click
//! is [`GridEvent::ModClick`]; row numbers select rows (⇧/⌘ as above,
//! drag extends), the corner selects all; a header click is
//! [`GridEvent::HeaderClick`] (the app sorts or selects columns); dragging
//! a header edge resizes the column (every fully selected column with it,
//! as table browsers do), double-clicking it fits the content; a secondary
//! click anywhere is [`GridEvent::Menu`]; drops on cells the model accepts are
//! [`GridEvent::Drop`].
//!
//! **A11y:** `role=grid` (focusable, `aria-rowcount`/`aria-colcount`),
//! `row`, `gridcell` (`aria-selected`), `columnheader` (`aria-sort`),
//! `rowheader`; selection follows focus on the neutral `--row-cur` plate
//! (never an accent tint) with the current cell's ring, gray when the grid
//! is not focused.
//!
//! **Styling** (`styles/grid.css`, classes `gr-*`): `--gr-bg` (opaque:
//! the sticky parts cover the scrolled cells; default `--card`) and
//! `--gr-head` (default `--tbl-head`) theme it.

mod geom;
mod input;
mod pending;
mod select;
/// Engine-independent queryable table contracts and Grid composition.
pub mod table;
#[cfg(test)]
mod tests;
mod view;

use std::{borrow::Cow, ops::Range};

use stencil_math::Vec2;
use stencil_ui::{DragData, HasUi, ImageKey, Modifiers, NodeId, Ui, color::Rgba};

use self::view::{Editor, HeadSlot, RowSlot};
pub use self::{
	geom::{Columns, MIN_WIDTH, Rows},
	select::{CellRange, GridSelection, Nav, Pos, Step, nav_for, step},
};

/// The app's sizing conventions for a grid ([`Grid::set_policy`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridPolicy {
	/// Widest a column gets from [`Grid::fit_all`] (a table's first look),
	/// in CSS px; `None` fits to the content uncapped.
	pub autofit_cap: Option<f32>,
}

/// Default row pitch in CSS px (one line of 12.5px text).
pub const ROW_HEIGHT: f32 = 26.0;

/// Header row height in CSS px.
pub const HEADER_HEIGHT: f32 = 30.0;

/// Extra header row (filters) height in CSS px.
pub const EXTRA_HEIGHT: f32 = 32.0;

/// Column width before the app sets one, in CSS px.
pub const DEFAULT_WIDTH: f32 = 120.0;

/// Px of columns kept mounted beyond each viewport edge.
const COLUMN_REACH: f32 = 160.0;

/// Rows sampled each side of the view when fitting a column.
const FIT_ROWS: usize = 500;

/// Sampled cells per column a fit lays out: the longest texts, among which
/// the widest cell all but always is (layout, not reading, is what a fit
/// costs per cell).
const FIT_CELLS: usize = 16;

/// How a body cell reads (each a CSS class on the cell).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CellKind {
	/// Text, left-aligned.
	#[default]
	Plain,
	/// A number: right-aligned, tabular figures.
	Number,
	/// No value (the model's null or missing marker): italic, dim.
	Absent,
	/// Binary data: dim mono.
	Binary,
	/// A value shown through a display format: tinted.
	Formatted,
}

/// Horizontal alignment override.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
	/// Start.
	Left,
	/// Center.
	Center,
	/// End.
	Right,
}

/// Per-cell look the app forces (conditional formats): wins over the
/// kind's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellStyle {
	/// Font family (`None`: the grid's).
	pub family:    Option<std::sync::Arc<str>>,
	/// Text color.
	pub fg:        Option<Rgba>,
	/// Background color.
	pub bg:        Option<Rgba>,
	/// Bold text.
	pub bold:      bool,
	/// Italic text.
	pub italic:    bool,
	/// Underlined text.
	pub underline: bool,
	/// Alignment.
	pub align:     Option<Align>,
	/// Font size in CSS px.
	pub size:      Option<f32>,
}

/// A body cell as the model shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell<'a> {
	/// Display text, already truncated by the app (newlines show as
	/// spaces unless the grid wraps).
	pub text:    Cow<'a, str>,
	/// How it reads, independent of whether the value has arrived.
	pub kind:    CellKind,
	/// Paint a skeleton instead of the value and its decorations.
	pub loading: bool,
	/// Forced look.
	pub style:   Option<CellStyle>,
	/// A small thumbnail (registered with `Document::add_image`) shown
	/// before the text.
	pub image:   Option<ImageKey>,
	/// Tooltip.
	pub title:   Option<Cow<'a, str>>,
}

impl<'a> Cell<'a> {
	/// A skeleton with the column's expected text class (plain if unknown).
	pub const fn loading(kind: CellKind) -> Self {
		Self { text: Cow::Borrowed(""), kind, loading: true, style: None, image: None, title: None }
	}

	/// A cell showing `text` as `kind`.
	pub fn new(text: impl Into<Cow<'a, str>>, kind: CellKind) -> Self {
		Self { text: text.into(), kind, loading: false, style: None, image: None, title: None }
	}

	/// With a forced look.
	#[must_use]
	pub fn style(mut self, style: CellStyle) -> Self {
		self.style = Some(style);
		self
	}

	/// With a thumbnail.
	#[must_use]
	pub const fn image(mut self, image: ImageKey) -> Self {
		self.image = Some(image);
		self
	}

	/// With a tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<Cow<'a, str>>) -> Self {
		self.title = Some(title.into());
		self
	}
}

/// A column's sort state as its header shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sort {
	/// Descending (arrow down) rather than ascending.
	pub descending: bool,
	/// Position among several sort columns (shown as a small number);
	/// `None` for a single-column sort.
	pub ordinal:    Option<u16>,
}

/// A header cell as the model shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header<'a> {
	/// Label.
	pub text:      Cow<'a, str>,
	/// Sort indicator.
	pub sort:      Option<Sort>,
	/// Underlined label (e.g. a primary key column).
	pub underline: bool,
	/// Italic label (e.g. a foreign key column).
	pub italic:    bool,
	/// Tooltip.
	pub title:     Option<Cow<'a, str>>,
}

impl<'a> Header<'a> {
	/// A header labeled `text`.
	pub fn new(text: impl Into<Cow<'a, str>>) -> Self {
		Self { text: text.into(), ..Self::default() }
	}

	/// With a sort indicator.
	#[must_use]
	pub const fn sort(mut self, sort: Sort) -> Self {
		self.sort = Some(sort);
		self
	}

	/// Underlined (primary key).
	#[must_use]
	pub const fn underline(mut self) -> Self {
		self.underline = true;
		self
	}

	/// Italic (foreign key).
	#[must_use]
	pub const fn italic(mut self) -> Self {
		self.italic = true;
		self
	}

	/// With a tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<Cow<'a, str>>) -> Self {
		self.title = Some(title.into());
		self
	}
}

/// How a cell edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EditMode {
	/// Not at all ([`GridEvent::Denied`]).
	ReadOnly,
	/// The grid's inline editor (a single-line input, or a multi-line one
	/// for values holding newlines).
	#[default]
	Text,
	/// The app's own editor ([`GridEvent::EditRequested`]).
	Custom,
}

/// The data a grid shows, implemented by the app over its state (borrowed
/// for the duration of one call; see [`GridHost::with_grid`]).
pub trait GridModel {
	/// Row count.
	fn rows(&self) -> usize;
	/// Model column count.
	fn columns(&self) -> usize;
	/// Header cell of model column `col`.
	fn header(&self, col: usize) -> Header<'_>;
	/// Body cell (`row`, `col`); [`Cell::loading`] while not loaded.
	fn cell(&self, row: usize, col: usize) -> Cell<'_>;
	/// The rows the view wants mounted (the view plus overscan), on every
	/// refresh and whenever they change: start loading only what is missing
	/// (a page that arrives calls [`Grid::refresh_rows`], which asks again).
	fn need(&mut self, rows: Range<usize>) {
		let _ = rows;
	}
	/// How cell (`row`, `col`) edits.
	fn edit_mode(&self, row: usize, col: usize) -> EditMode {
		let _ = (row, col);
		EditMode::Text
	}
	/// The full value the inline editor starts from (display text is
	/// truncated); the cell's text by default.
	fn edit_text(&self, row: usize, col: usize) -> Cow<'_, str> {
		self.cell(row, col).text
	}
	/// Whether drops onto cell (`row`, `col`) are accepted.
	fn accepts_drop(&self, row: usize, col: usize) -> bool {
		let _ = (row, col);
		false
	}
}

/// What one grid event handler needs at once.
pub struct GridCtx<'a, A: 'static> {
	/// The UI.
	pub ui:    &'a mut Ui<A>,
	/// The grid.
	pub grid:  &'a mut Grid,
	/// Its data.
	pub model: &'a mut dyn GridModel,
}

/// The app side of every mounted [`Grid`] (an app implements it once and
/// routes by key). Its rows mount and release through it as the engine
/// settles the grid's row container ([`stencil_ui::settle_items`]).
///
/// Keys are 128 bits so a host can pack a whole 64-bit id (a block, a
/// document) beside its own routing.
pub trait GridHost: HasUi + Sized + 'static {
	/// Calls `f` with grid `key`'s parts; does nothing when it is gone.
	/// The model is typically a stack adapter borrowing app state.
	fn with_grid(&mut self, key: u128, f: &mut dyn FnMut(GridCtx<'_, Self>));
	/// Grid `key` reports user input the app decides about.
	fn grid_event(&mut self, key: u128, event: GridEvent);
}

/// What a secondary click hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuTarget {
	/// A body cell (selected first when it was not).
	Cell(Pos),
	/// Model column `col`'s header.
	Header(usize),
	/// Row `row`'s number (the row is selected first when it was not).
	RowHeader(usize),
	/// The top-left corner.
	Corner,
}

/// User input a grid reports to its host ([`GridHost::grid_event`]).
/// Methods the app calls itself report nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum GridEvent {
	/// A header was clicked (not resized): sort, or select the
	/// column through [`Grid::select_columns`].
	HeaderClick {
		/// Model column.
		col:  usize,
		/// Modifiers held.
		mods: Modifiers,
	},
	/// The selection or the current cell changed.
	Selection,
	/// An inline edit was committed (⏎, Tab, leaving the editor).
	Commit {
		/// Row.
		row:  usize,
		/// Model column.
		col:  usize,
		/// The editor's text.
		text: String,
	},
	/// The inline editor opened: `input` is its `<input>`/`<textarea>`
	/// (listen to its `Input` events for completion), `slot` an empty box
	/// under it for app content (a completion list, FK values); cleared
	/// when it closes.
	EditOpened {
		/// Row.
		row:   usize,
		/// Model column.
		col:   usize,
		/// The text field.
		input: NodeId,
		/// The app's box under it.
		slot:  NodeId,
	},
	/// The inline editor closed (after its commit, or canceled).
	EditClosed {
		/// Row.
		row: usize,
		/// Model column.
		col: usize,
	},
	/// Editing was asked on an [`EditMode::Custom`] cell: open the app's
	/// editor. `initial` is the typed text when typing started it.
	EditRequested {
		/// Row.
		row:     usize,
		/// Model column.
		col:     usize,
		/// Typed text.
		initial: Option<String>,
	},
	/// Editing was asked on an [`EditMode::ReadOnly`] cell.
	Denied {
		/// Row.
		row: usize,
		/// Model column.
		col: usize,
	},
	/// Tab past the last cell (the app may add a row).
	TabPastEnd,
	/// A cell was double-clicked while [`Grid::set_activate`] is on (the
	/// app opens its own editor; ⏎ and typing still edit inline).
	Activated {
		/// Row.
		row: usize,
		/// Model column.
		col: usize,
	},
	/// A secondary click at viewport (`x`, `y`).
	Menu {
		/// What was hit.
		target: MenuTarget,
		/// Viewport x.
		x:      f32,
		/// Viewport y.
		y:      f32,
	},
	/// Data was dropped on a cell that accepts drops.
	Drop {
		/// Row.
		row:  usize,
		/// Model column.
		col:  usize,
		/// What was dropped.
		data: DragData,
	},
	/// A ⌘⇧ / ⌃⇧ click on a cell (e.g. follow a foreign key, open a URL);
	/// the selection is left alone.
	ModClick {
		/// Row.
		row:  usize,
		/// Model column.
		col:  usize,
		/// Modifiers held.
		mods: Modifiers,
	},
	/// The user resized columns (edge drag, double-click fit): (model
	/// column, width) pairs to persist.
	Resized(Vec<(usize, f32)>),
}

/// What [`Grid::edit`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditStart {
	/// The inline editor opened (see [`GridEvent::EditOpened`]).
	Opened {
		/// The text field.
		input: NodeId,
		/// The app's box under it.
		slot:  NodeId,
	},
	/// The cell is [`EditMode::Custom`]: the app edits it its way.
	Custom,
	/// The cell is read-only, or out of range.
	Denied,
}

/// An in-progress pointer gesture.
#[derive(Clone, Debug, PartialEq)]
enum Drag {
	/// Selecting cells.
	Cells,
	/// Selecting rows from the row numbers.
	Rows,
	/// Resizing `cols` (model columns) from `x0` where `col` was `w0` wide.
	Resize {
		/// The dragged column.
		col:  usize,
		/// Every column resized with it.
		cols: Vec<usize>,
		/// Pointer x at the press.
		x0:   f32,
		/// The dragged column's width at the press.
		w0:   f32,
	},
}

/// A data grid's state, DOM and pools. Owned by the app; see the module
/// docs.
pub struct Grid {
	/// The host's key for this grid.
	key:         u128,
	/// `div.gr` (focusable, `role=grid`).
	root:        NodeId,
	/// The scroll container.
	scroller:    NodeId,
	/// The content box (header + rows): the containing block of the
	/// editor.
	body:        NodeId,
	/// The sticky header.
	head:        NodeId,
	/// Its sticky leading part (corner, frozen headers, frozen slots).
	head_fz:     NodeId,
	/// Row of the corner and frozen header cells.
	head_top:    NodeId,
	/// The corner.
	corner:      NodeId,
	/// Row of the frozen extra slots.
	extra_fz:    NodeId,
	/// The extra row's spacer under the corner.
	extra_gap:   NodeId,
	/// Scrolled header cells' layer.
	head_row:    NodeId,
	/// Scrolled extra slots' layer.
	extra_row:   NodeId,
	/// The rows' virtual container (`div.gr-rows`).
	items:       NodeId,
	/// The inline editor's elements.
	editor:      Editor,
	/// Row pitch.
	stride:      f32,
	/// Wrap (multi-line rows).
	wrap:        bool,
	/// Row numbers shown.
	numbers:     bool,
	/// Frozen leading model columns.
	frozen:      usize,
	/// Width per model column.
	widths:      Vec<f32>,
	/// Hidden per model column.
	hidden:      Vec<bool>,
	/// The extra header row is shown.
	extra:       bool,
	/// Extra-row slots per model column.
	slots:       Vec<NodeId>,
	/// Row count as last read.
	rows:        usize,
	/// Model column count as last read.
	cols:        usize,
	/// Horizontal layout.
	columns:     Columns,
	/// Layout must be rebuilt.
	dirty:       bool,
	/// The mounted rows (the engine's window), in mount order.
	live:        Vec<RowSlot>,
	/// Scrolled header cells' ring.
	heads:       Vec<HeadSlot>,
	/// Frozen header cells.
	frozen_head: Vec<HeadSlot>,
	/// Cell ring size per row.
	q:           usize,
	/// Rows in view.
	visible:     Range<usize>,
	/// Mounted scrolled positions.
	colwin:      Range<usize>,
	/// Rows last passed to [`GridModel::need`].
	needed:      Range<usize>,
	/// Requested rows not yet bound (including lookahead). A busy rowgroup
	/// exposes its real rows, never a placeholder cell or obsolete value.
	pending:     usize,
	/// A large arrival is replacing still-empty row placeholders over refreshes.
	publishing:  bool,
	/// Selection.
	sel:         GridSelection,
	/// Pointer gesture.
	drag:        Option<Drag>,
	/// Last pointer position during a drag (viewport px).
	pointer:     Vec2,
	/// An auto-scroll tick is scheduled.
	ticking:     bool,
	/// A resize just ended: the click it makes is not a header click.
	resized:     bool,
	/// Cell a drag hovers.
	drop:        Option<Pos>,
	/// Events for the host.
	outbox:      Vec<GridEvent>,
	/// Double-click reports [`GridEvent::Activated`] instead of editing.
	activate:    bool,
	/// The app's sizing conventions.
	policy:      GridPolicy,
}

impl Grid {
	/// The host's key.
	pub const fn key(&self) -> u128 {
		self.key
	}

	/// `div.gr`: give it a size (it fills its box: `position:relative`).
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The scroll container.
	pub const fn scroller(&self) -> NodeId {
		self.scroller
	}

	/// Focuses the grid (its keys work then).
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.root);
	}

	/// Row pitch in CSS px.
	pub const fn row_height(&self) -> f32 {
		self.stride
	}

	/// Sets the row pitch ("adjust rows to contents" is a taller
	/// pitch with [`Grid::set_wrap`]). Applied by [`Grid::refresh`].
	pub fn set_row_height(&mut self, px: f32) {
		let px = px.max(12.0);
		if px != self.stride {
			self.stride = px;
			self.dirty = true;
		}
	}

	/// Wraps cell text onto several lines, top-aligned (for taller rows).
	pub fn set_wrap<A: 'static>(&mut self, ui: &mut Ui<A>, wrap: bool) {
		self.wrap = wrap;
		ui.toggle_class(self.root, "wrap", wrap);
	}

	/// Makes a double-click on a cell report [`GridEvent::Activated`]
	/// rather than open the inline editor (e.g. to open an Edit Cell panel).
	pub const fn set_activate(&mut self, on: bool) {
		self.activate = on;
	}

	/// The app's sizing conventions.
	pub const fn policy(&self) -> GridPolicy {
		self.policy
	}

	/// Sets the app's sizing conventions (used by the next fit).
	pub const fn set_policy(&mut self, policy: GridPolicy) {
		self.policy = policy;
	}

	/// Shows or hides the row numbers. Applied by [`Grid::refresh`].
	pub const fn set_row_numbers(&mut self, shown: bool) {
		if shown != self.numbers {
			self.numbers = shown;
			self.dirty = true;
		}
	}

	/// Frozen leading model columns.
	pub const fn frozen(&self) -> usize {
		self.frozen
	}

	/// Freezes the first `n` model columns (0 unfreezes). Applied by
	/// [`Grid::refresh`].
	pub const fn set_frozen(&mut self, n: usize) {
		if n != self.frozen {
			self.frozen = n;
			self.dirty = true;
		}
	}

	/// Whether model column `col` is hidden.
	pub fn is_hidden(&self, col: usize) -> bool {
		self.hidden.get(col).copied().unwrap_or(false)
	}

	/// Hides exactly `cols` (model columns). Applied by [`Grid::refresh`].
	pub fn set_hidden(&mut self, cols: &[usize]) {
		let mut hidden = vec![false; self.cols.max(cols.iter().max().map_or_default(|m| m + 1))];
		for &c in cols {
			hidden[c] = true;
		}
		if hidden != self.hidden {
			self.hidden = hidden;
			self.dirty = true;
		}
	}

	/// Width of model column `col` in CSS px.
	pub fn width(&self, col: usize) -> f32 {
		self.widths.get(col).copied().unwrap_or(DEFAULT_WIDTH)
	}

	/// Every model column's width.
	pub fn widths(&self) -> &[f32] {
		&self.widths
	}

	/// Sets model column widths from the first (missing ones keep theirs,
	/// or the default). Applied by [`Grid::refresh`].
	pub fn set_widths(&mut self, widths: &[f32]) {
		for (col, &w) in widths.iter().enumerate() {
			self.set_width(col, w);
		}
	}

	/// Sets model column `col`'s width. Applied by [`Grid::refresh`].
	pub fn set_width(&mut self, col: usize, width: f32) {
		if self.widths.len() <= col {
			self.widths.resize(col + 1, DEFAULT_WIDTH);
		}
		let width = width.max(MIN_WIDTH);
		if self.widths[col] != width {
			self.widths[col] = width;
			self.dirty = true;
		}
	}

	/// Shows or hides the extra header row of per-column app slots (filter
	/// inputs). Applied by [`Grid::refresh`].
	pub const fn set_extra_row(&mut self, shown: bool) {
		if shown != self.extra {
			self.extra = shown;
			self.dirty = true;
		}
	}

	/// Model column `col`'s extra-row slot (an empty box the app fills; it
	/// lives as long as the column count does not shrink past it). Exists
	/// after a [`Grid::refresh`] with the extra row on.
	pub fn extra_slot(&self, col: usize) -> Option<NodeId> {
		self.slots.get(col).copied()
	}

	/// The model's counts as last read: (rows, columns).
	pub const fn shape(&self) -> (usize, usize) {
		(self.rows, self.cols)
	}

	/// The horizontal layout (shown columns, frozen count, edges).
	pub const fn columns(&self) -> &Columns {
		&self.columns
	}

	/// Rows in view as of the last sync.
	pub fn visible_rows(&self) -> Range<usize> {
		self.visible.clone()
	}

	/// The selection.
	pub const fn selection(&self) -> &GridSelection {
		&self.sel
	}

	/// The current cell.
	pub const fn current(&self) -> Option<Pos> {
		self.sel.cursor()
	}

	/// The cell being edited inline.
	pub const fn editing(&self) -> Option<Pos> {
		self.editor.pos
	}
}
