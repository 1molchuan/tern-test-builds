//! The screen: an xterm-256color grid driven by escape sequences, with
//! scrollback, an alternate screen, a scrolled-back viewport and a selection.
//!
//! Rows scrolled off the top of the main screen (full-width region starting at
//! the first row) enter the scrollback; the alternate screen keeps none. Lines
//! are addressed internally by an absolute number — lines ever pushed to the
//! scrollback plus the grid row — so a selection stays on its text while
//! output scrolls it into history.

mod ahead;
mod bar;
mod colors;
mod csi;
mod dcs;
mod dispatch;
mod elide;
mod embedder;
mod export;
mod graphics;
mod history;
mod lens;
mod links;
mod marks;
mod modes;
mod osc;
mod pack;
mod packer;
mod print;
mod reports;
mod scrollback;
mod selection;
mod sgr;
mod snapshot;
mod snapshot_legacy;
mod surface;
mod sync;
mod url;

use std::{
	collections::VecDeque,
	path::PathBuf,
	sync::atomic::{AtomicU64, Ordering},
};

use stencil_color::Rgb8;

pub use self::{
	elide::MarkerClick,
	export::{Capture, CaptureFormat},
	history::CommandOutput,
	marks::{MAX_MARK_GROUP, Marker, SearchSnapshot},
	pack::Corrupt,
	reports::ExtraCursor,
	selection::SelectionMode,
	snapshot::{HistoryParts, join_history, split_history},
	sync::Shown,
	url::CellUrl,
};
use self::{
	history::LastVisitedPrompt,
	links::HyperlinkPool,
	osc::PromptSettings,
	selection::{Selection, SelectionState},
};
use crate::{
	cell::{Cell, Color, Line, Multicell, Pen, Prompt, Style, Width},
	clipboard::Clipboard,
	colors::Palette,
	config::Config,
	dnd::Dnd,
	events::Event,
	graphics::{CellSize, Graphics},
	keys::KeyFlagStack,
	mouse::{MouseEncoding, MouseTracking},
	notify::{Notifications, NotifySupport},
	parser::{Feed, Parser},
	pointer::PointerStack,
	prompt_bar::RowBar,
	reflow::{self, Output as _},
	status::Records,
	surface::{SurfaceId, Surfaces},
	transfer::Transfers,
};

/// The next [`Screen::version`], shared by every screen so that no two
/// states of any screens get the same one.
static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// A run of cells in one row sharing colors, attributes and selection state.
///
/// Screen runs never mix widths: every character cell is one column, or every
/// one is a wide character's two, so a painter can pin each cell's text to
/// its columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
	/// The run's text (wide characters once, no text for their second cell).
	pub text:      String,
	/// Where each character cell's text starts in `text` (byte offsets, one
	/// per cell) when some cell holds a cluster of several characters
	/// (combining marks, decomposed Hangul, an emoji ZWJ sequence); empty
	/// when every cell holds exactly one character.
	pub clusters:  Vec<u32>,
	/// Colors, attributes and underline; `INVERSE` is not applied to the
	/// colors.
	pub pen:       Pen,
	/// OSC 8 hyperlink id (0 when none).
	pub link:      u32,
	/// User mark group (`Screen::set_marker`), 0 when the run is unmarked.
	pub mark:      u8,
	/// Whether the run is inside the selection.
	pub selected:  bool,
	/// First grid column the run covers.
	pub col:       u16,
	/// Grid columns the run covers (wide characters count two).
	pub cols:      u16,
	/// An OSC 66 text sizing block: `Some` on the run of the block's
	/// top-left cell, whose `text` is the block's whole text, `cols` its width
	/// in cells and this its scale and alignment. The other cells of the block
	/// are not reported again, and runs never merge across a block's edge.
	pub multicell: Option<Multicell>,
}

/// The text cursor's shape (DECSCUSR).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorShape {
	/// A filled cell.
	#[default]
	Block,
	/// A line under the cell.
	Underline,
	/// A vertical bar before the cell.
	Beam,
}

/// Independent DEC/ANSI modes.
#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools, reason = "each flag is an independent terminal mode")]
struct Modes {
	/// DECCKM: cursor keys send SS3 sequences.
	app_cursor:        bool,
	/// DECTCEM: the cursor is shown.
	show_cursor:       bool,
	/// Mode 2004: pastes are wrapped in `ESC [200~` … `ESC [201~`.
	bracketed_paste:   bool,
	/// DECAWM: printing past the last column wraps.
	autowrap:          bool,
	/// DECOM: cursor addressing is relative to the scroll region.
	origin:            bool,
	/// IRM: printing shifts the rest of the row right.
	insert:            bool,
	/// LNM (20): LF/VT/FF also return the carriage.
	newline:           bool,
	/// DECSCNM (?5): the whole screen is drawn in reverse video.
	reverse_video:     bool,
	/// DECARM (?8): keys auto-repeat.
	auto_repeat:       bool,
	/// DECCOLM (?3): 132-column mode was requested (kitty only clears).
	columns_132:       bool,
	/// ?12: the cursor blinks (cleared by DECSCUSR steady shapes).
	cursor_blink:      bool,
	/// ?1000/?1002/?1003: which mouse events are reported.
	mouse_tracking:    MouseTracking,
	/// ?1005/?1006/?1015/?1016: how mouse events are encoded.
	mouse_encoding:    MouseEncoding,
	/// ?1004: focus in/out is reported.
	focus_events:      bool,
	/// ?2026: synchronized update in progress (renderers draw the screen as
	/// it began, [`Screen::shown`]).
	synchronized:      bool,
	/// ?2031: color scheme (dark/light) changes are reported.
	color_scheme:      bool,
	/// ?2033: window visibility changes are reported.
	visibility:        bool,
	/// ?2048: size changes are reported in band.
	inband_resize:     bool,
	/// ?5522: pastes are announced as MIME lists instead of sent.
	paste_events:      bool,
	/// ?19997: ctrl+c/ctrl+z are sent as keys, not turned into signals.
	termios_signals:   bool,
	/// DECSACE (`CSI Ps * x`): DECCARA (`CSI … $ r`) changes a rectangle
	/// instead of the stream of cells between its corners.
	decsace:           bool,
	/// xterm modifyOtherKeys (`CSI > 4 ; Pv m`): 0 off, 1 only ambiguous
	/// keys, 2 every modified key; one level for both screens, as in xterm.
	modify_other_keys: u8,
	/// ?9001: win32-input-mode was asked for, which Windows' `ConPTY` does
	/// as it starts. Keys are still sent as VT; it says a `ConPTY` keeps a
	/// screen of its own between the program and this one
	/// ([`Screen::behind_conpty`]). A reset keeps it: the `ConPTY` stays.
	win32_input:       bool,
}

impl Default for Modes {
	fn default() -> Self {
		Self {
			app_cursor:        false,
			show_cursor:       true,
			bracketed_paste:   false,
			autowrap:          true,
			origin:            false,
			insert:            false,
			newline:           false,
			reverse_video:     false,
			auto_repeat:       true,
			columns_132:       false,
			cursor_blink:      true,
			mouse_tracking:    MouseTracking::Off,
			mouse_encoding:    MouseEncoding::Legacy,
			focus_events:      false,
			synchronized:      false,
			color_scheme:      false,
			visibility:        false,
			inband_resize:     false,
			paste_events:      false,
			termios_signals:   false,
			decsace:           false,
			modify_other_keys: 0,
			win32_input:       false,
		}
	}
}

impl Modes {
	const fn saved(&self) -> SavedModes {
		SavedModes {
			newline:         self.newline,
			insert:          self.insert,
			auto_repeat:     self.auto_repeat,
			bracketed_paste: self.bracketed_paste,
			focus_events:    self.focus_events,
			color_scheme:    self.color_scheme,
			inband_resize:   self.inband_resize,
			visibility:      self.visibility,
			paste_events:    self.paste_events,
			app_cursor:      self.app_cursor,
			show_cursor:     self.show_cursor,
			autowrap:        self.autowrap,
			reverse_video:   self.reverse_video,
			mouse_tracking:  self.mouse_tracking,
			mouse_encoding:  self.mouse_encoding,
		}
	}

	/// Restores the modes [`Modes::saved`] saved (XTRESTORE without
	/// parameters); no side effects are applied, as in kitty.
	const fn apply_saved(&mut self, saved: &SavedModes) {
		self.newline = saved.newline;
		self.insert = saved.insert;
		self.auto_repeat = saved.auto_repeat;
		self.bracketed_paste = saved.bracketed_paste;
		self.focus_events = saved.focus_events;
		self.color_scheme = saved.color_scheme;
		self.inband_resize = saved.inband_resize;
		self.visibility = saved.visibility;
		self.paste_events = saved.paste_events;
		self.app_cursor = saved.app_cursor;
		self.show_cursor = saved.show_cursor;
		self.autowrap = saved.autowrap;
		self.reverse_video = saved.reverse_video;
		self.mouse_tracking = saved.mouse_tracking;
		self.mouse_encoding = saved.mouse_encoding;
	}
}

/// The side-effect-free modes saved by XTSAVE (`CSI ? s`) and restored by
#[derive(Clone, Copy, Debug)]
struct SavedModes {
	/// LNM.
	newline:         bool,
	/// IRM.
	insert:          bool,
	/// DECARM.
	auto_repeat:     bool,
	/// ?2004.
	bracketed_paste: bool,
	/// ?1004.
	focus_events:    bool,
	/// ?2031.
	color_scheme:    bool,
	/// ?2048.
	inband_resize:   bool,
	/// ?2033.
	visibility:      bool,
	/// ?5522.
	paste_events:    bool,
	/// DECCKM.
	app_cursor:      bool,
	/// DECTCEM.
	show_cursor:     bool,
	/// DECAWM.
	autowrap:        bool,
	/// DECSCNM.
	reverse_video:   bool,
	/// Which mouse events are reported (?1000/?1002/?1003).
	mouse_tracking:  MouseTracking,
	/// How mouse events are encoded (?1005/?1006/?1015/?1016).
	mouse_encoding:  MouseEncoding,
}

impl Default for SavedModes {
	fn default() -> Self {
		Self::from(&Modes::default())
	}
}

impl From<&Modes> for SavedModes {
	fn from(modes: &Modes) -> Self {
		modes.saved()
	}
}

/// What the embedder last told us about the window's visibility, for ?2033
/// 2 hidden).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Visibility {
	/// Nothing reported yet.
	#[default]
	Unknown,
	/// The window is visible: `CSI ? 999 ; 1 n`.
	Visible,
	/// The window is hidden or occluded: `CSI ? 999 ; 2 n`.
	Hidden,
}

/// One of the two colors of the extra cursors of the multiple-cursors
/// protocol (`CSI > 30 … q` for text under a cursor, `CSI > 40 … q` for the
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ExtraCursorColor {
	/// Same as the main cursor's colors.
	#[default]
	None,
	/// A reverse-video effect.
	Special,
	/// A 24-bit color.
	Rgb(Rgb8),
	/// A palette index.
	Indexed(u8),
}

/// A G0/G1 character set, designated by SCS (`ESC ( x`, `ESC ) x`) and
/// `B` (plain ASCII) or any unknown byte, `0` (DEC special graphics), `A`
/// (United Kingdom, `#` is a pound sign), `U` (IBM code page 437) and `V`
/// (the VAX 42 map, code page 437 with Cyrillic letters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Charset {
	/// Plain ASCII (`B`, and every designation kitty has no table for).
	#[default]
	Ascii,
	/// DEC special graphics (line drawing, `0`).
	LineDrawing,
	/// IBM code page 437 (`U`).
	Cp437,
	/// The VAX 42 map (`V`).
	Vax42,
	/// United Kingdom (`A`): Latin-1 with `#` replaced by `£`.
	Uk,
}

impl Charset {
	/// The set a designation byte names (`screen_designate_charset`).
	const fn designate(byte: u8) -> Self {
		match byte {
			b'0' => Self::LineDrawing,
			b'A' => Self::Uk,
			b'U' => Self::Cp437,
			b'V' => Self::Vax42,
			_ => Self::Ascii,
		}
	}
}

/// The cursor and the pen it prints with.
#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
	/// Grid row.
	row:          usize,
	/// Grid column.
	col:          usize,
	/// Colors and attributes for printed and erased cells.
	style:        Style,
	/// The last column was printed; the next character wraps first.
	wrap_pending: bool,
}

/// State saved by DECSC / mode 1048 / mode 1049: the cursor (position, pen,
/// pending wrap, shape and blink), origin and auto-wrap modes, the reverse
#[derive(Clone, Copy, Debug)]
struct Saved {
	/// Cursor position, pen and pending wrap.
	cursor:        Cursor,
	/// Origin mode.
	origin:        bool,
	/// Auto-wrap mode.
	autowrap:      bool,
	/// Screen reverse video (DECSCNM).
	reverse_video: bool,
	/// Cursor shape (DECSCUSR).
	shape:         CursorShape,
	shape_set:     bool,
	/// Whether the cursor blinks (?12 / DECSCUSR).
	blink:         bool,
	/// Designated G0/G1 sets.
	charsets:      [Charset; 2],
	/// Which of G0/G1 is shifted in.
	shift:         usize,
}

/// Renumberings of the scrollback a screen keeps apart
/// ([`Screen::history_numbered_below`]): enough that a mirror paging back
/// through a scrollback that folds long output now and then (each fold
/// renumbering only the lines past it) keeps its place.
const RENUMBERINGS: usize = 16;

/// Older cold scrollback pages kept packed at their prior column width during
/// interactive resize drags until settled or scrolled into view.
#[derive(Debug)]
struct DeferredHistory {
	history: scrollback::Scrollback,
	width:   usize,
}

