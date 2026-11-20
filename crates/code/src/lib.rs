//! The code view: plain text and code, painted.
//!
//! One painted element (`.ed-text`) draws the visible rows, the gutter,
//! carets and selections ([`paint`]); a small DOM layer holds the
//! scrollbar (kit's rail) and the find bar. The element itself is the view's
//! `EditContext` node: it takes focus, receives typing, IME composition,
//! the platform's editing commands and pastes as `BeforeInput`, and reports
//! its caret rectangle (candidate windows) and a window of its text
//! (assistive technology).
//!
//! **Model.** The app owns the [`Document`]; the view keeps its own
//! selections, scroll anchor and caches and follows the document through
//! its change log ([`Document::since`]): every change maps the carets and
//! the anchor, splices the display map and re-marks only the rows of the
//! lines it touched, so a keystroke re-places one row's glyphs.
//!
//! **Scrolling.** The anchor is (document line, row within it, pixels of
//! that row above the viewport); the total height is `rows × row height`
//! in `f64`. Nothing stores an absolute `f32` offset (18M px would lose
//! whole pixels), and content changing above the viewport never moves what
//! it shows: the anchor names a line, not an offset. Trackpad deltas scroll
//! by the pixel with the platform's momentum and rubber-band at the ends;
//! wheel notches scroll three rows. The scrollbar is kit's overview rail
//! ([`stencil_kit::rail`]): its thumb maps the viewport in `f64` px and its
//! marks are the git changes (the caret's lit) and the find matches, else
//! the selection's occurrences; a press on one goes there. Over the text it
//! fades in while scrolling; [`CodeView::set_railed`] stands it beside the
//! text as a column instead (a file's view).
//!
//! **Rows.** The frame holds the visible rows plus [`limits::OVERSCAN`] on
//! each side, each with a copy of its text (a window of it for long lines),
//! token spans and view marks. Scrolling reuses rows that stay visible and
//! fills the new ones from the rope into their own buffers: a steady scroll
//! frame allocates nothing.
//!
//! **Layouts.** [`Layout::Block`] is the file block's body (gutter, own
//! vertical scroll). [`Layout::Inline`] shows a range of the document's
//! lines at its content's height (code blocks inside rendered Markdown, a
//! review's diff hunks), highlighted with its own grammar or, showing a
//! whole document without one, with the document's. Line numbers are
//! opt-in there ([`CodeView::set_line_numbers`], counted from
//! [`CodeView::set_first_number`]); git changes show inline as in a block.
//! One longer than [`limits::OVERSCAN`] rows fills only the rows within
//! that of what its clip viewport shows
//! ([`stencil_ui::Document::visible_part`]), so a long one in a scrolling
//! page places what can show.
//!
//! **Carets.** The host's [`CursorStyle`] ([`CodeView::set_cursor`]) shapes
//! every caret (the editor's own 2 px bar by default; a translucent block
//! over the cell, or an underline) and blinks it on the terminal's period,
//! switching or fading, or holds it steady. The primary caret glides to
//! each new place and leaves `stencil_kit::caret`'s trails and pulses
//! behind it while the view has focus and motion is not reduced: a
//! [`caret::Motion`] fed its box in text px (x from column 0, y from a
//! visual row re-based near the caret, so scrolling moves nothing and
//! `f32` stays exact), drawn by the painter under the carets. A lone caret
//! boxes the bracket pair beside it, else the innermost pair around it
//! (strings and comments skipped, [`BRACKET_SCAN`] bytes each way), found
//! once per text version and caret.
//!
//! **Wheel scrolling.** Discrete wheels glide through the shared
//! [`WheelScroll`] spring when [`stencil_ui::HostPrefs::smooth_scroll`] is on
//! and motion is not reduced. Vertical notches still travel three rows;
//! horizontal travel keeps its pixel distance. Precise trackpad deltas are
//! direct. Caret reveals, restored anchors and scrollbar drags cancel glides.
//!
//! **Jumps.** A change stepped to or a rail mark pressed glides there on
//! the document's smooth-scroll curve ([`ScrollGlide`]), following its place
//! as rows on the way are measured; the user's scrolling takes over.
//!
//! **Folding.** A block view folds code (`fold.rs`): the display map keeps
//! the folds and hides their lines, the gutter's fold lane shows chevrons,
//! a folded line ends in a `⋯` chip (a block's then shows its closer line,
//! `fn x() {⋯}`), and carets never rest inside a fold.
//!
//! **Occurrences.** A lone selection on one line tints the other places
//! its text appears (`occur.rs`; whole words when it is a whole word) while
//! find marks nothing; once it rests, the scrollbar ticks every one.
//!
//! **Kill buffer.** What ⌃K deletes goes to one buffer every code view on
//! the UI thread shares, apart from the clipboard (`kill.rs`); ⌃Y inserts
//! it.
//!
//! **Motion and `PiP`.** While an ancestor has `.pip-moving` the view defers
//! wrap re-measurement and pauses highlighting (results queue); under
//! `.pip-glance` it hides the gutter. A wrap width change applies only once
//! the box size has held for [`SETTLE_MS`], so size morphs never reflow per
//! frame.

pub mod cells;
pub mod cursor;
mod diag;
mod display;
pub mod document;
pub mod edit;
mod expand;
pub mod find;
mod fold;
pub mod git;
mod host;
mod input;
pub mod keys;
mod kill;
mod kind;
pub mod limits;
mod occur;
pub mod paint;
mod quote;
pub mod select;
mod tags;
#[cfg(test)]
mod tests;
mod touch;
pub mod work;
mod wrap;

use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use smallvec::SmallVec;
use stencil_highlight::{Exact, Grammar, Lines, Run, Tracker};
use stencil_icons::Icon;
use stencil_kit::{
	caret::{self, CursorStyle},
	cell::CellAdjust,
	rail::{self, Mark, Tone},
};
use stencil_textbuf::{
	ChangeSet, EditKind, Rope, Selection, Selections, Transaction,
	encoding::{Eol, Indent},
};
use stencil_thread::Wake;
use stencil_ui::{
	Atom, EditContext, Modifiers, NodeId, PointerButton, ScrollGlide, Sheet, TimerId, Ui,
	WheelScroll,
	css::{Length, Property as P, Value},
	gfx, sheet, ui,
};

use self::{
	cells::{Clusters, advance},
	document::{Change, Since, Splice},
	find::FindBar,
	paint::{Caret, Frame, Row, token_ink},
	work::{Budget, Handle, Task},
	wrap::RowStart,
};
pub use self::{
	diag::{Diagnostic, Severity},
	display::{DisplayMap, Slot},
	document::{Document, FileMeta},
	host::{CodeHost, CodeMut, DocMut, Feel, MenuContext, OpenTarget, Undoable},
	input::{command, run_chord},
	kind::{Kind, Mode},
	paint::{COPIED_MS, FLASH_MS, Metrics},
	wrap::WrapMode,
};

/// The code view's stylesheet (`editor.css`: the view, its scrollbar, the
/// find bar, hunk and peek bars); hosts add it after kit's, a file editor
/// within its own sheets.
pub const SHEET: Sheet = sheet!("editor.css", "../styles/editor.css");

/// Characters in the cell-width probe.
const PROBE: usize = 64;
/// Smallest and largest font sizes (px).
pub const FONT_RANGE: (u16, u16) = (8, 32);
/// How long a new box size must hold before lines re-wrap (ms).
pub const SETTLE_MS: f64 = 120.0;
/// How long the scrollbar stays after the last scroll (ms).
const BAR_HOLD_MS: f64 = 900.0;
/// Most find matches or occurrences a view's rail marks, sampled evenly
/// (more than a track has pixels).
pub const TICKS: usize = 2_048;
/// How long after the last scroll the accessibility text window refreshes
/// (ms).
const A11Y_MS: f64 = 150.0;
/// Quiet time after the last selection change before it becomes the
/// primary selection (ms): longer than key repeat, so held ⇧-arrows and
/// drags copy once, when they stop.
const PRIMARY_MS: f64 = 100.0;
/// Rows a wheel notch scrolls.
const NOTCH_ROWS: f64 = 3.0;
/// Pixels of wheel travel one notch reports.
const NOTCH_PX: f64 = 40.0;
/// Rows of context kept above and below the caret when revealing it.
const MARGIN_ROWS: f64 = 2.0;
/// Columns of context kept left and right of the caret when revealing it.
const MARGIN_COLS: f32 = 4.0;
/// How long (ms) a press inside the selection rests before a drag moves its
/// text: quicker drags select from the press, as outside it.
const HOLD_MS: f64 = 300.0;
/// Bytes the bracket matcher scans at most (each way, looking for a pair
/// around the caret).
const BRACKET_SCAN: usize = 20_000;

/// Where a code view lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
	/// A file block's body: gutter, own vertical scroll.
	Block,
	/// Inside other content (a Markdown code block, a diff hunk): as tall
	/// as its rows, no vertical scroll, no gutter unless asked for.
	Inline,
}

/// The scroll anchor: what sits at the viewport's top.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchor {
	/// Document line.
	pub line: usize,
	/// Visual row within the line (wrap).
	pub sub:  u32,
	/// Pixels of that row above the viewport's top.
	pub px:   f32,
}

/// What the status bar shows about a code view ([`CodeView::facts`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
	/// 1-based line of the primary caret.
	pub line:       usize,
	/// 1-based display column of the primary caret.
	pub col:        u32,
	/// Number of selections (carets).
	pub selections: usize,
	/// Characters selected in all selections.
	pub selected:   usize,
	/// Line endings.
	pub eol:        Eol,
	/// The encoding's name.
	pub encoding:   &'static str,
	/// Indentation.
	pub indent:     Indent,
	/// The grammar highlighting the text (`None`: plain text).
	pub language:   Option<&'static str>,
}

/// How an inline view's caret leaves it ([`CodeHost::code_exit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
	/// ↑ on its first row.
	Up,
	/// ↓ on its last row.
	Down,
	/// ⌘⏎.
	Leave,
	/// Esc with nothing to collapse.
	Escape,
}

/// Where a code view's highlighting comes from
/// ([`CodeView::highlight_source`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HighlightSource {
	/// The document's highlighter.
	Document,
	/// The view's own, over its range.
	Own,
	/// None: the lines stay plain.
	None,
}

/// A mouse selection in progress.
#[derive(Clone, Debug)]
struct Drag {
	/// What it selects by.
	mode:   DragMode,
	/// The span the drag extends from: the word or line at the press (or
	/// the one a ⇧-click extends), a caret for characters.
	origin: Selection,
	/// The pointer (viewport px).
	at:     (f32, f32),
	/// The auto-scroll timer while held past an edge.
	timer:  Option<TimerId>,
	/// Where the press was (viewport px).
	from:   (f32, f32),
	/// The pointer went farther than the slop from `from` (a drag, not a
	/// click).
	far:    bool,
	/// The press's modifiers.
	mods:   Modifiers,
	/// The pressed button (a middle click pastes the primary selection).
	button: PointerButton,
}

/// What a drag selects by.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DragMode {
	/// Characters, words, lines or everything (by the click count).
	Pick(select::Unit),
	/// A column box from (visual row, display column) (⌥-drag, ⇧⌥-drag
	/// from the selection, the middle button).
	Box(u64, f64),
	/// A press inside the primary selection at this time (ms), not yet past
	/// the slop: a release places a caret; a drag after [`HOLD_MS`] moves
	/// the text, a quicker one selects from the press instead.
	Hold(f64),
	/// The primary selection's text being dragged: where it drops (`None`:
	/// off the text).
	Move(Option<usize>),
}

/// Background wrap measurement: row counts for unmeasured lines.
struct Measure {
	/// The text.
	text:  Rope,
	/// Lines to measure, in order.
	lines: Range<usize>,
	/// The next line.
	next:  usize,
	/// Wrap width (cells).
	width: u32,
	/// Tab width.
	tab:   u32,
	/// `key: value` rows hang under the value.
	hang:  bool,
	/// Where rows may break.
	mode:  WrapMode,
}

impl Task for Measure {
	type Out = (usize, SmallVec<[u32; 64]>);

	fn run(&mut self, budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let mut batch: SmallVec<[u32; 64]> = SmallVec::new();
		while self.next < self.lines.end {
			// Long lines too: their row starts come from `LongRows` once shown,
			// but their counts make the height wherever they are.
			let line = self.text.line(self.next);
			let n = wrap::rows(&line, self.width, self.tab, self.hang, self.mode, |_| {});
			batch.push(n);
			self.next += 1;
			if batch.len() == 64 {
				out.push((self.next - 64, std::mem::take(&mut batch)));
				if budget.over() {
					return false;
				}
			}
		}
		if !batch.is_empty() {
			out.push((self.next - batch.len(), batch));
		}
		true
	}
}

/// Background row starts of one long wrapped line.
struct LongRows {
	/// The line's text.
	text:  Rope,
	/// The line.
	line:  usize,
	/// Wrap width (cells).
	width: u32,
	/// Tab width.
	tab:   u32,
	/// `key: value` rows hang under the value.
	hang:  bool,
	/// Where rows may break.
	mode:  WrapMode,
}

impl Task for LongRows {
	type Out = (usize, Vec<RowStart>);

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let s = self.text.line(self.line);
		let _span = tracing::trace_span!("wrap_long_line", bytes = s.len()).entered();
		let mut starts = Vec::new();
		wrap::rows(&s, self.width, self.tab, self.hang, self.mode, |r| starts.push(r));
		out.push((self.line, starts));
		true
	}
}

/// A [`LongRows`] task in flight.
struct LongRowsRun {
	/// The line.
	line:    usize,
	/// The document version measured.
	version: u64,
	/// Its results.
	handle:  Handle<(usize, Vec<RowStart>)>,
}

/// Line text of a document sub-range, for an inline view's own highlighter.
struct RangeLines {
	/// The text.
	text:  Rope,
	/// The lines shown.
	lines: Range<usize>,
}

impl Lines for RangeLines {
	fn len(&self) -> usize {
		self.lines.len()
	}

	fn line(&self, i: usize, out: &mut String) {
		out.clear();
		out.extend(
			self
				.text
				.chunks_in(self.text.line_range(self.lines.start + i)),
		);
	}
}

/// The bracket pair a lone caret shows, kept until the text, the caret or
/// the highlighting of the lines its scan read changes.
struct PairCache {
	/// The document version it was found in.
	version: u64,
	/// The caret.
	at:      usize,
	/// The lines the scan could read (their strings and comments decide).
	lines:   Range<usize>,
	/// The pair's opener and closer bytes.
	pair:    Option<(usize, usize)>,
}

/// One mounted code view (see the module docs).
pub struct CodeView {
	/// The host's block id.
	id:              u64,
	/// Which code view of the block (0: its own).
	slot:            u32,
	/// Where it lives.
	layout:          Layout,
	/// The root (the `EditContext` node).
	root:            NodeId,
	/// The painted text element.
	text_el:         NodeId,
	/// The cell probe.
	probe:           NodeId,
	/// The scrollbar: kit's rail.
	bar_el:          NodeId,
	/// What the painter draws.
	frame:           Rc<RefCell<Frame>>,
	/// Where each of the rail's marks goes, in its order.
	jumps:           Vec<Jump>,
	/// What the rail's marks were made from (`None`: stale).
	marks_key:       Option<MarksKey>,
	/// The change marks' tooltips (`Change 2 of 5`), kept while the number
	/// of hunks holds.
	change_labels:   Vec<Rc<str>>,
	/// Rows out of the frame, kept for reuse.
	pool:            Vec<Row>,
	/// Rows being reassembled (reused between layouts).
	spare:           Vec<Row>,
	/// Old-row index per new row during a layout.
	sources:         Vec<u32>,
	/// Which old rows a layout reused.
	used:            Vec<bool>,
	/// The inline height last set (px).
	height:          f32,
	/// The document version shown.
	seen:            Option<u64>,
	/// The selections.
	sels:            Selections,
	/// The display map.
	map:             DisplayMap,
	/// The scroll anchor.
	anchor:          Anchor,
	/// Horizontal scroll (px).
	scroll_x:        f64,
	/// The cell at the current font.
	metrics:         Option<Metrics>,
	/// The computed `font-family` the cell was measured in.
	face:            Option<Value>,
	/// Font size (CSS px).
	font:            u16,
	/// The view's effective CSS `zoom` when last measured: the font paints
	/// at `font` times it, and a length written into its style is divided
	/// by it (the metrics, the box and scroll offsets are window px).
	zoom:            f32,
	/// Row height as a multiple of the font size.
	line_height:     f32,
	/// Added to the face's advance for the cells' width (the host's Cell
	/// width): glyphs keep their size,
	/// centered in their cells.
	cell_width:      CellAdjust,
	/// The box size lines are laid out for.
	size:            [f32; 2],
	/// A new box size and when it was first seen (wrap waits for it to
	/// hold).
	pending:         Option<([f32; 2], f64)>,
	/// Where soft wrap breaks lines ([`WrapMode::Never`]: off).
	wrap:            WrapMode,
	/// Line numbers are on.
	numbers:         bool,
	/// The block is a `PiP` glance (no gutter).
	glance:          bool,
	/// The pointer is over the gutter (foldable lines show chevrons).
	gutter_hover:    bool,
	/// A finger drives it (a phone): taps and long presses stand in for
	/// hover and force click ([`Self::set_touch`]).
	touch:           bool,
	/// The text had the keyboard when the find bar opened (a finger's Done
	/// gives it back only then).
	find_from_text:  bool,
	/// A finger's hunk bar, in flow under its hunk's first line.
	hunk_bar:        Option<touch::HunkBar>,
	/// A finger's key strip over the keyboard (`.ed-keys`).
	strip:           Option<NodeId>,
	/// A `PiP` morph is running (deferred work).
	moving:          bool,
	/// Focused in a focused window.
	focused:         bool,
	/// The window has key focus.
	window:          bool,
	/// When the blink phase started (ms).
	epoch:           f64,
	/// The host's caret style ([`CodeView::set_cursor`]).
	cursor:          CursorStyle,
	/// Where the primary caret shows mid-glide and the boxes its effects
	/// run between, in text px from visual row `travel_row`'s top (x from
	/// column 0, before horizontal scroll).
	travel:          caret::Motion,
	/// The visual row `travel`'s y counts from: re-based near the caret, so
	/// its boxes stay exact in `f32` however far down the text it is.
	travel_row:      u64,
	/// The primary caret's head when `travel` was last fed: its box changing
	/// under the same head is a re-measure (font, wrap, line height), which
	/// jumps.
	travel_head:     Option<usize>,
	/// A mouse selection in progress.
	drag:            Option<Drag>,
	/// How the last pointer selection picked (word, line, all), the span it
	/// started from and the selections it left: ⇧-click extends by it while
	/// they stand.
	pick:            Option<(select::Unit, Selection, Selections)>,
	/// The link or path under the pointer with ⌘ (PC: Ctrl) held: its text
	/// (underlined, the pointing hand).
	link:            Option<Range<usize>>,
	/// The pointer over the view (viewport px), for modifier changes while
	/// it rests.
	pointer:         Option<(f32, f32)>,
	/// The selections the last ⌘D / ⌥⌘D left, and whether its run started
	/// by expanding a caret to a word (whole-word matching).
	word_find:       Option<(Selections, bool)>,
	/// What expand selection replaced, for shrink.
	expansion:       expand::History,
	/// The find bar.
	pub(crate) find: FindBar,
	/// The selection's other occurrences.
	occur:           occur::Occur,
	/// Rubber-band overscroll (`over` px).
	band:            stencil_kit::scroll::Band,
	/// The spring-back timer.
	settle:          Option<TimerId>,
	/// The finger on the text, while one is down: its pan scrolls the view.
	pan:             Option<stencil_kit::scroll::Pan>,
	/// A finger's flick coasting on, stepped every frame.
	flick:           Option<stencil_kit::scroll::Flick>,
	/// The finger down caught a flick: its tap does nothing, as iOS does.
	caught:          bool,
	/// Wheel travel not yet scrolled (px, for notches).
	wheel:           f64,
	/// Discrete wheel travel still gliding on each axis.
	wheel_x:         WheelScroll,
	wheel_y:         WheelScroll,
	/// Absolute vertical target, retained across the anchor's f32 subpixel
	/// rounding.
	wheel_target_y:  f64,
	/// A jump gliding to its place ([`CodeView::glide_from`]).
	glide:           ScrollGlide,
	/// The byte the glide centers.
	glide_at:        usize,
	/// When the scrollbar fades.
	bar_until:       f64,
	/// IME composition at the primary caret: text and selected range.
	preedit:         Option<(String, Option<(usize, usize)>)>,
	/// Typing replaces the grapheme after each caret (overwrite mode).
	overwrite:       bool,
	/// Background measurement.
	measuring:       Option<Handle<(usize, SmallVec<[u32; 64]>)>>,
	/// The version measured for.
	measured_at:     u64,
	/// Background long-line rows.
	long_rows:       Vec<LongRowsRun>,
	/// When the accessibility window is due (0: not due).
	a11y_due:        f64,
	/// The selections last seen by the primary selection's settle timer.
	primary_seen:    Selections,
	/// When the selections become the primary selection (0: not due).
	primary_due:     f64,
	/// An inline view's own highlighter.
	tracker:         Option<Tracker>,
	/// An inline view's grammar.
	grammar:         Option<Grammar>,
	/// The bracket pair the lone caret last showed (`marks` reruns on
	/// every scroll and blink).
	pair:            RefCell<Option<PairCache>>,
	/// The line [`Self::quoted`] last answered for.
	quotes:          quote::Quotes,
	/// The rows need rebuilding from the document.
	stale:           bool,
	/// Wake for background work.
	waker:           Wake,
	waker_set:       bool,
	/// The IME caret rectangle last reported.
	caret_rect:      Option<gfx::Rect>,
	/// Pinch scale gathered toward the next font size step.
	pinch:           f64,
	/// The row a pinch was anchored at (line, row within it, y in the
	/// view) until the new size is measured.
	zoom_anchor:     Option<(usize, u32, f32)>,
	/// A caret reveal asked before the cell was measured (a goto with the
	/// open): the primary caret is revealed at the first layout (true:
	/// centered).
	reveal_due:      Option<bool>,
	/// The git changes against the host's bases.
	git:             git::Changes,
	/// Show the git changes inline (tints, word marks, deleted lines as
	/// phantom rows); off: the gutter lane alone.
	git_inline:      bool,
	/// Base lines show for every hunk by default, not only deletions'
	/// ([`CodeView::set_old_lines_open`]).
	old_open:        bool,
	/// Hunks whose base lines show against the default (a deletion's show,
	/// a modification's don't), by their first base line.
	flipped:         Vec<usize>,
	/// The line number of the first line shown (`None`: document line `n`
	/// shows `n + 1`).
	first_number:    Option<usize>,
	/// Visual rows the frame holds (an inline view's fill around the
	/// window's viewport).
	filled:          Range<u64>,
	/// The open hunk peek: its hunk and element.
	peek:            Option<(git::Hunk, NodeId)>,
	/// The hover bar of the hunk under the pointer: the hunk's (first text
	/// line, first base line) and the element.
	hover:           Option<((usize, usize), NodeId)>,
	/// The host's diagnostics and their note.
	diags:           diag::Diagnostics,
}

/// Where a mark on the view's rail goes ([`CodeView::jump`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Jump {
	/// Git hunk `i`: the caret goes to it.
	Change(usize),
	/// The find match starting at this byte: centered.
	Found(usize),
	/// The selection's occurrence starting at this byte: centered.
	Occurrence(usize),
}

/// What the rail's marks depend on besides the find and occurrence counts
/// (whose arrival re-marks it, [`CodeView::sync_marks`]): when it differs,
/// a layout re-marks the rail; a scroll frame does not.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MarksKey {
	/// The document version (edits move the hunks and the matches).
	version: u64,
	/// Visual rows (wrapping, folds and phantom rows move every mark).
	rows:    u64,
	/// The row height's bits (marks are in px).
	row_h:   u64,
	/// The hunk at the primary caret's line (lit).
	change:  Option<usize>,
	/// The current find match's start (lit).
	current: Option<usize>,
}

impl CodeView {
	/// Mounts code view `slot` of block `id` into `parent`, which it fills
	/// ([`Layout::Block`]) or flows in ([`Layout::Inline`]).
	pub fn mount<A: CodeHost>(
		ui: &mut Ui<A>,
		parent: NodeId,
		id: u64,
		slot: u32,
		layout: Layout,
	) -> Self {
		let probe = "0".repeat(PROBE);
		let r = ui!(ui, parent =>
			<div class="ed-code" class:inline={layout == Layout::Inline} role="textbox" aria-multiline="true" spellcheck="false"
				aria-label={if layout == Layout::Inline { "Code block" } else { "Editor" }}>
				<div ref=text class="ed-text" aria-hidden="true"/>
				<span ref=probe class="ed-probe" aria-hidden="true">{probe}</span>
				<div ref=bar class="ed-sbar" aria-hidden="true"/>
				<div ref=find class="ed-findhost"/>
			</div>
		);
		ui.set_edit_context(r.root, Some(EditContext { multiline: true, read_only: false }));
		input::wire(ui, r.root, r.text, r.bar, id, slot);
		let frame = Rc::new(RefCell::new(Frame::default()));
		ui.set_painted(r.text, paint::TextPainted(Rc::clone(&frame)));
		rail::install(ui, r.bar, None);
		let find = FindBar::mount(
			ui,
			r.find,
			find::CodeFindId { block: id, slot },
			find::CodeTarget,
			find::FindSkin::EDITOR,
		);
		if layout == Layout::Block {
			// A block view follows its text's box as each frame lays it out,
			// so its tick forces no layout to learn it ([`Self::fit`]).
			ui.observe_size(r.text, move |app: &mut A, text, _| box_changed(app, id, slot, text));
		}
		Self {
			id,
			slot,
			layout,
			root: r.root,
			text_el: r.text,
			probe: r.probe,
			bar_el: r.bar,
			frame,
			jumps: Vec::new(),
			marks_key: None,
			change_labels: Vec::new(),
			pool: Vec::new(),
			spare: Vec::new(),
			sources: Vec::new(),
			used: Vec::new(),
			height: -1.0,
			seen: None,
			sels: Selections::caret(0),
			map: DisplayMap::new(0..1, 4),
			anchor: Anchor::default(),
			scroll_x: 0.0,
			metrics: None,
			face: None,
			font: 12,
			zoom: 1.0,
			line_height: 1.42,
			cell_width: CellAdjust::NONE,
			size: [0.0, 0.0],
			pending: None,
			wrap: WrapMode::Never,
			numbers: layout == Layout::Block,
			glance: false,
			gutter_hover: false,
			touch: false,
			find_from_text: false,
			hunk_bar: None,
			strip: None,
			moving: false,
			focused: false,
			window: true,
			epoch: 0.0,
			cursor: CursorStyle::PLAIN,
			travel: caret::Motion::default(),
			travel_row: 0,
			travel_head: None,
			drag: None,
			pick: None,
			link: None,
			pointer: None,
			word_find: None,
			expansion: expand::History::default(),
			find,
			occur: occur::Occur::default(),
			band: stencil_kit::scroll::Band::default(),
			settle: None,
			pan: None,
			flick: None,
			caught: false,
			wheel: 0.0,
			wheel_x: WheelScroll::default(),
			wheel_y: WheelScroll::default(),
			wheel_target_y: 0.0,
			glide: ScrollGlide::default(),
			glide_at: 0,
			bar_until: 0.0,
			preedit: None,
			overwrite: false,
			measuring: None,
			measured_at: 0,
			long_rows: Vec::new(),
			a11y_due: 0.0,
			primary_seen: Selections::caret(0),
			primary_due: 0.0,
			tracker: None,
			grammar: None,
			pair: RefCell::new(None),
			quotes: quote::Quotes::default(),
			stale: true,
			waker: Wake::Noop,
			waker_set: false,
			caret_rect: None,
			pinch: 1.0,
			zoom_anchor: None,
			reveal_due: None,
			git: git::Changes::default(),
			git_inline: true,
			old_open: false,
			flipped: Vec::new(),
			first_number: None,
			filled: 0..0,
			peek: None,
			hover: None,
			diags: diag::Diagnostics::default(),
		}
	}