/// The terminal screen model; feed it program output with [`Screen::feed`].
pub struct Screen {
	/// Escape-sequence parser state (kept between feeds).
	parser:              Parser,
	/// Columns.
	cols:                usize,
	/// Rows.
	rows:                usize,
	/// Logical rows; full-grid scrolling rotates the ring without shifting every
	/// line.
	grid:                VecDeque<Line>,
	/// The main grid while the alternate screen is active.
	main_stash:          Option<VecDeque<Line>>,
	/// Lines scrolled off the main screen, oldest first.
	history:             scrollback::Scrollback,
	/// Older cold scrollback pages deferred across interactive resize drags.
	deferred_history:    Option<DeferredHistory>,
	/// Lines ever pushed into `history` (the absolute number of grid row 0).
	pushed:              u64,
	/// Times the scrollback's absolute numbering changed under its lines
	/// ([`Screen::history_generation`]).
	renumbered:          u64,
	/// The latest renumberings, oldest first: the generation each made and
	/// the lowest absolute line it changed; past [`RENUMBERINGS`] the oldest
	/// two merge ([`Screen::history_numbered_below`]).
	renumberings:        VecDeque<(u64, u64)>,
	/// Times the cursor's row took another line ([`Screen::line_generation`]).
	relined:             u64,
	/// The main grid was erased whole (ED 2, `clear`) and hasn't scrolled
	/// since ([`Screen::cleared`]).
	cleared:             bool,
	/// Rows down to the lowest the cursor stood on between parsed events
	/// since the last erase below it, prompt start, resize, reset or buffer
	/// switch ([`Screen::used_rows`]): a redraw moving the cursor up to
	/// rewrite what is above keeps the rows it left in use.
	reached:             usize,
	/// Most lines `history` keeps: `scrollback_lines`, or the height the
	/// screen was created with when that is smaller (kitty allocates its
	/// history buffer as `MAX(scrollback, lines)`).
	history_cap:         usize,
	/// How many lines the viewport is scrolled back (0 = live).
	offset:              usize,
	/// Lines dropped from the scrollback as ANSI text, for the scrollback
	/// pager (`scrollback_pager_history_size` bytes of it).
	pager:               Vec<u8>,
	/// Columns the pager history was last rewrapped to.
	pager_cols:          usize,
	/// The prompt the user last visited, the target of
	/// `Screen::scroll_to_prompt(0)`.
	last_visited_prompt: Option<LastVisitedPrompt>,
	/// The user marker whose matches are evaluated virtually on draw, if any.
	marker:              Option<Marker>,
	/// Monotonic counter bumped whenever `marker` changes.
	marker_version:      u64,
	/// The cursor.
	cursor:              Cursor,
	/// Saved cursor for the main (0) and alternate (1) screens.
	saved:               [Option<Saved>; 2],
	/// First row of the scroll region.
	top:                 usize,
	/// Last row of the scroll region (inclusive).
	bottom:              usize,
	/// Terminal modes.
	modes:               Modes,
	/// What renderers show while a synchronized update holds
	/// ([`Screen::shown`]): `Some` exactly while ?2026 is set.
	frozen:              Option<sync::Frozen>,
	/// Tab stops per column.
	tabs:                Vec<bool>,
	/// Designated G0/G1 sets.
	charsets:            [Charset; 2],
	/// Which of G0/G1 is shifted in (SO/SI).
	shift:               usize,
	/// Window title (OSC 0/2).
	title:               String,
	/// Last printed character, for REP.
	last_char:           Option<char>,
	/// Current selection.
	selection:           SelectionState,
	/// Answers to queries (DA, DSR) waiting to be written to the program.
	replies:             Vec<u8>,
	/// Settings from the embedder.
	config:              Config,
	/// Live colors: the theme plus program overrides.
	palette:             Palette,
	/// Cursor shape (DECSCUSR); blinking is `modes.cursor_blink`.
	cursor_shape:        CursorShape,
	/// Icon title (OSC 0/1).
	icon_title:          String,
	/// Pushed (icon, window) titles (CSI 22/23 t).
	title_stack:         Vec<(String, String)>,
	/// Kitty keyboard protocol flags for the main (0) and alternate (1)
	/// screens.
	key_flags:           [KeyFlagStack; 2],
	/// Cell size in pixels (size reports, graphics); zero until the embedder
	/// sets it.
	cell_px:             CellSize,
	/// OSC 8 hyperlink id printed cells take (0 = none).
	active_link:         u32,
	cursor_shape_set:    bool,
	/// Extra cursors of the multiple-cursors protocol (`CSI > … q`): the
	/// shape (0 none, 1 block, 2 beam, 3 underline, 4 follows the main
	/// cursor) per `row * cols + col`, sorted by cell.
	extra_cursors:       Vec<(u8, u32)>,
	/// Extra-cursor colors: `[0]` is text under the cursor (`CSI > 30 … q`),
	/// `[1]` the cursor itself (`CSI > 40 … q`).
	extra_cursor_color:  [ExtraCursorColor; 2],
	/// Modes saved by XTSAVE, restored by XTRESTORE.
	saved_modes:         SavedModes,
	/// The window's visibility, for ?2033 and DSR `? 998 n`.
	visibility:          Visibility,
	/// OSC 8 hyperlink URLs, indexed by the id cells carry.
	links:               HyperlinkPool,
	/// OSC 7 working directory reported by the shell.
	cwd:                 Option<PathBuf>,
	/// The host of the OSC 7 URL that reported `cwd` (`None` when empty or
	/// `localhost`).
	cwd_host:            Option<String>,
	/// OSC 1337 user variables, oldest first (at most 64).
	user_vars:           Vec<(String, String)>,
	/// OSC 133 prompt options.
	prompt_settings:     PromptSettings,
	/// An OSC 133;B completed the current shell prompt: where its input
	/// starts, as rows below the prompt's first row and a column.
	prompt_input:        Option<(usize, usize)>,
	/// Whether a resize took the prompt the cursor was on out of the reflow
	/// for the shell to redraw, and no `OSC 133;B` (or command) followed yet.
	prompt_redraw:       bool,
	/// Exit status of the last `OSC 133 D` (0 when it reported none).
	last_exit_status:    i32,
	/// Whether an `OSC 133;C` started a command that has not ended yet.
	command_running:     bool,
	/// `OSC 133;D` pops frames the command pushed and left behind (a program
	/// killed before it could restore the keyboard).
	command_key_depth:   Option<usize>,
	/// The absolute row (in [`Screen::lines_pushed`]'s count) the last
	/// `OSC 133;C` marked as its command's output start.
	command_row:         Option<u64>,
	/// Folded and over-budget command output (see `screen/elide.rs`).
	elided:              elide::Elided,
	/// Desktop notifications (OSC 9/99/777).
	notifications:       Notifications,
	/// The notification capabilities advertised to programs.
	notify_support:      NotifySupport,
	/// What the program says it is doing (OSC 7501).
	status:              Records,
	/// OSC 52/5522 clipboard state.
	clipboard:           Clipboard,
	/// OSC 22 pointer stacks, main (0) then alternate (1); the protocol
	/// keeps the two screens separate.
	pointers:            [PointerStack; 2],
	/// OS drag and drop (OSC 72).
	dnd:                 Dnd,
	/// OSC 5113 file transfers.
	transfers:           Transfers,
	/// `kitten ssh`'s requests, for the terminal that owns the program's
	/// pseudoterminal to answer ([`crate::kitten`]), oldest first.
	kittens:             Vec<crate::kitten::Request>,
	/// Things for the embedder to react to, oldest first.
	events:              Vec<Event>,
	graphics_main:       Graphics,
	graphics_alt:        Graphics,
	/// Whether the row at this index held image placeholders at the last
	/// graphics frame, so that a row which lost them still has its cell images
	/// dropped. Kept in step with the active grid, not with `history`.
	graphics_rows:       Vec<bool>,
	/// The cell size in pixels the placements were last laid out with; a
	/// change relayouts them before the next frame.
	graphics_cell_px:    CellSize,
	/// Whether the alternate screen was active at the last buffer switch, so
	graphics_alt_active: bool,
	/// TSP surfaces (see `screen/surface.rs`).
	surfaces:            Surfaces,
	/// Anchor rows in `history`: (absolute line, surface), oldest first.
	surface_anchors:     std::collections::VecDeque<(u64, SurfaceId)>,
	/// Prompt bars in `history`: (absolute line, bar), oldest first (see
	/// `screen/bar.rs`).
	bar_index:           bar::BarIndex,
	/// The prompt bars' lifecycle (see `screen/bar.rs`).
	bars:                bar::Bars,
	/// The first prompt, drawn before the shell draws it (see
	/// `screen/ahead.rs`).
	ahead:               Option<ahead::Ahead>,
	/// Answers to the program's TSP messages, kept apart from [`Self::replies`]
	/// for a terminal whose far end answers the terminal queries itself but
	/// not TSP ([`Screen::set_surface_answers_apart`]); `None`: they go with
	/// the other replies.
	surface_answers:     Option<Vec<u8>>,
	/// Host-originated TSP events waiting to be written to the program.
	surface_input:       Vec<u8>,
	/// Frames rendered but not yet acknowledged: (surface, highest seq).
	surface_acks:        Vec<(SurfaceId, u64)>,
	/// What anchoring the newest inline surface changed, so the shell taking
	/// the pane back can undo it (see `screen/surface.rs`).
	inline_undo:         Option<(SurfaceId, surface::Anchored)>,
	/// Whether a snapshot's surfaces are being replayed.
	surfaces_restoring:  bool,
	/// Whether surfaces are modeled whatever [`crate::SurfaceEnv::enabled`] says
	/// ([`Screen::set_block_surfaces`]).
	block_surfaces:      bool,
	/// Blobs taken in for mirrors ([`Config::relay_blobs`]), until
	/// [`Screen::take_relayed_blobs`].
	relayed_blobs:       Vec<crate::surface::RelayedBlob>,
	/// Blob ids `image` nodes named that neither the store nor the blob
	/// cache holds, until [`Screen::take_missing_blobs`].
	missing_blobs:       Vec<String>,
	/// Direct kitty graphics uploads relayed to mirrors, or from a host (see
	/// `screen/graphics.rs`).
	image_relay:         graphics::ImageRelay,
	/// The command output being diverted into a lens block (see
	/// `screen/lens.rs`).
	lens:                Option<Box<lens::Capture>>,
	/// Some line (grid, stash or scrollback) may hold an OSC 66 block. Set
	/// by the text sizing protocol and by restoring a snapshot, the only
	/// ways blocks arrive, and never cleared; while false, the edits that
	/// clear blocks they cut (`clear_multicells_intersecting`, on every
	/// scroll) skip looking for them.
	blocks:              bool,
	/// See [`Screen::version`].
	version:             u64,
}

impl std::fmt::Debug for Screen {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Screen")
			.field("cols", &self.cols)
			.field("rows", &self.rows)
			.field("history", &self.history.len())
			.field("offset", &self.offset)
			.field("alt", &self.main_stash.is_some())
			.finish_non_exhaustive()
	}
}

impl Screen {
	/// An empty `cols`×`rows` screen (each at least 1) with kitty's default
	/// settings.
	#[must_use]
	pub fn new(cols: u16, rows: u16) -> Self {
		Self::with_config(cols, rows, Config::default())
	}

	/// An empty `cols`×`rows` screen (each at least 1) using `config`.
	#[must_use]
	pub fn with_config(cols: u16, rows: u16, config: Config) -> Self {
		let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
		let clipboard = Clipboard::new(config.clipboard);
		let surfaces = Surfaces::new(config.surfaces, config.surface_budget);
		Self {
			parser: Parser::new(),
			cols,
			rows,
			grid: blank_grid(cols, rows),
			main_stash: None,
			history: scrollback::Scrollback::new(),
			deferred_history: None,
			pushed: 0,
			renumbered: 0,
			renumberings: VecDeque::new(),
			relined: 0,
			cleared: false,
			reached: 0,
			history_cap: config.scrollback_lines.max(rows),
			offset: 0,
			pager: Vec::new(),
			pager_cols: cols,
			last_visited_prompt: None,
			marker: None,
			marker_version: 0,
			cursor: Cursor::default(),
			saved: [None, None],
			top: 0,
			bottom: rows - 1,
			modes: Modes::default(),
			frozen: None,
			tabs: default_tabs(cols),
			charsets: [Charset::Ascii; 2],
			shift: 0,
			title: String::new(),
			last_char: None,
			selection: SelectionState::None,
			replies: Vec::new(),
			palette: Palette::new(config.theme),
			config,
			cursor_shape: CursorShape::Block,
			icon_title: String::new(),
			title_stack: Vec::new(),
			key_flags: [KeyFlagStack::new(), KeyFlagStack::new()],
			cell_px: CellSize::default(),
			active_link: 0,
			cursor_shape_set: false,
			extra_cursors: Vec::new(),
			extra_cursor_color: [ExtraCursorColor::None; 2],
			saved_modes: SavedModes::default(),
			visibility: Visibility::Unknown,
			links: HyperlinkPool::new(),
			cwd: None,
			cwd_host: None,
			user_vars: Vec::new(),
			prompt_settings: PromptSettings::default(),
			prompt_input: None,
			prompt_redraw: false,
			last_exit_status: 0,
			command_running: false,
			command_key_depth: None,
			command_row: None,
			elided: elide::Elided::default(),
			notifications: Notifications::new(),
			notify_support: NotifySupport::default(),
			status: Records::default(),
			clipboard,
			pointers: [PointerStack::new(), PointerStack::new()],
			dnd: Dnd::default(),
			transfers: Transfers::new(),
			kittens: Vec::new(),
			events: Vec::new(),
			graphics_main: Graphics::new(),
			graphics_alt: Graphics::new(),
			graphics_rows: vec![false; rows],
			graphics_cell_px: CellSize::default(),
			graphics_alt_active: false,
			surfaces,
			surface_anchors: std::collections::VecDeque::new(),
			bar_index: bar::BarIndex::default(),
			bars: bar::Bars::default(),
			ahead: None,
			surface_answers: None,
			surface_input: Vec::new(),
			surface_acks: Vec::new(),
			inline_undo: None,
			surfaces_restoring: false,
			block_surfaces: false,
			relayed_blobs: Vec::new(),
			missing_blobs: Vec::new(),
			image_relay: graphics::ImageRelay::default(),
			lens: None,
			blocks: false,
			version: NEXT_VERSION.fetch_add(1, Ordering::Relaxed),
		}
	}

	/// Identifies what [`Screen::runs`] reads at each line: the cells of the
	/// grid, the alternate screen and the scrollback, the selection, the
	/// marker's marks and the hyperlinks. Every change to them (output
	/// parsed, a resize, a restored history, selecting, marking, closing
	/// surfaces) takes a new value no screen had before, so equal values —
	/// across screens too — mean a line reads the same runs. Scrolling the
	/// viewport keeps it: a viewport row's line moves with
	/// [`Screen::display_offset`].
	#[must_use]
	pub const fn version(&self) -> u64 {
		self.version
	}