	/// Replaces the view's diagnostics with `list` (document byte ranges;
	/// empty clears them): squiggles under their text, and a note with the
	/// message while the primary caret is in one or the pointer rests on
	/// it. They follow later edits until the next call.
	pub fn set_diagnostics<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		list: Vec<Diagnostic>,
	) {
		self.catch_up(doc);
		self.diags.set(list, doc.text.len());
		self.close_note(ui);
		self.layout(ui, doc);
	}

	/// The view's diagnostics, their ranges mapped through the edits since
	/// they were set.
	pub fn diagnostics(&self) -> &[Diagnostic] {
		&self.diags.list
	}

	/// The message of the diagnostic the note shows now, if any (hosts'
	/// automation state).
	pub fn diagnostic_note(&self) -> Option<&str> {
		let (i, _) = self.diags.note?;
		self.diags.list.get(i).map(|d| d.message.as_str())
	}

	/// The pointer rests over diagnostic `i` (`None`: over none).
	pub(crate) fn hover_diagnostic<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		i: Option<usize>,
	) {
		if self.diags.hover == i {
			return;
		}
		self.diags.hover = i;
		self.sync_note(ui, doc);
	}

	/// Shows the note of the diagnostic the caret or the pointer is on (or
	/// none), under the start of its range.
	fn sync_note<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let want = if self.focused || self.diags.hover.is_some() {
			self.diags.shown(self.sels.primary().head)
		} else {
			None
		};
		if want != self.diags.note.map(|(i, _)| i) {
			self.close_note(ui);
			if let Some(i) = want {
				let class = self.diags.note_class(i);
				let message = self.diags.list[i].message.clone();
				let node = stencil_kit::mount_tooltip(ui, self.root, &message);
				ui.add_class(node, "ed-diag");
				ui.add_class(node, class);
				self.diags.note = Some((i, node));
			}
		}
		self.place_note(ui, doc);
	}

	/// Removes the diagnostic note.
	fn close_note<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some((_, node)) = self.diags.note.take() {
			ui.remove(node);
		}
	}

	/// Keeps the note clear of its diagnostic's text as the view scrolls:
	/// under the range's last row, or above its first row when the measured
	/// bubble would overflow the bottom; left-aligned with the range's first
	/// character and kept inside the view.
	fn place_note<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let _span = tracing::trace_span!("place_note").entered();
		let (Some((i, node)), Some(m)) = (self.diags.note, self.metrics) else {
			return;
		};
		let Some(d) = self.diags.list.get(i) else {
			self.close_note(ui);
			return;
		};
		let len = doc.text.len();
		let start = d.range.start.min(len);
		// A range ending at a line's start covers nothing on that line.
		let mut end = d.range.end.clamp(start, len);
		let end_line = doc.text.byte_to_line(end);
		if end > start
			&& end_line > doc.text.byte_to_line(start)
			&& doc.text.line_to_byte(end_line) == end
		{
			end -= 1;
		}
		let (_, first, col) = self.map.point(&doc.text, start);
		let (_, last, _) = self.map.point(&doc.text, end);
		let row_h = f64::from(m.h);
		let (offset, over) = (self.offset(), f64::from(self.band.over));
		let row_top = |row: u64| (row as f64).mul_add(row_h, -offset) + over;
		let size = ui.rect(node);
		// Not laid out yet: assume two rows.
		let (note_w, note_h) = if size.h > 0.0 {
			(f64::from(size.w), f64::from(size.h))
		} else {
			(0.0, row_h * 2.0)
		};
		let view_w = f64::from(self.size[0]);
		let view_h = f64::from(self.size[1]);
		let below = row_top(last) + row_h + 2.0;
		let above = row_top(first) - 2.0 - note_h;
		let y = if below + note_h > view_h && above >= 0.0 {
			ui.add_class(node, "above");
			above
		} else {
			ui.remove_class(node, "above");
			below
		};
		let gutter = f64::from(self.gutter_cols(doc) as f32 * m.w);
		let x = f64::from(col as f32 * m.w) + gutter - self.scroll_x;
		let x = x.min(view_w - note_w - 4.0).max(gutter);
		// Window px into the note's style: over its zoom.
		let z = f64::from(ui.current_zoom(node));
		ui.style(node).set(P::Top, y / z).set(P::Left, x / z);
	}

	/// Sets the stored versions git markers compare against (the index and
	/// `HEAD`, from the host's repository; [`git::pick_first`] picks one);
	/// `None` removes the markers.
	pub fn set_git_bases<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		bases: Option<git::Bases>,
	) {
		self.catch_up(doc);
		self.git.set_bases(bases);
		self.marks_key = None;
		if !self.git.active() {
			self.close_peek(ui);
			self.close_hover(ui);
		}
		self.sync_phantoms(true);
		self.layout(ui, doc);
	}

	/// Shows `hunks` of the text against `base`: a diff the host already
	/// has (a review's hunk), taken as it is ([`git::Changes::set_diff`]).
	pub fn set_git_diff<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		base: Rope,
		hunks: Vec<git::Hunk>,
	) {
		self.catch_up(doc);
		self.git.set_diff(doc, base, hunks);
		self.marks_key = None;
		self.close_peek(ui);
		self.close_hover(ui);
		self.sync_phantoms(true);
		self.layout(ui, doc);
	}

	/// Shows every hunk's base lines inline by default (`on`), not only
	/// deletions' (a review shows what a change removed); the git marker
	/// still hides and shows them per hunk.
	pub fn set_old_lines_open<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, on: bool) {
		if on == self.old_open {
			return;
		}
		self.old_open = on;
		self.flipped.clear();
		self.sync_phantoms(true);
		self.layout(ui, doc);
	}

	/// The baseline the git markers compare with ("vs index" / "vs HEAD"
	/// in the block's chrome); `None` without changes.
	pub const fn git_baseline(&self) -> Option<git::Baseline> {
		self.git.baseline()
	}

	/// Whether git changes show inline (else the gutter lane alone).
	pub const fn git_inline(&self) -> bool {
		self.git_inline
	}

	/// Shows git changes inline, or in the gutter lane alone.
	pub fn set_git_inline<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, on: bool) {
		if on == self.git_inline {
			return;
		}
		self.git_inline = on;
		self.close_hover(ui);
		self.sync_phantoms(true);
		self.layout(ui, doc);
	}

	/// Whether the inline diff shows now: on and not capped.
	const fn inline_shown(&self) -> bool {
		self.git_inline && !self.git.capped()
	}

	/// Whether hunk `h` shows its base lines as phantom rows.
	fn expanded(&self, h: &git::Hunk) -> bool {
		let open = self.old_open || h.kind == git::Kind::Deleted;
		!h.old.is_empty() && (open != self.flipped.contains(&h.old.start))
	}

	/// Puts the expanded hunks' base lines in the display map as phantom
	/// rows, keeping the anchor's text row still; `refill`: the phantom rows
	/// shown are refilled even when their places held (new base lines).
	fn sync_phantoms(&mut self, refill: bool) {
		let before = self.map.phantoms_above(self.anchor.line);
		let mut rows: Vec<(usize, u32)> = if self.inline_shown() {
			self
				.git
				.hunks()
				.iter()
				.filter(|h| self.expanded(h))
				.map(git::phantom_rows)
				.collect()
		} else {
			Vec::new()
		};
		// A finger's hunk bar takes its room as blank phantom rows.
		if let Some(room) = self.bar_room() {
			rows.push(room);
			rows.sort_by_key(|&(line, _)| line);
		}
		let changed = self.map.set_phantoms(rows);
		if changed {
			self.marks_key = None;
			self.drop_travel();
			let after = self.map.phantoms_above(self.anchor.line);
			let a = &mut self.anchor;
			a.sub = if a.sub >= before {
				a.sub - before + after
			} else {
				a.sub.min(after)
			};
		}
		if changed || refill {
			for row in &mut self.frame.borrow_mut().rows {
				if row.ghost.is_some() {
					row.line = usize::MAX;
				}
			}
			self.stale = true;
		}
	}

	/// Whether hunk `i`'s old lines show and hide inline (its marker folds
	/// them rather than opening the peek).
	pub(crate) fn folds_old(&self, i: usize) -> bool {
		self.inline_shown() && self.git.hunks().get(i).is_some_and(|h| !h.old.is_empty())
	}

	/// Shows or hides hunk `i`'s base lines inline.
	pub fn toggle_old_lines<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document, i: usize) {
		let Some(key) = self
			.git
			.hunks()
			.get(i)
			.filter(|h| !h.old.is_empty())
			.map(|h| h.old.start)
		else {
			return;
		};
		match self.flipped.iter().position(|&k| k == key) {
			Some(at) => {
				self.flipped.swap_remove(at);
			},
			None => self.flipped.push(key),
		}
		self.sync_phantoms(false);
		self.layout(ui, doc);
		self.refresh_hover(ui, doc);
	}

	/// Moves the caret to the next change after it (`back`: the one before),
	/// wrapping around, centered with the goto flash, gliding there; false
	/// without changes.
	pub fn step_change<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, back: bool) -> bool {
		let line = doc.text.byte_to_line(self.sels.primary().head);
		let Some(target) = git::step(self.git.hunks(), line, doc.text.len_lines() - 1, back) else {
			return false;
		};
		self.goto_gliding(ui, doc, target);
		true
	}

	/// Moves the caret to git change `k` (the first non-blank of its first
	/// line), centered with the goto flash, gliding there; false without
	/// that change.
	pub fn goto_change<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, k: usize) -> bool {
		let last = doc.text.len_lines() - 1;
		let Some(line) = self.git.hunks().get(k).map(|h| h.new.start.min(last)) else {
			return false;
		};
		self.goto_gliding(ui, doc, line);
		true
	}

	/// [`Self::goto`] 0-based `line`, gliding there ([`Self::glide_from`]).
	fn goto_gliding<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, line: usize) {
		let from = self.offset();
		self.goto(ui, doc, line + 1, None);
		self.glide_from(ui, doc, from, self.sels.primary().head);
	}

	/// The edit reverting hunk `i` to its base lines.
	pub fn revert_change(&self, doc: &Document, i: usize) -> Option<ChangeSet> {
		self.git.revert(&doc.text, self.git.hunks().get(i)?)
	}

	/// The patch staging hunk `i` ([`git::stage_patch`]; `None` when it
	/// cannot be staged).
	pub fn stage_change(&self, doc: &Document, i: usize) -> Option<String> {
		self.git.stage_patch(&doc.text, self.git.hunks().get(i)?)
	}

	/// The index of the hunk with key `key` ((first text line, first base
	/// line), as the hover bar names it).
	pub(crate) fn hunk_by_key(&self, key: (usize, usize)) -> Option<usize> {
		self
			.git
			.hunks()
			.iter()
			.position(|h| (h.new.start, h.old.start) == key)
	}

	/// The hunk shown on visual row `row` (a phantom row's hunk, or the
	/// hunk marking the row's line).
	pub(crate) fn hunk_on_row(&self, row: u64) -> Option<usize> {
		match self.map.slot(row) {
			Slot::Phantom(line, _) => git::above(self.git.hunks(), line),
			Slot::Text(line, _) => git::find(self.git.hunks(), line),
		}
	}

	/// Shows the hover bar of hunk `i` (`None`: hides it): Revert, Stage
	/// when the host stages, and the deleted lines' toggle inline.
	pub fn hover_hunk<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document, i: Option<usize>) {
		let key = i
			.and_then(|i| self.git.hunks().get(i))
			.map(|h| (h.new.start, h.old.start));
		if key == self.hover.as_ref().map(|h| h.0) {
			return;
		}
		self.close_hover(ui);
		let (Some(key), Some(i)) = (key, i) else {
			return;
		};
		let h = self.git.hunks()[i].clone();
		let (id, slot) = (self.id, self.slot);
		let r = ui!(ui, self.root =>
			<div class="ed-hunk" role="toolbar" aria-label="Change"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}/>
		);
		if self.inline_shown() && !h.old.is_empty() {
			let shown = self.expanded(&h);
			let title = if shown {
				"Hide the lines before this change"
			} else {
				"Show the lines before this change"
			};
			let b = ui!(ui, r.root =>
				<button class="ed-hb quiet"
					on:click={move |app: &mut A, _| input::toggle_key(app, id, slot, key)}>{if shown { "Hide old" } else { "Show old" }}</button>
			)
			.root;
			ui.set_attr(b, "title", title);
		}
		if self.git.can_stage() {
			ui!(ui, r.root =>
				<button class="ed-hb" title="Stage this change"
					on:click={move |app: &mut A, _| input::stage_key(app, id, slot, key)}>"Stage"</button>
			);
		}
		if !doc.read_only() {
			ui!(ui, r.root =>
				<button class="ed-hb" title="Revert this change (one undo step)"
					on:click={move |app: &mut A, _| input::revert_key(app, id, slot, key)}>"Revert"</button>
			);
		}
		self.hover = Some((key, r.root));
		self.place_hover(ui, doc);
	}

	/// Removes the hunk hover bar.
	pub(crate) fn close_hover<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some((_, node)) = self.hover.take() {
			ui.remove(node);
		}
	}

	/// Rebuilds the hover bar for its hunk (its buttons changed).
	fn refresh_hover<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let Some((key, _)) = self.hover else {
			return;
		};
		self.close_hover(ui);
		let i = self.hunk_by_key(key);
		self.hover_hunk(ui, doc, i);
	}

	/// Keeps the hover bar on its hunk as the view scrolls: centered on the
	/// hunk's first row, held at the top edge while the rest of the hunk
	/// is still in view.
	fn place_hover<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		/// The bar's height (px, `.ed-hunk`).
		const BAR_H: f64 = 24.0;
		let Some((key, node)) = self.hover else {
			return;
		};
		let (Some(m), Some(i)) = (self.metrics, self.hunk_by_key(key)) else {
			self.close_hover(ui);
			return;
		};
		let h = &self.git.hunks()[i];
		let last = doc.text.len_lines() - 1;
		let line = h.new.start.min(last);
		let top = if self.expanded(h) && self.inline_shown() {
			self.map.top_of(line)
		} else {
			self.map.row_of(line)
		};
		let end_line = h.new.end.max(h.new.start + 1).min(last + 1) - 1;
		let end = self.map.row_of(end_line) + u64::from(self.map.line_rows(end_line));
		// The bar's px are its own CSS px: window px are those times its zoom.
		let z = f64::from(ui.current_zoom(node));
		let bar_h = BAR_H * z;
		let row_h = f64::from(m.h);
		let first = (top as f64).mul_add(row_h, -self.offset()) + (row_h - bar_h) * 0.5;
		let floor = (end as f64).mul_add(row_h, -self.offset()) - bar_h;
		let y = first.max(floor.min(2.0));
		ui.style(node).set(P::Top, y / z);
	}

	/// The hunks against the git base (for the host's status or navigation).
	pub fn hunks(&self) -> &[git::Hunk] {
		self.git.hunks()
	}

	/// The git changes (baseline, hunks, changed lines).
	pub const fn changes(&self) -> &git::Changes {
		&self.git
	}

	/// Opens the peek of the hunk at document line `line`: the base's old
	/// lines under it, with "Revert change". Input outside it closes it
	/// ([`Ui::light_dismiss`]).
	pub fn open_peek<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document, line: usize) {
		self.close_peek(ui);
		let (Some(base), Some(hunk)) = (self.git.base(), git::at(self.git.hunks(), line).cloned())
		else {
			return;
		};
		let (id, slot) = (self.id, self.slot);
		let kind = match hunk.kind {
			git::Kind::Added => "Added lines",
			git::Kind::Modified => "Changed lines — before",
			git::Kind::Deleted => "Deleted lines",
		};
		let r = ui!(ui, self.root =>
			<div class="ed-peek" role="dialog" aria-label="Change"
				on:pointerdown={|_app: &mut A, ev| ev.stop()}>
				<div ref=lines class="ed-peek-lines"/>
				<div class="ed-peek-bar">
					<span class="ed-peek-kind">{kind}</span>
					<span class="sp"/>
					<button class="ed-rb" title="Revert change"
						on:click={move |app: &mut A, _| input::revert(app, id, slot)}>"Revert change"</button>
					<button class="ed-fb" title="Close  Esc" aria-label="Close"
						on:click={move |app: &mut A, _| {
							if let Some(crate::CodeMut { ui, view, .. }) = app.code(id, slot) {
								view.close_peek(ui);
							}
						}}><i:x/></button>
				</div>
			</div>
		);
		const MAX_LINES: usize = 200;
		if hunk.old.is_empty() {
			ui!(ui, r.lines => <div class="ed-peek-l none">"No lines before this change"</div>);
		}
		for line in hunk.old.clone().take(MAX_LINES) {
			let text = base.line(line);
			let text: &str = &text;
			ui!(ui, r.lines => <div class="ed-peek-l">{text}</div>);
		}
		self.peek = Some((hunk, r.root));
		self.place_peek(ui, doc);
		ui.light_dismiss(r.root, None, move |app: &mut A| {
			if let Some(crate::CodeMut { ui, view, .. }) = app.code(id, slot) {
				view.close_peek(ui);
			}
		});
	}

	/// Closes the hunk peek.
	pub fn close_peek<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some((_, node)) = self.peek.take() {
			ui.remove(node);
		}
	}

	/// Keeps the peek under its hunk as the view scrolls.
	fn place_peek<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let Some((hunk, node)) = &self.peek else {
			return;
		};
		let (node, deleted, new) = (*node, hunk.kind == git::Kind::Deleted, hunk.new.clone());
		let line = new.end.max(new.start + 1).min(doc.text.len_lines()) - 1;
		let below = if deleted { new.start } else { line };
		let at = doc
			.text
			.line_range(below.min(doc.text.len_lines() - 1))
			.start;
		let root = ui.rect(self.root);
		let y = self
			.row_viewport(ui, doc, at)
			.map_or(-10_000.0, |(top, bottom)| {
				let edge = if deleted { top } else { bottom };
				edge - root.y
			});
		let z = ui.current_zoom(node);
		ui.style(node).set(P::Top, y / z);
	}

	/// Reverts the peeked hunk to the base's lines (one undoable edit);
	/// returns the transaction for the host.
	pub fn revert_hunk<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
	) -> Option<Transaction> {
		let (hunk, _) = self.peek.clone()?;
		let changes = self.git.revert(&doc.text, &hunk)?;
		let after = self.sels.mapped(&changes);
		let tx = Transaction {
			changes,
			before: self.sels.clone(),
			after,
			kind: EditKind::Replace,
			at_ms: ui.now,
		};
		self.close_peek(ui);
		self.apply(ui, doc, &tx);
		Some(tx)
	}

	/// Starts or finishes the git diff: debounced after edits, on a worker,
	/// Full tier only. True when new hunks landed.
	fn pull_git<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, now: f64) -> bool {
		let pull = self.git.pull(doc, now);
		if let Some(at) = pull.wake_at {
			ui.wake_at(at);
		}
		if pull.landed {
			self.marks_key = None;
			self.sync_phantoms(true);
		}
		pull.landed
	}

	/// The root element (focus, measurement).
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The painted text element (its painter draws rows, gutter and carets).
	pub const fn text_node(&self) -> NodeId {
		self.text_el
	}

	/// Another painter over the view's rows (a live mirror or thumbnail:
	/// it shares the rows and their placed glyphs, so it costs one more
	/// paint of rows already laid out).
	pub fn painted(&self) -> paint::TextPainted {
		paint::TextPainted(Rc::clone(&self.frame))
	}

	/// The host's block id and slot.
	pub const fn key(&self) -> (u64, u32) {
		(self.id, self.slot)
	}

	/// The selections.
	pub const fn selections(&self) -> &Selections {
		&self.sels
	}

	/// The scroll anchor.
	pub const fn anchor(&self) -> Anchor {
		self.anchor
	}

	/// Whether soft wrap is on.
	pub const fn wraps(&self) -> bool {
		self.wrap.wraps()
	}

	/// Where soft wrap breaks lines.
	pub const fn wrap_mode(&self) -> WrapMode {
		self.wrap
	}

	/// The font size (px).
	pub const fn font(&self) -> u16 {
		self.font
	}

	/// Whether the view has keyboard focus.
	pub fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.root)
	}

	/// Makes typing replace the grapheme after each caret, never a line
	/// break (overwrite mode), or insert (the default).
	pub const fn set_overwrite(&mut self, on: bool) {
		self.overwrite = on;
	}

	/// Whether typing overwrites ([`Self::set_overwrite`]).
	pub const fn overwrite(&self) -> bool {
		self.overwrite
	}

	/// Gives the view keyboard focus.
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if ui.focused() != Some(self.root) {
			ui.focus(self.root);
		}
		self.epoch = ui.now;
	}

	/// Sets the host's caret style: its shape, blink, glide and the trails
	/// and pulses the primary caret leaves (focused, motion not reduced).
	pub fn set_cursor<A: 'static>(&mut self, ui: &mut Ui<A>, style: CursorStyle) {
		if style != self.cursor {
			self.cursor = style;
			self.frame.borrow_mut().shape = style.shape;
			ui.mark_paint(self.text_el);
			// The next tick re-blinks and re-places the caret.
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Sets the font size (the shared terminal size); the cell is
	/// re-measured on the next tick.
	pub fn set_font<A: 'static>(&mut self, ui: &mut Ui<A>, px: u16) {
		let px = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
		if px != self.font {
			self.font = px;
			self.metrics = None;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// Sets the row height as a multiple of the font size (1.42 for code,
	/// 1.55 for Markdown source).
	pub fn set_line_height<A: 'static>(&mut self, ui: &mut Ui<A>, factor: f32) {
		if (factor - self.line_height).abs() > f32::EPSILON {
			self.line_height = factor;
			self.metrics = None;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// Sets how much wider or narrower than the face's advance the cells
	/// are (the host terminal's Cell width, so code and terminals share a
	/// grid); the cell is re-measured on the next tick.
	pub fn set_cell_width<A: 'static>(&mut self, ui: &mut Ui<A>, adjust: CellAdjust) {
		if adjust != self.cell_width {
			self.cell_width = adjust;
			self.metrics = None;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// Turns line numbers on or off.
	pub fn set_line_numbers<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if on != self.numbers {
			self.numbers = on;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// Numbers the first line shown `n` and the rest on from it (a hunk's
	/// first line in its file); `None`: document line `k` is `k + 1`.
	pub fn set_first_number<A: 'static>(&mut self, ui: &mut Ui<A>, n: Option<usize>) {
		if n != self.first_number {
			self.first_number = n;
			self.stale = true;
			ui.mark_paint(self.text_el);
		}
	}

	/// What the painter adds to `line + 1` for a line's number.
	fn number_offset(&self) -> isize {
		self
			.first_number
			.map_or_default(|n| n as isize - 1 - self.map.lines().start as isize)
	}

	/// Wraps `key: value` lines with their continuation rows under the
	/// value (front matter, properties) instead of the line's indent.
	pub fn set_hang<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, hang: bool) {
		if self.map.set_hang(hang) {
			self.rewrap();
			self.layout(ui, doc);
		}
	}

	/// Whether a finger drives the view (a phone's shell): the root carries
	/// `.touch`.
	pub fn set_touch<A: CodeHost>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.touch != on {
			self.touch = on;
			ui.toggle_class(self.root, "touch", on);
			ui.toggle_class(self.root, "typing", on && self.focused);
			if on && self.layout == Layout::Block {
				self.mount_strip(ui);
			} else {
				self.unmount_strip(ui);
				if self.hunk_bar.is_some() {
					self.close_hunk_bar(ui);
					self.sync_phantoms(false);
				}
			}
		}
	}

	/// Whether a finger drives the view ([`Self::set_touch`]).
	pub const fn touch(&self) -> bool {
		self.touch
	}

	/// Sets where soft wrap breaks lines ([`WrapMode::Never`]: off; off past
	/// the wrap tier too); the anchor line stays at the top.
	pub fn set_wrap<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, mode: WrapMode) {
		if mode != self.wrap {
			tracing::debug!(?mode, "soft wrap mode");
		}
		self.wrap = mode;
		if self.apply_wrap(doc) {
			self.layout(ui, doc);
		}
	}

	/// The number of display columns between tab stops.
	pub const fn tab_width(&self) -> u32 {
		self.map.tab()
	}

	/// Puts tab stops every `cells` cells (a host's tab size setting).
	pub fn set_tab_width<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, cells: u32) {
		if self.map.set_tab(cells) {
			self.rewrap();
			self.layout(ui, doc);
		}
	}

	/// The wrap width for the current box, or `None` when not wrapping.
	fn wrap_width(&self, doc: &Document) -> Option<u32> {
		let m = self.metrics?;
		(self.wrap.wraps() && doc.meta.tier().wrap()).then(|| {
			let text_w = self.size[0] - self.gutter_cols(doc) as f32 * m.w - m.w;
			(text_w / m.w).floor().max(8.0) as u32
		})
	}

	/// Applies the wrap setting and width to the map; true when rows
	/// changed.
	fn apply_wrap(&mut self, doc: &Document) -> bool {
		let width = self.wrap_width(doc);
		if !self.map.set_wrap(width, self.wrap) {
			return false;
		}
		self.rewrap();
		true
	}

	/// Row starts changed (wrap width, hanging): measurements restart and
	/// every shown row is filled again (a kept row would keep its old text).
	fn rewrap(&mut self) {
		self.marks_key = None;
		self.drop_travel();
		for row in &mut self.frame.borrow_mut().rows {
			row.line = usize::MAX;
		}
		self.measuring = None;
		self.long_rows.clear();
		self.anchor.sub = 0;
		self.scroll_x = 0.0;
		self.stale = true;
	}

	/// Shows `range` of the document (an inline view's lines: a code
	/// fence's body, starting at a line start); a no-op when unchanged.
	pub fn set_range<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, range: Range<usize>) {
		// The carets map through the edits since the version shown first:
		// clamped unmapped, they could land inside a character the edits
		// moved under them.
		self.follow(doc);
		let first = doc.text.byte_to_line(range.start.min(doc.text.len()));
		let last = doc.text.byte_to_line(range.end.min(doc.text.len()));
		let lines = first..(last + 1).max(first + 1);
		if self.map.lines() == lines && self.seen.is_some() {
			return;
		}
		self.clear_wheel();
		self.map.reset(lines.clone());
		self.sync_phantoms(true);
		let (start, end) =
			(doc.text.line_to_byte(lines.start), doc.text.line_range(lines.end - 1).end);
		self.clamp_sels(&doc.text, start..end);
		self.restart_tracker(doc);
		self.stale = true;
		self.layout(ui, doc);
	}

	/// Highlights an inline view with `grammar` (a fence's info string).
	pub fn set_grammar(&mut self, doc: &Document, grammar: Grammar) {
		if self.grammar.as_ref() == Some(&grammar) {
			return;
		}
		self.grammar = Some(grammar);
		self.restart_tracker(doc);
		self.stale = true;
	}

	/// Starts an inline view's own highlighter over its range.
	fn restart_tracker(&mut self, doc: &Document) {
		let Some(grammar) = &self.grammar else {
			return;
		};
		if self.layout != Layout::Inline {
			return;
		}
		let wake = self.waker.clone();
		let lines = Arc::new(RangeLines { text: doc.text.snapshot(), lines: self.map.lines() });
		self.tracker = Some(Tracker::start(grammar.clone(), lines, move || wake.wake()));
	}

	/// Where the shown lines' highlighting comes from and the line its
	/// line 0 is: the document's highlighter (a block view, or an inline
	/// view showing the whole document with no grammar of its own), the
	/// view's own (an inline view with a grammar), or none.
	fn highlight_source(&self, doc: &Document) -> (HighlightSource, usize) {
		match self.layout {
			Layout::Block => (HighlightSource::Document, 0),
			Layout::Inline if self.grammar.is_some() => (HighlightSource::Own, self.map.lines().start),
			Layout::Inline if self.map.lines() == (0..doc.text.len_lines()) => {
				(HighlightSource::Document, 0)
			},
			Layout::Inline => (HighlightSource::None, 0),
		}
	}

	/// The spans of document line `line` from the highlighting shown.
	fn spans<'a>(&'a self, doc: &'a Document, line: usize) -> Option<(&'a [Run], Exact)> {
		match self.highlight_source(doc) {
			(HighlightSource::Document, _) => doc.highlighter().and_then(|t| t.spans(line)),
			(HighlightSource::Own, base) => self
				.tracker
				.as_ref()
				.and_then(|t| t.spans(line.checked_sub(base)?)),
			(HighlightSource::None, _) => None,
		}
	}

	/// Row height (px).
	fn row_h(&self) -> f64 {
		f64::from(self.metrics.map_or(17.0, |m| m.h))
	}

	/// The visual row at the viewport's top.
	fn anchor_row(&self) -> u64 {
		let line = self.anchor.line;
		let span = self.map.phantoms_above(line) + self.map.line_rows(line);
		let sub = self.anchor.sub.min(span.saturating_sub(1));
		self.map.top_of(line) + u64::from(sub)
	}

	/// The scroll offset from the top (px, f64).
	pub fn offset(&self) -> f64 {
		(self.anchor_row() as f64).mul_add(self.row_h(), f64::from(self.anchor.px))
	}

	/// Total content height (px): every row, plus half a viewport so the
	/// last line can scroll up from the bottom edge.
	pub fn total(&self) -> f64 {
		let rows = (self.map.rows() as f64) * self.row_h();
		let view = f64::from(self.size[1]);
		if rows > view {
			rows + (view * 0.5).floor()
		} else {
			rows
		}
	}

	/// The largest scroll offset.
	fn max_offset(&self) -> f64 {
		(self.total() - f64::from(self.size[1])).max(0.0)
	}

	/// Scrolls to offset `off` (px from the top, clamped).
	fn set_offset(&mut self, off: f64) {
		let h = self.row_h();
		let off = off.clamp(0.0, self.max_offset());
		let row = (off / h).floor();
		let (line, sub) = self.map.span_of(row as u64);
		self.anchor = Anchor { line, sub, px: (off - row * h) as f32 };
	}

	/// The widest line (cells), for horizontal scrolling.
	fn content_cols(doc: &Document) -> f64 {
		let (_, chars) = doc.text.longest_line();
		f64::from(chars) + 2.0
	}

	/// The largest horizontal offset (px).
	fn max_x(&self, doc: &Document) -> f64 {
		let Some(m) = self.metrics else {
			return 0.0;
		};
		if self.map.wraps() {
			return 0.0;
		}
		let text_w = f64::from(self.size[0] - self.gutter_cols(doc) as f32 * m.w);
		(Self::content_cols(doc) * f64::from(m.w) - text_w).max(0.0)
	}

	/// Gutter width in cells (numbers plus padding; 0 without numbers).
	fn gutter_cols(&self, doc: &Document) -> u32 {
		if !self.numbers || self.glance {
			return 0;
		}
		let last = match self.layout {
			Layout::Block => doc.text.len_lines(),
			Layout::Inline => self.map.lines().end,
		};
		paint::gutter_cols((last as isize + self.number_offset()).max(0) as usize)
	}

	/// Follows document changes and lays out only when the view's inputs
	/// changed.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		// Indentation can be detected after loading without changing the text
		// version.
		let unit = match doc.meta.indent {
			Indent::Tabs => self.map.tab(),
			Indent::Spaces(n) => u32::from(n.max(1)),
		};
		if self.seen != Some(doc.version) || self.stale || self.frame.borrow().unit != unit {
			self.layout(ui, doc);
		}
	}

	/// [`Self::follow`]s `doc` when it changed since the version shown. A
	/// host can change a shared document before this view's next tick (a
	/// remote edit, another block's typing): the view's carets, rows and
	/// anchor are offsets into the version shown until it follows, so every
	/// method that reads them against the text or sets ones the caller
	/// computed on the current text catches up first.
	fn catch_up(&mut self, doc: &Document) {
		if self.seen != Some(doc.version) {
			self.follow(doc);
		}
	}

	/// Replays the document's changes since the version shown.
	fn follow(&mut self, doc: &Document) {
		if self.seen != Some(doc.version) {
			self.clear_wheel();
			// Read-side catch-up may consume the version before show or tick
			// rebuilds the rows.
			self.stale = true;
		}
		let Some(seen) = self.seen else {
			self.reset(doc);
			self.sync_phantoms(false);
			return;
		};
		match doc.since(seen) {
			Since::Current => {},
			Since::Changes(changes) => {
				for (_, change) in changes {
					match change {
						Change::Edit(cs, splices) => {
							self.sels.map(cs);
							self.diags.map(cs);
							self.splice(splices);
							self.edit_inline_tracker(doc, splices);
						},
						Change::Append { splice, .. } => self.splice(std::slice::from_ref(splice)),
						Change::Reset => {
							self.diags.list.clear();
							self.reset(doc);
						},
					}
				}
				self.sels.clamp(&doc.text);
			},
			Since::Lost => {
				self.diags.list.clear();
				self.reset(doc);
			},
		}
		// Hunks below an edit follow it until the next diff lands, and so do
		// their phantom rows.
		self.git.follow(doc);
		self.map.drop_blank_folds(&doc.text);
		self.sync_phantoms(false);
		self.seen = Some(doc.version);
	}

	/// Tells an inline view's own highlighter which of its lines `splices`
	/// replaced, and lexes short edited lines at once.
	fn edit_inline_tracker(&mut self, doc: &Document, splices: &[Splice]) {
		let lines = self.map.lines();
		if self.layout != Layout::Inline {
			return;
		}
		let Some(tracker) = self.tracker.as_mut() else {
			return;
		};
		let snapshot: Arc<dyn Lines> =
			Arc::new(RangeLines { text: doc.text.snapshot(), lines: lines.clone() });
		for s in splices {
			if s.at < lines.start || s.at >= lines.end {
				continue;
			}
			let at = s.at - lines.start;
			let inserted = s.inserted.min(lines.end - s.at);
			tracker.edit(Arc::clone(&snapshot), at, s.removed, inserted);
			for line in s.at..s.at + inserted {
				let range = doc.text.line_range(line);
				if range.len() <= 1_000 {
					tracker.lex_now(line - lines.start, &doc.text.text(range));
				}
			}
		}
	}

	/// Clamps the carets into `range` of `text`, each on a character
	/// boundary: a view reused for another body, or starting over on new
	/// text, has carets that no edit maps there.
	fn clamp_sels(&mut self, text: &Rope, range: Range<usize>) {
		self.sels.transform(|s| Selection {
			anchor: text.floor_char(s.anchor.clamp(range.start, range.end)),
			head:   text.floor_char(s.head.clamp(range.start, range.end)),
			goal:   s.goal,
		});
	}

	/// Starts over on `doc`: the map, rows and clamped carets.
	fn reset(&mut self, doc: &Document) {
		let lines = if self.layout == Layout::Block {
			0..doc.text.len_lines()
		} else {
			self.map.lines()
		};
		self.map.reset(lines);
		self.clamp_sels(&doc.text, 0..doc.text.len());
		self.anchor.line = self.anchor.line.min(doc.text.len_lines() - 1);
		self.anchor.sub = 0;
		self.measuring = None;
		self.stale = true;
		self.seen = Some(doc.version);
		for row in &mut self.frame.borrow_mut().rows {
			row.dirty = true;
		}
	}

	/// An edit's lines changed (`splices` in order, each in the lines the
	/// ones before left): the map splices them all at once, the anchor stays
	/// on its line (or the first line of what replaced it), rows below
	/// shift, rows inside re-mark.
	fn splice(&mut self, splices: &[Splice]) {
		self.map.splice_all(splices);
		let mut frame = self.frame.borrow_mut();
		for s in splices {
			let a = &mut self.anchor;
			if a.line >= s.at + s.removed {
				a.line = a.line + s.inserted - s.removed;
			} else if a.line >= s.at {
				a.line = a.line.min((s.at + s.inserted).saturating_sub(1));
				a.sub = 0;
			}
			for row in &mut frame.rows {
				if row.line == usize::MAX {
					// Already invalidated by an earlier splice.
				} else if row.line >= s.at + s.removed {
					row.line = row.line + s.inserted - s.removed;
				} else if row.line >= s.at {
					row.line = usize::MAX;
				}
			}
		}
	}

	/// A frame: follows box-size changes (re-wrapping once the size holds),
	/// measures the cell, pulls highlighting and background measurement,
	/// blinks the caret, fades the scrollbar and refreshes the accessibility
	/// text. `window`: the window has key focus. True while frames are
	/// needed.
	pub fn tick<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		now: f64,
		window: bool,
	) -> bool {
		let _span = tracing::trace_span!("code_tick").entered();
		if !self.waker_set {
			self.waker = doc.waker().clone();
			self.waker_set = true;
			self.restart_tracker(doc);
		}
		self.window = window;
		let mut relayout = self.fit(ui, doc, now);
		let changed = self.seen != Some(doc.version);
		if changed {
			self.follow(doc);
		}
		relayout |= changed;
		// PiP: glance hides the gutter; a morph defers work that repaints.
		let glance = within(ui, self.root, "pip-glance");
		let moving = within(ui, self.root, "pip-moving");
		if glance != self.glance {
			self.glance = glance;
			relayout = true;
		}
		if moving != self.moving {
			self.moving = moving;
			if let Some((t, _)) = self.tracker_mut(doc) {
				t.pause(moving);
			}
		}
		relayout |= self.pull_highlight(doc);
		relayout |= self.pull_measure(doc);
		relayout |= self.pull_git(ui, doc, now);
		if !moving {
			self.schedule_measure(doc);
		}
		if self.layout == Layout::Inline && !relayout && !self.stale && self.band_moved(ui) {
			relayout = true;
		}
		let focused = window && self.focused(ui);
		if focused != self.focused {
			self.focused = focused;
			self.epoch = now;
			relayout = true;
			// A finger's keyboard is up: the key strip shows.
			ui.toggle_class(self.root, "typing", self.touch && focused);
		}
		if let Some(center) = self.reveal_due.filter(|_| self.metrics.is_some()) {
			let head = self.sels.primary().head;
			self.reveal(ui, doc, head, center);
			// The caret is laid out only now: the host's facts (`Ln 212,
			// Col 9`) follow.
			let id = self.id;
			ui.after(0.0, move |app: &mut A| app.selection_changed(id));
		} else if relayout || self.stale {
			self.layout(ui, doc);
		}
		self.step_wheel(ui, doc, now);
		self.step_glide(ui, doc, now);
		self.step_flick(ui, doc, now);
		self.want_highlight(doc);
		self.blink(ui, now);
		self.step_caret(ui, now);
		if self.bar_until > 0.0 && now >= self.bar_until && !rail::held(ui, self.bar_el) {
			self.bar_until = 0.0;
			ui.remove_class(self.bar_el, "on");
		}
		if self.bar_until > now {
			ui.wake_at(self.bar_until);
		}
		if self.a11y_due > 0.0 && now >= self.a11y_due {
			self.a11y_due = 0.0;
			self.publish_text(ui, doc);
		} else if self.a11y_due > now {
			ui.wake_at(self.a11y_due);
		}
		self.settle_primary(ui, doc, now);
		let faded = self.find.tick(ui, now);
		if self.find.pull() || faded {
			self.sync_marks(ui, doc);
			if faded {
				self.layout(ui, doc);
			}
		}
		self.step_occur(ui, doc, now);
		self.report_caret(ui);
		work::drive(ui);
		false
	}

	/// Makes a focused view's selected text the primary selection
	/// ([`edit::primary`]) once its selections settle, [`PRIMARY_MS`] after
	/// their last change from any path (keys, pointer, find, edits): a held
	/// ⇧-arrow over a huge selection copies nothing until it stops, then at
	/// most [`limits::PRIMARY_BYTES`]. Carets leave the primary selection
	/// as it was.
	fn settle_primary<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, now: f64) {
		if self.sels != self.primary_seen {
			self.primary_seen.clone_from(&self.sels);
			self.primary_due = now + PRIMARY_MS;
		}
		if self.primary_due > now {
			ui.wake_at(self.primary_due);
		} else if self.primary_due > 0.0 {
			self.primary_due = 0.0;
			if self.focused(ui)
				&& let Some(text) = edit::primary(&doc.text, &self.sels)
			{
				ui.set_primary_selection(text);
			}
		}
	}

	/// The highlighter of the text shown and the line its line 0 is.
	fn tracker_mut<'a>(&'a mut self, doc: &'a mut Document) -> Option<(&'a mut Tracker, usize)> {
		match self.highlight_source(doc) {
			(HighlightSource::Document, base) => doc.highlight().map(|t| (t, base)),
			(HighlightSource::Own, base) => self.tracker.as_mut().map(|t| (t, base)),
			(HighlightSource::None, _) => None,
		}
	}

	/// Pulls highlighting results; true when shown rows changed.
	fn pull_highlight(&mut self, doc: &mut Document) -> bool {
		if self.moving {
			return false;
		}
		let Some((changed, base)) = self
			.tracker_mut(doc)
			.and_then(|(t, base)| Some((t.sync()?, base)))
		else {
			return false;
		};
		let changed = changed.start + base..changed.end + base;
		let pair = self.pair.get_mut();
		if pair
			.as_ref()
			.is_some_and(|c| c.lines.start < changed.end && changed.start < c.lines.end)
		{
			*pair = None;
		}
		let mut any = false;
		for row in &mut self.frame.borrow_mut().rows {
			if changed.contains(&row.line) {
				row.line = usize::MAX;
				any = true;
			}
		}
		any
	}

	/// Tells the highlighter which lines are shown.
	fn want_highlight(&mut self, doc: &mut Document) {
		let (first, last) = {
			let frame = self.frame.borrow();
			(frame.rows.first().map(|r| r.line), frame.rows.last().map(|r| r.line))
		};
		let (Some(first), Some(last)) = (first, last) else {
			return;
		};
		if first == usize::MAX || last == usize::MAX {
			return;
		}
		// The right edge's cell, plus the columns typing there scrolls in
		// before the next want. A char takes at least a cell (zero-width
		// ones aside, which the tracker's margin covers), so as many chars.
		let cols = self.metrics.filter(|_| !self.map.wraps()).map(|m| {
			let w = f64::from(m.w);
			let text_w = f64::from(self.size[0] - self.gutter_cols(doc) as f32 * m.w);
			((self.scroll_x + text_w) / w).ceil().max(0.0) as usize + MARGIN_COLS as usize
		});
		if let Some((t, base)) = self.tracker_mut(doc) {
			t.want(first.saturating_sub(base)..last.saturating_sub(base) + 1, cols);
		}
	}

	/// Starts measuring unmeasured lines on a worker (viewport outward:
	/// below the viewport first, then above).
	fn schedule_measure(&mut self, doc: &Document) {
		if !self.map.wraps() || self.pending.is_some() {
			return;
		}
		if self.measuring.is_some() && self.measured_at == doc.version {
			return;
		}
		let lines = self.map.lines();
		let from = self.anchor.line.max(lines.start);
		let next = self
			.map
			.next_unmeasured(from, lines.end)
			.or_else(|| self.map.next_unmeasured(lines.start, from));
		let Some(next) = next else {
			self.measuring = None;
			return;
		};
		let waker = self.waker.clone();
		let end = if next >= from { lines.end } else { from };
		let task = Measure {
			text: doc.text.snapshot(),
			lines: next..end,
			next,
			width: self.map.width(),
			tab: self.map.tab(),
			hang: self.map.hang(),
			mode: self.map.mode(),
		};
		self.measuring = Some(work::spawn(task, waker));
		self.measured_at = doc.version;
	}

	/// The document lines the frame's rows hold (in visual order, so by
	/// line).
	fn shown_lines(&self) -> Range<usize> {
		let frame = self.frame.borrow();
		let mut lines = frame
			.rows
			.iter()
			.map(|r| r.line)
			.filter(|&l| l != usize::MAX);
		let first = lines.next();
		first.map_or_default(|a| a..lines.next_back().unwrap_or(a) + 1)
	}

	/// Lines `lines` break into rows elsewhere now: their rows in the frame
	/// fill again (a reused row would keep the old breaks: its text, first
	/// column and indent).
	fn unfill(&self, lines: &[usize]) {
		if lines.is_empty() {
			return;
		}
		for row in &mut self.frame.borrow_mut().rows {
			if row.ghost.is_none() && lines.contains(&row.line) {
				row.line = usize::MAX;
			}
		}
	}

	/// Applies finished background measurements; true when rows changed.
	/// The frame's rows of a line whose rows moved fill again: they were cut
	/// where its rows broke before (stand-ins, or a guessed count).
	fn pull_measure(&mut self, doc: &Document) -> bool {
		if self.measuring.is_none() && self.long_rows.is_empty() {
			return false;
		}
		let mut changed = false;
		let shown = self.shown_lines();
		let mut reshaped: SmallVec<[usize; 4]> = SmallVec::new();
		if let Some(handle) = &self.measuring {
			// Results for an older version are dropped (lines moved).
			let current = self.measured_at == doc.version;
			let map = &mut self.map;
			let done = handle.drain(|(first, counts)| {
				if !current {
					return;
				}
				for (i, n) in counts.iter().enumerate() {
					let line = first + i;
					if map.needs_measure(line) && map.set_count(line, *n) != 0 {
						changed = true;
						if shown.contains(&line) {
							reshaped.push(line);
						}
					}
				}
			});
			if done || !current {
				self.measuring = None;
			}
		}
		// Row starts for an older version are dropped (the line changed or
		// moved); dropping the handle cancels the task.
		self.long_rows.retain(|run| run.version == doc.version);
		let mut i = 0;
		while i < self.long_rows.len() {
			let map = &mut self.map;
			let done = self.long_rows[i].handle.drain(|(line, starts)| {
				// New row starts reshape the line even when its count held.
				if map.set_rows(line, starts) {
					changed = true;
					if shown.contains(&line) {
						reshaped.push(line);
					}
				}
			});
			if done {
				self.long_rows.swap_remove(i);
			} else {
				i += 1;
			}
		}
		self.unfill(&reshaped);
		if changed {
			self.drop_travel();
			self.stale = true;
		}
		changed
	}

	/// Measures the cell at the font size and face (the computed
	/// `font-family`: the host's `--code-font`, else its `--tv-font`) and
	/// follows the box size; true when the layout must be redone.
	///
	/// An inline view fills its rows around the window's viewport, so it
	/// reads where it lies on a layout brought up to date here. A block
	/// view reads its own styles and box alone: the styles are resolved
	/// when a pending change may reach them, and the box is the last
	/// layout's (a newer one is followed as the frame makes it,
	/// [`Self::follow_box`]), so its tick forces no layout unless the cell
	/// is measured anew.
	fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, now: f64) -> bool {
		let mut changed = false;
		self.zoom = if self.layout == Layout::Inline {
			ui.current_zoom(self.root)
		} else {
			ui.resolve_pending_styles(self.probe);
			ui.node(self.root).style().computed.zoom()
		};
		let px = f32::from(self.font) * self.zoom;
		let face = ui.node(self.probe).style().computed.get(P::FontFamily);
		let refaced = self.face.as_ref() != Some(face);
		let resized = self.metrics.is_none_or(|m| m.font != px);
		if refaced || resized {
			let h = (px * self.line_height).round();
			if resized {
				// Both are multiplied by the zoom: the row is `h` window px.
				ui.style(self.root)
					.var("--ed-fs", Length::Px(f32::from(self.font)))
					.var("--ed-lh", Length::Px(h / self.zoom));
			}
			// The probe as the face and the size now lay it out.
			ui.flush();
			let advance = ui.box_size(self.probe).w / PROBE as f32;
			if advance <= 0.0 {
				return false;
			}
			// Adjusted in CSS px, so a zoomed view is the same grid scaled,
			// on whole device pixels.
			let w = self
				.cell_width
				.apply(advance / self.zoom, ui.scale * self.zoom)
				* self.zoom;
			let face = ui.node(self.probe).style().computed.get(P::FontFamily);
			self.face = Some(face.clone());
			self.metrics = Some(Metrics { font: px, w, h, advance });
			{
				let mut frame = self.frame.borrow_mut();
				frame.metrics = self.metrics;
				frame.invalidate();
			}
			// A pinch keeps the row under the fingers where it was.
			if let Some((line, sub, y)) = self.zoom_anchor.take() {
				let row = self.map.row_of(line) + u64::from(sub);
				self.set_offset((row as f64).mul_add(f64::from(h), -f64::from(y)));
			}
			changed = true;
		}
		// A block follows its CSS box; an inline editor sets its own height
		// from the wrapped rows. Reading it back after CSS/zoom rounding
		// would leave the inline editor relaying out on every tick.
		let gfx::Size { w, h } = ui.box_size(self.text_el);
		let size = [
			w,
			if self.layout == Layout::Inline {
				self.size[1]
			} else {
				h
			},
		];
		// A block view the last layout gave no box was hidden then (another
		// mode, another tab): it keeps the size it had, and the layout that
		// shows it is followed as it is made.
		let hidden = self.layout == Layout::Block && (w <= 0.0 || h <= 0.0);
		if size != self.size && !hidden {
			let wrapping = self.map.wraps();
			match self.pending {
				_ if !wrapping || self.size == [0.0, 0.0] => {
					self.size = size;
					self.pending = None;
					changed = true;
				},
				// The width the rows wrap at holds (only the height moved, or
				// a new width went back): nothing is left to wait for. Left
				// pending, the box would match the size and never settle it,
				// and measurement would wait on it for good.
				_ if size[0] == self.size[0] => {
					self.size = size;
					self.pending = None;
					changed = true;
				},
				Some((s, since)) if s == size && now - since >= SETTLE_MS && !self.moving => {
					self.size = size;
					self.pending = None;
					changed = true;
				},
				Some((s, _)) if s == size => ui.wake_at(now + SETTLE_MS),
				_ => {
					self.pending = Some((size, now));
					// Height changes apply at once; the width waits.
					if size[1] != self.size[1] {
						self.size[1] = size[1];
						changed = true;
					}
					ui.wake_at(now + SETTLE_MS);
				},
			}
		}
		if changed {
			self.drop_travel();
			self.apply_wrap(doc);
		}
		changed
	}

	/// Follows the box this frame's layout gave a block view (its size
	/// observer), as its tick did on a layout it forced: re-wraps and
	/// refills the rows before the frame draws them, and asks for a frame
	/// so the tick carries on from there (measurement, highlighting).
	///
	/// A hidden view (no box) keeps what it had, as one that is not ticked
	/// does. A view not ticked yet has nothing to follow with: its first
	/// tick reads this layout. One waiting to reveal a place, or behind on
	/// its text, leaves the box to its next tick, which a frame is asked
	/// for.
	fn follow_box<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let gfx::Size { w, h } = ui.box_size(self.text_el);
		if !self.waker_set || w <= 0.0 || h <= 0.0 {
			return;
		}
		let now = ui.now;
		if self.seen != Some(doc.version) || self.reveal_due.is_some() {
			ui.wake_at(now);
			return;
		}
		if self.fit(ui, doc, now) {
			self.layout(ui, doc);
			ui.wake_at(now);
		}
	}

	/// Rebuilds the frame's rows for the current anchor (reusing rows that
	/// stay), then the marks and the scrollbar.
	pub fn layout<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.catch_up(doc);
		let Some(m) = self.metrics else {
			return;
		};
		let _span = tracing::trace_span!("code_layout", rows = self.map.rows()).entered();
		self.stale = false;
		let h = f64::from(m.h);
		// Lines measured here whose rows the frame holds (filled while their
		// count was a guess).
		let held = self.shown_lines();
		let mut reshaped: SmallVec<[usize; 4]> = SmallVec::new();
		if self.layout == Layout::Inline {
			// As tall as its rows; never scrolls vertically. Every line is
			// measured first: the height counts wrapped rows.
			if self.map.wraps() {
				for line in self.map.lines() {
					if self.map.measure(&doc.text, line) != 0 && held.contains(&line) {
						reshaped.push(line);
					}
				}
			}
			self.anchor = Anchor { line: self.map.lines().start, sub: 0, px: 0.0 };
			self.size[1] = (self.map.rows() as f64 * h) as f32;
			if self.size[1] != self.height {
				self.height = self.size[1];
				ui.style(self.root).set(P::Height, self.size[1] / self.zoom);
			}
		}
		// Measure what shows (wrap), then settle the anchor's row.
		let view_rows = (f64::from(self.size[1]) / h).ceil() as u64 + 1;
		if self.map.wraps() {
			let mut row = self.anchor_row();
			let end = row + view_rows + limits::OVERSCAN as u64;
			while row < end.min(self.map.rows()) {
				let (line, _) = self.map.line_of(row);
				if self.map.measure(&doc.text, line) != 0 && held.contains(&line) {
					reshaped.push(line);
				}
				row = self.map.row_of(line) + u64::from(self.map.line_rows(line));
			}
		}
		self.unfill(&reshaped);
		let offset = self.offset().min(self.max_offset());
		self.set_offset(offset);
		self.scroll_x = self.scroll_x.clamp(0.0, self.max_x(doc));
		let top_row = self.anchor_row();
		let shown = match self.layout {
			Layout::Block => top_row..top_row + view_rows,
			Layout::Inline => self.inline_band(ui, h),
		};
		let first = shown.start.saturating_sub(limits::OVERSCAN as u64);
		let last = (shown.end + limits::OVERSCAN as u64).min(self.map.rows());
		self.want_long_rows(doc, first..last);
		self.fill_rows(doc, first, last);
		self.filled = first..last;
		let gutter = self.gutter_cols(doc);
		{
			let mut frame = self.frame.borrow_mut();
			frame.first = first;
			frame.top = (first as f64 - top_row as f64).mul_add(h, -f64::from(self.anchor.px));
			let scale = ui.scale.max(1.0);
			frame.scroll_x = ((self.scroll_x * f64::from(scale)).round() / f64::from(scale)) as f32;
			frame.tab = self.map.tab();
			frame.gutter = gutter;
			frame.number_offset = self.number_offset();
			frame.unit = match doc.meta.indent {
				Indent::Tabs => self.map.tab(),
				Indent::Spaces(n) => u32::from(n.max(1)),
			};
		}
		self.guides(doc);
		self.fold_marks(doc);
		let span = {
			let frame = self.frame.borrow();
			let first = frame
				.rows
				.iter()
				.find(|r| r.line != usize::MAX)
				.map(|r| r.line);
			let last = frame
				.rows
				.iter()
				.rev()
				.find(|r| r.line != usize::MAX)
				.map(|r| r.line);
			first
				.zip(last)
				.map(|(a, b)| doc.text.line_to_byte(a)..doc.text.line_range(b).end)
		};
		if let Some(span) = span {
			self.find.scan(&doc.text, span.clone());
			self.scan_occur(ui, doc, span);
		}
		self.frame.borrow_mut().marks_fade = self.find.fade();
		self.marks(doc);
		self.sync_bar(ui, doc);
		if self.peek.is_some() {
			self.place_peek(ui, doc);
		}
		if self.hover.is_some() {
			self.place_hover(ui, doc);
		}
		if self.hunk_bar.is_some() {
			self.place_hunk_bar(ui);
		}
		if !self.diags.list.is_empty() || self.diags.note.is_some() {
			self.sync_note(ui, doc);
		}
		ui.mark_paint(self.text_el);
	}

	/// An inline view's visual rows its clip viewport shows (empty at the
	/// edge it is past when off screen), rows of `h` px; every row when
	/// it has no more than the overscan (they all fill wherever it is, so
	/// its place need not be laid out).
	fn inline_band<A: 'static>(&self, ui: &Ui<A>, h: f64) -> Range<u64> {
		let rows = self.map.rows();
		if rows <= limits::OVERSCAN as u64 {
			return 0..rows;
		}
		let [top, bottom] = ui.visible_part(self.text_el).unwrap_or_default();
		let end = rows as f64 * h;
		let top = f64::from(top).min(end);
		let bottom = f64::from(bottom).clamp(top, end);
		(top / h).floor() as u64..((bottom / h).ceil() as u64).min(rows)
	}

	/// The page around an inline view scrolled: refills its rows when the
	/// window's viewport left the ones it holds. [`CodeView::tick`] checks
	/// too; a host calling this from its scroll container's `Scroll` keeps
	/// long views filled in the frame the page moved.
	pub fn page_scrolled<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if self.layout == Layout::Inline && self.band_moved(ui) {
			self.layout(ui, doc);
		}
	}

	/// Whether an inline view's viewport band came within half the
	/// overscan of the rows it holds (the page scrolled): time to refill.
	fn band_moved<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let Some(m) = self.metrics else {
			return false;
		};
		if self.filled == (0..self.map.rows()) {
			return false;
		}
		let band = self.inline_band(ui, f64::from(m.h));
		let margin = limits::OVERSCAN as u64 / 2;
		(self.filled.start > 0 && band.start < self.filled.start + margin)
			|| (self.filled.end < self.map.rows() && band.end + margin > self.filled.end)
	}

	/// Wants the row starts of the long lines in visual rows `rows` (the
	/// rows the frame fills), keeping every one of them. Lines elsewhere
	/// only need their counts (an inline view counts its whole range) and
	/// keep stand-in rows, so a view of many long lines never evicts row
	/// starts it shows only to measure them again.
	fn want_long_rows(&mut self, doc: &Document, rows: Range<u64>) {
		if !self.map.wraps() {
			return;
		}
		let mut long: SmallVec<[usize; 8]> = SmallVec::new();
		let mut row = rows.start;
		while row < rows.end {
			let (line, _) = self.map.line_of(row);
			if doc.text.line_range(line).len() > limits::WRAP_SYNC_BYTES {
				long.push(line);
			}
			row = self.map.row_of(line) + u64::from(self.map.line_rows(line));
		}
		self.map.keep_rows(long.len());
		for line in long {
			self.long_line_rows(doc, line);
		}
	}

	/// Starts measuring long wrapped line `line`'s row starts on a worker,
	/// unless they are kept (they become the last evicted) or already being
	/// measured for this version.
	fn long_line_rows(&mut self, doc: &Document, line: usize) {
		if self.map.touch_rows(line)
			|| self
				.long_rows
				.iter()
				.any(|run| run.line == line && run.version == doc.version)
		{
			return;
		}
		let waker = self.waker.clone();
		let task = LongRows {
			text: doc.text.snapshot(),
			line,
			width: self.map.width(),
			tab: self.map.tab(),
			hang: self.map.hang(),
			mode: self.map.mode(),
		};
		self.long_rows.push(LongRowsRun {
			line,
			version: doc.version,
			handle: work::spawn(task, waker),
		});
	}

	/// Puts visual rows `first..last` in the frame, reusing rows that were
	/// there (same line and row, not re-marked) and filling the rest from
	/// the document into recycled buffers.
	fn fill_rows(&mut self, doc: &Document, first: u64, last: u64) {
		let _span = tracing::trace_span!("fill_rows", rows = last.saturating_sub(first)).entered();
		let frame = Rc::clone(&self.frame);
		let mut frame = frame.borrow_mut();
		let mut old = std::mem::take(&mut self.spare);
		std::mem::swap(&mut old, &mut frame.rows);
		// Pair each wanted row with an old one (both in visual order; old
		// rows re-marked by an edit carry `usize::MAX` and never pair).
		self.sources.clear();
		self.used.clear();
		self.used.resize(old.len(), false);
		let mut j = 0;
		let mut row = first;
		// Rows in visual order: a line's phantom rows, then its text rows.
		let key = |r: &Row| (r.line, u32::from(r.ghost.is_none()), r.ghost.unwrap_or(r.sub));
		while row < last {
			let want = match self.map.slot(row) {
				Slot::Text(line, sub) => (line, 1, sub),
				Slot::Phantom(line, k) => (line, 0, k),
			};
			while j < old.len() && (old[j].line == usize::MAX || key(&old[j]) < want) {
				j += 1;
			}
			let hit = j < old.len() && old[j].line != usize::MAX && key(&old[j]) == want;
			if hit {
				self.used[j] = true;
			}
			self.sources.push(if hit { j as u32 } else { u32::MAX });
			row += 1;
		}
		// Old rows not reused go to the pool, buffers and all.
		for (k, row) in old.iter_mut().enumerate() {
			if !self.used[k] {
				let mut r = std::mem::take(row);
				r.line = usize::MAX;
				self.pool.push(r);
			}
		}
		for (i, row) in (first..first + self.sources.len() as u64).enumerate() {
			let src = self.sources[i];
			let slot = self.map.slot(row);
			let mut r = if src == u32::MAX {
				self.pool.pop().unwrap_or_else(Row::sized)
			} else {
				std::mem::take(&mut old[src as usize])
			};
			if src == u32::MAX {
				match slot {
					Slot::Text(line, sub) => self.fill_row(doc, &mut r, line, sub, frame.metrics),
					Slot::Phantom(line, k) => self.fill_ghost(&mut r, line, k),
				}
			}
			frame.rows.push(r);
		}
		old.clear();
		self.spare = old;
	}

	/// Fills `row` with phantom row `k` above `line`: base line `k` of the
	/// hunk shown there, cut at [`limits::GIT_PHANTOM_BYTES`].
	fn fill_ghost(&self, row: &mut Row, line: usize, k: u32) {
		row.clear();
		row.line = line;
		row.sub = 0;
		row.ghost = Some(k);
		row.byte0 = 0;
		row.col0 = 0;
		row.x0 = 0;
		// The hunk bar's room: blank.
		let room = self.room_rows(line);
		if k < room {
			row.dirty = true;
			return;
		}
		let k = k - room;
		let old =
			git::above(self.git.hunks(), line).map(|i| self.git.hunks()[i].old.start + k as usize);
		if let (Some(base), Some(old)) = (self.git.base(), old)
			&& old < base.len_lines()
		{
			let range = base.line_range(old);
			let mut end = range.start + range.len().min(limits::GIT_PHANTOM_BYTES);
			while !base.is_char_boundary(end) {
				end -= 1;
			}
			row.text.extend(base.chunks_in(range.start..end));
		}
		row.trailing = row.text.len() as u32;
		row.dirty = true;
	}

	/// Fills `row` with visual row `sub` of `line`.
	fn fill_row(
		&mut self,
		doc: &Document,
		row: &mut Row,
		line: usize,
		sub: u32,
		metrics: Option<Metrics>,
	) {
		row.clear();
		row.line = line;
		row.sub = sub;
		let text = &doc.text;
		let range = text.line_range(line);
		let len = range.len();
		// The row's byte range and first column. A wrapped line's row starts
		// come from the map, which wraps a line once for all its rows.
		let start = if self.map.wraps() && self.map.line_rows(line) > 1 {
			let (s, n) = self.map.row(text, line, sub);
			row.text
				.extend(text.chunks_in(range.start + s.byte as usize..range.start + n));
			s
		} else if len > limits::COLUMN_INDEX_BYTES {
			// A window of a long line around the horizontal scroll.
			let w = f64::from(metrics.map_or(7.0, |m| m.w));
			let from_col = (self.scroll_x / w).floor() - 256.0;
			let to_col = from_col + f64::from(self.size[0]) / w + 512.0;
			let a = self.map.hit(text, self.map.row_of(line), from_col.max(0.0)) - range.start;
			let b = self.map.hit(text, self.map.row_of(line), to_col) - range.start;
			let col = self.map.col(text, line, a);
			row.text
				.extend(text.chunks_in(range.start + a..range.start + b));
			row.window = true;
			RowStart { byte: a as u32, col, indent: col }
		} else {
			row.text.extend(text.chunks_in(range.clone()));
			RowStart { byte: 0, col: 0, indent: 0 }
		};
		row.byte0 = start.byte as usize;
		row.col0 = start.col;
		row.x0 = start.indent;
		// Token spans in the row, clamped (an edited line keeps its old spans
		// until re-lexed).
		let (lo, hi) = (row.byte0 as u32, (row.byte0 + row.text.len()) as u32);
		if let Some((spans, _)) = self.spans(doc, line) {
			for (token, r) in spans {
				let (a, b) = (r.start.max(lo), r.end.min(hi).min(len as u32));
				if a < b {
					row.spans.push((token_ink(*token), a - lo, b - lo));
				}
			}
		}
		// Trailing whitespace (shown when selected).
		row.trailing = row.text.len() as u32;
		if row.byte0 + row.text.len() == len {
			let trimmed = row.text.trim_end_matches([' ', '\t']).len();
			row.trailing = trimmed as u32;
		}
		row.lossy = doc.meta.lossy && row.text.contains('\u{fffd}');
		// IME composition at the primary caret.
		if let Some((pre, _)) = &self.preedit {
			let head = self.sels.primary().head;
			let line_start = range.start;
			if text.byte_to_line(head) == line
				&& head >= line_start + row.byte0
				&& head <= line_start + row.byte0 + row.text.len()
			{
				let at = head - line_start - row.byte0;
				row.text.insert_str(at, pre);
				for span in &mut row.spans {
					if span.1 >= at as u32 {
						span.1 += pre.len() as u32;
					}
					if span.2 > at as u32 {
						span.2 += pre.len() as u32;
					}
				}
				row.trailing += pre.len() as u32;
				row.preedit = Some((at as u32, (at + pre.len()) as u32));
			}
		}
		row.dirty = true;
	}

	/// Indent guides for the rows (blank lines take the smaller indentation
	/// of their neighbors).
	fn guides(&self, doc: &Document) {
		// An inline view (a Markdown code block) is a snippet in a card: no
		// guides (an indented code block would show its indent as one).
		if self.layout == Layout::Inline {
			for row in &mut self.frame.borrow_mut().rows {
				row.guides = 0;
			}
			return;
		}
		fn indent(chars: impl Iterator<Item = char>, tab: u32, unit: u32) -> Option<u16> {
			let mut col = 0u32;
			for c in chars {
				match c {
					' ' => col += 1,
					'\t' => col += tab - col % tab,
					'\n' | '\r' => return None,
					_ => return Some((col / unit) as u16),
				}
				if col > 4096 {
					break;
				}
			}
			None
		}

		let unit = self.frame.borrow().unit.max(1);
		let tab = self.map.tab();
		let text = &doc.text;
		// Rows advance in document order; all probes fit in [line - 64, line +
		// 63]. Keep that entire window, including blank results, without
		// allocating.
		let mut levels = [None; 128];
		let mut level = |line: usize, row: Option<&Row>| -> Option<u16> {
			let slot = &mut levels[line % 128];
			if let Some((cached_line, value)) = *slot
				&& cached_line == line
			{
				return value;
			}
			let value = row
				.filter(|row| row.byte0 == 0 && !row.window && row.preedit.is_none())
				.and_then(|row| indent(row.text.chars(), tab, unit))
				.or_else(|| {
					let range = text.line_range(line);
					indent(text.chars_at(range.start), tab, unit)
				});
			*slot = Some((line, value));
			value
		};
		let last = text.len_lines();
		let mut frame = self.frame.borrow_mut();
		let mut cache: Option<(usize, u16)> = None;
		for row in &mut frame.rows {
			if row.line == usize::MAX || row.ghost.is_some() {
				continue;
			}
			let lv = match cache {
				Some((l, v)) if l == row.line => v,
				_ => {
					let v = level(row.line, Some(row)).unwrap_or_else(|| {
						let above = (row.line.saturating_sub(64)..row.line)
							.rev()
							.find_map(|line| level(line, None))
							.unwrap_or(0);
						let below = (row.line + 1..(row.line + 64).min(last))
							.find_map(|line| level(line, None))
							.unwrap_or(0);
						above.min(below)
					});
					cache = Some((row.line, v));
					v
				},
			};
			row.guides = lv;
		}
	}

	/// The display column of byte `byte` (document offset) in frame row
	/// `row`, when the row holds it.
	fn col_in_row(row: &Row, line_start: usize, byte: usize, tab: u32) -> Option<u32> {
		let local = byte.checked_sub(line_start + row.byte0)?;
		let pre =
			row.preedit
				.map_or_default(|(a, b)| if local as u32 > a { b - a } else { 0 }) as usize;
		let end = row.text.len() - row.preedit.map_or_default(|(a, b)| (b - a) as usize);
		if local > end {
			return None;
		}
		let local = local + pre;
		let mut col = row.col0;
		for (at, cluster) in Clusters::from(&row.text, 0) {
			if at >= local {
				break;
			}
			col += advance(cluster, col, tab);
		}
		Some(col - row.col0 + row.x0)
	}

	/// Selections, carets, current lines, find marks, the selection's
	/// occurrences, bracket boxes, the ⌘-hovered link and the drop caret
	/// for the rows.
	fn marks(&self, doc: &Document) {
		let text = &doc.text;
		let tab = self.map.tab();
		let mut frame = self.frame.borrow_mut();
		let focused = self.focused;
		let first = frame.first;
		let visible = self.find.visible();
		let current_hit = self.find.current();
		let occur = self.occur.visible();
		let own = self.sels.primary().range();
		let any_selected = self.sels.iter().any(|s| !s.is_empty());
		let hunks = self.git.hunks();
		let inline = self.inline_shown();
		let drop_at = match self.drag.as_ref().map(|d| d.mode) {
			Some(DragMode::Move(at)) => at,
			_ => None,
		};
		let Frame { rows, carets, current, lines, brackets, link, drop, .. } = &mut *frame;
		carets.clear();
		current.clear();
		lines.clear();
		brackets.clear();
		link.clear();
		*drop = None;
		let primary = self.sels.primary_index();
		// Word marks (byte ranges of a line) as display columns of a row.
		let word_cols = |row: &mut Row, line_start: usize, marks: Option<&git::Marks>| {
			row.words.clear();
			let len = row.text.len() - row.preedit.map_or_default(|(a, b)| (b - a) as usize);
			for r in marks.into_iter().flatten() {
				let (a, b) = ((r.start as usize).max(row.byte0), (r.end as usize).min(row.byte0 + len));
				if a >= b {
					continue;
				}
				let ca = Self::col_in_row(row, line_start, line_start + a, tab).unwrap_or(row.x0);
				let cb = Self::col_in_row(row, line_start, line_start + b, tab).unwrap_or(ca);
				if ca < cb {
					row.words.push((ca, cb));
				}
			}
		};
		for (i, row) in rows.iter_mut().enumerate() {
			row.sel.clear();
			row.marks.clear();
			row.occur.clear();
			row.diags.clear();
			if row.line == usize::MAX {
				continue;
			}
			// Phantom rows hold no text: no carets, selections or finds.
			if let Some(k) = row.ghost {
				let room = self.room_rows(row.line);
				if k < room {
					continue;
				}
				let k = k - room;
				row.git = paint::GIT_PHANTOM;
				row.tint = paint::TINT_DEL;
				let marks = git::above(hunks, row.line)
					.and_then(|h| self.git.words(h))
					.and_then(|w| w.old.get(k as usize));
				word_cols(row, 0, marks);
				continue;
			}
			let at = git::find(hunks, row.line);
			let h = at.map(|i| &hunks[i]);
			row.git = match h.map(|h| h.kind) {
				Some(git::Kind::Deleted)
					if row.sub == 0 && !(inline && h.is_some_and(|h| self.expanded(h))) =>
				{
					paint::GIT_DEL
				},
				Some(git::Kind::Deleted) | None => 0,
				Some(git::Kind::Added) => paint::GIT_ADD,
				Some(git::Kind::Modified) => paint::GIT_MOD,
			};
			row.tint = match h.map(|h| h.kind) {
				Some(git::Kind::Added) if inline => paint::TINT_ADD,
				Some(git::Kind::Modified) if inline => paint::TINT_MOD,
				_ => 0,
			};
			let range = text.line_range(row.line);
			let line_start = range.start;
			let line_end = range.end;
			let marks = match (at, h) {
				(Some(i), Some(h)) if inline && h.kind == git::Kind::Modified => self
					.git
					.words(i)
					.and_then(|w| w.new.get(row.line - h.new.start)),
				_ => None,
			};
			word_cols(row, line_start, marks);
			let row_start = line_start + row.byte0;
			let text_len = row.text.len() - row.preedit.map_or_default(|(a, b)| (b - a) as usize);
			let row_end = row_start + text_len;
			let at_end = row_end == line_end;
			let vis_row = first + i as u64;
			for (k, sel) in self.sels.iter().enumerate() {
				let r = sel.range();
				if !sel.is_empty() && r.start <= row_end && r.end > row_start {
					let a =
						Self::col_in_row(row, line_start, r.start.max(row_start), tab).unwrap_or(row.x0);
					let b = Self::col_in_row(row, line_start, r.end.min(row_end), tab).unwrap_or(a);
					let eol = at_end && r.end > line_end;
					if a < b || eol {
						row.sel.push((a, b, eol));
					}
				}
				// A caret at a wrapped row's break belongs to the next row.
				// An inline view (a Markdown code block) shows none
				// unless it has focus: the document's caret is elsewhere.
				let head = sel.head;
				let on_row = (focused || self.layout != Layout::Inline)
					&& head >= row_start
					&& (head < row_end || (head == row_end && at_end));
				if on_row && let Some(col) = Self::col_in_row(row, line_start, head, tab) {
					let col = if k == primary {
						col + self.preedit_caret(row)
					} else {
						col
					};
					let caret = Caret { row: vis_row, col };
					if k == primary {
						carets.insert(0, caret);
					} else {
						carets.push(caret);
					}
					if !current.contains(&row.line) {
						current.push(row.line);
					}
					if focused && !any_selected {
						lines.push(vis_row);
					}
				}
			}
			if let Some(r) = &self.link
				&& r.start < row_end
				&& r.end > row_start
			{
				let a =
					Self::col_in_row(row, line_start, r.start.max(row_start), tab).unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, r.end.min(row_end), tab).unwrap_or(a);
				if a < b {
					link.push((vis_row, a, b));
				}
			}
			if let Some(at) = drop_at
				&& at >= row_start
				&& (at < row_end || (at == row_end && at_end))
				&& let Some(col) = Self::col_in_row(row, line_start, at, tab)
			{
				*drop = Some(Caret { row: vis_row, col });
			}
			// Continuation rows of a current line are current too.
			if focused && !any_selected && current.contains(&row.line) && !lines.contains(&vis_row) {
				lines.push(vis_row);
			}
			for d in &self.diags.list {
				// An empty range marks one character (or the line end).
				let end = d.range.end.max(d.range.start + 1);
				if end <= row_start || d.range.start > row_end || (d.range.start == row_end && !at_end)
				{
					continue;
				}
				let a = Self::col_in_row(row, line_start, d.range.start.max(row_start), tab)
					.unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, end.min(row_end), tab).unwrap_or(a);
				row.diags.push((a, b.max(a + 1), d.severity.code()));
			}
			// A mark's display columns on the row, when it shows there.
			let cols = |row: &Row, m: &Range<usize>| {
				if m.end < row_start || m.start > row_end {
					return None;
				}
				let a =
					Self::col_in_row(row, line_start, m.start.max(row_start), tab).unwrap_or(row.x0);
				let b = Self::col_in_row(row, line_start, m.end.min(row_end), tab).unwrap_or(a);
				(a < b).then_some((a, b))
			};
			for m in visible {
				if let Some((a, b)) = cols(row, m) {
					row.marks.push((a, b, current_hit.as_ref() == Some(m)));
				}
			}
			for m in occur {
				if *m != own
					&& let Some(span) = cols(row, m)
				{
					row.occur.push(span);
				}
			}
		}
		// The bracket pair at or around a lone caret.
		if self.sels.len() == 1
			&& !any_selected
			&& doc.meta.tier().brackets()
			&& let Some((a, b)) = self.caret_pair(doc, self.sels.primary().head)
		{
			for at in [a, b] {
				let line = text.byte_to_line(at);
				let line_start = text.line_to_byte(line);
				for (i, row) in rows.iter().enumerate() {
					if row.line == line
						&& let Some(col) = Self::col_in_row(row, line_start, at, tab)
						&& at < line_start + row.byte0 + row.text.len()
					{
						brackets.push((first + i as u64, col, 1));
						break;
					}
				}
			}
		}
		frame.focused = focused;
	}

	/// The bracket pair a lone caret at `at` shows ([`select::caret_pair`]),
	/// scanned once per text version and caret.
	fn caret_pair(&self, doc: &Document, at: usize) -> Option<(usize, usize)> {
		if let Some(c) = &*self.pair.borrow()
			&& c.version == doc.version
			&& c.at == at
		{
			return c.pair;
		}
		let text = &doc.text;
		let quoted = |at: usize| self.quoted(doc, at);
		let pair = select::caret_pair(text, at, &quoted, BRACKET_SCAN);
		let lines = text.byte_to_line(at.saturating_sub(BRACKET_SCAN))
			..text.byte_to_line((at + BRACKET_SCAN).min(text.len())) + 1;
		*self.pair.borrow_mut() = Some(PairCache { version: doc.version, at, lines, pair });
		pair
	}

	/// Display columns of the composition before its caret (the IME's own
	/// caret sits inside the composition).
	fn preedit_caret(&self, row: &Row) -> u32 {
		let (Some((pre, cursor)), Some(_)) = (&self.preedit, row.preedit) else {
			return 0;
		};
		let upto = cursor.map_or(pre.len(), |(s, _)| s.min(pre.len()));
		let mut col = 0;
		let tab = self.map.tab();
		for (_, cluster) in Clusters::from(&pre[..upto], 0) {
			col += advance(cluster, col, tab);
		}
		col
	}

	/// Whether byte `at` sits in a string or comment token; cheap for the
	/// next byte of the same line ([`quote::Quotes`]).
	fn quoted(&self, doc: &Document, at: usize) -> bool {
		self
			.quotes
			.get(&doc.text, doc.version, at, |line| self.spans(doc, line).map(|(runs, _)| runs))
	}

	/// The string literal holding caret `at`, with its quotes and its
	/// contents: from the highlighting shown, else by scanning the line's
	/// quotes; within [`BRACKET_SCAN`] bytes of the line's start and of `at`.
	fn string_at(&self, doc: &Document, at: usize) -> Option<(Range<usize>, Range<usize>)> {
		let text = &doc.text;
		let line = text.byte_to_line(at);
		let start = text.line_to_byte(line);
		if at - start > BRACKET_SCAN {
			return None;
		}
		let end = text.line_range(line).end.min(at + BRACKET_SCAN);
		let s = text.text(start..text.floor_char(end));
		let (full, contents) = match self.spans(doc, line) {
			Some((runs, _)) => expand::literal_in_runs(runs, &s, at - start),
			None => expand::quoted_on_line(&s, at - start),
		}?;
		let doc_range = |r: Range<usize>| start + r.start..start + r.end;
		Some((doc_range(full), doc_range(contents)))
	}

	/// The bytes the view shows: the document, or an inline view's lines.
	pub(crate) fn whole(&self, doc: &Document) -> Range<usize> {
		if self.layout == Layout::Inline {
			let lines = self.map.lines();
			doc.text.line_to_byte(lines.start)..doc.text.line_range(lines.end - 1).end
		} else {
			0..doc.text.len()
		}
	}

	/// Expand selection (`shrink` false: every selection grows to the next
	/// larger enclosing range, [`expand`]) or shrink selection (back to the
	/// selections the last expand replaced).
	pub(crate) fn expand_selection<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		shrink: bool,
	) {
		let sels = if shrink {
			let Some(sels) = self.expansion.shrink(&self.sels, doc.version) else {
				return;
			};
			sels
		} else {
			let grown = {
				let quoted = |at: usize| self.quoted(doc, at);
				let string = |at: usize| self.string_at(doc, at);
				let scope = expand::Scope {
					text:   &doc.text,
					quoted: &quoted,
					string: &string,
					doc:    self.whole(doc),
					limit:  BRACKET_SCAN,
				};
				expand::expand(&scope, &self.sels)
			};
			self.expansion.expanded(&self.sels, &grown, doc.version);
			grown
		};
		self.set_selections(ui, doc, sels);
	}

	/// Sizes the rail's thumb (px), and re-marks it when what its marks
	/// depend on moved ([`MarksKey`]); a scroll frame only moves the thumb.
	fn sync_bar<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if self.layout == Layout::Inline {
			return;
		}
		let total = self.total();
		let view = f64::from(self.size[1]);
		ui.toggle_class(self.bar_el, "has", total > view);
		rail::set_view(ui, self.bar_el, view, total, self.offset());
		if self.marks_key != Some(self.marks_now(doc)) {
			self.sync_marks(ui, doc);
		}
	}

	/// What the rail's marks depend on now, besides the counts.
	fn marks_now(&self, doc: &Document) -> MarksKey {
		let line = doc
			.text
			.byte_to_line(self.sels.primary().head.min(doc.text.len()));
		MarksKey {
			version: doc.version,
			rows:    self.map.rows(),
			row_h:   self.row_h().to_bits(),
			change:  git::find(self.git.hunks(), line),
			current: self.find.current().map(|r| r.start),
		}
	}

	/// Marks the rail (px): the git changes as bands, the caret's lit; then
	/// the find matches, the current one lit, else the selection's counted
	/// occurrences, as points sampled evenly to [`TICKS`].
	fn sync_marks<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		if self.layout == Layout::Inline {
			return;
		}
		let key = self.marks_now(doc);
		let h = self.row_h();
		let hunks = self.git.hunks();
		let n = hunks.len();
		if self.change_labels.len() != n {
			self.change_labels.clear();
			self
				.change_labels
				.extend((1..=n).map(|k| Rc::from(format!("Change {k} of {n}"))));
		}
		self.jumps.clear();
		self.jumps.extend((0..n).map(Jump::Change));
		self
			.jumps
			.extend(self.find.tick_starts(TICKS).map(Jump::Found));
		if self.jumps.len() > n {
			// Sampling may skip the current match; it shows regardless.
			if let Some(c) = key.current
				&& !self.jumps[n..].contains(&Jump::Found(c))
			{
				self.jumps.push(Jump::Found(c));
			}
		} else {
			self
				.jumps
				.extend(self.occur.tick_starts(TICKS).map(Jump::Occurrence));
		}
		let (text, map, labels) = (&doc.text, &self.map, &self.change_labels);
		let y = |row: u64| row as f64 * h;
		let at = |b: usize| y(map.row_of(text.byte_to_line(b.min(text.len()))));
		let marks = self.jumps.iter().map(|&jump| match jump {
			Jump::Change(k) => {
				let hunk = &hunks[k];
				let top = map.row_of(hunk.new.start);
				// Through the last line's rows (a folded one: its header's
				// row); a deletion is the row it sits on.
				let end = if hunk.new.is_empty() {
					top + 1
				} else {
					let last = hunk.new.end - 1;
					let rows = if map.header_of(last).is_some() {
						1
					} else {
						map.line_rows(last)
					};
					map.row_of(last) + u64::from(rows)
				};
				let tone = match hunk.kind {
					git::Kind::Added => Tone::Added,
					git::Kind::Modified => Tone::Changed,
					git::Kind::Deleted => Tone::Deleted,
				};
				Mark::new(y(top), y(end.saturating_sub(top).max(1)), tone)
					.lit(key.change == Some(k))
					.label(Rc::clone(&labels[k]))
			},
			Jump::Found(b) => Mark::new(at(b), 0.0, Tone::Found).lit(key.current == Some(b)),
			Jump::Occurrence(b) => Mark::new(at(b), 0.0, Tone::Occurrence),
		});
		rail::set_marks(ui, self.bar_el, marks);
		self.marks_key = Some(key);
	}

	/// Glides where rail mark `i` points: a change takes the caret, centered
	/// with the goto flash as [`Self::step_change`] does; a find match or an
	/// occurrence is centered, the caret staying. True when the caret moved.
	pub(crate) fn jump<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, i: usize) -> bool {
		match self.jumps.get(i).copied() {
			Some(Jump::Change(k)) => self.goto_change(ui, doc, k),
			Some(Jump::Found(at) | Jump::Occurrence(at)) => {
				let from = self.offset();
				self.reveal(ui, doc, at, true);
				self.glide_from(ui, doc, from, at);
				false
			},
			None => false,
		}
	}

	/// Turns the jump that just centered byte `at` into a glide from offset
	/// `from`: the view goes back there and glides to `at`'s centered place
	/// on the document's smooth-scroll curve, finding it again every frame
	/// as rows on the way are measured. The goto flash the jump lit holds
	/// until the view lands. Reduce Motion, an inline view and a jump in
	/// place stay where the jump put them.
	fn glide_from<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, from: f64, at: usize) {
		let to = self.offset();
		if ui.reduced_motion || self.layout == Layout::Inline || (to - from).abs() < 1.0 {
			return;
		}
		let now = ui.now;
		self.glide_at = at;
		self.glide.start(from, to, now);
		if let Some(end) = self.glide.end()
			&& let Some((_, start)) = &mut self.frame.borrow_mut().flash
			&& *start == now
		{
			*start = end;
		}
		self.set_offset(from);
		self.layout(ui, doc);
		ui.wake_at(now);
	}

	/// The offset that centers byte `at`'s row (px, clamped), as a centered
	/// reveal scrolls.
	fn centered(&mut self, doc: &Document, at: usize) -> f64 {
		let h = self.row_h();
		let (_, row, _) = self.map.point(&doc.text, at.min(doc.text.len()));
		let view = f64::from(self.size[1]);
		(row as f64)
			.mul_add(h, -(view - h) * 0.5)
			.clamp(0.0, self.max_offset())
	}

	/// Stands the rail beside the text as a column, always shown (a file's
	/// view: its changes and matches in sight), or (`false`) lays it over
	/// the text, fading in while scrolling. The text's box is the view's.
	pub fn set_railed<A: 'static>(&self, ui: &mut Ui<A>, on: bool) {
		ui.toggle_class(self.root, "railed", on);
	}

	/// The primary caret's line, visual row and display column.
	pub(crate) fn caret_point(&mut self, doc: &Document) -> (usize, u64, u32) {
		self.map.point(&doc.text, self.sels.primary().head)
	}

	/// The top and bottom (viewport px) of the row holding byte `at`, when
	/// on screen.
	pub(crate) fn row_viewport<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		at: usize,
	) -> Option<(f32, f32)> {
		let m = self.metrics?;
		let (_, row, _) = self.map.point(&doc.text, at);
		let y = (row as f64).mul_add(f64::from(m.h), -self.offset());
		if y < -f64::from(m.h) || y > f64::from(self.size[1]) {
			return None;
		}
		let origin = ui.rect(self.text_el);
		Some((origin.y + y as f32, origin.y + y as f32 + m.h))
	}

	/// Shows the scrollbar for a moment.
	fn show_bar<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.bar_until = ui.now + BAR_HOLD_MS;
		ui.add_class(self.bar_el, "on");
	}

	/// Blinks the carets: solid right after a keystroke, then on the
	/// terminal's period while focused, switching or fading as the caret
	/// style says; steady under reduced motion or a style that does not
	/// blink.
	fn blink<A: 'static>(&self, ui: &mut Ui<A>, now: f64) {
		let live = self.focused && !ui.reduced_motion;
		let (hidden, wake) = crate::cursor::blink(self.cursor, live, self.epoch, now);
		let mut frame = self.frame.borrow_mut();
		if frame.blink != hidden {
			frame.blink = hidden;
			ui.mark_paint(self.text_el);
		}
		if let Some(at) = wake {
			ui.wake_at(at);
		}
	}

	/// A frame of the primary caret's glide and of its trails and pulses
	/// (focused, motion not reduced): feeds [`caret::Motion`] the caret's
	/// box as laid out, hands the painter the box it shows at mid-glide and
	/// the effects' shapes, and asks for the next frame while either goes
	/// on.
	fn step_caret<A: 'static>(&mut self, ui: &mut Ui<A>, now: f64) {
		/// Rows the caret may be from `travel_row` before it is re-based.
		const REBASE_ROWS: u64 = 4096;
		let Some(m) = self.metrics else {
			return;
		};
		let style = if self.focused && !ui.reduced_motion {
			self.cursor
		} else {
			self.cursor.still()
		};
		let animated = style.glide_ms > 0 || style.effects();
		let head = self.sels.primary().head;
		let mut frame = self.frame.borrow_mut();
		let primary = frame.carets.first().copied();
		if let Some(c) = primary {
			if c.row.abs_diff(self.travel_row) > REBASE_ROWS {
				let dy = (self.travel_row as f64 - c.row as f64) * f64::from(m.h);
				self.travel.shift(dy as f32);
				self.travel_row = c.row;
			}
			let y = (c.row as f64 - self.travel_row as f64) * f64::from(m.h);
			let cell = gfx::Rect::new(c.col as f32 * m.w, y as f32, m.w, m.h);
			let to = crate::cursor::shaped(self.cursor.shape, cell);
			// The box lands a layout after the selection moved: compare the
			// head when it does. A new box under the same head (font, wrap,
			// focus) is the caret measured anew.
			if self.travel.target() != Some(to) {
				let moved = self.travel_head.replace(head) != Some(head);
				if animated && moved {
					self.travel.moved(to, now);
				} else {
					self.travel.jump(to);
				}
			}
		} else {
			self.travel.hide();
		}
		let drew = frame.glide.is_some() || !frame.fx.is_empty();
		frame.glide = None;
		if let (Some(c), Some(to)) = (primary, self.travel.target())
			&& self.travel.gliding()
		{
			let at = self.travel.place(to, now, style.glide_ms);
			if at != to {
				frame.glide = Some((c, at));
			}
		}
		self.travel.effects(now, style, m.h, &mut frame.fx);
		frame.fx_row = self.travel_row;
		let draws = frame.glide.is_some() || !frame.fx.is_empty();
		if drew || draws {
			ui.mark_paint(self.text_el);
		}
		if self.travel.gliding() || draws {
			ui.wake_at(now);
		}
	}

	/// Reports the primary caret's rectangle for IME candidates: a focused
	/// view's only (no other view's is asked for), read off the last layout
	/// so no tick forces one for it.
	fn report_caret<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if !self.focused {
			return;
		}
		let rect = self.caret_viewport(ui);
		if rect != self.caret_rect {
			self.caret_rect = rect;
			if let Some(rect) = rect {
				ui.set_edit_caret(self.root, rect);
			}
		}
	}

	/// The primary caret in viewport px, when on screen.
	fn caret_viewport<A: 'static>(&self, ui: &Ui<A>) -> Option<gfx::Rect> {
		let m = self.metrics?;
		let frame = self.frame.borrow();
		let c = frame.carets.first()?;
		let origin = ui.rect_now(self.text_el);
		let y = (c.row as f64 - frame.first as f64).mul_add(f64::from(m.h), frame.top) as f32;
		let x = frame.gutter as f32 * m.w + c.col as f32 * m.w - frame.scroll_x;
		Some(gfx::Rect::new(origin.x + x, origin.y + y, 2.0, m.h))
	}

	/// Publishes the text window around the caret to assistive technology
	/// (the visible rows, capped at [`limits::A11Y_CHARS`]).
	fn publish_text<A: 'static>(&self, ui: &mut Ui<A>, doc: &Document) {
		let text = &doc.text;
		let frame = self.frame.borrow();
		let (Some(first), Some(last)) = (
			frame
				.rows
				.iter()
				.find(|r| r.line != usize::MAX)
				.map(|r| r.line),
			frame
				.rows
				.iter()
				.rev()
				.find(|r| r.line != usize::MAX)
				.map(|r| r.line),
		) else {
			return;
		};
		let start = text.line_to_byte(first);
		let mut end = text.line_range(last).end;
		let mut window = String::new();
		window.extend(text.chunks_in(start..end));
		if window.chars().count() > limits::A11Y_CHARS {
			let cut = window
				.char_indices()
				.nth(limits::A11Y_CHARS)
				.map_or(window.len(), |(i, _)| i);
			window.truncate(cut);
			end = start + cut;
		}
		let p = self.sels.primary();
		let clamp = |at: usize| at.clamp(start, end) - start;
		let m = self.metrics;
		let line_rects = m.map_or_default(|m| {
			let x = frame.gutter as f32 * m.w;
			let mut rects: Vec<gfx::Rect> = Vec::new();
			let mut next = first;
			for (i, r) in frame.rows.iter().enumerate() {
				if r.sub != 0 || r.line == usize::MAX || r.ghost.is_some() || r.line < next {
					continue;
				}
				let y = (i as f64).mul_add(f64::from(m.h), frame.top) as f32;
				// Lines a fold hides: zero-height lines under their header.
				let under = rects.last().map_or(y, |above| above.y + above.h);
				for _ in next..r.line {
					rects.push(gfx::Rect::new(x, under, self.size[0], 0.0));
				}
				rects.push(gfx::Rect::new(x, y, self.size[0], m.h));
				next = r.line + 1;
			}
			rects
		});
		ui.set_edit_text(self.root, stencil_ui::AccessibleText {
			text: window,
			start_line: first,
			selection: (clamp(p.anchor), clamp(p.head)),
			line_rects,
		});
	}

	/// Scrolls so byte `at` is visible with a margin of rows and columns;
	/// `center`: put its row mid-viewport. An inline view never scrolls
	/// vertically (its host's page does) but keeps the column in view.
	/// Either way it lays out at once, so an edit or a caret move shows this
	/// frame. Before the first layout it waits for it ([`CodeView::tick`]);
	/// every caller reveals the primary caret.
	pub fn reveal<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize, center: bool) {
		self.catch_up(doc);
		self.clear_wheel();
		// A caret revealed inside a fold unfolds it (find, go to line, git
		// changes).
		if self.unfold_hiding(doc.text.byte_to_line(at.min(doc.text.len()))) {
			self.sync_marks(ui, doc);
		}
		let Some(m) = self.metrics else {
			self.reveal_due = Some(center);
			return;
		};
		self.reveal_due = None;
		let (_, row, col) = self.map.point(&doc.text, at);
		if self.layout == Layout::Block {
			let h = f64::from(m.h);
			let y = row as f64 * h;
			let off = self.offset();
			let view = f64::from(self.size[1]);
			if center {
				let to = self.centered(doc, at);
				self.set_offset(to);
			} else {
				let margin = (MARGIN_ROWS * h).min((view - h) * 0.5).max(0.0);
				if y < off + margin {
					self.set_offset(y - margin);
				} else if y + h > off + view - margin {
					self.set_offset(y + h + margin - view);
				}
			}
		}
		if !self.map.wraps() {
			let x = f64::from(col as f32 * m.w);
			let text_w = f64::from(self.size[0] - self.gutter_cols(doc) as f32 * m.w);
			let margin = f64::from(MARGIN_COLS * m.w);
			if x < self.scroll_x + margin {
				self.scroll_x = (x - margin).max(0.0);
			} else if x > self.scroll_x + text_w - margin {
				self.scroll_x = x - text_w + margin;
			}
		}
		self.layout(ui, doc);
	}

	/// Where the view stands for the Rendered ↔ Source toggle (⌘E): the
	/// primary caret when its row is on screen, else the top visible line's
	/// start; with that row's top below the viewport's top (px, negative:
	/// above). Both views address text by source offset.
	pub fn source_anchor(&mut self, doc: &Document) -> (usize, f32) {
		self.catch_up(doc);
		let Some(m) = self.metrics else {
			return (doc.text.line_to_byte(self.anchor.line), 0.0);
		};
		let h = f64::from(m.h);
		let head = self.sels.primary().head;
		let (_, row, _) = self.map.point(&doc.text, head);
		let y = (row as f64).mul_add(h, -self.offset());
		if y >= 0.0 && y + h <= f64::from(self.size[1]) {
			return (head, y as f32);
		}
		let top = doc.text.line_to_byte(self.anchor.line);
		(top, -(f64::from(self.anchor.sub).mul_add(h, f64::from(self.anchor.px))) as f32)
	}

	/// Whether the view has laid out (its row metrics are known): only
	/// then can [`CodeView::place`] scroll.
	pub const fn laid_out(&self) -> bool {
		self.metrics.is_some()
	}

	/// Whether every line's rows are known: unwrapped, or wrapped at a box
	/// size that held with no line left to measure and no long line's rows
	/// on a worker, so a jump or a scroll lands where it would with all of
	/// them measured.
	pub fn measured(&self) -> bool {
		let lines = self.map.lines();
		!self.map.wraps()
			|| (self.pending.is_none()
				&& self.measuring.is_none()
				&& self.long_rows.is_empty()
				&& self.map.next_unmeasured(lines.start, lines.end).is_none())
	}

	/// Whether a new box size waits to hold before wrapping follows it (on
	/// the document clock).
	pub const fn resizing(&self) -> bool {
		self.pending.is_some()
	}

	/// Scrolls so byte `at`'s row top sits `y` px below the viewport's top,
	/// snapped to device pixels so the toggle holds the line to ±0 px. An
	/// `at` taken from an older text (a position saved before edits landed)
	/// is clamped to the text and to the start of the character it is in.
	pub fn place<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize, y: f32) {
		self.catch_up(doc);
		self.clear_wheel();
		let Some(m) = self.metrics else {
			return;
		};
		let (_, row, _) = self.map.point(&doc.text, doc.text.floor_char(at));
		let scale = f64::from(ui.scale.max(1.0));
		let target = (row as f64).mul_add(f64::from(m.h), -f64::from(y));
		self.set_offset((target * scale).round() / scale);
		self.layout(ui, doc);
	}

	/// Replaces the selections (a motion, a click, find), keeping the carets
	/// on screen and restarting the blink.
	pub fn set_selections<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, sels: Selections) {
		self.catch_up(doc);
		self.sels = sels;
		self.sels.clamp(&doc.text);
		self.epoch = ui.now;
		let head = self.sels.primary().head;
		self.reveal(ui, doc, head, false);
		self.a11y_due = ui.now + A11Y_MS;
	}

	/// Places a single caret at byte `at`.
	pub fn set_caret<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, at: usize) {
		self.set_selections(ui, doc, Selections::caret(at));
	}

	/// Goes to 1-based `line` and `col` (display column; `None`: the first
	/// non-blank), centers it and flashes it for [`FLASH_MS`].
	pub fn goto<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		line: usize,
		col: Option<u32>,
	) {
		self.catch_up(doc);
		let line = line.clamp(1, doc.text.len_lines()) - 1;
		self.unfold_hiding(line);
		let row = self.map.row_of(line);
		let at = if let Some(c) = col {
			self.map.hit(&doc.text, row, f64::from(c.saturating_sub(1)))
		} else {
			let range = doc.text.line_range(line);
			let blanks = doc
				.text
				.chars_at(range.start)
				.take_while(|c| *c == ' ' || *c == '\t')
				.count();
			range.start + blanks.min(range.len())
		};
		self.sels = Selections::caret(at);
		self.epoch = ui.now;
		// A fade, not motion: it plays under reduced motion too.
		self.frame.borrow_mut().flash = Some((line, ui.now));
		self.reveal(ui, doc, at, true);
		self.a11y_due = ui.now + A11Y_MS;
	}

	/// Restores a saved anchor (a reopened block).
	pub fn set_anchor<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document, anchor: Anchor) {
		self.catch_up(doc);
		self.clear_wheel();
		self.anchor = Anchor {
			line: anchor.line.min(doc.text.len_lines() - 1),
			sub:  anchor.sub,
			px:   anchor.px.max(0.0),
		};
		self.layout(ui, doc);
	}

	/// `Ln 12, Col 4`, or `3 selections` with several.
	pub fn summary(&self) -> String {
		let frame = self.frame.borrow();
		if self.sels.len() > 1 {
			return format!("{} selections", self.sels.len());
		}
		let (line, col) = frame
			.carets
			.first()
			.and_then(|c| frame.index(c.row).map(|i| (frame.rows[i].line, c.col)))
			.unwrap_or((0, 0));
		format!("Ln {}, Col {}", line + 1, col + 1)
	}

	/// The status facts.
	pub fn facts(&mut self, doc: &Document) -> Facts {
		self.catch_up(doc);
		let p = self.sels.primary();
		let (line, _, col) = self.map.point(&doc.text, p.head);
		let selected = self
			.sels
			.iter()
			.map(|s| doc.text.byte_to_char(s.end()) - doc.text.byte_to_char(s.start()))
			.sum();
		Facts {
			line: line + 1,
			col: col + 1,
			selections: self.sels.len(),
			selected,
			eol: doc.meta.stored.eol,
			encoding: doc.meta.stored.encoding.name(),
			indent: doc.meta.indent,
			language: language_name(&doc.meta.grammar()),
		}
	}

	/// Copies the selections (or the carets' lines) to the clipboard with a
	/// copy flash; false when there is nothing to copy.
	pub fn copy<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) -> bool {
		self.catch_up(doc);
		let text = edit::copied(&doc.text, &self.sels);
		if text.is_empty() {
			return false;
		}
		ui.copy(text);
		self.frame.borrow_mut().copied = ui.now + COPIED_MS;
		ui.mark_paint(self.text_el);
		true
	}

	/// Applies a local transaction built from this view's selections: the
	/// document changes, the view follows (its own carets become the
	/// transaction's `after`), the caret stays visible. The caller tells
	/// the host ([`CodeHost::edited`]).
	pub fn apply<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &mut Document, tx: &Transaction) {
		let _span = tracing::trace_span!("code_edit").entered();
		doc.apply(tx);
		self.follow(doc);
		self.sels = tx.after.clone();
		self.sels.clamp(&doc.text);
		self.after_edit(ui, doc);
	}

	/// After a change the view made: blink restarts, the caret shows, the
	/// accessibility window refreshes soon.
	fn after_edit<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.epoch = ui.now;
		self.find.edited();
		let head = self.sels.primary().head;
		self.reveal(ui, doc, head, false);
		self.a11y_due = ui.now + A11Y_MS;
	}

	/// Inserts `s` at every selection (an app's insert path, host actions);
	/// returns the transaction for [`CodeHost::edited`], `None` when
	/// read-only.
	pub fn insert_text<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		s: &str,
	) -> Option<Transaction> {
		if doc.read_only() {
			return None;
		}
		self.catch_up(doc);
		let tx = {
			let quoted = |_: usize| false;
			let cx = self.ctx(doc, &quoted, ui.now);
			match edit::paste(&cx, s) {
				edit::Outcome::Edit(tx) => tx,
				_ => return None,
			}
		};
		self.apply(ui, doc, &tx);
		Some(tx)
	}

	/// The editing context over `doc` and the selections.
	pub(crate) fn ctx<'a>(
		&'a self,
		doc: &'a Document,
		quoted: &'a dyn Fn(usize) -> bool,
		now: f64,
	) -> edit::Ctx<'a> {
		let grammar = doc.meta.grammar();
		let comments = comments(&grammar);
		edit::Ctx {
			text: &doc.text,
			sels: &self.sels,
			unit: crate::document::indent_unit(doc.meta.indent),
			tab: self.map.tab(),
			eol: eol_str(doc.meta.stored.newline),
			line_cmt: comments.0,
			block: comments.1,
			tags: stencil_highlight::tags(&grammar),
			quoted,
			now,
		}
	}
}