	/// Takes a new [`Screen::version`]: what the lines read may have
	/// changed.
	fn touch(&mut self) {
		self.version = NEXT_VERSION.fetch_add(1, Ordering::Relaxed);
	}

	/// Takes the events raised since the last call, oldest first.
	pub fn take_events(&mut self) -> Vec<Event> {
		std::mem::take(&mut self.events)
	}

	/// The live colors (theme plus program overrides) to render with.
	#[must_use]
	pub const fn palette(&self) -> &Palette {
		&self.palette
	}

	/// Parses program output into the screen.
	pub fn feed(&mut self, bytes: &[u8]) {
		self.feed_tee(bytes, None, None);
	}

	/// Whether the output fed so far stopped inside an escape sequence or a
	/// character, so more of it must follow.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn mid_sequence(&self) -> bool {
		self.parser.mid_sequence()
	}

	/// [`Screen::feed`], also appending the output parsed so far to the
	/// copies given, for mirrors: `blobless` without its TSP `b` messages,
	/// for a mirror that receives the blobs separately
	/// ([`crate::Config::relay_blobs`]); `imageless` also with the direct
	/// kitty graphics uploads the screen relays
	/// ([`Screen::take_relayed_images`]) replaced by references to them.
	/// Output that may still be part of an APC string, or of an upload, is
	/// held back until it ends.
	pub(crate) fn feed_tee<'a>(
		&mut self,
		bytes: impl Into<Feed<'a>>,
		blobless: Option<&mut Vec<u8>>,
		imageless: Option<&mut Vec<u8>>,
	) {
		self.touch();
		let bytes = bytes.into();
		let _span = tracing::trace_span!("vt", bytes = bytes.len()).entered();
		let relaying = imageless.is_some();
		self.image_relay.relaying(relaying);
		let mut parser = std::mem::take(&mut self.parser);
		if blobless.is_none() && !relaying {
			parser.advance(self, &bytes);
		} else {
			parser.advance_tee(self, bytes, blobless, imageless);
		}
		if relaying {
			self.image_relay.referenced(parser.relayed());
		}
		self.parser = parser;
		self.lens_fed();
		self.sweep_surface_anchors();
	}

	/// Columns.
	#[must_use]
	pub const fn cols(&self) -> u16 {
		self.cols as u16
	}

	/// Rows.
	#[must_use]
	pub const fn rows(&self) -> u16 {
		self.rows as u16
	}

	/// Window title set by OSC 0/2 (empty until set).
	#[must_use]
	pub fn title(&self) -> &str {
		&self.title
	}

	/// Whether cursor keys use application mode (DECCKM).
	#[must_use]
	pub const fn app_cursor(&self) -> bool {
		self.modes.app_cursor
	}

	/// Whether the program asked for bracketed paste (mode 2004).
	#[must_use]
	pub const fn bracketed_paste(&self) -> bool {
		self.modes.bracketed_paste
	}

	/// Whether the alternate screen (full-screen programs) is active.
	#[must_use]
	pub const fn alt_screen(&self) -> bool {
		self.main_stash.is_some()
	}

	/// The cursor's visible (row, column), or `None` when hidden or scrolled
	/// out of the viewport.
	#[must_use]
	pub fn cursor(&self) -> Option<(u16, u16)> {
		if !self.modes.show_cursor {
			return None;
		}
		self.cursor_cell()
	}

	/// The cursor's (row, column) in the viewport, shown or hidden (programs
	/// hide it while they redraw), or `None` when scrolled out of the
	/// viewport.
	#[must_use]
	pub fn cursor_cell(&self) -> Option<(u16, u16)> {
		self.cursor_cell_at(self.offset)
	}

	/// [`Screen::cursor_cell`] in a viewport scrolled back `offset` lines.
	fn cursor_cell_at(&self, offset: usize) -> Option<(u16, u16)> {
		let (row, col) = self
			.predicted_cursor()
			.unwrap_or((self.cursor.row, self.cursor.col));
		let row = row + offset;
		(row < self.rows).then_some((row as u16, col as u16))
	}

	/// Whether the cursor sits in the last column with its character
	/// printed: the next one wraps to the next row first (DECAWM's pending
	/// wrap).
	#[must_use]
	pub const fn wrap_pending(&self) -> bool {
		self.cursor.wrap_pending
	}

	/// Counts the times the cursor's row took another line: the region
	/// around it scrolled, lines were inserted or deleted at it, the display
	/// was erased whole or reset, or the other screen became active. A row
	/// number names the same line only while this stays (a program asking a
	/// new question on the bottom row scrolls the old one away under a
	/// cursor that never moved).
	#[must_use]
	pub const fn line_generation(&self) -> u64 {
		self.relined
	}

	/// Changes each time the scrollback's lines may have taken other
	/// absolute numbers ([`Screen::lines_pushed`] counts them): a resize
	/// rewrapping them, the newest taken back into the grid, long output
	/// folded or unfolded, older lines put above them. Lines scrolling in and
	/// the scrollback limit dropping the oldest leave it, as they leave every
	/// kept line its number.
	#[must_use]
	pub const fn history_generation(&self) -> u64 {
		self.renumbered
	}

	/// Whether every line before absolute line `before` kept its number
	/// since [`Screen::history_generation`] was `generation`, so pages of
	/// scrollback ([`Screen::save_history_page`]) asked before it then and
	/// now tile. May say no when they did (renumberings long past are only
	/// kept merged), never yes when they did not.
	#[must_use]
	pub fn history_numbered_below(&self, generation: u64, before: u64) -> bool {
		generation <= self.renumbered
			&& self
				.renumberings
				.iter()
				.filter(|&&(made, _)| made > generation)
				.all(|&(_, from)| from >= before)
	}

	/// The scrollback's lines from absolute line `from` on may have taken
	/// other numbers ([`Screen::history_generation`]).
	pub(crate) fn renumber(&mut self, from: u64) {
		self.renumbered += 1;
		if self.renumberings.len() >= RENUMBERINGS
			&& let Some((_, oldest)) = self.renumberings.pop_front()
			&& let Some((_, next)) = self.renumberings.front_mut()
		{
			*next = (*next).min(oldest);
		}
		self.renumberings.push_back((self.renumbered, from));
	}

	/// Viewport-relative `row` (honoring the scroll offset) as attribute
	/// runs, including rows just below the viewport while scrolled back
	/// for pixel scrolling. Trailing default blanks outside the selection
	/// are omitted, and narrow and wide characters never share a run.
	#[must_use]
	pub fn runs(&self, row: u16) -> Vec<Run> {
		let row = usize::from(row);
		self.visible_line(row).map_or_default(|line| {
			Self::line_runs(line, self.selection.range(), self.marker.as_ref(), self.abs_row(row))
		})
	}

	/// Per-row content stamp for visible `row`: stable while that row's
	/// rendered runs remain unchanged even as other rows stream new output.
	#[must_use]
	pub fn row_stamp(&self, row: u16) -> u64 {
		let r = usize::from(row);
		let Some(line) = self.visible_line(r) else {
			return 0;
		};
		let abs = self.abs_row(r);
		let selection = self.selection.range();
		let sel_span = selection.and_then(|s| s.span(abs, line.cells().len()));
		let has_marker = self.marker.is_some();
		let has_ahead = self.ahead.is_some();
		let bar = line.bar.as_ref();
		if sel_span.is_none() && !has_marker && !has_ahead && bar.is_none() {
			return u64::from(line.stamp());
		}
		let bar_key = bar.map(|b| (std::sync::Arc::as_ptr(&b.bar).addr(), b.state as u8, b.status()));
		let ahead_key = has_ahead.then_some(self.version);
		let marker_key = has_marker.then_some(self.marker_version);
		stencil_hash::hash((
			line.stamp(),
			sel_span,
			marker_key,
			ahead_key,
			bar_key,
			bar.is_some().then_some(self.cols),
		))
	}

	/// Per-row content stamp for a frozen synchronized-update row.
	fn frozen_row_stamp(
		line: &Line,
		frozen_version: u64,
		abs: u64,
		selection: Option<Selection>,
		has_marker: bool,
		marker_version: u64,
		cols: u16,
	) -> u64 {
		let sel_span = selection.and_then(|s| s.span(abs, line.cells().len()));
		let bar = line.bar.as_ref();
		let bar_key = bar.map(|b| (std::sync::Arc::as_ptr(&b.bar).addr(), b.state as u8, b.status()));
		stencil_hash::hash((
			frozen_version,
			line.stamp(),
			sel_span,
			has_marker.then_some(marker_version),
			bar_key,
			bar.is_some().then_some(cols),
		))
	}

	/// The runs of `line`, absolute line `abs`, with `selection` and virtual
	/// `marker` highlighted ([`Screen::runs`]).
	fn line_runs(
		line: &Line,
		selection: Option<Selection>,
		marker: Option<&Marker>,
		abs: u64,
	) -> Vec<Run> {
		let span = selection.and_then(|s| s.span(abs, line.cells().len()));
		let selected =
			|col: usize| span.is_some_and(|span| selection::covers(span, line.cells(), col));
		let end = line
			.cells()
			.iter()
			.enumerate()
			.rposition(|(col, cell)| !cell.is_default_blank() || selected(col))
			// A wide character's spacer, a default blank itself, goes with it.
			.map_or_default(|last| {
				let wide = line.cells()[last].width() == Width::Wide;
				(last + 1 + usize::from(wide)).min(line.cells().len())
			});
		let mut virtual_marks = Vec::new();
		if let Some(marker) = marker {
			let mut scratch = marks::LineScratch::default();
			marks::mark_columns_into(line, marker, &mut virtual_marks, &mut scratch);
		}
		let mut runs: Vec<Run> = Vec::new();
		// The packed pen of the last run, compared instead of its `Pen`.
		let mut style = Style::DEFAULT;
		// Whether the last run holds wide characters.
		let mut wide = false;
		let mut col = 0;
		while col < end {
			let cell = line.cells()[col];
			// A block's text is reported once, by its top-left cell.
			if let Some(block) = cell.multicell()
				&& !block.is_origin()
			{
				col += 1;
				continue;
			}
			let selected = selected(col);
			let mark = virtual_marks
				.get(col)
				.copied()
				.unwrap_or(0)
				.max(cell.mark());
			// A spacer goes with the wide character before it.
			let cell_wide = cell.width() != Width::Narrow;
			match runs.last_mut() {
				Some(run)
					if style == cell.style()
						&& wide == cell_wide
						&& run.link == cell.link()
						&& run.mark == mark
						&& run.selected == selected
						&& run.multicell.is_none()
						&& cell.multicell().is_none() =>
				{
					let at = run.text.len();
					line.push_text(col, &mut run.text);
					if cell.has_extra() && run.clusters.is_empty() {
						run.clusters = run.text[..at]
							.char_indices()
							.map(|(i, _)| i as u32)
							.collect();
					}
					if !run.clusters.is_empty() && run.text.len() > at {
						run.clusters.push(at as u32);
					}
					run.cols += 1;
				},
				_ => {
					let mut text = String::new();
					line.push_text(col, &mut text);
					let cols = cell
						.multicell()
						.map_or(1, |block| u16::from(block.cells_wide()));
					style = cell.style();
					wide = cell_wide;
					runs.push(Run {
						text,
						clusters: if cell.has_extra() {
							vec![0]
						} else {
							Vec::new()
						},
						pen: cell.pen(),
						link: cell.link(),
						mark,
						selected,
						col: col as u16,
						cols,
						multicell: cell.multicell(),
					});
				},
			}
			col += 1;
		}
		runs
	}

	///
	/// The main screen's logical lines — its scrollback and its grid together
	/// — are rewrapped with [`crate::reflow`], the cursor and both savepoints
	/// tracked through it; the alternate screen is only truncated or padded
	/// (never rewrapped), as kitty does. A shell prompt the shell is about to
	/// redraw stays where it is, new space is filled from the scrollback when
	/// `scrollback_fill_enlarged_window` is set, margins are reset, tab stops
	/// survive up to the new width (new columns get the default every-8 ones)
	/// and any selection is dropped.
	/// Whether older cold scrollback pages are parked at a prior width
	/// waiting for [`Screen::settle_reflow`].
	#[must_use]
	pub const fn has_deferred_reflow(&self) -> bool {
		self.deferred_history.is_some()
	}

	/// Rewraps any deferred cold scrollback pages to the current column width
	/// and splices them back onto `self.history`. If the screen returned to
	/// the pages' original width, splices them in O(1) without decompression.
	pub fn settle_reflow(&mut self) {
		let Some(deferred) = self.deferred_history.take() else {
			return;
		};
		let old_len = deferred.history.len();
		if old_len == 0 {
			return;
		}
		if deferred.width == self.cols {
			self.history.prepend_fast(deferred.history);
			self.trim_history();
			self.touch();
			return;
		}
		let _span =
			tracing::trace_span!("reflow_settle", lines = old_len, cols = self.cols).entered();
		let mut rewrap = reflow::Reflow::new(Rewrapped::new(0), self.cols, &mut [], old_len);
		for line in deferred.history.into_lines() {
			rewrap.push(line);
		}
		let Rewrapped { history: rewrapped, .. } = rewrap.finish();
		let new_len = rewrapped.len();
		self.history.prepend_fast(rewrapped);
		let delta = new_len as i64 - old_len as i64;
		if delta != 0 {
			self.pushed = (self.pushed as i64 + delta).max(self.history.len() as i64) as u64;
			for (abs, _) in &mut self.surface_anchors {
				*abs = abs.wrapping_add_signed(delta);
			}
			for (abs, _) in &mut *self.bar_index {
				*abs = abs.wrapping_add_signed(delta);
			}
			self.elide_shift(delta);
			if let Some(row) = &mut self.command_row {
				*row = row.wrapping_add_signed(delta);
			}
			self.selection = SelectionState::None;
		}
		self.renumber(0);
		self.trim_history();
		self.offset = self.offset.min(self.history.len());
		self.touch();
	}

	/// Resizes interactively during a drag: keeps older landmark-free cold
	/// scrollback pages packed at their prior width so each drag frame only
	/// rewraps the visible viewport, hot tail, and live grid.
	pub fn resize_interactive(&mut self, cols: u16, rows: u16) {
		let (cols_u, rows_u) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
		if (cols_u, rows_u) == (self.cols, self.rows) {
			return;
		}
		if cols_u != self.cols && self.deferred_history.is_none() && !self.blocks {
			let keep = self.offset + rows_u.max(self.rows) + 256;
			let oldest = self.pushed - self.history.len() as u64;
			let mut max_prefix = self.history.len();
			if let Some(abs) = self.elide_oldest_abs() {
				max_prefix = max_prefix.min(usize::try_from(abs.saturating_sub(oldest)).unwrap_or(0));
			}
			if let Some((abs, _)) = self.surface_anchors.front() {
				max_prefix = max_prefix.min(usize::try_from(abs.saturating_sub(oldest)).unwrap_or(0));
			}
			if let Some((abs, _)) = self.bar_index.front() {
				max_prefix = max_prefix.min(usize::try_from(abs.saturating_sub(oldest)).unwrap_or(0));
			}
			if let Some(prefix) = self.history.split_cold_prefix(keep, max_prefix) {
				self.deferred_history = Some(DeferredHistory { history: prefix, width: self.cols });
			}
		}
		self.resize_inner(cols_u, rows_u);
	}

	/// Resizes the screen to `cols`×`rows`, settling any deferred cold reflow
	/// when width changes.
	pub fn resize(&mut self, cols: u16, rows: u16) {
		let (cols, rows) = (usize::from(cols.max(1)), usize::from(rows.max(1)));
		if (cols, rows) == (self.cols, self.rows) {
			return;
		}
		if cols != self.cols {
			self.settle_reflow();
		}
		self.resize_inner(cols, rows);
	}

	/// Shared resize implementation; fast-paths height-only resizes without
	/// unpacking or rewrapping scrollback when `cols == self.cols`.
	fn resize_inner(&mut self, cols: usize, rows: usize) {
		self.touch();
		// The frame a held synchronized update froze has the old size: the
		self.set_synchronized(false);
		let old_cols = self.cols;
		let main_active = !self.alt_screen();
		// kitty measures the lines below the cursor before the resize for
		// `scrollback_fill_enlarged_window`.
		let lines_after_cursor = self.rows - self.cursor.row;
		let cursor = (self.cursor.row.min(self.rows - 1), self.cursor.col);
		let main_saved =
			self.saved[0].map(|saved| (saved.cursor.row.min(self.rows - 1), saved.cursor.col));
		let alt_saved =
			self.saved[1].map(|saved| (saved.cursor.row.min(self.rows - 1), saved.cursor.col));

		// The shell is about to redraw the prompt the cursor is on: take those
		let (prompt_lines, prompt_above_cursor) = if main_active {
			self.take_current_prompt()
		} else {
			(Vec::new(), 0)
		};
		self.prompt_redraw |= !prompt_lines.is_empty();

		// The main buffer: height-only resize (`cols == old_cols`) skips
		// decoding and rewrapping the scrollback when the seam is clean.
		let history_len = self.history.len();
		let mut main_grid = self
			.main_stash
			.take()
			.unwrap_or_else(|| std::mem::take(&mut self.grid));
		let grid_content = reflow::content_rows(main_grid.iter());
		let content_before = history_len + grid_content;
		let mut track = vec![
			// The main savepoint, then the cursor (which is only tracked on
			// the main screen), then where the source grid begins: kitty keeps
			// writing into the destination scrollback until the source reaches
			// its grid, so the rows before that point are the new scrollback.
			(
				history_len + main_saved.map_or_default(|saved| saved.0),
				main_saved.map_or_default(|saved| saved.1),
			),
			(history_len + cursor.0, cursor.1),
			(history_len, 0),
		];
		let seam_clean = history_len == 0
			|| self
				.history
				.get(history_len - 1)
				.is_some_and(|line| !line.wrapped);
		let content = if grid_content > 0 {
			content_before
		} else {
			self
				.history
				.rposition(reflow::has_content)
				.map_or_default(|row| row + 1)
		};
		let height_only = cols == old_cols && !self.blocks && seam_clean && content >= history_len;
		let (main_len, grid_start, main_fitted) = if height_only {
			let end = reflow::content_end(content, &track, |row| match row.checked_sub(history_len) {
				Some(row) => main_grid.get(row),
				None => self.history.get(row),
			});
			let grid_end = end.saturating_sub(history_len).min(main_grid.len());
			let main_len = if end == 0 { 0 } else { history_len + grid_end };
			for point in &mut track {
				point.1 = point.1.min(cols - 1);
				if point.0 >= main_len && main_len > 0 {
					point.0 = main_len;
				}
			}
			let grid_start = if history_len == 0 {
				0
			} else {
				history_len.min(main_len)
			};
			let main_fitted =
				Fitted { content_before, content_after: main_len.saturating_sub(grid_start).min(rows) };
			let split = main_len.saturating_sub(rows).max(grid_start).min(main_len);
			let spill = split.saturating_sub(history_len);
			for _ in 0..spill {
				if let Some(mut line) = main_grid.pop_front() {
					line.truncate(line.content_len());
					let anchor = line.surface;
					self.bar_line_pushed(self.pushed, &line);
					self.history.push_back(line);
					self.pushed += 1;
					if let Some(key) = anchor {
						self.surface_anchors.push_back((self.pushed - 1, key));
					}
				}
			}
			main_grid.truncate(main_len.saturating_sub(split));
			(main_len, grid_start, main_fitted)
		} else {
			// Width changed (or seam/block requires full rewrap): rewrap
			// scrollback and grid together.
			track.extend(self.elide_track(history_len));
			let end = reflow::content_end(content, &track, |row| match row.checked_sub(history_len) {
				Some(row) => main_grid.get(row),
				None => self.history.get(row),
			});
			let mut rewrap = reflow::Reflow::new(Rewrapped::new(rows), cols, &mut track, end);
			{
				let _span = tracing::trace_span!("reflow", lines = history_len + main_grid.len(), cols)
					.entered();
				for line in std::mem::take(&mut self.history)
					.into_lines()
					.chain(main_grid)
				{
					rewrap.push(line);
				}
			}
			let mut out = rewrap.finish();
			let main_len = out.len();
			// With no scrollback the reflowed rows all belong to the grid; with
			// one, the row its first cell landed in belongs to the scrollback too
			// when it already holds scrollback text.
			let grid_start = if history_len == 0 {
				0
			} else if track[2].0 >= main_len {
				main_len
			} else {
				track[2].0 + usize::from(track[2].1 > 0)
			};
			let main_fitted = Fitted {
				content_before,
				content_after: main_len.saturating_sub(grid_start).min(rows),
			};
			let split = main_len.saturating_sub(rows).max(grid_start).min(main_len);
			main_grid = out.grid_from(split);
			let Rewrapped { history, surfaces, bars, .. } = out;
			// The rewrap changes how many lines the scrollback holds, not how
			// many left it before: absolute numbers keep counting from there, so
			// `pushed` never falls below the scrollback's length.
			self.pushed = self.pushed - history_len as u64 + history.len() as u64;
			if history_len > 0 && cols != old_cols {
				self.renumber(0);
			}
			self.history = history;
			self.surface_history_rebuilt(surfaces);
			self.bar_history_rebuilt(bars);
			self.elide_rebuilt(&track[3..]);
			(main_len, grid_start, main_fitted)
		};
		// Rewrapped narrower, the scrollback can hold more rows than its cap.
		self.trim_history();
		// The reflow leaves its rows unpadded; the grid's take the full width.
		for line in &mut main_grid {
			line.pad(cols);
		}
		main_grid.resize_with(rows, || Line::blank(cols, Color::Default));
		// A tracked row of the reflow is a row of the whole stream: the grid's
		// rows start at `grid_start`.
		let to_grid_row = |row: usize| row.saturating_sub(grid_start).min(rows - 1);

		// The alternate buffer: fitted, never rewrapped. Rows it loses at the
		// bottom may hold part of an OSC 66 block, which only makes sense
		// whole, so any block reaching them is cleared first.
		let alt_fitted = if main_active {
			Fitted::default()
		} else {
			if self.grid.len() > rows {
				self.clear_multicells_intersecting(rows..self.grid.len(), 0..self.cols, false);
			}
			fit_grid(&mut self.grid, cols, rows)
		};

		// Where the cursor and the savepoints land. On the alternate screen
		// the cursor is only clamped (no rewrap tracked it).
		let mut cursor_row = if main_active {
			to_grid_row(track[1].0)
		} else {
			cursor.0.min(rows - 1)
		};
		let mut cursor_col = track[1].1.min(cols - 1);
		let mut index_after = false;
		if main_active {
			// A cursor that was below the content goes to the first row after
			// the reflowed content; when that is past the bottom of the grid,
			// kitty scrolls one line up to make room for it.
			if content_before > 0 && track[1].0 >= main_len {
				cursor_row = main_fitted.content_after;
				if cursor_row >= rows {
					cursor_row = rows - 1;
					index_after = true;
				}
			}
		} else {
			if alt_fitted.content_before > 0 && cursor.0 >= alt_fitted.content_before {
				cursor_row = alt_fitted.content_after.min(rows - 1);
			}
			cursor_col = cursor.1.min(cols - 1);
		}
		let main_saved_dest = (to_grid_row(track[0].0), track[0].1.min(cols - 1));

		self.cols = cols;
		self.rows = rows;
		if main_active {
			self.grid = main_grid;
			self.main_stash = None;
		} else {
			self.main_stash = Some(main_grid);
		}
		self.cursor.row = cursor_row;
		self.cursor.col = cursor_col;
		self.cursor.wrap_pending = false;
		self.reached = 0;
		self.saved[0] = self.saved[0].map(|mut saved| {
			saved.cursor.row = main_saved_dest.0;
			saved.cursor.col = main_saved_dest.1;
			saved
		});
		self.saved[1] = self.saved[1].map(|mut saved| {
			saved.cursor.row = alt_saved.map_or_default(|saved| saved.0).min(rows - 1);
			saved.cursor.col = alt_saved.map_or_default(|saved| saved.1).min(cols - 1);
			saved
		});
		self.top = 0;
		self.bottom = rows - 1;
		self.tabs = resized_tabs(&self.tabs, cols);
		self.offset = self.offset.min(self.history.len());
		self.last_visited_prompt = None;
		self.selection = SelectionState::None;
		self.rewrap_pager(cols);

		// content by scrolling the top row into the scrollback.
		if index_after {
			self.index_up(0, rows - 1, 1, true);
		}
		// A taller window is filled with lines from the scrollback when asked.
		if main_active && self.config.scrollback_fill_enlarged_window {
			while self.cursor.row + 1 < rows && rows - self.cursor.row > lines_after_cursor {
				if !self.pull_down_from_history() {
					break;
				}
				self.cursor.row += 1;
				if let Some(saved) = &mut self.saved[0] {
					saved.cursor.row = (saved.cursor.row + 1).min(rows - 1);
				}
			}
		}
		// The placements move up with the rows that left the top of the grid.
		let fitted = if main_active { main_fitted } else { alt_fitted };
		self.graphics_on_resize(
			old_cols,
			cols,
			fitted.content_before.saturating_sub(fitted.content_after),
		);

		// Put the prompt back where it was, unreflowed, so it does not flicker
		// before the shell redraws it.
		if !prompt_lines.is_empty() {
			let start = self.cursor.row.saturating_sub(prompt_above_cursor);
			for (offset, line) in prompt_lines.into_iter().enumerate() {
				let Some(row) = self.grid.get_mut(start + offset) else {
					break;
				};
				let mut line = line;
				line.fit(cols);
				*row = line;
			}
		}
		self.ahead_resized();
	}

	/// Takes the rows of the prompt the cursor is on out of the grid, blanking
	/// [`Screen::current_prompt`].
	fn take_current_prompt(&mut self) -> (Vec<Line>, usize) {
		let Some(first) = self.current_prompt() else {
			return (Vec::new(), 0);
		};
		let mut saved = Vec::with_capacity(self.rows - first);
		let mut above = 0;
		for row in first..self.rows {
			saved.push(self.grid[row].clone());
			self.grid[row] = self.default_line();
			if row <= self.cursor.row {
				// A cell holding a space keeps this row through the reflow
				if let Some(cell) = self.grid[row].cells_mut().first_mut() {
					cell.set_ch(' ');
				}
				if row < self.cursor.row {
					above += 1;
				}
			}
		}
		(saved, above)
	}

	/// The first row of the prompt the cursor is on when the shell redraws
	/// it on a resize: `None` when the shell does not redraw prompts, when
	/// no prompt mark is found above the cursor, or when the search reaches
	/// command output first.
	fn current_prompt(&self) -> Option<usize> {
		if !self.prompt_settings().redraws_prompts {
			return None;
		}
		self.prompt_row()
	}

	/// The first row of the prompt the cursor is on: `None` when no prompt
	/// mark is found above the cursor, or when the search reaches command
	/// output first.
	fn prompt_row(&self) -> Option<usize> {
		let mut row = self.cursor.row;
		loop {
			match self.grid[row].prompt {
				Prompt::Start | Prompt::Secondary => return Some(row),
				Prompt::Output => return None,
				Prompt::None => {},
			}
			row = row.checked_sub(1)?;
		}
	}

	/// Whether the shell sits at a prompt it redraws when told a new size
	/// (shell integration, main screen): [`Screen::resize`] keeps the
	/// prompt's rows out of the reflow for it. A redraw written for one
	/// width that lands on a screen of another leaves a copy of the prompt
	/// behind, so views resizing continuously tell such a shell only the
	/// size they settle on ([`crate::Terminal::reflow_pixels`]).
	#[must_use]
	pub fn redraws_prompt(&self) -> bool {
		!self.alt_screen() && self.current_prompt().is_some()
	}

	/// Whether the shell waits at its prompt for input: the cursor shows on
	#[must_use]
	pub fn at_prompt(&self) -> bool {
		self.modes.show_cursor && !self.alt_screen() && self.prompt_row().is_some()
	}

	/// Whether shell integration reported that the current prompt is fully
	/// drawn (OSC 133;B). Unlike `at_prompt`, a partially drawn prompt is
	/// not ready for automatic command submission.
	#[must_use]
	pub fn shell_prompt_ready(&self) -> bool {
		self.prompt_input.is_some() && self.at_prompt() && !self.command_running
	}

	/// Whether the shell owes a redraw of its prompt: a resize kept the
	/// prompt the cursor was on out of the reflow for it to draw again at the
	/// new width ([`Screen::resize`]), and it has not completed one
	/// (`OSC 133;B`) or started a command since. Hosts that hold a size back
	/// from the shell ([`crate::Terminal::reflow_pixels`]) owe it until they
	/// tell it.
	#[must_use]
	pub const fn prompt_redraw_pending(&self) -> bool {
		self.prompt_redraw
	}

	/// Where the shell's input line starts in the viewport (row, column):
	/// the cursor's position at the `OSC 133;B` that completed the prompt
	/// the cursor is on, moved with that prompt's rows. `None` without one,
	/// while a command runs, in the alternate screen and when it lies
	/// outside the viewport. Unlike [`Screen::shell_prompt_ready`] a hidden
	/// cursor (a shell redrawing its line) still counts.
	#[must_use]
	pub fn input_start(&self) -> Option<(u16, u16)> {
		let (below, col) = self.prompt_input?;
		if self.alt_screen() || self.command_running || col >= self.cols {
			return None;
		}
		let row = self.prompt_row()? + below + self.offset;
		(row < self.rows).then_some((row as u16, col as u16))
	}

	/// Takes the pending answers to terminal queries, TSP replies and errors
	/// included: what a pty would write back to the program. Hosts without a
	/// pty (headless renders) read them here.
	pub fn take_replies(&mut self) -> Vec<u8> {
		std::mem::take(&mut self.replies)
	}

	/// Keeps the answers to TSP messages (`hello`, op errors, `gone`) apart
	/// from the other replies, for [`Screen::take_surface_answers`]: a tmux
	/// server in front of the program answers its terminal queries, but
	/// only Tern answers TSP.
	pub fn set_surface_answers_apart(&mut self, apart: bool) {
		self.surface_answers = apart.then(Vec::new);
	}

	/// Takes the answers to TSP messages kept apart
	/// ([`Screen::set_surface_answers_apart`]); empty otherwise, where they
	/// are among [`Screen::take_replies`].
	pub fn take_surface_answers(&mut self) -> Vec<u8> {
		self.surface_answers.as_mut().map_or_default(std::mem::take)
	}

	/// Queues a `kitten ssh` request. A screen nobody answers for (a
	/// headless render) keeps only the first few.
	fn kitten_request(&mut self, request: crate::kitten::Request) {
		/// More than one kitten waiting at once is already unusual.
		const MAX_PENDING: usize = 16;
		if self.kittens.len() < MAX_PENDING {
			self.kittens.push(request);
		}
	}

	/// Takes the pending `kitten ssh` requests, oldest first.
	pub(crate) fn take_kitten_requests(&mut self) -> Vec<crate::kitten::Request> {
		std::mem::take(&mut self.kittens)
	}

	/// Whether the cursor is at the start of its line.
	#[cfg(unix)]
	pub(crate) const fn at_line_start(&self) -> bool {
		self.cursor.col == 0
	}

	const fn blank(&self) -> Cell {
		Cell::erased(self.cursor.style)
	}

	/// A blank row of default cells: rows scrolled in, inserted or moved from
	fn default_line(&self) -> Line {
		Line::blank(self.cols, Color::Default)
	}

	/// A row erased in the cursor's colors (erase in display).
	fn erased_line(&self) -> Line {
		Line::from_cells(vec![self.blank(); self.cols])
	}

	/// while a wrap is pending.
	const fn cursor_x(&self) -> usize {
		self.cursor.col + if self.cursor.wrap_pending { 1 } else { 0 }
	}

	/// Whether the cursor is inside the scroll region.
	const fn in_margins(&self) -> bool {
		self.top <= self.cursor.row && self.cursor.row <= self.bottom
	}

	/// row to the scroll region when the cursor is inside it and origin mode
	fn ensure_bounds(&mut self, force_margins: bool, in_margins: bool) {
		let (top, bottom) = if in_margins && (force_margins || self.modes.origin) {
			(self.top, self.bottom)
		} else {
			(0, self.rows - 1)
		};
		self.cursor.col = self.cursor.col.min(self.cols - 1);
		self.cursor.row = self.cursor.row.clamp(top, bottom);
		self.cursor.wrap_pending = false;
	}

	/// the scroll region in origin mode.
	fn cursor_position(&mut self, line: usize, column: usize) {
		let in_margins = self.in_margins();
		let mut line = line.max(1) - 1;
		let column = column.max(1) - 1;
		if self.modes.origin {
			line += self.top;
			line = line.clamp(self.top, self.bottom);
		}
		self.cursor.row = line;
		self.cursor.col = column;
		self.ensure_bounds(false, in_margins);
	}

	fn cursor_to_line(&mut self, line: usize) {
		self.cursor_position(line, self.cursor_x() + 1);
	}

	fn cursor_to_column(&mut self, column: usize) {
		let x = column.max(1) - 1;
		if x != self.cursor_x() {
			self.cursor.col = x;
			self.cursor.wrap_pending = false;
			let in_margins = self.in_margins();
			self.ensure_bounds(false, in_margins);
		}
	}

	fn cursor_forward(&mut self, count: usize) {
		let count = count.max(1);
		let in_margins = self.in_margins();
		self.cursor.col = self.cursor_x() + count;
		self.cursor.wrap_pending = false;
		self.ensure_bounds(false, in_margins);
	}

	/// previous row instead of stopping at column 0; CUB does not.
	fn cursor_back(&mut self, count: usize, previous_line: bool) {
		let count = count.max(1);
		let in_margins = self.in_margins();
		let top = if in_margins && self.modes.origin {
			self.top
		} else {
			0
		};
		let mut left = count;
		let mut x = self.cursor_x();
		let mut row = self.cursor.row;
		while left > 0 {
			if left <= x {
				x -= left;
				left = 0;
			} else if x > 0 {
				left -= x;
				x = 0;
			} else if row == top || !previous_line {
				left = 0;
			} else {
				left -= 1;
				row -= 1;
				x = self.cols - 1;
			}
		}
		self.cursor.row = row;
		self.cursor.col = x;
		self.cursor.wrap_pending = false;
	}

	/// CUU/CUD/CNL/CPL: moves `count` rows up or down, clamping at the scroll
	fn cursor_vertical(&mut self, count: usize, up: bool, carriage_return: bool) {
		let in_margins = self.in_margins();
		let count = count.max(1);
		self.cursor.row = if up {
			self.cursor.row.saturating_sub(count)
		} else {
			self.cursor.row.saturating_add(count)
		};
		if carriage_return {
			self.cursor.col = 0;
			self.cursor.wrap_pending = false;
		}
		self.ensure_bounds(true, in_margins);
	}

	/// HT under autowrap: a tab at or past the right margin is discarded and
	/// the line continues on the next row (xterm's behavior), matching
	fn control_tab(&mut self) {
		if self.cursor_x() >= self.cols {
			if self.modes.autowrap {
				self.grid[self.cursor.row].wrapped = true;
				self.linefeed();
				self.cursor.col = 0;
				return;
			}
			self.cursor.col = self.cols - 1;
			self.cursor.wrap_pending = false;
			self.split_wide(self.cursor.row, self.cols - 1);
		}
		self.tab();
	}

	/// HT: moves to the next tab stop (or the last column), blanking the
	fn tab(&mut self) {
		let x = self.cursor_x();
		let found = self
			.tabs
			.get(x + 1..)
			.and_then(|tabs| tabs.iter().position(|&stop| stop))
			.map_or(self.cols - 1, |at| x + 1 + at);
		if found == x {
			return;
		}
		if x < self.cols {
			self.grid[self.cursor.row].space_out(x, found);
		}
		self.cursor.col = found;
		self.cursor.wrap_pending = false;
	}

	fn back_tab(&mut self, count: usize) {
		let mut left = count.max(1);
		while left > 0 && self.cursor_x() > 0 {
			left -= 1;
			let mut found = None;
			for col in (0..self.cursor_x()).rev() {
				if self.tabs[col] {
					found = Some(col);
					break;
				}
			}
			self.cursor.col = found.unwrap_or(0);
			self.cursor.wrap_pending = false;
		}
	}

	/// HTS: sets a tab stop at the cursor column.
	fn set_tab_stop(&mut self) {
		let x = self.cursor_x();
		if x < self.cols {
			self.tabs[x] = true;
		}
	}

	/// TBC: `0` clears the stop at the cursor, `3` clears every stop.
	fn clear_tab_stop(&mut self, how: u32) {
		match how {
			0 => {
				let x = self.cursor_x();
				if x < self.cols {
					self.tabs[x] = false;
				}
			},
			3 => self.tabs.fill(false),
			_ => {},
		}
	}

	/// DECST8C (`CSI ? 5 W`): every-8-columns stops again.
	fn reset_tab_stops(&mut self) {
		self.tabs = default_tabs(self.cols);
	}

	/// main-screen region whose top margin is 0 enter the scrollback.
	fn index_up(&mut self, top: usize, bottom: usize, n: usize, add_to_history: bool) {
		let n = n.min(bottom + 1 - top);
		if n == 0 {
			return;
		}
		self.clear_scrolled_multicells(top, bottom, n);
		self.reline_within(top, bottom);
		let add_to_history = add_to_history && top == 0 && !self.alt_screen();
		let end = self.pushed + bottom as u64 + 1;
		if !add_to_history {
			self
				.selection
				.scroll(self.pushed + top as u64..end, -(n as i64));
		} else if bottom + 1 < self.rows {
			// The history and the scrolling rows keep their absolute numbers.
			// Only the fixed rows below the margin acquire new ones.
			self.selection.scroll(end..u64::MAX, n as i64);
		}
		if top == 0 && bottom + 1 == self.grid.len() {
			self.grid.rotate_left(n);
		} else {
			self.grid.make_contiguous()[top..=bottom].rotate_left(n);
		}
		for row in bottom + 1 - n..=bottom {
			if add_to_history {
				// A row leaving for the scrollback gives its place to one
				// in a buffer the packer returned, blanked as far as it was
				// written.
				let blank = self
					.history
					.spare(self.cols)
					.unwrap_or_else(|| Line::blank(self.cols, Color::Default));
				let old = std::mem::replace(&mut self.grid[row], blank);
				self.push_history(old);
			} else {
				self.grid[row].reset(self.cols);
			}
		}
	}

	/// blanking the top rows.
	fn index_down(&mut self, top: usize, bottom: usize, n: usize) {
		let n = n.min(bottom + 1 - top);
		if n == 0 {
			return;
		}
		let start = self.pushed + top as u64;
		let end = self.pushed + bottom as u64 + 1;
		self.selection.scroll(start..end, n as i64);
		self.rotate_down(top, bottom, n);
	}

	/// Moves the grid cells after selection accounting, shared with scrollback
	/// restoration.
	fn rotate_down(&mut self, top: usize, bottom: usize, n: usize) {
		self.clear_scrolled_multicells(top, bottom, n);
		self.reline_within(top, bottom);
		if top == 0 && bottom + 1 == self.grid.len() {
			self.grid.rotate_right(n);
		} else {
			self.grid.make_contiguous()[top..=bottom].rotate_right(n);
		}
		for row in top..top + n {
			self.grid[row] = self.default_line();
		}
	}

	/// Rows `top..=bottom` shift: the cursor's row takes another line when
	/// among them ([`Screen::line_generation`]).
	const fn reline_within(&mut self, top: usize, bottom: usize) {
		if top <= self.cursor.row && self.cursor.row <= bottom {
			self.relined += 1;
		}
	}

	/// The `n` rows at each edge of a scrolling region lose their content
	/// (the wrapped-around rows are blanked and the rows leaving it either
	/// enter the scrollback or come back blank), so a block reaching into
	/// them must go whole; a block strictly inside the region survives, as
	/// in kitty.
	fn clear_scrolled_multicells(&mut self, top: usize, bottom: usize, n: usize) {
		if !self.blocks {
			return;
		}
		self.clear_multicells_intersecting(top..(top + n).min(bottom + 1), 0..self.cols, false);
		self.clear_multicells_intersecting(bottom + 1 - n..bottom + 1, 0..self.cols, false);
	}

	fn scroll_up(&mut self, count: usize) {
		let count = count.min(self.rows);
		self.graphics_scroll(-(count as i32), self.top, self.bottom);
		self.index_up(self.top, self.bottom, count, true);
	}

	fn scroll_down(&mut self, count: usize) {
		let count = count.min(self.rows);
		self.graphics_scroll(count as i32, self.top, self.bottom);
		self.index_down(self.top, self.bottom, count.min(self.rows));
	}

	/// `CSI Ps + T`: scrolls the region down, filling the new top rows from
	fn unscroll(&mut self, count: usize) {
		let fill = !self.alt_screen();
		let limit = if fill {
			self.rows.max(self.history.len())
		} else {
			self.rows
		};
		let n = count.min(limit).min(self.bottom + 1 - self.top);
		self.graphics_scroll(n as i32, self.top, self.bottom);
		for _ in 0..n {
			if let Some(mut line) = fill.then(|| self.pop_history()).flatten() {
				// The popped row becomes grid row zero. The scrolling rows keep
				// their absolute numbers, except the discarded bottom row. Fixed
				// rows outside the margins now have absolute numbers one smaller.
				let old_top = self.pushed + 1;
				if self.top > 0 {
					self
						.selection
						.scroll(old_top..old_top + self.top as u64, -1);
				}
				self
					.selection
					.scroll(old_top + self.bottom as u64..u64::MAX, -1);
				self.rotate_down(self.top, self.bottom, 1);
				line.fit(self.cols);
				line.wrapped = false;
				self.grid[0] = line;
				// The rest of a block this line was part of is still in the
				// scrollback, so its cells cannot refer to it any more.
				self.clear_multicells_in(0, 0, self.cols, false);
			} else {
				self.index_down(self.top, self.bottom, 1);
			}
		}
	}

	/// INDEX/IND/LF: moves down a row, scrolling at the bottom margin.
	fn index(&mut self) {
		if self.cursor.row == self.bottom {
			if self.alt_screen()
				&& self.top == 0
				&& self.bottom + 1 == self.rows
				&& !self.blocks
				&& matches!(self.selection, SelectionState::None)
			{
				// A full-screen alternate-buffer index just recycles its first
				// row at the back. There's no history or selection to move.
				if self.graphics_alt.has_any_images() {
					self.graphics_scroll(-1, self.top, self.bottom);
				}
				self.grid[0].reset(self.cols);
				self.grid.rotate_left(1);
				self.relined += 1;
			} else {
				self.graphics_scroll(-1, self.top, self.bottom);
				self.index_up(self.top, self.bottom, 1, true);
			}
		} else {
			self.cursor_vertical(1, false, false);
		}
		self.prompt_bar_newline();
	}

	/// LF/VT/FF: index, plus a carriage return in LNM mode
	fn linefeed(&mut self) {
		let in_margins = self.in_margins();
		self.index();
		if self.modes.newline {
			self.cursor.col = 0;
			self.cursor.wrap_pending = false;
		}
		self.ensure_bounds(false, in_margins);
	}

	/// RI (`ESC M`): moves up a row, scrolling down at the top margin.
	fn reverse_index(&mut self) {
		if self.cursor.row == self.top {
			self.graphics_scroll(1, self.top, self.bottom);
			self.index_down(self.top, self.bottom, 1);
		} else {
			self.cursor_vertical(1, true, false);
		}
	}

	/// Takes the oldest line out of the scrollback (unscroll), keeping the
	/// absolute line numbers of what is left and the viewport on its text.
	fn pop_history(&mut self) -> Option<Line> {
		if self.history.is_empty() && self.deferred_history.is_some() {
			self.settle_reflow();
		}
		let line = self.history.pop_back();
		if let Some(line) = &line {
			self.pushed -= 1;
			// The next line pushed takes its number: a mirror whose
			// scrollback ended past it (or lacks it) numbers it otherwise.
			self.renumber(self.pushed);
			self.offset = self.offset.saturating_sub(1).min(self.history.len());
			self.surface_line_popped(line);
			self.bar_index_trim();
			self.elide_trim();
		}
		line
	}

	/// Blanks the other half of a wide character overlapping (`row`, `col`)
	/// before that cell is overwritten.
	fn split_wide(&mut self, row: usize, col: usize) {
		// Through `Line::set`, which keeps the row's blank end.
		let line = &mut self.grid[row];
		let mut cell = line.cell(col);
		let partner = match cell.width() {
			Width::Narrow => return,
			Width::Wide => col + 1,
			Width::Spacer => col.wrapping_sub(1),
		};
		if let Some(mut other) = line.get_cell(partner) {
			other.clear_char();
			line.set(partner, other);
		}
		cell.set_width(Width::Narrow);
		line.set(col, cell);
	}

	/// Erases the left half of a wide character that lost its spacer, as
	/// (the spacer itself is dropped by whatever erase took it).
	fn erase_wide_half(&mut self, row: usize, col: usize) {
		let cell = &mut self.grid[row].cells_mut()[col];
		if cell.width() == Width::Wide {
			cell.clear_char();
		}
	}

	/// EL/ECH: erases columns `from..to` of `row` to the cursor's colors, or
	/// only their text when `text_only` (`CSI ? … K`, which keeps the colors
	fn erase(&mut self, row: usize, from: usize, to: usize, text_only: bool) {
		let to = to.min(self.cols);
		if from >= to {
			return;
		}
		self.clear_selection_on_line(row);
		self.clear_multicells_in(row, from, to, true);
		let whole = from == 0 && to == self.cols;
		if !whole {
			self.split_wide(row, from);
			self.split_wide(row, to - 1);
		}
		if text_only {
			for cell in &mut self.grid[row].cells_mut()[from..to] {
				cell.clear_char();
				cell.set_link(0);
			}
		} else {
			let blank = self.blank();
			if whole && blank == Cell::BLANK {
				self.grid[row].reset_cells(self.cols);
			} else {
				self.grid[row].erase(from, to, blank);
			}
		}
		if to >= self.cols {
			self.grid[row].wrapped = false;
		}
	}

	/// ED: erases whole rows `from..to` to the cursor's colors, dropping
	fn erase_rows(&mut self, from: usize, to: usize) {
		let to = to.min(self.rows);
		self.clear_multicells_intersecting(from..to, 0..self.cols, true);
		for row in from..to {
			self.clear_selection_on_line(row);
			self.grid[row] = self.erased_line();
		}
	}

	/// Selective ED (`CSI ? … J`): erases the text of whole rows `from..to`,
	fn erase_rows_text(&mut self, from: usize, to: usize) {
		let to = to.min(self.rows);
		self.clear_multicells_intersecting(from..to, 0..self.cols, true);
		for row in from..to {
			self.clear_selection_on_line(row);
			let line = &mut self.grid[row];
			for cell in line.cells_mut() {
				cell.clear_char();
				cell.set_link(0);
			}
			line.wrapped = false;
			line.prompt = Prompt::None;
			line.bar = None;
		}
	}

	/// ICH / insert mode: shifts the row right of the cursor by `n` cells
	fn insert_blanks(&mut self, n: usize) {
		let row = self.cursor.row;
		let col = self.cursor_x();
		let n = n.min(self.cols.saturating_sub(col));
		if n == 0 {
			return;
		}
		self.clear_selection_on_line(row);
		self.clear_multicells_in(row, col, self.cols, true);
		self.split_wide(row, col);
		let blank = self.blank();
		let cells = self.grid[row].cells_mut();
		cells[col..].rotate_right(n);
		cells[col..col + n].fill(blank);
		if cells.last().is_some_and(|cell| cell.width() == Width::Wide) {
			self.erase_wide_half(row, self.cols - 1);
		}
	}

	/// DCH: deletes `n` cells at the cursor, pulling the rest left and
	/// erasing the freed cells in the cursor's colors
	fn delete_chars(&mut self, n: usize) {
		let row = self.cursor.row;
		let col = self.cursor_x();
		let n = n.min(self.cols.saturating_sub(col));
		if n == 0 {
			return;
		}
		self.clear_selection_on_line(row);
		self.clear_multicells_in(row, col, self.cols, true);
		self.split_wide(row, col);
		self.split_wide(row, col + n - 1);
		let blank = self.blank();
		let cells = self.grid[row].cells_mut();
		cells[col..].rotate_left(n);
		cells[self.cols - n..].fill(blank);
		// A wide character whose spacer was just erased must go with it.
		let edge = self.cols - n;
		if edge > 0 {
			self.erase_wide_half(row, edge - 1);
		}
		self.grid[row].wrapped = false;
	}

	/// Saves the cursor state (DECSC), per screen buffer.
	const fn save_cursor(&mut self) {
		self.saved[self.alt_screen() as usize] = Some(Saved {
			cursor:        self.cursor,
			origin:        self.modes.origin,
			autowrap:      self.modes.autowrap,
			reverse_video: self.modes.reverse_video,
			shape:         self.cursor_shape,
			shape_set:     self.cursor_shape_set,
			blink:         self.modes.cursor_blink,
			charsets:      self.charsets,
			shift:         self.shift,
		});
	}

	/// DECRC: restores the cursor state of this buffer; with nothing saved,
	/// homes the cursor and clears origin mode, reverse video and the
	fn restore_cursor(&mut self) {
		let Some(saved) = self.saved[self.alt_screen() as usize] else {
			self.cursor_position(1, 1);
			self.modes.origin = false;
			self.modes.reverse_video = false;
			self.cursor_position(1, 1);
			self.charsets = [Charset::Ascii; 2];
			self.shift = 0;
			return;
		};
		self.modes.origin = saved.origin;
		self.modes.autowrap = saved.autowrap;
		self.modes.reverse_video = saved.reverse_video;
		self.cursor = saved.cursor;
		self.cursor_shape = saved.shape;
		self.cursor_shape_set = saved.shape_set;
		self.modes.cursor_blink = saved.blink;
		self.charsets = saved.charsets;
		self.shift = saved.shift;
		self.ensure_bounds(false, false);
	}

	/// its colors and shape.
	fn toggle_alt(&mut self, save_cursor: bool) {
		if self.alt_screen() {
			let Some(main) = self.main_stash.take() else {
				return;
			};
			self.grid = main;
			if save_cursor {
				self.restore_cursor();
			}
		} else {
			if save_cursor {
				self.save_cursor();
			}
			let main = std::mem::replace(&mut self.grid, blank_grid(self.cols, self.rows));
			self.main_stash = Some(main);
			self.cursor_position(1, 1);
			self.cursor_reset();
		}
		self.active_link = 0;
		self.offset = 0;
		self.relined += 1;
		self.selection = SelectionState::None;
		self.reached = 0;
		self.extra_cursors.clear();
		self.graphics_switch_buffer();
		self.surface_buffer_switched();
	}

	/// origin.
	fn cursor_reset(&mut self) {
		self.cursor = Cursor::default();
		self.cursor_shape = CursorShape::Block;
		self.cursor_shape_set = false;
		self.modes.cursor_blink = true;
	}

	/// pen, shape, region, tab stops, charsets, savepoints, key flags, the
	/// color stack and the extra cursors are reset and the cursor is homed;
	/// the text, the scrollback and the alternate screen stay.
	fn soft_reset(&mut self) {
		let (row, col, wrap_pending) = (self.cursor.row, self.cursor.col, self.cursor.wrap_pending);
		self.reset_state(false);
		self.cursor = Cursor::default();
		self.cursor.row = row;
		self.cursor.col = col;
		self.cursor.wrap_pending = wrap_pending;
	}

	/// RIS: everything `soft_reset` does, plus the text of the active buffer,
	/// the scrollback and the graphics are dropped and the alternate screen
	/// is left.
	fn full_reset(&mut self) {
		self.surfaces_reset();
		self.bars = bar::Bars::default();
		if self.alt_screen() {
			self.toggle_alt(true);
		}
		self.reset_state(true);
	}

	fn reset_state(&mut self, hard: bool) {
		if hard {
			self.grid = blank_grid(self.cols, self.rows);
			self.relined += 1;
			self.clear_history();
			self.reached = 0;
			self.graphics_reset(true);
		}
		self.modes = Modes { win32_input: self.modes.win32_input, ..Modes::default() };
		// The mode's reset ends a held synchronized update.
		self.frozen = None;
		self.saved_modes = SavedModes::default();
		self.active_link = 0;
		self.palette.reset();
		self.charsets = [Charset::Ascii; 2];
		self.shift = 0;
		self.top = 0;
		self.bottom = self.rows - 1;
		self.tabs = default_tabs(self.cols);
		self.cursor_reset();
		self.saved = [None, None];
		self.selection = SelectionState::None;
		self.extra_cursors.clear();
		self.extra_cursor_color = [ExtraCursorColor::None; 2];
		self.key_flags = [KeyFlagStack::new(), KeyFlagStack::new()];
		self.command_key_depth = None;
		self.last_char = None;
		self.title_stack.clear();
		self.pointers[0].reset();
		self.pointers[1].reset();
		self.reset_extended_state(hard);
		self.offset = 0;
		self.cursor_position(1, 1);
	}
}

/// rows past the new height are dropped from the bottom, blank rows pad the
/// bottom, and the caller clamps the cursors. Only the alternate screen is
/// resized this way; the main screen is rewrapped with [`reflow::Reflow`].
fn fit_grid(lines: &mut VecDeque<Line>, cols: usize, rows: usize) -> Fitted {
	for line in lines.iter_mut() {
		line.fit(cols);
	}
	let content_before = reflow::content_rows(lines.iter());
	lines.truncate(rows);
	lines.resize_with(rows, || Line::blank(cols, Color::Default));
	Fitted { content_before, content_after: content_before.min(rows) }
}

#[derive(Clone, Copy, Debug, Default)]
struct Fitted {
	/// Rows holding content before the resize.
	content_before: usize,
	/// Rows holding content after the resize.
	content_after:  usize,
}

/// The main screen's rows as a resize rewraps them ([`reflow::Reflow`]):
/// the newest `keep` (the new height) wait in `grid`, which takes its rows
/// from the end once the rewrap is done; older ones go straight into the new
/// scrollback, trimmed like any row scrolling off ([`Screen::push_history`]),
/// so the rewrapped scrollback is packed as it grows rather than held whole.
struct Rewrapped {
	/// The new scrollback.
	history:  scrollback::Scrollback,
	/// The newest rows, at most `keep`.
	grid:     VecDeque<Line>,
	/// Rows `grid` holds at most: the new height.
	keep:     usize,
	/// Surfaces anchored in `history`: (index, surface), oldest first.
	surfaces: Vec<(usize, SurfaceId)>,
	/// Prompt bars in `history`: (index, bar), oldest first.
	bars:     Vec<(usize, RowBar)>,
}