/// Whether `node` or an ancestor has class `class` (a class walk: no
/// selector parsing, so frame ticks allocate nothing).
pub fn within<A: 'static>(ui: &Ui<A>, node: NodeId, class: &str) -> bool {
	// Interned once for the walk, not once per ancestor.
	let class = Atom::new(class);
	ui.inclusive_ancestors(node)
		.any(|n| ui.node(n).has_class(class))
}

/// The text box of the block code view whose text element is `text` (view
/// `slot` of block `id`) changed in the layout just made (its size
/// observer): the view follows it before the frame draws
/// ([`CodeView::follow_box`]). A view its host does not hand out now
/// follows at its next tick, which a frame is asked for.
fn box_changed<A: CodeHost>(app: &mut A, id: u64, slot: u32, text: NodeId) {
	if let Some(CodeMut { ui, view, doc }) = app.code(id, slot)
		&& view.text_el == text
	{
		view.follow_box(ui, &doc);
		return;
	}
	let ui = app.ui();
	let now = ui.now;
	ui.wake_at(now);
}

/// The text Enter inserts for `eol` (the file's dominant ending, never
/// mixed; LF if it were).
pub const fn eol_str(eol: Eol) -> &'static str {
	match eol {
		Eol::CrLf => "\r\n",
		Eol::Cr => "\r",
		Eol::Lf | Eol::Mixed => "\n",
	}
}