impl Rewrapped {
	/// No rows yet, the newest `keep` to be kept for the grid.
	fn new(keep: usize) -> Self {
		Self {
			history: scrollback::Scrollback::new(),
			grid: VecDeque::with_capacity(keep + 1),
			keep,
			surfaces: Vec::new(),
			bars: Vec::new(),
		}
	}

	/// Moves a row into the scrollback, noting its surface and bar.
	fn retire(&mut self, mut line: Line) {
		line.truncate(line.content_len());
		let at = self.history.len();
		if let Some(key) = line.surface {
			self.surfaces.push((at, key));
		}
		if let Some(bar) = &line.bar {
			self.bars.push((at, bar.clone()));
		}
		self.history.push_back(line);
	}

	/// The grid: the rows from `at` on, those before it joining the
	/// scrollback.
	fn grid_from(&mut self, at: usize) -> VecDeque<Line> {
		while self.history.len() < at
			&& let Some(line) = self.grid.pop_front()
		{
			self.retire(line);
		}
		std::mem::take(&mut self.grid)
	}
}

impl reflow::Output for Rewrapped {
	fn len(&self) -> usize {
		self.history.len() + self.grid.len()
	}

	fn push(&mut self, line: Line) {
		self.grid.push_back(line);
		if self.grid.len() > self.keep
			&& let Some(oldest) = self.grid.pop_front()
		{
			self.retire(oldest);
		}
	}

	fn put_bar(&mut self, index: usize, bar: RowBar) {
		if let Some(at) = index.checked_sub(self.history.len()) {
			if let Some(line) = self.grid.get_mut(at) {
				line.bar.get_or_insert(bar);
			}
			return;
		}
		// Only the first row of a logical line takes a bar, and the rows
		// retired after it continue that line: `bars` stays in order.
		if let Some(line) = self.history.get_mut(index)
			&& line.bar.is_none()
		{
			line.bar = Some(bar.clone());
			self.bars.push((index, bar));
		}
	}
}

/// `rows` blank lines of `cols` cells.
fn blank_grid(cols: usize, rows: usize) -> VecDeque<Line> {
	(0..rows)
		.map(|_| Line::blank(cols, Color::Default))
		.collect()
}

/// Tab stops every 8 columns.
fn default_tabs(cols: usize) -> Vec<bool> {
	(0..cols)
		.map(|col| col.is_multiple_of(8) && col > 0)
		.collect()
}

/// The tab stops for a `cols`-wide screen: the old stops that still fit, with
fn resized_tabs(tabs: &[bool], cols: usize) -> Vec<bool> {
	let mut new = default_tabs(cols);
	new.iter_mut()
		.zip(tabs)
		.take(cols)
		.for_each(|(stop, old)| *stop = *old);
	new
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cell::{Attrs, Underline};

	/// A `cols`×`rows` screen fed `input`.
	fn screen(cols: u16, rows: u16, input: &str) -> Screen {
		let mut screen = Screen::new(cols, rows);
		screen.feed(input.as_bytes());
		screen
	}

	/// Visible row `row` as text (trailing default blanks dropped).
	fn text(screen: &Screen, row: u16) -> String {
		screen.runs(row).into_iter().map(|run| run.text).collect()
	}

	/// Every visible row as text.
	fn rows(screen: &Screen) -> Vec<String> {
		(0..screen.rows()).map(|row| text(screen, row)).collect()
	}

	#[test]
	fn text_wraps_at_the_last_column() {
		let s = screen(5, 4, "hello world");
		assert_eq!(rows(&s), ["hello", " worl", "d", ""]);
		assert_eq!(s.cursor(), Some((2, 1)));
	}

	/// A grid scrolled through twice, with older rows available for viewport
	/// growth.
	fn numbered() -> Screen {
		let config = Config { scrollback_fill_enlarged_window: true, ..Config::default() };
		let mut s = Screen::with_config(4, 3, config);
		s.feed(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8");
		s
	}

	#[test]
	fn the_version_follows_what_rows_read_not_the_scroll() {
		let mut s = numbered();
		assert_ne!(s.version(), numbered().version(), "no two screens share one");
		let fed = s.version();
		s.scroll_display(2);
		assert_eq!(s.version(), fed, "scrolling moves rows over the same lines");
		s.select((0, 0), (1, 1));
		let selected = s.version();
		assert_ne!(selected, fed);
		s.select((0, 0), (1, 1));
		assert_eq!(s.version(), selected, "the same selection again");
		s.clear_selection();
		let cleared = s.version();
		assert_ne!(cleared, selected);
		s.resize(5, 3);
		let resized = s.version();
		assert_ne!(resized, cleared);
		s.feed(b"9");
		assert_ne!(s.version(), resized);
	}

	#[test]
	fn scrolling_preserves_order_across_buffers_snapshots_and_resize() {
		let mut s = numbered();
		let all = "0\n1\n2\n3\n4\n5\n6\n7\n8\n";
		assert_eq!(rows(&s), ["6", "7", "8"]);
		assert_eq!(s.history_len(), 6);
		assert_eq!(
			s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			all
		);
		let cursor = s.cursor();
		s.scroll_display(6);
		s.select((0, 0), (2, 0));
		assert_eq!(s.selection_text().as_deref(), Some("0\n1\n2"));
		s.scroll_display(-6);
		s.select((0, 0), (2, 0));
		assert_eq!(s.selection_text().as_deref(), Some("6\n7\n8"));
		s.feed(b"\x1b[?1049h0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[?1049l");
		assert_eq!(rows(&s), ["6", "7", "8"]);
		assert_eq!(s.cursor(), cursor);
		assert_eq!(s.history_len(), 6);
		assert_eq!(
			s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			all
		);

		let mut copy = Screen::restore(&s.save(), s.config.clone()).expect("screen");
		copy.restore_history(&s.save_history()).expect("history");
		assert_eq!(
			copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			all
		);
		copy.resize(2, 3);
		copy.resize(6, 5);
		assert_eq!(rows(&copy), ["4", "5", "6", "7", "8"]);
		assert_eq!(copy.history_len(), 4);
		assert_eq!(
			copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			all
		);

		copy.feed(b"\r\nabcdefghij");
		let wrapped =
			copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false });
		assert_eq!(wrapped, format!("{all}abcdefghij\n"));
		copy.resize(3, 5);
		copy.resize(8, 5);
		assert_eq!(
			copy.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			wrapped
		);
		copy.select_line(copy.cursor().expect("cursor").0);
		assert_eq!(copy.selection_text().as_deref(), Some("abcdefghij"));
	}

	#[test]
	fn region_edits_after_scrolling_leave_outside_rows_and_history_unchanged() {
		let mut s = numbered();
		s.feed(b"\x1b[2;3r\x1b[2;1H\x1b[L");
		assert_eq!(rows(&s), ["6", "", "7"]);
		s.feed(b"\x1b[M");
		assert_eq!(rows(&s), ["6", "7", ""]);
		s.feed(b"\x1b[3;1H9\x1b[S");
		assert_eq!(rows(&s), ["6", "9", ""]);
		s.feed(b"\x1b[T");
		assert_eq!(rows(&s), ["6", "", "9"]);
		assert_eq!(s.history_len(), 6);
		assert_eq!(
			s.capture(CaptureFormat::Text, crate::Capture { scrollback: true, surfaces: false },),
			"0\n1\n2\n3\n4\n5\n6\n\n9\n"
		);
	}

	#[test]
	fn scrollback_text_joins_wrapped_rows_across_history() {
		let mut s = screen(5, 2, "one  \r\nwrapped!\r\nlast");
		// `one` scrolled into history; `wrapped!` spans two rows.
		assert_eq!(s.scrollback_text(), "one\nwrapped!\nlast\n");
		s.feed(b"\x1b[?1049h\x1b[Halt");
		assert_eq!(s.scrollback_text(), "alt\n");
		assert_eq!(Screen::new(5, 2).scrollback_text(), "");
	}

	#[test]
	fn filling_a_row_then_newline_adds_no_blank_row() {
		let s = screen(5, 3, "abcde\r\nx");
		assert_eq!(rows(&s), ["abcde", "x", ""]);
	}

	#[test]
	fn carriage_return_and_linefeed_are_independent() {
		let s = screen(10, 3, "abc\rX\nde");
		assert_eq!(rows(&s), ["Xbc", " de", ""]);
	}

	#[test]
	fn cursor_movement_is_clamped() {
		let mut s = screen(10, 5, "\x1b[3;4HX");
		assert_eq!(text(&s, 2), "   X");
		s.feed(b"\x1b[99;99H");
		assert_eq!(s.cursor(), Some((4, 9)));
		s.feed(b"\x1b[2A\x1b[3D");
		assert_eq!(s.cursor(), Some((2, 6)));
		s.feed(b"\x1b[10B\x1b[C\x1b[G");
		assert_eq!(s.cursor(), Some((4, 0)));
		s.feed(b"\x1b[2;5f\x1b[d");
		assert_eq!(s.cursor(), Some((0, 4)));
		s.feed(b"\x08\x08\t");
		assert_eq!(s.cursor(), Some((0, 8)));
	}

	#[test]
	fn erase_line_and_display() {
		let fill = "aaaa\r\nbbbb\r\ncccc\r\ndddd";
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[K"));
		assert_eq!(rows(&s), ["aaaa", "bb", "cccc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[1K"));
		assert_eq!(rows(&s), ["aaaa", "   b", "cccc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2;3H\x1b[J"));
		assert_eq!(rows(&s), ["aaaa", "bb", "", ""]);
		let s = screen(4, 4, &format!("{fill}\x1b[3;2H\x1b[1J"));
		assert_eq!(rows(&s), ["", "", "  cc", "dddd"]);
		let s = screen(4, 4, &format!("{fill}\x1b[2J"));
		assert_eq!(rows(&s), ["", "", "", ""]);
		let s = screen(4, 4, &format!("{fill}\x1b[1;2H\x1b[2X"));
		assert_eq!(text(&s, 0), "a  a");
	}

	#[test]
	fn whole_line_el_preserves_the_prompt_and_tabs_over_erased_text() {
		let mut s =
			screen(12, 2, "\x1b_npp;p;{\"v\":1,\"left\":[]}\x1b\\\x1b]133;A\x07\x1b[32m1234567890123");
		let bar = s.grid[0].bar.clone().expect("bar anchored at the prompt");
		assert!(s.grid[0].wrapped);
		s.select((0, 1), (0, 2));
		s.feed(b"\x1b[H\x1b[m\x1b[2K\tX");
		let row = &s.grid[0];
		assert_eq!(row.bar.as_ref(), Some(&bar));
		assert_eq!(row.prompt, Prompt::Start);
		assert!(!row.wrapped);
		assert!(s.selection_text().is_none());
		let space = Cell::text(' ', Style::DEFAULT, 0);
		assert_eq!(&row.cells()[..8], &[space; 8]);
		assert_eq!(row.cell(8).ch(), 'X');
		assert_eq!(&row.cells()[9..], &[Cell::BLANK; 3]);
	}

	#[test]
	fn erasing_the_last_written_cell_keeps_the_gap_before_a_later_write_blank() {
		let s = screen(6, 1, "ABCDEF\r\x1b[2KX\r\x1b[X\x1b[4GY");
		assert_eq!(&s.grid[0].cells()[..3], &[Cell::BLANK; 3]);
		assert_eq!(s.grid[0].cell(3).ch(), 'Y');
	}

	#[test]
	fn erase_uses_the_current_background() {
		let s = screen(4, 2, "\x1b[44m\x1b[2K");
		let runs = s.runs(0);
		assert_eq!(runs.len(), 1);
		assert_eq!((runs[0].pen.bg, runs[0].cols), (Color::Indexed(4), 4));
	}

	#[test]
	fn sgr_colors_and_attributes_form_runs() {
		let s = screen(
			40,
			2,
			"\x1b[31mred\x1b[0m-\x1b[38;5;200mx\x1b[38;2;1;2;3;48;5;17my\x1b[1;7;94mz\x1b[38:2::10:\
			 20:30mw",
		);
		let runs = s.runs(0);
		let summary: Vec<_> = runs
			.iter()
			.map(|r| (r.text.as_str(), r.pen.fg, r.pen.bg, r.pen.attrs))
			.collect();
		let bold_inverse = {
			let mut a = Attrs::BOLD;
			a.insert(Attrs::INVERSE);
			a
		};
		assert_eq!(summary, [
			("red", Color::Indexed(1), Color::Default, Attrs::EMPTY),
			("-", Color::Default, Color::Default, Attrs::EMPTY),
			("x", Color::Indexed(200), Color::Default, Attrs::EMPTY),
			("y", Color::Rgb(Rgb8::new(1, 2, 3)), Color::Indexed(17), Attrs::EMPTY),
			("z", Color::Indexed(12), Color::Indexed(17), bold_inverse),
			("w", Color::Rgb(Rgb8::new(10, 20, 30)), Color::Indexed(17), bold_inverse),
		]);
		assert_eq!((runs[2].col, runs[2].cols), (4, 1));
		let s = screen(10, 1, "\x1b[1;3;4;9mA\x1b[22;23;24;29;39mB");
		let runs = s.runs(0);
		assert!(runs[0].pen.attrs.contains(Attrs::BOLD) && runs[0].pen.attrs.contains(Attrs::STRIKE));
		assert_eq!(runs[0].pen.underline, Underline::Straight);
		assert!(runs[1].pen.attrs.is_empty());
		assert_eq!(runs[1].pen.underline, Underline::None);
		let s = screen(10, 1, "\x1b[4:3;58:2::1:2:3mA\x1b[4:0;59mB");
		let runs = s.runs(0);
		assert_eq!(
			(runs[0].pen.underline, runs[0].pen.underline_color),
			(Underline::Curly, Color::Rgb(Rgb8::new(1, 2, 3)))
		);
		assert_eq!(
			(runs[1].pen.underline, runs[1].pen.underline_color),
			(Underline::None, Color::Default)
		);
	}

	#[test]
	fn scroll_region_scrolls_only_its_rows() {
		let mut s = screen(4, 5, "r0\r\nr1\r\nr2\r\nr3\r\nr4");
		s.feed(b"\x1b[2;4r\x1b[4;1H\nnew");
		assert_eq!(rows(&s), ["r0", "r2", "r3", "new", "r4"]);
		assert_eq!(s.history_len(), 0);
		s.feed(b"\x1b[2;1H\x1bMtop");
		assert_eq!(rows(&s), ["r0", "top", "r2", "r3", "r4"]);
		s.feed(b"\x1b[3;1H\x1b[L");
		assert_eq!(rows(&s), ["r0", "top", "", "r2", "r4"]);
		s.feed(b"\x1b[M\x1b[M");
		assert_eq!(rows(&s), ["r0", "top", "", "", "r4"]);
	}

	#[test]
	fn alternate_screen_restores_the_main_screen() {
		let mut s = screen(10, 3, "main\r\n$ ");
		s.feed(b"\x1b[?1049h");
		assert!(s.alt_screen());
		assert_eq!(rows(&s), ["", "", ""]);
		s.feed(b"\x1b[Halt\r\n\n\n\n");
		assert_eq!(s.history_len(), 0);
		s.feed(b"\x1b[?1049l");
		assert!(!s.alt_screen());
		assert_eq!(rows(&s), ["main", "$ ", ""], "printed spaces are text, unlike erased cells");
		assert_eq!(s.cursor(), Some((1, 2)));
	}

	#[test]
	fn only_renumbering_the_scrollback_moves_its_generation() {
		let mut s = Screen::with_config(20, 4, Config { scrollback_lines: 100, ..Config::default() });
		let feed = |s: &mut Screen, lines: std::ops::Range<u32>| {
			for i in lines {
				s.feed(format!("line {i}\r\n").as_bytes());
			}
		};
		feed(&mut s, 0..50);
		let (generation, end) = (s.history_generation(), s.lines_pushed());
		// Lines scrolling in, and the limit dropping the oldest, keep the
		// numbers of the lines kept.
		feed(&mut s, 50..300);
		assert!(s.lines_pushed() > s.history_len() as u64 + 100, "the limit trimmed");
		assert_eq!(s.history_generation(), generation);
		assert!(s.history_numbered_below(generation, end));
		// A rewrap renumbers them all.
		s.resize(10, 4);
		assert_ne!(s.history_generation(), generation);
		assert!(!s.history_numbered_below(generation, 1));
		assert!(s.history_numbered_below(s.history_generation(), s.lines_pushed()));
		// A fold renumbers the lines past it only, and stays known once
		// merged with older renumberings.
		let generation = s.history_generation();
		s.renumber(40);
		assert!(s.history_numbered_below(generation, 40));
		assert!(!s.history_numbered_below(generation, 41));
		for _ in 0..RENUMBERINGS * 2 {
			s.renumber(1000);
		}
		assert!(!s.history_numbered_below(generation, 41));
		assert!(s.history_numbered_below(s.history_generation() - 1, 1000));
		// A mirror can't come from a generation the screen has not reached.
		assert!(!s.history_numbered_below(s.history_generation() + 1, 0));
	}

	#[test]
	fn scrollback_accumulates_and_the_viewport_shows_it() {
		let lines: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
		let mut s = screen(5, 3, &lines.join("\r\n"));
		assert_eq!(s.history_len(), 7);
		assert_eq!(rows(&s), ["l7", "l8", "l9"]);
		s.scroll_display(2);
		assert_eq!(s.display_offset(), 2);
		assert_eq!(rows(&s), ["l5", "l6", "l7"]);
		assert_eq!(s.cursor(), None);
		s.feed(b"\r\nl10");
		assert_eq!(rows(&s), ["l5", "l6", "l7"], "a scrolled-back view stays on its text");
		s.scroll_display(100);
		assert_eq!(s.display_offset(), 8);
		assert_eq!(text(&s, 0), "l0");
		s.scroll_display(-100);
		assert_eq!(rows(&s), ["l8", "l9", "l10"]);
		assert_eq!(s.cursor(), Some((2, 3)));
	}

	#[test]
	fn scrollback_is_capped_by_the_config() {
		let config = Config { scrollback_lines: 50, ..Config::default() };
		let mut s = Screen::with_config(8, 2, config);
		for i in 0..100 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 50);
		s.scroll_display(i32::MAX);
		assert_eq!(text(&s, 0), "49");
	}

	#[test]
	fn rewrapping_narrower_keeps_the_scrollback_within_its_cap() {
		let config = Config { scrollback_lines: 50, ..Config::default() };
		let mut s = Screen::with_config(8, 2, config);
		for i in 0..100 {
			s.feed(format!("line {i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 50);
		// Every line takes two rows four columns wide: the newest rows stay.
		s.resize(4, 2);
		assert_eq!(s.history_len(), 50);
		assert_eq!(rows(&s), [" 99", ""]);
		s.scroll_display(i32::MAX);
		assert_eq!(rows(&s), [" 74", "line"]);
	}

	#[test]
	fn changing_the_scrollback_cap_applies_to_the_kept_lines() {
		let config = Config { scrollback_lines: 1000, ..Config::default() };
		let mut s = Screen::with_config(8, 2, config);
		for i in 0..900 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 899);
		s.scroll_display(800);
		s.set_scrollback_lines(300);
		assert_eq!(s.history_len(), 300, "the oldest lines go at once");
		assert_eq!(s.display_offset(), 300, "the viewport stays within what is kept");
		assert_eq!(text(&s, 0), "599");
		s.set_scrollback_lines(1000);
		for i in 900..1100 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 500, "a higher cap lets it grow again");
	}

	#[test]
	fn scrollback_keeps_at_least_the_screen_height() {
		// kitty sizes its history buffer as MAX(scrollback_lines, lines).
		let config = Config { scrollback_lines: 0, ..Config::default() };
		let mut s = Screen::with_config(4, 3, config);
		for i in 0..10 {
			s.feed(format!("{i}\r\n").as_bytes());
		}
		assert_eq!(s.history_len(), 3);
	}

	#[test]
	fn selection_joins_wrapped_rows() {
		let mut s = screen(5, 5, "hello world\r\nnext ");
		s.select((3, 3), (0, 0));
		assert_eq!(s.selection_text().as_deref(), Some("hello world\nnext"));
		s.select((0, 3), (1, 2));
		assert_eq!(s.selection_text().as_deref(), Some("lo wo"));
		let runs = s.runs(0);
		assert_eq!(
			runs
				.iter()
				.map(|r| (r.text.as_str(), r.selected))
				.collect::<Vec<_>>(),
			[("hel", false), ("lo", true)]
		);
		s.select_word((1, 2));
		assert_eq!(s.selection_text().as_deref(), Some("world"));
		s.select_word((0, 1));
		assert_eq!(s.selection_text().as_deref(), Some("hello"));
		s.select_line(2);
		assert_eq!(s.selection_text().as_deref(), Some("hello world"));
		s.clear_selection();
		assert_eq!(s.selection_text(), None);
	}

	#[test]
	fn selection_follows_text_into_history() {
		let mut s = screen(10, 2, "keep\r\n");
		s.select((0, 0), (0, 3));
		s.feed(b"a\r\nb\r\nc");
		assert_eq!(s.selection_text().as_deref(), Some("keep"));
	}

	#[test]
	fn word_selection_stops_at_delimiters() {
		let mut s = screen(30, 1, "cat (src/main.rs) ok");
		s.select_word((0, 8));
		assert_eq!(s.selection_text().as_deref(), Some("src/main.rs"));
		s.select_word((0, 4));
		assert_eq!(s.selection_text().as_deref(), Some("("));
	}

	#[test]
	fn wide_characters_take_two_cells() {
		let s = screen(6, 2, "中a");
		let runs = s.runs(0);
		assert_eq!((runs[0].text.as_str(), runs[0].cols), ("中", 2));
		assert_eq!((runs[1].text.as_str(), runs[1].col, runs[1].cols), ("a", 2, 1));
		assert_eq!(s.cursor(), Some((0, 3)));
		let s = screen(3, 2, "ab中");
		assert_eq!(rows(&s), ["ab", "中"]);
		let s = screen(4, 1, "中\rX");
		assert_eq!(s.runs(0)[0].text, "X");
		let s = screen(4, 1, "中文\x1b[1;2HY");
		assert_eq!(text(&s, 0), " Y文");
		let mut s = screen(6, 1, "a中b");
		s.select((0, 2), (0, 2));
		assert_eq!(s.selection_text().as_deref(), Some("中"));
	}

	#[test]
	fn combining_marks_join_their_base() {
		let s = screen(5, 1, "e\u{301}x");
		assert_eq!(text(&s, 0), "e\u{301}x");
		assert_eq!(s.cursor(), Some((0, 2)));
	}

	#[test]
	fn runs_keep_one_width_and_mark_cluster_cells() {
		// (text, col, cols, clusters) of each run.
		let parts = |s: &Screen| -> Vec<(String, u16, u16, Vec<u32>)> {
			s.runs(0)
				.into_iter()
				.map(|r| (r.text, r.col, r.cols, r.clusters))
				.collect()
		};
		// A wide character last on the row keeps its second column.
		let s = screen(20, 1, "ab한글");
		assert_eq!(parts(&s)[1], ("한글".into(), 2, 4, vec![]));
		let s = screen(20, 1, "ab그리고cd한글|");
		assert_eq!(parts(&s), [
			("ab".into(), 0, 2, vec![]),
			("그리고".into(), 2, 6, vec![]),
			("cd".into(), 8, 2, vec![]),
			("한글".into(), 10, 4, vec![]),
			("|".into(), 14, 1, vec![]),
		]);
		// Decomposed Hangul and combining marks: a cell holding several
		// characters gives the run the byte offset of every cell.
		let s = screen(20, 1, "\u{1100}\u{1161}\u{1102}\u{1161}xe\u{301}y");
		assert_eq!(parts(&s), [
			("\u{1100}\u{1161}\u{1102}\u{1161}".into(), 0, 4, vec![0, 6]),
			("xe\u{301}y".into(), 4, 3, vec![0, 1, 4]),
		]);
	}

	#[test]
	fn insert_and_delete_characters() {
		let mut s = screen(6, 1, "abcdef\x1b[1;2H\x1b[2P");
		assert_eq!(text(&s, 0), "adef");
		s.feed(b"\x1b[2@");
		assert_eq!(text(&s, 0), "a  def");
		s.feed(b"\x1b[4hXY\x1b[4l");
		assert_eq!(text(&s, 0), "aXY  d");
	}

	#[test]
	fn modes_and_queries() {
		let mut s = screen(10, 3, "\x1b[?1h\x1b[?2004h\x1b[?25l");
		assert!(s.app_cursor() && s.bracketed_paste());
		assert_eq!(s.cursor(), None);
		s.feed(b"\x1b[?1l\x1b[?2004l\x1b[?25h\x1b[2;3H\x1b[6n\x1b[c");
		assert!(!s.app_cursor() && !s.bracketed_paste());
		assert_eq!(s.take_replies(), b"\x1b[2;3R\x1b[?62;52;c", "DA1 advertises the clipboard");
		s.feed(b"\x1b]2;example \xe2\x9c\x93\x07");
		assert_eq!(s.title(), "example ✓");
		s.feed(b"\x1b]0;shell\x1b\\");
		assert_eq!(s.title(), "shell");
	}

	#[test]
	fn the_line_generation_moves_when_the_cursors_row_takes_another_line() {
		let mut s = screen(10, 3, "a\r\nb\r\nc");
		let start = s.line_generation();
		s.feed(b"\x1b[2;3r\x1b[1;1H\x1b[S");
		assert_eq!(s.line_generation(), start, "the region scrolled without the cursor's row");
		s.feed(b"\x1b[r\x1b[3;1H\r\nd");
		assert_ne!(s.line_generation(), start, "the bottom row scrolled under the cursor");
		let scrolled = s.line_generation();
		s.feed(b"\x1b[?1049h");
		assert_ne!(s.line_generation(), scrolled, "the other screen holds other lines");
		s.feed(b"\x1b[3;1H");
		let alt = s.line_generation();
		s.feed(b"\n\n");
		assert_eq!(s.line_generation(), alt + 2, "each alternate-screen index took a new line");
	}

	#[test]
	fn a_character_in_the_last_column_leaves_its_wrap_pending() {
		let mut s = screen(4, 2, "abcd");
		assert!(s.wrap_pending());
		assert_eq!(s.cursor_cell(), Some((0, 3)));
		s.feed(b"\x1b[1;4H");
		assert!(!s.wrap_pending(), "moving the cursor drops it");
	}

	#[test]
	fn autowrap_off_overwrites_the_last_column() {
		let s = screen(4, 2, "\x1b[?7labcdef");
		assert_eq!(rows(&s), ["abcf", ""]);
	}

	#[test]
	fn save_restore_cursor_and_line_drawing() {
		let s = screen(10, 3, "\x1b[2;3H\x1b7\x1b[H\x1b(0lqk\x1b(B\x1b8Z");
		assert_eq!(rows(&s), ["┌─┐", "  Z", ""]);
	}

	#[test]
	fn resize_keeps_the_cursor_row_and_pushes_cut_rows_to_history() {
		let mut s = screen(6, 4, "a\r\nb\r\nc\r\nd");
		s.resize(3, 2);
		assert_eq!(rows(&s), ["c", "d"]);
		assert_eq!(s.history_len(), 2);
		assert_eq!(s.cursor(), Some((1, 1)));
		let mut s = screen(6, 4, "a");
		s.resize(6, 2);
		assert_eq!(rows(&s), ["a", ""]);
		assert_eq!(s.history_len(), 0);
	}

	#[test]
	fn row_stamp_stays_stable_for_untouched_rows_while_another_row_updates() {
		let mut s = screen(20, 4, "row0\r\nrow1\r\nrow2\r\nrow3");
		let stamps: Vec<u64> = (0..4).map(|row| s.row_stamp(row)).collect();
		s.feed(b"\x1b[4;1HX");
		assert_eq!(s.row_stamp(0), stamps[0]);
		assert_eq!(s.row_stamp(1), stamps[1]);
		assert_eq!(s.row_stamp(2), stamps[2]);
		assert_ne!(s.row_stamp(3), stamps[3]);
		let before = s.row_stamp(0);
		s.set_marker(Some(Marker::text("row", 1).unwrap()));
		assert_ne!(s.row_stamp(0), before, "a marker changes the row's stamp");
		s.set_marker(None);
		assert_eq!(s.row_stamp(0), before, "clearing it restores the stamp");
	}

	#[test]
	fn resize_interactive_defers_cold_pages_and_settles_identical_to_eager() {
		let mut a =
			Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
		let mut b =
			Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
		for i in 0..600 {
			let line = format!("line {i:04} {}\r\n", "x".repeat(50));
			a.feed(line.as_bytes());
			b.feed(line.as_bytes());
		}
		a.resize(25, 10);
		b.resize_interactive(35, 10);
		assert!(b.has_deferred_reflow());
		b.resize_interactive(30, 10);
		assert!(b.has_deferred_reflow());
		assert!(b.history_len() > 0);
		b.resize_interactive(25, 10);
		assert!(b.has_deferred_reflow());
		assert!(b.history_len() > 0);
		b.settle_reflow();
		assert!(!b.has_deferred_reflow());
		assert_eq!(a.history_len(), b.history_len());
		assert_eq!(
			a.capture(CaptureFormat::Text, Capture { scrollback: true, surfaces: false }),
			b.capture(CaptureFormat::Text, Capture { scrollback: true, surfaces: false })
		);
		assert_eq!(rows(&a), rows(&b));
	}

	#[test]
	fn resize_interactive_back_to_original_width_splices_without_changing_lines() {
		let mut s =
			Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
		let mut eager =
			Screen::with_config(40, 10, Config { scrollback_lines: 2000, ..Config::default() });
		for i in 0..600 {
			let line = format!("line {i:04} {}\r\n", "x".repeat(50));
			s.feed(line.as_bytes());
			eager.feed(line.as_bytes());
		}
		let all = Capture { scrollback: true, surfaces: false };
		let before = s.capture(CaptureFormat::Text, all);
		eager.resize(25, 10);
		eager.resize(40, 10);
		s.resize_interactive(25, 10);
		assert!(s.has_deferred_reflow());
		s.resize_interactive(40, 10);
		s.settle_reflow();
		assert!(!s.has_deferred_reflow());
		assert_eq!(s.history_len(), eager.history_len());
		assert_eq!(s.capture(CaptureFormat::Text, all), eager.capture(CaptureFormat::Text, all));
		assert_eq!(s.capture(CaptureFormat::Text, all), before);
	}
}