/// The comment tokens of `grammar` (line, block).
fn comments(grammar: &Grammar) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
	let c = stencil_highlight::comments(grammar);
	(c.line, c.block)
}

/// The display name of `grammar`'s language.
#[cfg_attr(
	target_arch = "wasm32",
	expect(clippy::missing_const_for_fn, reason = "wasm32 has no grammars to look up")
)]
fn language_name(grammar: &Grammar) -> Option<&'static str> {
	#[cfg(not(target_arch = "wasm32"))]
	{
		let lang = match grammar {
			Grammar::Path(p) => stencil_highlight::language(p),
			Grammar::Name(n) => stencil_highlight::lookup(n),
		};
		lang.map(|l| l.name())
	}
	#[cfg(target_arch = "wasm32")]
	{
		let _ = grammar;
		None
	}
}

/// Applies `changes` to the document of code view `slot` of block `id` as
/// one undo group (the hunk hover bar's Revert): the view's selections map
/// through it, the view follows, and the host is told.
fn apply_changes<A: CodeHost>(app: &mut A, id: u64, slot: u32, changes: ChangeSet, kind: EditKind) {
	let tx = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		let now = ui.now;
		let before = view.sels.clone();
		let after = before.mapped(&changes);
		let tx = Transaction { changes, before, after, kind, at_ms: now };
		view.apply(ui, &mut doc, &tx);
		drop(doc);
		tx
	};
	app.edited(id, &tx);
	app.selection_changed(id);
}
