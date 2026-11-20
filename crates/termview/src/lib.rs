//! Terminal grids on `stencil-ui`: a [`Grid`] draws one
//! [`stencil_term::Terminal`] and routes input back to its program.
//!
//! The cells are one painted element: backgrounds, glyphs pinned to the
//! column grid, underlines and strikes are drawn straight into the scene
//! (the 16 ANSI colors from the theme-aware palette in [`SHEET`],
//! 256-color and truecolor exact), and rows are reshaped only when their
//! runs change. Over it sit a cursor in the program's shape (block, beam,
//! underline; a lock while the program reads a password,
//! [`Grid::set_password_input`]) that blinks while focused and turns hollow
//! when not, and a
//! visually hidden `<textarea>` at the cursor that owns keyboard focus. The
//! host's [`CursorStyle`] ([`stencil_kit::caret`]) picks the shape a program
//! has not, can stop or fade the blink, glide the cursor to each new cell and
//! leave trails and pulses behind it, drawn by an element under the cursor;
//! a second style does the same for the composer's caret (a surface editor
//! in the dock), its effects and glide drawn by an element over the dock. An
//! IME composition is drawn inline (`compose.rs`): the marked text in the
//! cells from the cursor, underlined, in the grid's face and colors, the
//! cursor and the textarea (where the system anchors its candidate window)
//! at the IME's caret in it. Screen readers read the cells as a read-only
//! text area, one line per row with the cursor as its caret (`a11y.rs`,
//! [`stencil_ui::Painted::accessible_text`]), built only when one asks.
//! Kitty graphics placements paint with the cells (`images.rs`: under the
//! text for a negative z-index, over it otherwise; Unicode placeholder cells
//! blank, their image showing through), animations stepped by
//! [`Grid::tick`].
//!
//! Input: key presses are encoded for the program (xterm or the kitty
//! keyboard protocol, whichever it asked for), typed and IME-committed text
//! is written, pastes go through bracketed paste, ⌘ chords stay with the app
//! except ⌘C (copy) and the macOS line-editing chords. On Windows and Linux
//! keys are read as the physical keys ([`Keyboard`]): Ctrl chords go to the
//! program (Ctrl+C is `^C`), Ctrl+Shift+C copies, and the Windows/Super
//! key's chords stay with the app. The mouse selects (drag, double-click
//! word, triple-click line, shift-click extends) unless the program tracks
//! the mouse (then presses, drags and the wheel are reported to it; shift
//! forces a local selection). A finished selection becomes the primary
//! selection, which a middle click pastes, on surface content too
//! ([`Document::paste_primary`](stencil_ui::Document::paste_primary);
//! Linux, the host reads it). ⌘-click (Ctrl-click on PCs) opens a URL, a
//! plain click too when the host asks for it ([`TermHost::plain_links`]),
//! and the context menu learns the URL under the press ([`GridMenu::link`]);
//! the wheel scrolls the scrollback or sends arrows to full-screen programs. A
//! finger (or a pen where pens touch the screen,
//! [`Document::direct`](stencil_ui::Document::direct)) never
//! selects cells: its pan scrolls like the wheel (the content follows it), a
//! tap clicks in a mouse-tracking program, a long press opens the menu (on a
//! surface's text it selects a word instead, and the finger's moves extend
//! that selection rather than scroll). A host on a touch screen draws touch
//! controls over the cells ([`Grid::set_touch`]): pills on failed commands'
//! prompt rows and on folds, and a prompt stepper for the back pill.
//!
//! Profiling separates `grid_fit`, `grid_update`, `grid_paint` and
//! `grid_images`; image uploads and evictions are debug diagnostics. No
//! per-cell or per-row tracing is performed.
//!
//! [`Options::smooth_scroll`] enables pixel scrolling: trackpads and touch
//! follow their deltas directly, while discrete wheel steps ease over
//! successive frames. Off, or under Reduce Motion, deltas add up to whole
//! rows. A wheel with ⌥ held scrolls five times as far; the ends rubber-band
//! under a trackpad, and an overlay scrollbar ([`Grid::bar`]: a
//! [`stencil_kit::rail`] painting its thumb and ticks)
//! appears while scrolling or when the pointer nears the right edge, then
//! fades; its thumb drags and a press in its track pages. Landmarks a host
//! puts in a surface block ([`Grid::set_marks`]: a chat's prompts) stay on
//! the track as a minimap of ticks, the one being read lit, each naming
//! itself in a tooltip and gliding the view to it when pressed; a finger
//! held on them scrubs through the turns ([`Scrub`]). On a phone the back
//! pill names the turn the program works on ([`Grid::set_live`]). A drag held
//! past the top or bottom edge keeps selecting while the scrollback scrolls
//! under it; double-click drags extend by words, triple-click drags by
//! lines. Copying flashes the selection and raises a "Copied" chip from it
//! in the same frame.
//!
//! Hosts tune the look through custom properties on an ancestor:
//! `--tv-contrast` (a WCAG ratio) turns on automatic contrast correction
//! ([`contrast`]), and `--tv-sel-a`/`--tv-sel-b` tint the selection with a
//! vertical gradient between them instead of the flat `--tv-sel`.
//!
//! The app owns the grids and terminals and implements [`TermHost`] so the
//! grid's handlers can reach them by id:
//!
//! ```ignore
//! impl TermHost for App {
//! 	fn grid(&mut self, id: u64) -> Option<GridMut<'_, Self>> {
//! 		let pane = self.panes.get_mut(&id)?;
//! 		Some(GridMut { ui: &mut self.ui, grid: &mut pane.grid, term: pane.term.as_mut() })
//! 	}
//! 	fn grid_menu(&mut self, id: u64, menu: GridMenu) { … }
//! }
//! let grid = Grid::mount(&mut app.ui, parent, id);
//! ```
//!
//! Each frame the app calls [`Grid::tick`] (blinks the cursor, reports
//! focus) with its other writes, then once the frame is laid out
//! [`Grid::fit`] (finds the terminal's size for the element, which the app
//! gives it with [`Resize::apply`]) and, when it or a surface block's
//! height moved ([`Grid::laid_out`]), [`Grid::draw`]; after
//! new output too. A draw reads sizes as last laid out and forces no style
//! or layout pass of its own.
//!
//! A grid whose program is far away ([`Grid::set_echo`]: the link's RTT)
//! draws what typing will echo before the echo arrives, mosh-style
//! ([`predict`]): at a shell prompt, in a running program, in a
//! full-screen one alike.
//!
//! Program surfaces (Tern Surface Protocol) draw in segments: a surface's
//! anchor row becomes a block at its content's natural height
//! ([`Grid::block`] is the element a host mounts the surface's view into;
//! the live surface's dock goes in [`Grid::dock`], overlays in
//! [`Grid::layer`], a screen-mode surface in [`Grid::cover`]). Every
//! pixel ↔ row conversion (selection, mouse reports, URLs, find hits, the
//! cursor, the scrollbar, the wheel) goes through the segmented layout;
//! blocks always scroll by pixels, cells too when smooth scrolling is on.
//! Inside a block the viewport's top is a line the engine anchors on what
//! lies there ([`stencil_ui::Document::set_scroll_anchor`]: the box at it, or
//! the item of the view's virtual list standing there), so content settling
//! above it, a reflow or the view remounting its window never move what it
//! shows, and at the end the view stays tail-locked above the dock. That
//! hold is the reading position: only the user's scrolling moves it; a draw
//! places the view by it and never takes it again from geometry still
//! settling, so a block shrinking for a moment clamps the view without
//! losing what it was showing, and a view that shows another document in
//! its place (every item it held gone) starts at its end, tail-locked, as
//! a document first shown does. A focused surface editor's caret
//! takes the IME field ([`Grid::set_caret`]); keys go to the program as
//! always, and a plain Return in the dock's editor (sending, in a chat)
//! tail-locks the view again. The scrollbar's track ends above a dock flush
//! across the pane, or runs on beside one floating clear of its edges
//! ([`Grid::set_docking`]); the blocks may run on under the dock, behind the
//! rows floating over its floor, and fade out at that floor, or under all
//! of a floating dock ([`Grid::set_underlap`], [`Grid::set_floor`]). As
//! Apple's soft scroll edge effect does, what runs on under the dock (the
//! view scrolled back from the end) sinks into the background and blurs
//! from the top of the first row floating bare ([`Grid::set_bare`]),
//! deeper and deeper toward the floor
//! ([`Docked::edge`]: the blocks' own mask and filter, so nothing paints
//! over the background), following rows coming or going over
//! [`RISE_MS`]. At the end nothing runs on under
//! the dock and the edge is dropped, so the blocks draw without a layer
//! ([`Grid::sync_edge`]). A chat with nothing said yet seats the dock
//! over a slot in its block instead, in the pane's middle, and lets it
//! glide back down once something is ([`Grid::set_slot`]).
//!
//! A shell prompt's bar ([`stencil_term::PromptBar`]) is a gap of one row's
//! height the layout inserts above the prompt's first row (no grid row, no
//! text under the pointer), two with a blank row above when the bar is
//! spaced and something is above it: a styled bar's cells are painted into
//! the gap with the rows, a native bar is chips over it that shorten the
//! directory and drop right-hand segments to fit (see `prompt.rs`). The
//! prompt itself (the bar's prefix: the prompt character, a frame's corner)
//! is painted over the blank columns the shell printed. A collapsed bar has
//! no gap, only its prefix. While the prompt is up the view keeps the live
//! bar in sight with its row.
//!
//! [`Grid::mirror`] paints the same cells into another element (a live
//! thumbnail): it shares the grid's rows and their shaping, so a mirror
//! costs one more paint of rows the grid already parsed and shaped, and is
//! repainted whenever [`Grid::draw`] changes them. Mirrors have no cursor or
//! input; hosts scale them with a CSS `transform`.

mod a11y;
mod blocks;
mod boxdraw;
mod branch;
mod cell;
mod compose;
pub mod contrast;
mod images;
mod inline;
mod keys;
mod look;
pub mod mini;
mod paint;
pub mod pathlink;
mod powerline;
pub mod predict;
mod prompt;
mod rail;
mod segments;
mod shape;
mod touchsel;

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_kit::{
	caret::{self, CaretShape, CursorStyle},
	cell::CellAdjust,
	rail::{self as overview, Drag, Hit},
	scroll::{self, AUTO_MS, Pull, SETTLE_MS},
	scrollbar,
};
use stencil_term::{
	CellSize, CellUrl, CursorShape, Key as TermKey, MarkerClick, Mods, MouseAction, MouseButton,
	MouseEvent, SelectionMode, SurfaceId, Terminal,
	prompt_bar::{BarLook, BarState},
};
use stencil_ui::{
	AccessibleText, Atom, CARET_BLINK_TIMEOUT_MS, Component, Document, Event, EventKind, HasUi,
	InlineStyle, KeyPress, Keymap, Modifiers, NodeId, PaintCx, Painted, PointerButton, Retention,
	ScrollPhase, Sheet, TimerId, Ui, WheelScroll,
	css::{Length, Property as P, TransformFn},
	gfx,
	input::Preedit,
	sheet,
	style::text_style,
	text, ui,
};

pub use self::{
	cell::row_height,
	inline::Control,
	keys::{Keyboard, OptionAsAlt},
	prompt::{PromptGlyphs, PromptSample},
	rail::Scrub,
};
use self::{
	compose::Composition,
	keys::{Press, page_scrollback, press, send_key, term_mods},
	look::cell_text,
	paint::{Face, Frame, Row, Source},
	segments::{Layout, Pos, Span},
};

/// The grid stylesheet: palette tokens for both themes, rows, runs, cursor,
/// IME field and the back-to-live pill. Apps add it after kit's sheets.
pub const SHEET: Sheet = sheet!("termview.css", "../styles/termview.css");

/// Registers the Nerd Fonts symbols as `fonts`' private-use fallback.
///
/// Using [`text::FontSystem::add_private_use_fallback`], the icons of
/// prompts, `eza --icons` and omp's text draw as icons, not as whatever an
/// installed font puts at their codepoints. Hosts of grids and surfaces
/// (Tern's documents) call it after `stencil_kit::install`.
pub fn add_symbols(fonts: &mut text::FontSystem) {
	fonts.add_private_use_fallback(stencil_fonts_symbols::SYMBOLS);
}

/// Cursor blink half-period (ms).
const BLINK_MS: f64 = 530.0;
/// Smallest and largest font sizes the grid accepts (px).
pub const FONT_RANGE: (u16, u16) = (8, 32);
/// Most arrow presses or wheel reports one wheel event sends to a program.
const WHEEL_MAX: i32 = 24;
/// How much faster the wheel scrolls the scrollback with ⌥ held.
const FAST_WHEEL: f32 = 5.0;
/// How long the pointer rests on a URL before the host hears of it
/// ([`TermHost::link_rested`], ms): passing over a link is no rest.
const LINK_REST_MS: f64 = 80.0;
/// How long a glide to a mark takes (ms).
const GLIDE_MS: f64 = 420.0;
/// How long the scroll edge takes to follow rows coming or going over the
/// dock's floor (ms, [`Rise`]).
const RISE_MS: f64 = 320.0;
/// How much of the content under the dock stays at its first floating row
/// (the scroll edge's mask, [`Docked::edge`]).
const SINK_ROW: f32 = 0.48;
/// How much stays at a floating dock's floor, fading out past it.
const SINK_FLOOR: f32 = 0.18;
/// The scroll edge's blur at its deepest (CSS px).
const EDGE_BLUR: f32 = 8.0;
/// Room a mark glided to keeps above it at the viewport's top (px).
const MARK_LEAD: f64 = 12.0;
/// How far down the viewport a mark may start and still be the one being
/// read (share of its height).
const READING: f64 = 1.0 / 3.0;
/// Width of the beam cursor and height of the underline cursor (px).
const THIN: f32 = 2.0;
/// How long the scrollbar stays after the last scroll before it fades (ms).
const BAR_HOLD_MS: f64 = 900.0;
/// How long the copy flash and chip show (ms).
const COPIED_MS: f64 = 950.0;
/// The room the "Copied" chip takes above what it rises from (px); what
/// starts closer to the top edge raises it below instead.
const CHIP_ROOM: f32 = 26.0;
/// How long the grid's size must hold before a shell at its prompt is told
/// it ([`Grid::fit`]; ms).
const PROMPT_HOLD_MS: f64 = 100.0;
/// The scrollbar track's inset from the pane's top and bottom edges (px,
/// `.tv-bar` in the sheet).
const BAR_INSET: f32 = 2.0;
/// Largest share of the pane [`Grid::set_aside`] reserves.
pub const ASIDE_SHARE: f32 = 0.6;

/// What [`Grid::fit`] found: the size its terminal must take and whether
/// the grid must draw again.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fit {
	/// The terminal's new size; `None` when it has it already.
	pub resize: Option<Resize>,
	/// Whether the grid must draw again, once the terminal took the size.
	pub draw:   bool,
}

/// A size [`Grid::fit`] found for its terminal, kept apart from the grid so
/// a host can resize several terminals at once (on any thread).
#[derive(Clone, Copy, Debug)]
pub struct Resize {
	cols: u16,
	rows: u16,
	cell: CellSize,
	/// Whether the program hears of it now: a shell at its prompt waits for
	/// the size to hold ([`PROMPT_HOLD_MS`]).
	tell: bool,
}

impl Resize {
	/// Resizes `term`, rewrapping its screen.
	pub fn apply(self, term: &mut Terminal) {
		if self.tell {
			term.resize_pixels(self.cols, self.rows, self.cell);
		} else {
			term.reflow_pixels(self.cols, self.rows, self.cell);
		}
	}
}

/// The app document hosting grids: gives the grid's handlers the grid and
/// its terminal by id, and receives what only the app can do (menus,
/// typing and selection bookkeeping, opening URLs).
///
/// Which of several grids is active is the app's to tell from the events
/// reaching each grid's container (a press, focus moving in).
pub trait TermHost: HasUi + Sized + 'static {
	/// Grid `id` with the document and its terminal (`None` while no program
	/// runs); `None` when the grid is gone.
	fn grid(&mut self, id: u64) -> Option<GridMut<'_, Self>>;

	/// The secondary button (or ⌃-click on macOS) on grid `id`: the host
	/// opens its context menu for `menu`.
	fn grid_menu(&mut self, id: u64, menu: GridMenu);

	/// The glyphs prompt bars draw the language runtimes' segments with,
	/// read when a grid or [`PromptSample`] mounts: an app with its own
	/// logos supplies them (Tern: its Python, Node and Go marks).
	fn prompt_glyphs() -> PromptGlyphs {
		PromptGlyphs::default()
	}

	/// The mouse's Back side button on grid `id` where its program does not
	/// take it (no mouse reporting, or a press on surface content): hosts
	/// go back (Tern: omp's subagent view to the main session).
	fn grid_back(&mut self, _id: u64) {}

	/// Keys the app keeps while a grid has focus, beyond the ⌘ (on PCs the
	/// Windows/Super key's) chords that stay with it unless the program
	/// speaks the kitty keyboard protocol.
	fn grid_keeps(&self, _press: &KeyPress) -> bool {
		false
	}

	/// Whether plain `PageUp` and `PageDown` page grid `id`'s scrollback while a
	/// program runs, as they do at a shell prompt (Tern: in a chat's
	/// composer, whose transcript scrolls with the pane).
	fn grid_pages(&self, _id: u64) -> bool {
		false
	}

	/// Text typed, committed by an IME or pasted into grid `id`, before it
	/// goes to the program: true when the host took it instead (Tern: over
	/// a native selection in a program's composer).
	fn grid_text(&mut self, _id: u64, _text: &str) -> bool {
		false
	}

	/// Pastes `text` into grid `id`'s program, bracketed when it asked: a
	/// paste into the grid's input, or an input method committing several
	/// characters with a line break or control character at once. Hosts may
	/// rewrite or confirm it first (Tern:
	/// kitty's `paste_actions`).
	fn grid_paste(&mut self, id: u64, text: &str) {
		if let Some(GridMut { ui, grid, term: Some(term) }) = self.grid(id) {
			term.paste(text, Vec::new());
			grid.show_input(ui, term);
		}
	}

	/// A key or text the user typed (`input`) is about to go to grid `id`'s
	/// program: hosts first send it what they held back from it, so it
	/// reads both in typing order (Tern: what a field kept while the program
	/// could not read input), and may expect what it does (Tern: the text
	/// a composer will show).
	fn grid_sending(&mut self, _id: u64, _input: Sending<'_>) {}

	/// The host's text system moved the selection of the text grid `id`'s
	/// input field reports for the app (`stencil_ui::HostText`): bytes
	/// `anchor..focus` into the text last reported. True when the app took
	/// it (Tern: a program's composer).
	fn grid_select(&mut self, _id: u64, _anchor: usize, _focus: usize) -> bool {
		false
	}

	/// The user typed into grid `id` (a key or text went to its program):
	/// hosts hide chrome that would distract while typing (Tern's floating
	/// tab pill).
	fn grid_typed(&mut self, _id: u64) {}

	/// A selection gesture on grid `id` finished with text selected (a drag,
	/// a double or triple click, a shift-click): hosts that copy on select
	/// call [`Grid::copy`] here.
	fn grid_selected(&mut self, _id: u64) {}

	/// ⌘-click (⌃-click off macOS) on a URL in grid `id`, or a plain click
	/// under [`TermHost::plain_links`], with the modifiers held (`mods`):
	/// opens it. Hosts route it to the platform (e.g.
	/// `stencil_system::System::open_url`), or elsewhere by their settings
	/// and the modifiers (Tern: a browser block, ⌥ the other place).
	fn open_url(&mut self, id: u64, url: &str, mods: Modifiers);

	/// The pointer came to rest on URL `url` in grid `id` (for 80 ms, with
	/// or without ⌘): a click may open it next.
	/// Hosts that open links in pages of their own may ready the page's
	/// server (`stencil_webview::WebDocument::warm_web`). Nothing by
	/// default.
	fn link_rested(&mut self, _id: u64, _url: &str) {}

	/// [`TermHost::open_url`] for an OSC 8 hyperlink, whose text need not
	/// show where it goes: hosts may confirm first (kitty's
	/// `allow_hyperlinks ask`). Opens it by default.
	fn open_hyperlink(&mut self, id: u64, url: &str, mods: Modifiers) {
		self.open_url(id, url, mods);
	}

	/// Whether a plain click on a URL in the cells opens it, beside
	/// ⌘-click: the release of a press that did not drag, without ⇧ (which
	/// extends a selection), unless the program tracks the mouse (it gets
	/// the click). Off, only ⌘-click opens.
	fn plain_links(&self) -> bool {
		false
	}

	/// A click on the marker of output past its command's budget in grid
	/// `id` asked for that command's whole output, `text`, which the
	/// scrollback holds only in part: hosts show it (Tern: in the editor).
	/// Does nothing by default.
	fn grid_output(&mut self, _id: u64, _text: String) {}

	/// A touch control grid `id` draws over its cells ([`Grid::set_touch`])
	/// did what it does: hosts answer with feedback (Tern: a haptic). Does
	/// nothing by default.
	fn grid_control(&mut self, _id: u64, _control: Control) {}

	/// Whether a finger selects cells the touch way (iOS's): a long
	/// press selects the word under it with handles to drag, a drag only
	/// scrolls and a tap off the selection clears it. Off (the default), a
	/// long press opens the context menu (Tern: on the phone shell only).
	fn touch_select(&self) -> bool {
		false
	}

	/// A finger's long press at viewport (`x`, `y`) on grid `id`, before
	/// [`TermHost::touch_select`] selects the word there (a URL the cells
	/// recognize still opens the context menu with it): true when the host
	/// handled the press itself (Tern: a path it recognizes), which ends it.
	fn grid_hold(&mut self, _id: u64, _x: f32, _y: f32) -> bool {
		false
	}

	/// The touch selection on grid `id` changed (`what`): hosts play the
	/// moment's haptic and show, hide or drop their edit menu, mounted in
	/// [`Grid::selection_anchor`]. Does nothing by default.
	fn grid_touch_select(&mut self, _id: u64, _what: TouchSelect) {}

	/// A finger scrubbing grid `id`'s turn rail grabbed it or reached
	/// another turn ([`Scrub`]): hosts with an actuator play a haptic.
	/// Does nothing by default.
	fn grid_scrubbed(&mut self, _id: u64, _scrub: Scrub) {}
}

/// What happened to a grid's touch selection ([`TermHost::grid_touch_select`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchSelect {
	/// A long press selected a word: the handles are up.
	Started,
	/// A finger grabbed a handle.
	Grabbed,
	/// The dragged handle crossed onto another row.
	Row,
	/// The dragged handle was let go.
	Released,
	/// A tap landed on the selection.
	Tapped,
	/// The selection is gone (a tap off it, or nothing left selected).
	Cleared,
}

/// What is about to go to a grid's program ([`TermHost::grid_sending`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending<'a> {
	/// Text typed or committed by an input method, written as typed.
	Text(&'a str),
	/// Text an input method committed going as a paste
	/// ([`TermHost::grid_paste`]).
	Paste(&'a str),
	/// A key with its modifiers, encoded for the program.
	Key(TermKey, Mods),
}

/// A context-menu request on a grid ([`TermHost::grid_menu`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridMenu {
	/// Viewport x of the press.
	pub x:             f32,
	/// Viewport y of the press.
	pub y:             f32,
	/// The grid has selected text to offer copying.
	pub selected:      bool,
	/// The URL under the press: a cell's OSC 8 or plain-text URL, or a link
	/// in surface content ([`link_at`]).
	pub link:          Option<String>,
	/// [`GridMenu::link`] is a cell's OSC 8 hyperlink
	/// ([`TermHost::open_hyperlink`]).
	pub hyperlink:     bool,
	/// The URL the selected text is, when it is exactly one
	/// ([`stencil_term::Screen::selection_url`]): offered like
	/// [`GridMenu::link`] when the press is not on a link.
	pub selection_url: Option<String>,
}

/// The link `node` is part of in surface content.
///
/// The nearest inclusive ancestor's `data-href` (surface spans and nodes
/// with an `href`), `a[href]` (markdown links) or `.ilink[data-go]` (a
/// markdown link to a workspace document, `docs/a.md`: a path). Surfaces
/// open it on ⌘-click; the context menu offers it ([`GridMenu::link`]).
pub fn link_at<A: 'static>(ui: &Ui<A>, node: NodeId) -> Option<String> {
	let el = ui.closest(node, "[data-href],a[href],.ilink[data-go]")?;
	ui.attr(el, "data-href")
		.or_else(|| ui.attr(el, "href"))
		.or_else(|| ui.attr(el, "data-go"))?
		.text()
		.map(|v| v.into_owned())
}

/// How a grid draws and reads keys; [`Grid::set_options`] applies them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
	/// Inset of the cells from the element's left/right and top/bottom
	/// edges (px).
	pub padding:        (f32, f32),
	/// How tall rows are before [`Options::cell_height`], on whole device
	/// pixels: [`text::LineHeight::Normal`] is the face's own line height
	/// (ascent, descent and line gap), a number that many times the font
	/// size.
	pub line_height:    text::LineHeight,
	/// Added to the face's advance for the cells' width: glyphs keep their
	/// size, centered in their cells.
	pub cell_width:     CellAdjust,
	/// Added to the rows' height; text stays centered in its row.
	pub cell_height:    CellAdjust,
	/// Bold text in ANSI colors 0–7 uses the bright colors 8–15.
	pub bold_is_bright: bool,
	/// Which Option keys send Alt+character instead of typing; `None` picks
	/// by the host's keyboard layout
	/// ([`HostCaps::keyboard_layout`](stencil_ui::HostCaps::keyboard_layout))
	/// at each Option press ([`OptionAsAlt::for_layout`]).
	pub option_as_alt:  Option<OptionAsAlt>,
	/// Whose conventions key and pointer modifiers follow: this host's, or
	/// [`Keyboard::Swapped`] on a Mac whose Ctrl and ⌘ the system swaps.
	pub keyboard:       Keyboard,
	/// Input methods (IME) compose in the grid's input; off, keys type what
	/// the keyboard layout has on them ([`stencil_ui::Document::set_ime`]).
	pub ime:            bool,
	/// Scrolls by pixels and eases discrete wheel steps, unless motion is
	/// reduced (on by default). Precise trackpad and touch input follows
	/// the pointer.
	pub smooth_scroll:  bool,
	/// The cursor's shape ([`CursorStyle::shape_for`] over the program's
	/// request and a block), blink, glide and effects.
	pub cursor:         CursorStyle,
	/// The same for the composer's caret, a focused surface editor in the
	/// dock ([`Grid::set_caret`]).
	pub composer:       CursorStyle,
	/// At the composer's caret the field turns `spellcheck` on, so the
	/// host's text system corrects words and suggests the next one; off, it
	/// takes what is typed as is ([`Grid::set_caret`]).
	pub autocorrect:    bool,
	/// The mouse pointer over the cells; a link a click opens shows the
	/// hand either way.
	pub pointer:        Pointer,
	/// When the overlay scrollbar shows ([`Scrollbar`]).
	pub scrollbar:      Scrollbar,
}

/// When a grid's overlay scrollbar shows ([`Options::scrollbar`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scrollbar {
	/// While scrolling or when the pointer nears the right edge, then fades.
	#[default]
	Auto,
	/// Whenever there is scrollback to scroll (`.tv-bar.always`).
	Always,
	/// Never; the wheel, keys and Find still scroll (`.tv-bar.never`).
	Never,
}

/// The mouse pointer over a grid's cells ([`Options::pointer`]), kitty's
/// `default_pointer_shape`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pointer {
	/// The I-beam, for selecting text.
	#[default]
	Text,
	/// The arrow (`.tv.arrow`).
	Arrow,
}

impl Default for Options {
	fn default() -> Self {
		Self {
			padding:        (14.0, 8.0),
			line_height:    text::LineHeight::Number(1.42),
			cell_width:     CellAdjust::NONE,
			cell_height:    CellAdjust::NONE,
			bold_is_bright: false,
			option_as_alt:  None,
			keyboard:       Keyboard::HOST,
			ime:            true,
			smooth_scroll:  true,
			cursor:         CursorStyle::PLAIN,
			composer:       CursorStyle::PLAIN,
			autocorrect:    true,
			pointer:        Pointer::Text,
			scrollbar:      Scrollbar::Auto,
		}
	}
}

/// A grid borrowed from its [`TermHost`] with the document and terminal.
pub struct GridMut<'a, A: 'static> {
	/// The document.
	pub ui:   &'a mut Ui<A>,
	/// The grid.
	pub grid: &'a mut Grid,
	/// Its terminal, `None` while no program runs.
	pub term: Option<&'a mut Terminal>,
}

/// The host's id of the grid whose root holds it (node state), for
/// [`resized`].
struct GridKey(u64);

/// A grid's root changed size ([`Ui::observe_size`]): the next
/// [`Grid::fit`] fits the new box.
fn resized<A: TermHost>(app: &mut A, root: NodeId, size: gfx::Size) {
	let Some(&GridKey(id)) = app.ui().state::<GridKey>(root) else {
		return;
	};
	if let Some(GridMut { grid, .. }) = app.grid(id) {
		grid.size = size;
	}
}

/// A grid's measured cell ([`Grid::cell`]), to share with a grid that
/// could not measure its own ([`Grid::adopt_cell`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell(Metrics);

impl Cell {
	/// The cell's (width, height) in px, unrounded: the grid's face's advance
	/// as [`Options::cell_width`] adjusts it, and its rows, unlike the
	/// whole-pixel [`stencil_term::CellSize`] the pty is told.
	#[must_use]
	pub const fn size(self) -> (f32, f32) {
		(self.0.w, self.0.h)
	}

	/// The face's own advance (px) that [`Options::cell_width`] adjusted
	/// into the cell's width: text in the face keeps to the cells when
	/// spaced by the difference.
	#[must_use]
	pub const fn advance(self) -> f32 {
		self.0.advance
	}
}

/// The mono cell at the current font size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
	/// Font size (px) the cell was measured at.
	font:    u16,
	/// Cell width (px).
	w:       f32,
	/// Cell (row) height (px).
	h:       f32,
	/// The face's own advance (px), which [`Options::cell_width`] adjusts
	/// into `w`: glyphs keep their size, centered in their cells.
	advance: f32,
}

impl Metrics {
	/// The width (px) a cell's ink may take and keep its size: the cell's,
	/// or the face's advance in cells narrower than it.
	const fn room(self) -> f32 {
		self.w.max(self.advance)
	}
}

/// What the cursor element shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Caret {
	/// Visible (row, column), `None` when hidden or scrolled away.
	at:    Option<(u16, u16)>,
	/// The character under it (drawn inverted inside the block).
	ch:    String,
	/// Columns it covers (2 over a wide character).
	cols:  u16,
	/// The cursor's shape: the program's, else the host's.
	shape: CaretShape,
	/// Its top (px below the cells' origin, as `f32` bits).
	y:     u32,
	/// It draws as a lock: the program reads a password
	/// ([`Grid::set_password_input`]).
	lock:  bool,
	/// The (row, column) the IME field sits at: the caret of the
	/// composition drawn inline, else the cursor's cell, shown or hidden
	/// (full-screen programs park a hidden cursor at their input caret).
	field: Option<(u16, u16)>,
}

/// A grid's cells, its `.tv-rows` element's content: the rows it paints
/// ([`paint::paint_retained`]) and what they show assistive technologies.
#[derive(Default)]
struct Cells {
	/// The rows.
	frame: Frame,
	/// Their text window's caret and generation.
	text:  a11y::Text,
}

impl Painted for Cells {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		paint::paint_retained(&mut self.frame, cx);
	}

	/// As [`Frame`]'s: kitty pictures may lie past the element's box.
	fn ink(&self, _: gfx::Rect) -> Option<gfx::Rect> {
		None
	}

	fn accessible_generation(&self) -> Option<u64> {
		Some(self.text.generation())
	}

	fn accessible_text(&self, doc: &Document, node: NodeId) -> AccessibleText {
		self.text.text(&self.frame, doc, node)
	}
}

/// A mirror's content ([`Grid::mirror`]): the cells of the grid whose rows
/// element it names, painted again in its own box.
struct Mirror(NodeId);

impl Painted for Mirror {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let doc = cx.doc;
		if let Some(mut cells) = doc.painted_mut::<Cells>(self.0) {
			cells.frame.paint(cx);
		}
	}
}

/// What `.tv-fx` or `.tv-fx.top` draws this frame: trails, pulses and
/// glides ([`caret::Motion::effects`]) relative to its content box, in its
/// `color`.
#[derive(Default)]
struct Effects(Vec<caret::Shape>);

impl Painted for Effects {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let ink = cx.style.color(P::Color);
		caret::draw(cx.scene, &self.0, ink, [cx.content.x, cx.content.y]);
	}

	/// Trails run wherever the caret went: never culled.
	fn ink(&self, _: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

/// One mounted terminal grid (see the crate docs).
#[derive(Default)]
pub struct Grid {
	/// The host's id for this grid.
	id:            u64,
	/// Drawing and key options.
	options:       Options,
	/// `.tv`: pointer and wheel target, measured for the grid size.
	root:          NodeId,
	/// `.tv-rows`: the painted cells.
	rows_el:       NodeId,
	/// The cursor.
	cursor:        NodeId,
	/// The powerline separator or branch drawing glyph under a covering
	/// cursor, which its element paints as the cells do rather than as its
	/// text ([`paint::CursorSprite`]).
	cursor_sprite: Option<paint::Sprite>,
	/// The covering cursor's font size (px) while the character under it
	/// draws wider than its cell, shrunk as the cells shrink it
	/// ([`paint::cell_fit`]); `None` keeps the grid's.
	cursor_font:   Option<f32>,
	/// `.tv-fx`: the cursor's trails and pulses, under the cursor
	/// ([`Effects`]).
	fx:            NodeId,
	/// Where the cursor shows mid-glide and the boxes its effects run
	/// between.
	travel:        caret::Motion,
	/// `.tv-fx.top`: the composer caret's trails, pulses and glide, over the
	/// dock ([`Effects`]).
	fx_top:        NodeId,
	/// The composer's caret element while it has focus.
	composer_at:   Option<NodeId>,
	/// Where the composer's caret shows mid-glide and the boxes its effects
	/// run between (`.tv` px).
	composer_fx:   caret::Motion,
	/// The cursor's shape or blink option changed: the next tick draws it
	/// again.
	restyled:      bool,
	/// The program reads a password: the cursor draws as a lock
	/// ([`Grid::set_password_input`]).
	password:      bool,
	/// The lock icon inside the cursor element while it shows one.
	lock:          Option<NodeId>,
	/// The cursor as it last showed: tells a move from content scrolling
	/// under it.
	seen:          Option<Caret>,
	/// The hidden `<textarea>` holding keyboard focus.
	input:         NodeId,
	/// "N lines below" in the back-to-live pill.
	back:          NodeId,
	/// `.tv-back`, the back-to-live pill (it floats above the dock).
	pill:          NodeId,
	/// The pill's live turn ("turn 11"), shown while the program works
	/// ([`Grid::set_live`]) on a phone.
	turn:          NodeId,
	/// The program works on its last mark's turn ([`Grid::set_live`]).
	live:          bool,
	/// The marks the live turn was last counted from (the pill's "turn N").
	turns:         usize,
	/// The view is a screen or more back from the live end (`.far`): a
	/// phone shows the back pill only from there.
	far:           bool,
	/// `.tv-grid`: the cells' box, moved by the rubber band.
	body:          NodeId,
	/// Requested font size (px).
	font:          u16,
	/// The measured cell.
	metrics:       Option<Metrics>,
	/// The face (computed family and weight) the cell was measured in.
	face:          Option<Face>,
	/// The device scale the cell was measured at: rows are whole device
	/// pixels, so another scale measures again.
	scale:         f32,
	/// What the cursor element shows.
	caret:         Option<Caret>,
	/// The program wants a blinking cursor.
	blinks:        bool,
	/// Document time the blink phase starts from (last input, focus or
	/// cursor move); idle [`CARET_BLINK_TIMEOUT_MS`] past it, carets stop
	/// blinking.
	epoch:         f64,
	/// The input had focus in a focused window at the last [`Grid::tick`]:
	/// gaining it again restarts the blink.
	was_live:      bool,
	/// The cursor's `hollow` and `off` and the root's `caret-idle` classes
	/// as [`Grid::blink`] last set them: a frame changing none writes none.
	blink_classes: std::cell::Cell<Option<[bool; 3]>>,
	/// The dock's caret shape and blink classes as
	/// [`Grid::style_composer`] last set them.
	caret_classes: std::cell::Cell<Option<[bool; 6]>>,
	/// The window has key focus (last [`Grid::tick`]).
	window:        bool,
	/// The grid never takes keyboard focus nor reports focus to its
	/// program ([`Grid::set_keyless`]).
	keyless:       bool,
	/// Where a selection drag started while the primary button is down.
	press:         Option<(u16, u16)>,
	/// A primary press on surface content is down (its release may finish
	/// a document text selection).
	surface_press: bool,
	/// The URL a plain press landed on ([`TermHost::plain_links`]): its
	/// release opens it unless the press dragged a selection.
	link:          Option<CellUrl>,
	/// The marker row of folded or over-budget output a plain press landed
	/// on ([`stencil_term::Screen::click_marker`]): its release clicks it
	/// unless the press dragged a selection.
	marker:        Option<u16>,
	/// The pointer rests on a URL a click would open, or on a marker
	/// (`.tv.url`: the hand).
	on_url:        bool,
	/// The cell the pointer's link was last read at ([`url_hover`]); `None`
	/// reads it again on the next move (output drawn since may have moved
	/// it).
	tip_at:        Option<(u16, u16)>,
	/// The root's `title` while the pointer rests on a URL: the link's
	/// target, shown as its tooltip.
	tip:           Option<String>,
	/// The program tracks the mouse and ⇧ does not bypass it (`.tv.grabbed`:
	/// the arrow, kitty's `pointer_shape_when_grabbed`).
	grabbed:       bool,
	/// The finger on the grid, while one is down.
	touch:         Option<Touch>,
	/// A flick coasting on after the finger lifted ([`coast`]).
	coast:         Option<Coast>,
	/// What the drag extends by (double-click: words, triple: lines).
	mode:          SelectionMode,
	/// The pointer during a selection drag (viewport px), for auto-scroll.
	pointer:       Option<(f32, f32)>,
	/// An auto-scroll tick is scheduled.
	auto:          bool,
	/// `.tv-bar`, the overlay scrollbar: a kit rail ([`overview`]) painting
	/// the thumb and the marks' ticks.
	bar:           NodeId,
	/// Document time the scrollbar fades at (0: hidden).
	bar_until:     f64,
	/// Rows between the view and the live end, as the back pill counts
	/// them (0: at the end, pill hidden).
	up:            usize,
	/// The turn rail's scrubber in the track ([`rail`]).
	grip:          rail::Grip,
	/// A finger on the turn rail ([`rail`]).
	finger:        Option<rail::Finger>,
	/// The (offset, lines pushed into the scrollback) last drawn, to tell
	/// scrolling from output ([`stencil_term::Screen::lines_pushed`]).
	scrolled:      Option<(usize, u64)>,
	/// Rubber band past an end (`over` px, positive: pulled down).
	band:          scroll::Band,
	/// The spring-back after the overscroll.
	settle:        Option<TimerId>,
	/// `.tv-flashes`, the copy flash rectangles' host.
	flashes:       NodeId,
	/// `.tv-copied`, the chip a copy raises.
	chip:          NodeId,
	/// Document time the copy feedback ends (0: none).
	copied:        f64,
	/// Document time the grid last changed size.
	sized:         f64,
	/// The copy animation's phase (alternates so each copy restarts it).
	copy_odd:      bool,
	/// The button reported to the program as held (mouse tracking).
	held:          Option<MouseButton>,
	/// Wheel travel not yet turned into whole lines.
	wheel:         f32,
	/// Discrete wheel travel easing toward its destination.
	motion:        WheelScroll,
	/// [`Self::motion`] heads for the content's end: output arriving while
	/// it glides moves its destination along, so it lands tail-locked.
	wheel_end:     bool,
	/// This frame uses pixel positions, including partial grid rows.
	pixels:        bool,
	/// Some shown run has blinking text (SGR 5).
	blinking:      bool,
	/// Elements painting the same cells ([`Grid::mirror`]).
	mirrors:       Vec<NodeId>,
	/// The emphasized search hit: (range row, column, columns).
	hit:           Option<(i64, u16, u16)>,
	/// `.tv-blocks`: the surface blocks' hosts, under the cursor.
	blocks_el:     NodeId,
	/// `.tv-dock`: the live surface's dock, pinned to the pane's bottom.
	dock:          NodeId,
	/// `.tv-layer`: surface overlays over the whole pane.
	layer:         NodeId,
	/// `.tv-cover`: a screen-mode surface over the whole pane.
	cover:         NodeId,
	/// Surface blocks by surface.
	blocks:        Vec<Block>,
	/// The anchor rows as last laid out: (range row, surface).
	anchors:       Vec<(i64, SurfaceId)>,
	/// The touch selection's handles, loupe and menu anchor, once a long
	/// press made one ([`TermHost::touch_select`]).
	tsel:          Option<touchsel::TouchSel>,
	/// The content as last laid out.
	layout:        Layout,
	/// What the layout was built from.
	spans:         Spans,
	/// The range row the tail never scrolls past the top of (its gap
	/// included) as last laid out: a cleared screen's first row, else the
	/// row under the live prompt bar.
	pin:           Option<i64>,
	/// The cursor's range row as last laid out: the tail keeps it in view
	/// before the pinned row.
	cursor_at:     i64,
	/// The scroll position kept across draws.
	pos:           Pos,
	/// Content y of the viewport's top as last drawn (px).
	scroll:        f64,
	/// Height of the viewport the content ends in (above the dock, px).
	view_h:        f64,
	/// The element's layout box (before transforms: a grid moved or scaled
	/// by a transform, a host's peek or zoom animation, never reflows), as
	/// its size observer last told it ([`resized`]).
	size:          gfx::Size,
	/// The element's height as last fitted (px): the dock rides its bottom
	/// edge, so the content above it moves with every px, not whole rows.
	box_h:         f32,
	/// The last [`Grid::draw`] laid the blocks out from sizes as last
	/// flushed, with style and layout pending: [`Grid::laid_out`] asks for
	/// a draw on the flushed layout.
	stale:         bool,
	/// The band the blocks fade out across where they end under the dock
	/// (px, [`Grid::set_underlap`]).
	underlap:      Option<f32>,
	/// The dock element whose top the underlapping blocks end at
	/// ([`Grid::set_floor`]).
	floor:         Option<NodeId>,
	/// The first of the dock's rows floating over its floor drawn without
	/// a fill of its own, which the scroll edge blurs behind
	/// ([`Grid::set_bare`]).
	bare:          Option<NodeId>,
	/// The element in a surface block the dock sits over instead of the
	/// pane's bottom ([`Grid::set_slot`]).
	slot:          Option<NodeId>,
	/// Where the dock sits over the slot, as last styled ([`Grid::place_seat`]).
	seat:          Option<Seat>,
	/// The dock the dock's styles were last set for ([`Grid::dock_styles`]).
	docked:        Option<Docked>,
	/// How the dock sits in the pane ([`Grid::set_docking`]).
	docking:       Docking,
	/// Where the viewport's top is held inside the block it falls in, which
	/// places the viewport from layout to layout: the reading position,
	/// chosen by the user's scrolling ([`Grid::place`]) and maintained by
	/// the UI engine across layouts.
	spot:          Option<Hold>,
	/// The last layout cut the position it wanted short at the content's
	/// ends (the held content below what is laid out): the hold stays for
	/// when the content is tall enough again.
	clamped:       bool,
	/// The focused surface editor's caret in the cells' own px (from
	/// `.tv-rows`' origin, before transforms, whole): the IME field follows
	/// it instead of the terminal cursor.
	caret_at:      Option<[f32; 2]>,
	/// The focused surface editor sits in the dock (the program's
	/// composer): a plain Return in it sends, so it re-locks the tail.
	composer:      bool,
	/// The focused surface editor's caret element outside the dock (a field
	/// in a block): typing into it keeps the view on it, not at the live
	/// end ([`Grid::send_typed`]).
	field:         Option<NodeId>,
	/// The IME composition as last drawn: inline at the terminal cursor
	/// ([`compose`]); at a surface caret the host draws it in the editor
	/// ([`Grid::composition`]).
	preedit:       Option<Preedit>,
	/// Predictive local echo for a far-away program ([`predict`]).
	predict:       predict::Predictor,
	/// Width reserved at the right edge for a sheet in the layer (px,
	/// [`Grid::set_aside`]).
	aside:         f32,
	/// The native prompt bars over their rows.
	bars:          prompt::Bars,
	/// The ticks on the track, one per mark shown, in content order: the
	/// rail's marks, in its order ([`Hit::Mark`]).
	tick_at:       Vec<Tick>,
	/// A glide to a mark under way.
	glide:         Option<Glide>,
	/// The floating rows as the scroll edge draws them.
	rise:          Rise,
	/// The scroll edge's `mask-image` and `filter` as last written on the
	/// blocks ([`Grid::edge_styles`]).
	edge:          (String, String),
	/// Content runs on under the dock: the edge shows ([`Grid::sync_edge`]).
	edged:         bool,
	/// The shown kitty graphics frames on the GPU.
	uploads:       images::Uploads,
	/// Document time the next animated image frame is due (0: none).
	anim_due:      f64,
	/// The touch controls over the cells, while the host wants them
	/// ([`Grid::set_touch`]).
	inline:        Option<inline::Inline>,
}

/// Where the viewport's top is held inside the surface block it falls in:
/// a line the engine keeps on what lies there through layouts
/// ([`stencil_ui::Document::set_scroll_anchor`] on the block's element).
#[derive(Clone, Copy, Debug)]
struct Hold {
	/// The block's surface.
	key: SurfaceId,
	/// The block's element, holding the line.
	el:  NodeId,
	/// How far into the block the last draw placed the viewport's top (px,
	/// before any clamp): where [`Grid::laid_out`] expects the line still.
	at:  f64,
}

/// What the layout is built from besides the rows: the surface blocks' spans
/// and the prompt bars' gaps ([`Grid::lay_out`]). The scrollback's gaps are
/// derived again only when the screen's stamp of its bars, the first row or
/// the row height changed, and the layout is built again only when one of
/// its inputs did.
#[derive(Default)]
struct Spans {
	/// The blocks' spans this draw measured.
	next:      Vec<Span>,
	/// The blocks' spans the layout was built from.
	blocks:    Vec<Span>,
	/// What the scrollback's gaps are for: the screen's stamp of its bars,
	/// the first row and the row height (`None`: no bars show).
	history:   Option<((u64, u64), i64, f64)>,
	/// The gap above each bar that has one, oldest first: the scrollback's
	/// (`past` of them), then the grid's.
	gaps:      Vec<Span>,
	/// How many of `gaps` are the scrollback's.
	past:      usize,
	/// The range row of the scrollback's live bar.
	live:      Option<i64>,
	/// The grid's gaps as this draw found them, to compare with the kept.
	grid:      Vec<Span>,
	/// The range row of the grid's live bar.
	grid_live: Option<i64>,
	/// Some bar shows in the grid, collapsed or not.
	grid_bar:  bool,
}

impl Spans {
	/// Brings the gaps up to date with the prompt bars of `screen`, none
	/// unless `barred` (not on the alternate screen, nor under a surface
	/// owning the pane), for rows of `row_h` px from `first`; whether they
	/// changed.
	///
	/// A bar's gap is a row; a spaced one adds a blank row above it when
	/// something is above (not at the content's top, not on a cleared
	/// screen's first row). A collapsed bar has none.
	fn sync(
		&mut self,
		screen: &stencil_term::Screen,
		barred: bool,
		row_h: f64,
		first: i64,
		cleared: bool,
	) -> bool {
		let gap = |row: i64, spaced: bool| {
			let above = row > first && !(cleared && row == 0);
			let rows = if spaced && above { 2.0 } else { 1.0 };
			Span { row, h: rows * row_h }
		};
		let mut changed = false;
		let history = barred.then(|| (screen.history_bars_stamp(), first, row_h));
		if self.history != history {
			self.history = history;
			self.gaps.clear();
			self.live = None;
			if barred {
				for (row, bar) in screen.history_bars() {
					if bar.live() && self.live.is_none() {
						self.live = Some(row);
					}
					if bar.state != BarState::Collapsed {
						self.gaps.push(gap(row, bar.bar.spaced));
					}
				}
			}
			self.past = self.gaps.len();
			changed = true;
		}
		self.grid.clear();
		self.grid_live = None;
		self.grid_bar = false;
		if barred {
			for (row, bar) in screen.grid_bars() {
				self.grid_bar = true;
				if bar.live() && self.grid_live.is_none() {
					self.grid_live = Some(row);
				}
				if bar.state != BarState::Collapsed {
					self.grid.push(gap(row, bar.bar.spaced));
				}
			}
		}
		if self.gaps[self.past..] != self.grid {
			self.gaps.truncate(self.past);
			self.gaps.extend_from_slice(&self.grid);
			changed = true;
		}
		changed
	}

	/// The range row of the live bar: the scrollback's before the grid's.
	fn live(&self) -> Option<i64> {
		self.live.or(self.grid_live)
	}
}

/// A landmark inside a surface block that the scrollbar's track shows as a
/// tick ([`Grid::set_marks`]; a chat's prompts).
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
	/// Its top inside the block (px).
	pub top:   f32,
	/// Where the reply after it starts inside the block (px): what
	/// [`Grid::scroll_to_reply`] heads for; `None` while none follows.
	pub reply: Option<f32>,
	/// What its tick's tooltip says.
	pub label: Rc<str>,
}

/// What one tick on the track shows.
#[derive(Clone, Debug, PartialEq)]
struct Tick {
	/// The block of its mark.
	key:   SurfaceId,
	/// Its mark's index in the block's marks.
	index: usize,
	/// Its y on the track (px): where it is drawn, kept while it stays on
	/// the same device pixel.
	y:     f32,
	/// Its tooltip.
	label: Rc<str>,
}

/// A glide to a mark: the view eases from where it was to the mark, which
/// is found again every frame so it follows the content settling under it
/// (blocks measured on the way).
#[derive(Clone, Copy, Debug)]
struct Glide {
	/// The scroll position it started from (content y).
	from:  f64,
	/// The mark's block.
	key:   SurfaceId,
	/// The mark's index in the block's marks.
	index: usize,
	/// It heads for the reply after the mark ([`Grid::scroll_to_reply`]).
	reply: bool,
	/// Document time it started.
	start: f64,
}

/// One surface block: the host element of a surface's `main` region, drawn
/// in its anchor row's place.
struct Block {
	/// The surface.
	key:    SurfaceId,
	/// `.tv-block`.
	el:     NodeId,
	/// Copies in mirrors: (mirror, its `.tv-block`).
	copies: Vec<(NodeId, NodeId)>,
	/// Its top in the viewport (px) and height as last drawn; `None`
	/// while not laid out (no anchor on the main screen).
	shown:  Option<(f32, f32)>,
	/// Its element's height (px) the last draw laid it out at.
	height: f32,
	/// Its landmarks, top to bottom ([`Grid::set_marks`]).
	marks:  Vec<Mark>,
}

/// A finger on the grid or a chat's transcript: its pans scroll like the
/// wheel and a flick coasts on ([`Coast`]); a tap reports a click to a
/// mouse-tracking program. It never selects.
#[derive(Clone, Copy, Debug)]
struct Touch {
	/// Where it touched down (viewport px).
	start:  (f32, f32),
	/// Its last y (viewport px).
	y:      f32,
	/// It moved past the document's touch slop
	/// ([`InputTuning::touch_slop`](stencil_ui::InputTuning::touch_slop)): a
	/// pan, not a tap.
	panned: bool,
	/// When it last moved (document ms).
	last:   f64,
	/// How fast it scrolls (px per ms, wheel convention: positive toward
	/// the live screen), smoothed over its moves.
	speed:  f32,
}

impl Touch {
	/// A finger touching down at `ev`.
	const fn new(ev: &Event) -> Self {
		Self { start: (ev.x, ev.y), y: ev.y, panned: false, last: ev.time, speed: 0.0 }
	}
}

/// A finger's flick coasting on after it lifted, slowing by the document's
/// [`InputTuning::fling_decay`](stencil_ui::InputTuning::fling_decay) per ms
/// as a scroll view's momentum does, until slower than its
/// [`InputTuning::fling_stop`](stencil_ui::InputTuning::fling_stop), at an
/// end, or stopped by a press or the wheel. It steps once a frame
/// ([`coast`], from [`Grid::tick`]) by the frame's own time: a timer of a
/// refresh's length comes due a frame late whenever the display's interval
/// is a hair shorter, which moved the content every other frame.
#[derive(Clone, Debug)]
struct Coast {
	/// Velocity (px per ms, wheel convention).
	speed: f32,
	/// When it last stepped (document ms).
	last:  f64,
	/// The lift, whose position and modifiers each step scrolls with.
	lift:  Event,
}

/// How long a finger may rest before lifting and still flick (ms).
const FLICK_REST_MS: f64 = 60.0;

/// The dock as the blocks, the scrollbar's track and the back pill were
/// last styled for ([`Grid::dock_styles`]).
#[derive(Clone, Copy, PartialEq)]
struct Docked {
	/// Its height (px).
	h:       f32,
	/// How far the blocks run on under its top edge (px).
	under:   f32,
	/// The band above the blocks' end they fade out across (px).
	fade:    f32,
	/// Its floor's top below its top edge (px; `under` without a floor).
	floor:   f32,
	/// Its first bare row's top below its top edge (px, [`Grid::set_bare`];
	/// `floor` without one).
	bare:    f32,
	/// How it sits in the pane.
	docking: Docking,
}

impl Docked {
	/// Whether the blocks lie differently under `other` (by half a px or
	/// more).
	fn moved(self, other: Self) -> bool {
		(self.h - other.h).abs() >= 0.5
			|| (self.under - other.under).abs() >= 0.5
			|| (self.floor - other.floor).abs() >= 0.5
	}

	/// How tall the rows floating over the floor are, past the fade the
	/// dock's top keeps clear (0: none float).
	fn rows(self) -> f32 {
		if self.floor - self.fade >= 0.5 {
			self.floor - self.fade
		} else {
			0.0
		}
	}

	/// The scroll edge on the blocks running on under the dock, with the
	/// rows floating over its floor `rows` px tall as they ease ([`Rise`]):
	/// a mask (`mask-image`) sinking them into the background from the
	/// dock's top, [`SINK_ROW`] left at the first row, none at a flush
	/// dock's floor or [`SINK_FLOOR`] at a floating one's, fading out past
	/// it; and a blur (`filter`) from nothing at the first bare row's top to
	/// whole at the floor, so what runs on above that row (the dock's clear
	/// top, beside pills on fills of their own) stays sharp. Without bare
	/// rows the blur starts at the floor; without floating rows the blocks
	/// only fade across the dock's clear top. Both draw on the blocks
	/// themselves, so they show on what runs on under the dock and on
	/// nothing else; empty without an underlap.
	///
	/// Only the mask eases: it applies as the blocks' canvas composites
	/// ([`Grid::edge_styles`]). The blur takes the rows' new height at once,
	/// as a new one filters its band of the canvas again.
	fn edge(self, rows: f32) -> (String, String) {
		if self.fade <= 0.0 {
			return (String::new(), String::new());
		}
		let floor = self.under - self.floor;
		let sunk = if self.docking == Docking::Floating {
			SINK_FLOOR
		} else {
			0.0
		};
		let (row, risen) = self.risen(rows);
		let kept = (SINK_ROW - sunk).mul_add(risen, sunk) * 100.0;
		let mask = format!(
			"linear-gradient(180deg,#000 {},rgb(0 0 0/{kept}%) {},rgb(0 0 0/{}%) {},transparent)",
			above(row + self.fade),
			above(row),
			sunk * 100.0,
			above(floor),
		);
		let (row, risen) = self.risen(self.bare_rows());
		let mix = |idle: f32, rows: f32| (rows - idle).mul_add(risen, idle);
		let start = mix(floor, row);
		let filter = if start > 0.0 {
			format!(
				"variable-blur({EDGE_BLUR}px,linear-gradient(180deg,transparent {},#000 {}))",
				above(start),
				above(mix(2.0f32.mul_add(-self.fade, floor), floor)),
			)
		} else {
			String::new()
		};
		(mask, filter)
	}

	/// How tall the rows from the first bare one down to the floor are (0:
	/// none floats bare).
	fn bare_rows(self) -> f32 {
		let rows = self.floor - self.bare;
		if rows >= 0.5 { rows } else { 0.0 }
	}

	/// Where the first of rows `rows` px tall over the floor starts (px
	/// above the blocks' end) and how far they have risen, from none to a
	/// full fade's height (0 to 1).
	fn risen(self, rows: f32) -> (f32, f32) {
		(self.under - self.floor + rows, (rows / self.fade).min(1.0))
	}
}

/// The dock seated over a slot in a surface block ([`Grid::set_slot`]), as
/// last styled ([`Grid::place_seat`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seat {
	/// The slot's `.tv-block` (`.lifted`).
	block:   NodeId,
	/// The block's top padding, which puts the slot's middle at the pane's
	/// (px).
	lift:    f32,
	/// The dock's height the block was told (`--tv-dock-h`, px).
	dock:    f32,
	/// The dock's `bottom` (px from the pane's bottom edge, `.seated`).
	bottom:  f32,
	/// Whether the block is taller than the pane, so its top is cut
	/// (`.cramped`).
	cramped: bool,
}

impl Seat {
	/// Whether `other` styles anything differently (by half a px or more).
	fn moved(self, other: Self) -> bool {
		self.block != other.block
			|| (self.lift - other.lift).abs() >= 0.5
			|| (self.dock - other.dock).abs() >= 0.5
			|| (self.bottom - other.bottom).abs() >= 0.5
			|| self.cramped != other.cramped
	}
}

/// A gradient stop `up` px above the end of the box it spans.
fn above(up: f32) -> String {
	if up > 0.0 {
		format!("calc(100% - {up}px)")
	} else {
		String::from("100%")
	}
}

/// The rows floating over the dock's floor as the scroll edge draws them
/// ([`Docked::edge`]): easing over [`RISE_MS`] to their new height when
/// rows come or go, so the edge rises and settles with them.
#[derive(Clone, Copy, Debug, Default)]
struct Rise {
	/// The height it eases from (px).
	from:  f32,
	/// The height it eases to (px).
	to:    f32,
	/// Document time the ease began.
	start: f64,
	/// The ease is under way ([`Grid::step_edge`]).
	live:  bool,
}

impl Rise {
	/// Heads for `to` px from where it is at `now`, or jumps there with
	/// `at_once`.
	fn toward(&mut self, to: f32, now: f64, at_once: bool) {
		if (to - self.to).abs() < 0.5 {
			return;
		}
		let from = if at_once { to } else { self.at(now) };
		*self = Self { from, to, start: now, live: !at_once };
	}

	/// Its height at `now` (px).
	fn at(self, now: f64) -> f32 {
		#[expect(clippy::cast_possible_truncation, reason = "a progress in 0..1")]
		let t = ((now - self.start) / RISE_MS).clamp(0.0, 1.0) as f32;
		(self.to - self.from).mul_add(stencil_kit::motion::OUT.evaluate(t), self.from)
	}
}

/// How the live surface's dock sits in the pane ([`Grid::set_docking`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Docking {
	/// Flush across the pane: the scrollbar's track ends at its top, and
	/// underlapping blocks end at its floor ([`Grid::set_underlap`]).
	#[default]
	Flush,
	/// Floating clear of the pane's edges, like a chat's composer card:
	/// the track runs on beside it to the pane's bottom, and underlapping
	/// blocks run on under all of it, its floor too, passing beside and
	/// behind it rather than ending at a line across the pane.
	Floating,
}

/// Where [`Grid::reveal`] puts its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
	/// Its top at the viewport's top.
	Start,
	/// Its bottom at the viewport's bottom.
	End,
	/// The least scroll that shows it (none when it shows).
	Nearest,
	/// About a third down the viewport, unless it already shows (find).
	Third,
}

/// What [`Grid::reveal`] scrolls to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
	/// A range row ([`stencil_term::Screen::marker_hits`]'s terms).
	Row(i64),
	/// `h` px from `top` px down surface `key`'s block.
	Block {
		/// The surface.
		key: SurfaceId,
		/// Top inside the block (px).
		top: f32,
		/// Height (px).
		h:   f32,
	},
}

impl Grid {
	/// Mounts grid `id` (the host's key for [`TermHost::grid`]) into
	/// `parent`, which it fills.
	pub fn mount<A: TermHost>(ui: &mut Ui<A>, parent: NodeId, id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="tv"
				on:pointerdown={move |app: &mut A, ev| pointerdown(app, id, ev)}
				on:pointermove={move |app: &mut A, ev| pointermove(app, id, ev)}
				on:pointerup={move |app: &mut A, ev| pointerup(app, id, ev)}
				on:wheel={move |app: &mut A, ev| wheel(app, id, ev)}>
				<div ref=body class="tv-grid">
					<div ref=rows class="tv-rows" aria-label="Terminal"/>
					<div ref=pbars class="tv-pbars" aria-hidden="true"/>
					<div ref=blocks class="tv-blocks"/>
					<div ref=flashes class="tv-flashes" aria-hidden="true"/>
					<span ref=chip class="tv-copied" aria-hidden="true"><i:check/>"Copied"</span>
					<div ref=fx class="tv-fx" aria-hidden="true"/>
					<div ref=cursor class="tv-cursor gone"/>
					<textarea ref=input class="tv-input" aria-label="Terminal input" spellcheck="false"
						autocomplete="off"
						on:keydown={move |app: &mut A, ev| keydown(app, id, ev)}
						on:input={move |app: &mut A, ev| input(app, id, ev)}/>
				</div>
				<button ref=pill class="tv-back" title="Back to the live screen"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, ev| {
						if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
							if ui.direct(ev.pointer) {
								grid.glide_to_end(ui, term);
							} else {
								grid.scroll_to_end(ui, term);
							}
						}
					}}>
					<i:arrow-down/><span ref=back class="lbl"/>
					<span class="latest">"Latest"</span><span ref=turn class="turn"/>
				</button>
				<div ref=dock class="tv-dock"/>
				<div ref=fx_top class="tv-fx top" aria-hidden="true"/>
				<div ref=cover class="tv-cover"/>
				<div ref=layer class="tv-layer"/>
				<div ref=bar class="tv-bar" aria-hidden="true"
					on:pointerdown={move |app: &mut A, ev| bar_down(app, id, ev)}
					on:pointermove={move |app: &mut A, ev| bar_move(app, id, ev)}
					on:pointerup={move |app: &mut A, ev| bar_up(app, id, ev)}>
					<div ref=grip class="tv-grip">
						<div class="tv-knob"/>
						<div class="tv-bubble"><b ref=grip_title/><span ref=grip_sub/></div>
					</div>
				</div>
			</div>
		);
		// The host's text system selecting in the text the app reports for
		// the field ([`TermHost::grid_select`]).
		ui.on(r.input, EventKind::BeforeInput, move |app: &mut A, ev: &mut Event| {
			if let Some(stencil_ui::BeforeInput::Select { anchor, focus }) = ev.before_input
				&& app.grid_select(id, anchor, focus)
			{
				ev.prevent();
			}
		});
		// A contact the system took away (a pinch, an OS gesture) ends the
		// finger's pan.
		ui.on(r.root, EventKind::PointerCancel, move |app: &mut A, _: &mut Event| {
			if let Some(GridMut { ui, grid, .. }) = app.grid(id) {
				grid.touch = None;
				touchsel::cancel(ui, grid);
			}
		});
		// A tap on a touch control over the cells, or on surface content
		// asking for the menu (`[data-grid-menu]`).
		ui.on(r.root, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			inline::click(app, id, ev);
		});
		ui.on(r.bar, EventKind::PointerCancel, move |app: &mut A, _: &mut Event| {
			if let Some(GridMut { ui, grid, .. }) = app.grid(id) {
				rail::cancel(ui, grid);
				overview::release(ui, grid.bar);
			}
		});
		ui.on(r.bar, EventKind::PointerLeave, move |app: &mut A, _: &mut Event| {
			if let Some(GridMut { ui, grid, .. }) = app.grid(id) {
				overview::hover(ui, grid.bar, None);
			}
		});
		overview::install(ui, r.bar, None);
		ui.set_painted(r.rows, Cells::default());
		ui.set_painted(r.fx, Effects::default());
		ui.set_painted(r.fx_top, Effects::default());
		ui.set_painted(r.cursor, paint::CursorSprite(None));
		ui.set_state(r.root, GridKey(id));
		ui.observe_size(r.root, resized::<A>);
		let mut grid = Self {
			id,
			root: r.root,
			rows_el: r.rows,
			cursor: r.cursor,
			fx: r.fx,
			fx_top: r.fx_top,
			input: r.input,
			back: r.back,
			pill: r.pill,
			turn: r.turn,
			grip: rail::Grip { el: r.grip, title: r.grip_title, sub: r.grip_sub },
			body: r.body,
			bar: r.bar,
			flashes: r.flashes,
			chip: r.chip,
			blocks_el: r.blocks,
			dock: r.dock,
			layer: r.layer,
			cover: r.cover,
			bars: prompt::Bars::new(r.pbars, A::prompt_glyphs()),
			font: 12,
			blinks: true,
			window: true,
			..Self::default()
		};
		grid.set_options(ui, Options::default());
		grid
	}

	/// Applies `options`; a padding change refits on the next
	/// [`Grid::fit`], a color change redraws every row.
	pub fn set_options<A: 'static>(&mut self, ui: &mut Ui<A>, options: Options) {
		if self.options == options && self.metrics.is_some() {
			return;
		}
		let (x, y) = options.padding;
		ui.style(self.root)
			.var("--tv-px", Length::Px(x))
			.var("--tv-py", Length::Px(y));
		if options.bold_is_bright != self.options.bold_is_bright {
			ui.update_painted::<Cells, _>(self.rows_el, |cells| {
				cells.frame.bold_bright = options.bold_is_bright;
				cells.frame.invalidate();
			});
			self.repaint(ui);
		}
		let sizing = |o: &Options| (o.line_height, o.cell_width, o.cell_height);
		if sizing(&options) != sizing(&self.options) {
			self.metrics = None;
		}
		ui.set_ime(self.input, options.ime);
		ui.toggle_class(self.root, "smooth-blink", options.cursor.smooth_blink);
		ui.toggle_class(self.root, "arrow", options.pointer == Pointer::Arrow);
		ui.toggle_class(self.bar, "always", options.scrollbar == Scrollbar::Always);
		ui.toggle_class(self.bar, "never", options.scrollbar == Scrollbar::Never);
		let (old, new) = (self.options.cursor, options.cursor);
		self.restyled |= (old.shape, old.programs, old.blink) != (new.shape, new.programs, new.blink);
		let respell = options.autocorrect != self.options.autocorrect;
		self.options = options;
		if respell {
			self.spellcheck(ui);
		}
		self.style_composer(ui);
		self.font_style(ui);
	}

	/// The `.tv` element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The hidden `<textarea>` taking the keys and text input (`.tv-input`).
	pub const fn input(&self) -> NodeId {
		self.input
	}

	/// `.tv-bar`, the overlay scrollbar: a [`stencil_kit::rail`] (hosts read
	/// its [`stencil_kit::rail::geometry`] for their state reports).
	pub const fn bar(&self) -> NodeId {
		self.bar
	}

	/// Whether the input field sits at the caret of a surface editor in the
	/// dock, the program's composer ([`Grid::set_caret`]).
	pub const fn at_composer(&self) -> bool {
		self.composer
	}

	/// The host's id for this grid.
	pub const fn id(&self) -> u64 {
		self.id
	}

	/// Mounts a mirror of the grid's cells into `parent`: an `aria-hidden`
	/// `.tv-mirror` painting what the grid shows (not its cursor), inset by
	/// the grid's padding, at the grid's cell size; scale it with a
	/// transform. It repaints with the grid until [`Grid::unmirror`]. While
	/// the grid is covered ([`Grid::set_covered`]) it shows only its copy of
	/// the cover ([`Grid::mirror_cover`]).
	pub fn mirror<A: 'static>(&mut self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let (x, y) = self.options.padding;
		let node = ui!(ui, parent => <div class="tv-mirror" aria-hidden="true"/>).root;
		ui.set_style(node, InlineStyle::new().with(P::Left, x).with(P::Top, y));
		let covered = ui.has_class(self.root, "covered");
		ui.toggle_class(node, "covered", covered);
		ui.set_painted(node, Mirror(self.rows_el));
		self.mirrors.push(node);
		node
	}

	/// Removes mirror `node` ([`Grid::mirror`]).
	pub fn unmirror<A: 'static>(&mut self, ui: &mut Ui<A>, node: NodeId) {
		if let Some(at) = self.mirrors.iter().position(|&m| m == node) {
			self.mirrors.swap_remove(at);
			ui.remove(node);
			for block in &mut self.blocks {
				block.copies.retain(|&(mirror, _)| mirror != node);
			}
		}
	}

	/// The host element of surface `key`'s `main` region, created on first
	/// use: a `.tv-block` the grid draws in the surface's anchor row's
	/// place at the host's natural height (the grid sets its width and top,
	/// and hides it while the anchor is not on the main screen). Hosts
	/// mount the surface's view into it, then [`Grid::draw`] measures it.
	pub fn block<A: 'static>(&mut self, ui: &mut Ui<A>, key: SurfaceId) -> NodeId {
		if let Some(block) = self.blocks.iter().find(|b| b.key == key) {
			return block.el;
		}
		let parent = self.blocks_el;
		let el = ui!(ui, parent => <div class="tv-block gone"/>).root;
		self.blocks.push(Block {
			key,
			el,
			copies: Vec::new(),
			shown: None,
			height: f32::NAN,
			marks: Vec::new(),
		});
		el
	}

	/// Sets the landmarks of surface `key`'s block, top to bottom: from the
	/// next [`Grid::draw`] the track shows each as a tick. Nothing without
	/// a block for `key`.
	pub fn set_marks(&mut self, key: SurfaceId, marks: Vec<Mark>) {
		if let Some(block) = self.blocks.iter_mut().find(|b| b.key == key) {
			block.marks = marks;
		}
	}

	/// Whether a block has landmarks ([`Grid::set_marks`]): a chat with a
	/// prompt, whose replies [`Grid::scroll_to_reply`] goes to.
	pub fn has_marks(&self) -> bool {
		self.blocks.iter().any(|b| !b.marks.is_empty())
	}

	/// Mirror `mirror`'s copy of surface `key`'s block host (a thumbnail's
	/// view of the surface mounts here), created on first use; `None` when
	/// `mirror` is not one of this grid's mirrors or the surface has no
	/// block.
	pub fn mirror_block<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		mirror: NodeId,
		key: SurfaceId,
	) -> Option<NodeId> {
		if !self.mirrors.contains(&mirror) {
			return None;
		}
		let block = self.blocks.iter_mut().find(|b| b.key == key)?;
		if let Some(&(_, el)) = block.copies.iter().find(|(m, _)| *m == mirror) {
			return Some(el);
		}
		// Placed where the block was last drawn: the next draw moves it
		// only when the block moves.
		let el = ui!(ui, mirror => <div class="tv-block gone"/>).root;
		if let Some((top, _)) = block.shown {
			ui.remove_class(el, "gone");
			place_block(ui, el, top);
		}
		block.copies.push((mirror, el));
		Some(el)
	}

	/// Mirror `mirror`'s copy of the cover ([`Grid::cover`]: a thumbnail's
	/// views of screen-mode surfaces mount here), created on first use and
	/// shown while the grid is covered; `None` when `mirror` is not one of
	/// this grid's mirrors.
	pub fn mirror_cover<A: 'static>(&mut self, ui: &mut Ui<A>, mirror: NodeId) -> Option<NodeId> {
		if !self.mirrors.contains(&mirror) {
			return None;
		}
		if let Some(&el) = ui
			.children(mirror)
			.iter()
			.find(|&&node| ui.has_class(node, "tv-cover"))
		{
			return Some(el);
		}
		// Inset like the cover: the mirror already starts past the padding.
		let (x, y) = self.options.padding;
		let el = ui!(ui, mirror => <div class="tv-cover"/>).root;
		ui.set_style(
			el,
			InlineStyle::new()
				.with(P::Left, 0.0)
				.with(P::Top, 0.0)
				.with(P::Right, x)
				.with(P::Bottom, y),
		);
		Some(el)
	}

	/// Removes surface `key`'s block and its mirror copies (the surface is
	/// gone); hosts unmount its views first.
	pub fn drop_block<A: 'static>(&mut self, ui: &mut Ui<A>, key: SurfaceId) {
		if let Some(at) = self.blocks.iter().position(|b| b.key == key) {
			let block = self.blocks.swap_remove(at);
			for (_, el) in block.copies {
				ui.remove(el);
			}
			ui.remove(block.el);
			if self.spot.is_some_and(|hold| hold.key == key) {
				self.spot = None;
			}
		}
	}

	/// The surfaces that have a block.
	pub fn block_keys(&self) -> impl Iterator<Item = SurfaceId> + '_ {
		self.blocks.iter().map(|b| b.key)
	}

	/// `.tv-dock`: the live surface's `dock` region mounts here, pinned to
	/// the pane's bottom edge; the content ends above it.
	pub const fn dock(&self) -> NodeId {
		self.dock
	}

	/// `.tv-layer`: inline surface overlays mount here, over the whole pane
	/// (`pointer-events:none`; overlays take them back). Hidden while
	/// covered, with the rest of the grid.
	pub const fn layer(&self) -> NodeId {
		self.layer
	}

	/// `.tv-cover`: a screen-mode surface mounts here, overlays included;
	/// it covers the pane (grid, blocks, dock and layer) while
	/// [`Grid::set_covered`] says so.
	pub const fn cover(&self) -> NodeId {
		self.cover
	}

	/// The grid's mirrors ([`Grid::mirror`]), which hosts copy the views
	/// of surfaces mounted later into.
	pub fn mirrors(&self) -> &[NodeId] {
		&self.mirrors
	}

	/// Shows the cover (a screen-mode surface) over the grid, or the grid.
	pub fn set_covered<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		ui.toggle_class(self.root, "covered", on);
		for &mirror in &self.mirrors {
			if ui.contains(mirror) {
				ui.toggle_class(mirror, "covered", on);
			}
		}
	}

	/// Reserves `width` px of the pane's right edge for a sheet docked in
	/// the layer (a program's settings page), or gives it back with `None`:
	/// rows, blocks, the dock and the scroll bar end that much short (at
	/// most [`ASIDE_SHARE`] of the pane), `--tv-aside` on `.tv` says how
	/// wide the sheet is, and the next [`Grid::fit`] resizes the terminal
	/// to what is left.
	pub fn set_aside<A: 'static>(&mut self, ui: &mut Ui<A>, width: Option<f32>) {
		let w = width.map_or_default(|want| {
			ui.flush();
			want.min(ui.box_size(self.root).w * ASIDE_SHARE).round()
		});
		if (w - self.aside).abs() < 0.5 {
			return;
		}
		self.aside = w;
		ui.style(self.root).var("--tv-aside", Length::Px(w));
	}

	/// Lets the surface blocks run on under the dock down to its floor
	/// ([`Grid::set_floor`]; without one, `fade` px under its top edge),
	/// or under all of a floating one ([`Docking::Floating`]), fading out
	/// across the `fade` px above their end (a chat: messages slide behind
	/// the rows floating over the composer), or ends them at the dock's top
	/// edge with `None`. The viewport (tail lock, reveals) still ends above
	/// the dock. Applies from the next [`Grid::draw`].
	pub const fn set_underlap(&mut self, fade: Option<f32>) {
		self.underlap = fade;
	}

	/// Sets the dock element whose top underlapping blocks end at under a
	/// flush dock (a chat's composer; [`Grid::set_underlap`]): what the dock
	/// shows above it floats over the blocks, which sink into the
	/// background behind it and blur behind its bare rows
	/// ([`Grid::set_bare`]), deepest from its top down. Applies from the
	/// next [`Grid::draw`].
	pub const fn set_floor(&mut self, floor: Option<NodeId>) {
		self.floor = floor;
	}

	/// Sets the first of the dock's rows floating over its floor drawn
	/// bare, without a fill of its own (a chat's activity line;
	/// [`Grid::set_floor`]): the scroll edge's blur grows in from its top
	/// down to the floor, keeping it legible over what runs on behind it,
	/// while what runs on above it (the dock's clear top, beside pills on
	/// fills of their own) stays sharp. `None`: the blur starts at the
	/// floor. Applies from the next [`Grid::draw`].
	pub const fn set_bare(&mut self, bare: Option<NodeId>) {
		self.bare = bare;
	}

	/// Sets how the dock sits in the pane ([`Docking`]): where the
	/// scrollbar's track ends and how far underlapping blocks run on under
	/// it. Applies from the next [`Grid::draw`].
	pub const fn set_docking(&mut self, docking: Docking) {
		self.docking = docking;
	}

	/// Seats the dock over `slot`, an element in a surface block (an empty
	/// chat's place for its composer), instead of on the pane's bottom, or
	/// lets it go with `None`. Seated, the block takes a top padding that
	/// puts the slot's middle at the pane's (no more than keeps the block's
	/// end in the pane) and the dock's height as `--tv-dock-h`, which the
	/// slot sizes itself by (`.tv-block.lifted`); the dock centers on the
	/// slot (`.tv-dock.seated`), reserving no room at the pane's bottom, and
	/// nothing runs on under it. A block taller than the pane, its top cut,
	/// is `.cramped`, so it can hide what would show cut. Let go, the
	/// padding and the dock glide back (`termview.css`). Applies from the
	/// next [`Grid::draw`].
	pub const fn set_slot(&mut self, slot: Option<NodeId>) {
		self.slot = slot;
	}

	/// The part of surface `key`'s block drawn in the pane (the viewport and
	/// what runs on under the dock), as (top, bottom) px from
	/// the block's top (a view's virtualization window); `None` while the
	/// block is not laid out.
	pub fn block_view(&self, key: SurfaceId) -> Option<(f32, f32)> {
		let (top, h) = self.blocks.iter().find(|b| b.key == key)?.shown?;
		let under = self.docked.map_or_default(|d| d.under);
		let view = px(self.view_h.max(self.layout.row_h)) + under;
		Some(((-top).clamp(0.0, h), (view - top).clamp(0.0, h)))
	}

	/// Whether the last [`Grid::draw`] laid the content out from the
	/// surface blocks' and the dock's heights as they are now (laid out
	/// first when style or layout is pending): false asks the host for
	/// another draw, once the frame's layout has moved them.
	pub fn laid_out<A: 'static>(&self, ui: &mut Ui<A>) -> bool {
		if self.blocks.is_empty() {
			return true;
		}
		ui.flush();
		let held = |el: NodeId, h: f32| (ui.box_size(el).h - h).abs() < 0.01;
		!self.stale
			&& self
				.anchors
				.iter()
				.filter_map(|&(_, key)| self.blocks.iter().find(|b| b.key == key))
				.all(|b| held(b.el, b.height))
			&& self.docked.is_none_or(|d| held(self.dock, d.h))
			&& self.anchor_held(ui)
			&& self.seat_held(ui)
	}

	/// Whether the dock sits where the slot as laid out wants it
	/// ([`Grid::seat_for`]).
	fn seat_held<A: 'static>(&self, ui: &Ui<A>) -> bool {
		match (self.seat_for(ui, ui.box_size(self.dock).h), self.seat) {
			(None, None) => true,
			(Some(want), Some(seat)) => !seat.moved(want),
			_ => false,
		}
	}

	/// The slot ([`Grid::set_slot`]) as last laid out and the block it is
	/// in; `None` while it isn't drawn in a block placed in the pane.
	fn slotted<A: 'static>(&self, ui: &Ui<A>) -> Option<(NodeId, &Block)> {
		let slot = self
			.slot
			.filter(|&s| ui.contains(s) && ui.node(s).layout().has_box)?;
		let block = self
			.blocks
			.iter()
			.find(|b| b.shown.is_some() && ui.ancestors(slot).any(|a| a == b.el))?;
		Some((slot, block))
	}

	/// Where a dock `dock` px tall sits over the slot as last laid out: the
	/// lift that puts the slot's middle at the pane's (no more than keeps
	/// the block's end above the pane's bottom padding), the dock's
	/// `bottom` that centers it on the slot so lifted, kept inside the
	/// pane, and whether the block outgrows the pane between its paddings.
	/// `None` while the slot isn't drawn ([`Grid::slotted`]).
	fn seat_for<A: 'static>(&self, ui: &Ui<A>, dock: f32) -> Option<Seat> {
		let (slot, block) = self.slotted(ui)?;
		let lifted = self
			.seat
			.filter(|s| s.block == block.el)
			.map_or(0.0, |s| s.lift);
		let py = self.options.padding.1;
		let pane = ui.box_size(self.root).h;
		// Both as they would lie without the lift, in the pane's px.
		let mid = ui.offset_in(slot, self.root)[1] + ui.box_size(slot).h / 2.0 - lifted;
		let end = ui.offset_in(block.el, self.root)[1] + ui.box_size(block.el).h - lifted;
		let lift = (pane / 2.0 - mid).min(pane - py - end).max(0.0).round();
		let top = mid + lift - dock / 2.0;
		let bottom = (pane - top - dock).min(pane - py - dock).max(py).round();
		let cramped = ui.box_size(block.el).h - lifted > pane - 2.0 * py + 0.5;
		Some(Seat { block: block.el, lift, dock, bottom, cramped })
	}

	/// Seats the dock over the slot ([`Grid::seat_for`]) or lets it go: the
	/// slot's block takes the lift as its top padding and the dock's height
	/// as `--tv-dock-h` (`.lifted`), the dock its `bottom` (`.seated`). Let
	/// go, they lose them, and the sheet's transitions glide them back.
	fn place_seat<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let want = self.seat_for(ui, ui.box_size(self.dock).h);
		let same = match (want, self.seat) {
			(None, None) => true,
			(Some(want), Some(seat)) => !seat.moved(want),
			_ => false,
		};
		if same {
			return;
		}
		if let Some(old) = self.seat
			&& want.is_none_or(|w| w.block != old.block)
			&& ui.contains(old.block)
		{
			ui.style(old.block)
				.clear(P::PaddingTop)
				.clear_var("--tv-dock-h");
			ui.toggle_class(old.block, "lifted", false);
			ui.toggle_class(old.block, "cramped", false);
		}
		if let Some(seat) = want {
			ui.style(seat.block)
				.set(P::PaddingTop, seat.lift)
				.var("--tv-dock-h", Length::Px(seat.dock));
			ui.toggle_class(seat.block, "lifted", true);
			ui.toggle_class(seat.block, "cramped", seat.cramped);
			ui.style(self.dock).set(P::Bottom, seat.bottom);
		} else {
			ui.style(self.dock).clear(P::Bottom);
		}
		ui.toggle_class(self.dock, "seated", want.is_some());
		self.seat = want;
	}

	/// Whether the line the viewport's top is held on is where the last
	/// draw placed it (clamped or not): content settling above it inside its
	/// block can move it without changing the block's height.
	fn anchor_held<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let Some(hold) = self.spot.filter(|_| !self.pos.follow) else {
			return true;
		};
		ui.scroll_anchor(hold.el)
			.is_none_or(|y| (f64::from(y) - hold.at).abs() < 0.5)
	}

	/// Sets the field's `spellcheck`: on at the composer's caret while
	/// [`Options::autocorrect`] is, off where the cells take commands.
	fn spellcheck<A: 'static>(&self, ui: &mut Ui<A>) {
		let on = self.composer && self.options.autocorrect;
		ui.set_attr(self.input, "spellcheck", if on { "true" } else { "false" });
	}

	/// The IME composition under way in the field (`None`: none). At a
	/// surface caret ([`Grid::set_caret`]) the cells leave it to the host,
	/// which draws it in the editor (`stencil_surface::View::compose`).
	pub fn composition<'a, A: 'static>(&self, ui: &'a Ui<A>) -> Option<&'a Preedit> {
		ui.node(self.input).input().preedit()
	}

	/// Puts the IME field at a focused surface editor's caret element, or
	/// back at the terminal cursor with `None`. A caret inside the dock
	/// marks that editor as the composer: sending from it (a plain Return)
	/// follows the live end again, and the field takes prose there (its
	/// `spellcheck` on unless [`Options::autocorrect`] is off: the host's
	/// text system corrects words, as in a chat app's message field) where
	/// the cells take commands.
	pub fn set_caret<A: 'static>(&mut self, ui: &mut Ui<A>, caret: Option<NodeId>) {
		let composer = caret.is_some_and(|c| ui.ancestors(c).any(|a| a == self.dock));
		if self.composer != composer {
			self.composer = composer;
			self.spellcheck(ui);
		}
		self.field = caret.filter(|_| !composer);
		let read = self.follow_composer(ui, caret.filter(|_| self.composer));
		// Mapped back into the cells' own px: a transform carrying the whole
		// pane (a picture in picture moving and tilting) leaves it alone, so
		// the field restyles only when the caret moves.
		let caret = caret.and_then(|c| {
			// The composer's glide read it already (its gliding class only
			// hides it).
			let at = read.unwrap_or_else(|| ui.rect(c));
			ui.to_local(self.rows_el, at.x, at.y)
				.map(|[x, y]| [x.round(), y.round()])
		});
		if self.caret_at == caret {
			return;
		}
		self.caret_at = caret;
		// A composition under way moves between the cells and the field:
		// the next tick draws it again.
		self.preedit = None;
		self.place_input(ui);
	}

	/// Follows the composer's caret element (`None`: no composer has focus)
	/// for its glide and effects, in `.tv` px. Its box changing starts them
	/// on the frames that follow; none while the host draws the caret
	/// ([`Grid::composer_hosted`]). Returns the caret's viewport rect when
	/// it read it.
	fn follow_composer<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		caret: Option<NodeId>,
	) -> Option<gfx::Rect> {
		if self.composer_at != caret
			&& let Some(old) = self.composer_at.filter(|&c| ui.contains(c))
		{
			ui.remove_class(old, "tv-gliding");
		}
		self.composer_at = caret;
		self.style_composer(ui);
		let style = self.options.composer;
		let rect = caret
			.filter(|_| (style.glide_ms > 0 || style.effects()) && !self.composer_hosted(ui))
			.map(|c| ui.rect(c));
		let at = rect.and_then(|r| {
			let [x0, y0] = ui.to_local(self.fx_top, r.x, r.y)?;
			let [x1, y1] = ui.to_local(self.fx_top, r.right(), r.bottom())?;
			Some(gfx::Rect::new(x0, y0, x1 - x0, y1 - y0))
		});
		match (caret, at) {
			(Some(c), Some(to)) => {
				let now = ui.now;
				if self.composer_fx.follow(to, now) {
					// The stand-in takes over from the next tick; until then
					// the caret never shows at the far end.
					if self.composer_fx.gliding() && style.glide_ms > 0 {
						ui.add_class(c, "tv-gliding");
					}
					ui.wake_at(now);
				}
			},
			_ => self.composer_fx.hide(),
		}
		rect
	}

	/// Whether the host's text interaction draws the composer's caret (its
	/// editor `.hosted`, `stencil_surface::View::host_text`): the caret
	/// Tern draws there hides, and so do its glide's stand-in and effects.
	fn composer_hosted<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self
			.composer_at
			.filter(|&c| ui.contains(c))
			.and_then(|c| ui.closest(c, ".sf-editor"))
			.is_some_and(|e| ui.has_class(e, "hosted"))
	}

	/// Puts the composer caret's shape and blink classes on the dock
	/// (`termview.css`): the picked shape, unless programs may switch it and
	/// Vim's normal or visual mode has (the editor's `data-mode`), whose own
	/// caret then shows.
	fn style_composer<A: 'static>(&self, ui: &mut Ui<A>) {
		let style = self.options.composer;
		let moded = style.programs
			&& self
				.composer_at
				.filter(|&c| ui.contains(c))
				.and_then(|c| ui.closest(c, ".sf-editor"))
				.and_then(|e| ui.attr(e, "data-mode")?.text())
				.is_some_and(|m| m == "normal" || m == "visual");
		let shape = style.shape.filter(|_| !moded);
		let classes = [
			shape.is_some_and(CaretShape::covers),
			shape == Some(CaretShape::Soft),
			shape == Some(CaretShape::Bar),
			shape == Some(CaretShape::Underline),
			!style.blink,
			style.blink && style.smooth_blink,
		];
		if self.caret_classes.replace(Some(classes)) == Some(classes) {
			return;
		}
		let names = [
			"caret-block",
			"caret-soft",
			"caret-bar",
			"caret-underline",
			"caret-steady",
			"caret-fade",
		];
		for (class, on) in names.into_iter().zip(classes) {
			ui.toggle_class(self.dock, class, on);
		}
	}

	/// Moves the IME field to the surface caret (after the composition the
	/// editor draws there), else the terminal cursor's cell or the caret of
	/// the composition drawn inline: the system anchors its candidate window
	/// at the field. The field moves by a transform from the cells' origin:
	/// the cursor takes it along at every write of the program, which only
	/// composites again, where `left` / `top` would lay the grid out each
	/// time. The place it has writes nothing.
	fn place_input<A: 'static>(&self, ui: &mut Ui<A>) {
		let [x, y] = match self.caret_at {
			Some(at) => at,
			None => {
				let (Some(m), Some((r, c))) = (self.metrics, self.caret.as_ref().and_then(|c| c.field))
				else {
					return;
				};
				[f32::from(c) * m.w, self.row_top(ui, r)]
			},
		};
		ui.style(self.input)
			.set(P::Left, Length::ZERO)
			.set(P::Top, Length::ZERO)
			.set(P::Transform, TransformFn::translate(x, y));
	}

	/// The top of visible row `row` (px below the cells' origin) as last
	/// drawn into `doc`.
	fn row_top(&self, doc: &Document, row: u16) -> f32 {
		let cells = doc.painted::<Cells>(self.rows_el);
		let frame = cells.as_ref().map(|cells| &cells.frame);
		let h = frame.and_then(|f| f.metrics).map_or_default(|m| m.h);
		frame
			.and_then(|f| f.tops.get(usize::from(row)).copied())
			.unwrap_or_else(|| f32::from(row) * h)
	}

	/// The measured cell, `None` before the first [`Grid::fit`] (mirrors
	/// paint nothing before).
	pub const fn cell(&self) -> Option<Cell> {
		match self.metrics {
			Some(m) => Some(Cell(m)),
			None => None,
		}
	}

	/// Takes `cell` (measured by another grid with the same font and
	/// options) when this grid has none yet, so a grid that was never laid
	/// out (a hidden tab's) can [`Grid::draw`] for its mirrors.
	pub fn adopt_cell<A: 'static>(&mut self, ui: &mut Ui<A>, cell: Cell) {
		if self.metrics.is_some() {
			return;
		}
		let m = cell.0;
		ui.style(self.root)
			.var("--tv-fs", Length::Px(f32::from(m.font)))
			.var("--tv-lh", Length::Px(m.h));
		self.metrics = Some(m);
		self.scale = ui.scale;
		ui.update_painted::<Cells, _>(self.rows_el, |cells| {
			cells.frame.metrics = Some(m);
			cells.frame.invalidate();
		});
	}

	/// Marks the cells and every mirror for repaint.
	fn repaint<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.mark_paint(self.rows_el);
		for &mirror in &self.mirrors {
			if ui.contains(mirror) {
				ui.mark_paint(mirror);
			}
		}
	}

	/// Sets the font size (px, clamped to [`FONT_RANGE`]); the next
	/// [`Grid::fit`] re-measures the cell and resizes the terminal.
	pub fn set_font<A: 'static>(&mut self, ui: &mut Ui<A>, px: u16) {
		let font = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
		if self.font != font {
			self.font = font;
			self.font_style(ui);
		}
	}

	/// Publishes metrics before layout, so fitting only reads the cells'
	/// font (the rows in the face last styled: [`Grid::fit`] publishes them
	/// again when the face changed).
	fn font_style<A: 'static>(&self, ui: &mut Ui<A>) {
		let h = self.row_height(ui, self.font);
		ui.style(self.root)
			.var("--tv-fs", Length::Px(f32::from(self.font)))
			.var("--tv-lh", Length::Px(h));
	}

	/// The height (px) of the rows at font size `font` in the face the cells
	/// compute ([`cell::row_height`]).
	fn row_height<A: 'static>(&self, ui: &mut Ui<A>, font: u16) -> f32 {
		let face = text::TextStyle {
			size: f32::from(font),
			..text_style(&ui.node(self.rows_el).style().computed)
		};
		let (Options { line_height, cell_height, .. }, scale) = (self.options, ui.scale);
		cell::row_height(&mut ui.fonts, &face, line_height, cell_height, scale)
	}

	/// Whether the grid's input has keyboard focus.
	pub fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.input)
	}

	/// Makes the grid one that never takes keyboard focus (a press leaves
	/// focus where it is) nor reports focus changes to its program: keys
	/// for its program reach it some other way (Tern's overlays over a tmux
	/// client, whose keys go to the client).
	pub const fn set_keyless(&mut self, on: bool) {
		self.keyless = on;
	}

	/// Gives the grid keyboard focus (none for a keyless grid,
	/// [`Grid::set_keyless`]).
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if self.keyless {
			return;
		}
		if ui.focused() != Some(self.input) {
			ui.focus(self.input);
		}
		self.epoch = ui.now;
	}

	/// Forgets everything drawn (a restarted program, another terminal).
	pub fn reset<A: 'static>(&mut self, ui: &mut Ui<A>) {
		ui.update_painted::<Cells, _>(self.rows_el, |cells| {
			cells.frame.rows.clear();
			cells.frame.tops.clear();
		});
		self.repaint(ui);
		self.caret = None;
		self.seen = None;
		self.travel = caret::Motion::default();
		self.composer_fx = caret::Motion::default();
		for fx in [self.fx, self.fx_top] {
			ui.update_painted::<Effects, _>(fx, |fx| fx.0.clear());
		}
		self.press = None;
		self.pointer = None;
		self.held = None;
		self.wheel = 0.0;
		self.motion.clear();
		self.glide = None;
		self.scrolled = None;
		self.up = 0;
		overview::release(ui, self.bar);
		self.pos = Pos::default();
		self.spot = None;
		self.clamped = false;
		self.bars.hide(ui);
		if let Some(inline) = &mut self.inline {
			inline.hide(ui);
		}
		ui.add_class(self.cursor, "gone");
		self.state_class(ui, "scrolled", false);
		ui.remove_class(self.bar, "has");
	}

	/// Sets state class `class` (`scrolled`, `far`) on the root, where hosts
	/// and scripts read it, and on the controls whose rules it styles (the
	/// back pill, the prompt stepper). The rules read it off the control: a
	/// rule reading it off the root has every element of the view checked
	/// against it when it flips, 10 to 16 ms of a frame in a long chat on a
	/// phone, as a flick passes the last screen or reaches the end.
	fn state_class<A: 'static>(&self, ui: &mut Ui<A>, class: &str, on: bool) {
		ui.toggle_class(self.root, class, on);
		ui.toggle_class(self.pill, class, on);
		if let Some(inline) = &self.inline {
			ui.toggle_class(inline.step, class, on);
		}
	}

	/// Measures the cell when the font size, the display's scale or the face
	/// ([`Face`]: the computed `font-family` and `font-weight`, `--tv-font`
	/// and `--tv-weight`) changed and finds the columns and rows that fit the
	/// element: the [`Resize`] the host gives `term` (telling the program the
	/// cell's pixel size) before drawing, and whether the grid must draw
	/// again: the grid size changed, the element's or the dock's height while
	/// surface blocks show (the content ends above the dock on its bottom
	/// edge, so it follows a dock growing or shrinking frame by frame, a
	/// composer folding), or the element's height under a shown scrollbar
	/// (its track). The resize is the host's so it can resize several grids'
	/// terminals at once: each rewraps its whole scrollback.
	///
	/// A shell waiting at its prompt
	/// ([`stencil_term::Screen::redraws_prompt`]) hears of the size only
	/// once it has held for [`PROMPT_HOLD_MS`]; the screen follows at once.
	/// It redraws its prompt for every size it is told, and a redraw written
	/// for one width that lands after the next resize leaves a copy behind,
	/// so a pane resized frame by frame (an animated split, a divider drag)
	/// would pile them up. A program on the screen (a command, a
	/// full-screen app) is told every size as it comes.
	///
	/// Hosts call it once the frame is laid out (`stencil_ui::finish_layout`,
	/// which tells the grid its element's size first): it reads that layout
	/// (and flushes only what is still pending), so a grid whose element,
	/// font and dock are as they were finds nothing to do without another
	/// style or layout pass.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, term: &Terminal) -> Fit {
		let _span = tracing::trace_span!("grid_fit", id = self.id).entered();
		let font = self.font;
		// The flush lays out what is still pending (the edge a host reserved,
		// the font size published before layout), whose box is read below;
		// where the grid does not show (a hidden tab's deferred styles), it
		// has no box and nothing fits.
		ui.flush();
		let cells = &ui.node(self.rows_el).style().computed;
		let refaced = !self.face.as_ref().is_some_and(|face| face.is(cells));
		let resized = self.metrics.is_none_or(|m| m.font != font) || self.scale != ui.scale;
		if refaced || resized {
			// The cell is the advance of `0` (CSS `ch`) in the cells' font.
			let advance = if ui.node(self.rows_el).layout().has_box {
				ui.font_metrics(self.rows_el).map_or(0.0, |f| f.ch)
			} else {
				0.0
			};
			if advance <= 0.0 {
				return Fit::default();
			}
			let (h, scale) = (self.row_height(ui, font), ui.scale);
			let w = self.options.cell_width.apply(advance, scale);
			// The rows published before layout were the last face's.
			ui.style(self.root).var("--tv-lh", Length::Px(h));
			self.face = Some(Face::of(&ui.node(self.rows_el).style().computed));
			self.scale = scale;
			let m = Metrics { font, w, h, advance };
			self.metrics = Some(m);
			ui.update_painted::<Cells, _>(self.rows_el, |cells| {
				cells.frame.metrics = Some(m);
				cells.frame.invalidate();
			});
			self.caret = None;
			self.seen = None;
		}
		let Some(m) = self.metrics else {
			return Fit::default();
		};
		let gfx::Size { w, h } = self.size;
		let Some((cols, rows)) = grid_size(w - self.aside, h, m, self.options.padding) else {
			return Fit::default();
		};
		let redocked = self
			.docked
			.is_some_and(|d| d.moved(self.docked_for(ui, ui.box_size(self.dock).h)));
		// The content ends above the dock on the element's bottom edge, and
		// the scrollbar's track spans the element: both follow every px.
		let grown = (h - self.box_h).abs() >= 0.5;
		let moved = ((grown || redocked) && !self.blocks.is_empty())
			|| (grown && ui.has_class(self.bar, "has"));
		self.box_h = h;
		let screen = term.screen();
		// In device pixels, as kitty reports them: programs size images
		// from them, and a Retina display's would be drawn from half
		// as many pixels as it has. The pictures scale back by the cell
		// ([`images`]).
		let scale = ui.scale;
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "cell sizes are small positive pixel counts"
		)]
		let cell = CellSize::new((m.w * scale).round() as u32, (m.h * scale).round() as u32);
		let changed = (cols, rows) != (screen.cols(), screen.rows()) || screen.cell_size() != cell;
		if !changed && !term.size_untold() {
			return Fit { resize: None, draw: moved };
		}
		if changed {
			self.sized = ui.now;
		}
		let due = self.sized + PROMPT_HOLD_MS;
		let tell = !(screen.redraws_prompt() && ui.now < due);
		if !tell {
			// The frame at `due` tells the shell.
			ui.wake_at(due);
		}
		Fit { resize: Some(Resize { cols, rows, cell, tell }), draw: changed || moved }
	}

	/// Lays the content out (rows and surface blocks), keeps the scroll
	/// position (tail-locked at the end, else anchored to what the viewport
	/// shows) and redraws the rows whose runs changed, the blocks, the
	/// cursor and the back-to-live pill from `term`. It moves `term`'s
	/// display offset to the rows the viewport needs.
	pub fn draw<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		let _span = tracing::trace_span!("grid_update", id = self.id).entered();
		let Some(m) = self.metrics else {
			return;
		};
		// The cells under the pointer may hold another link now.
		self.tip_at = None;
		let docked = self.docked;
		self.lay_out(ui, term, m);
		self.place_seat(ui);
		let preedit = ui.node(self.input).input().preedit().cloned();
		let recomposed = preedit != self.preedit;
		self.preedit = preedit;
		let screen = term.screen();
		self.predict.cull(screen, ui.now);
		// A held synchronized update draws the frame it began on.
		let drawn = screen.shown();
		let offset = i64::try_from(screen.display_offset()).unwrap_or(0);
		let Some(mut cells) = ui.painted_mut::<Cells>(self.rows_el) else {
			return;
		};
		let frame = &mut cells.frame;
		// A fractional first row exposes part of one more row at the bottom.
		let extra = self.pixels
			&& offset > 0
			&& self.layout.top(i64::from(screen.rows()) - offset) < self.scroll + self.view_h;
		let n = usize::from(screen.rows()) + usize::from(extra);
		let version = drawn.version();
		// Rows read from an unchanged screen at the range rows they show
		// are kept (moved along as the view scrolls), not read again; echo
		// guesses drawn over the live screen are no part of its state.
		let stamped = offset != 0 || !self.predict.pending();
		let mut changed = frame.rows.len() != n || frame.clip_h != Some(px(self.view_h));
		if stamped {
			changed |= frame.align(version, offset);
		}
		frame.clip_h = Some(px(self.view_h));
		frame.rows.resize_with(n, Row::default);
		let mut tops = Vec::with_capacity(n);
		let mut bars = Vec::new();
		// Styled and shaped bars: (top, runs, a shaped bar's plates).
		let mut styled = Vec::new();
		for (i, row) in frame.rows.iter_mut().enumerate() {
			#[expect(clippy::cast_possible_truncation, reason = "i <= screen.rows(), a u16")]
			let v = i as u16;
			let range = i64::from(v) - offset;
			let top = px(self.layout.y(range) - self.scroll);
			tops.push(top);
			let shown = self.shows(range, top, m.h);
			let bar = screen.prompt_bar(v);
			let runs = || {
				let runs = if offset == 0 {
					self.predict.overlay(v, drawn.runs(v))
				} else {
					drawn.runs(v)
				};
				match &bar {
					Some(bar) => prompt::with_prompt(bar, runs, screen.cols()),
					None => runs,
				}
			};
			changed |= if !shown {
				row.clear()
			} else if stamped {
				row.set_from(Source { version, range }, runs)
			} else {
				row.set(runs())
			};
			// A bar takes the gap's last row (a spaced one has a blank row above
			// it); a collapsed one has no gap and shows only its prefix.
			let gap = px(self.layout.y(range) - f64::from(m.h) - self.scroll);
			if range < self.layout.end
				&& if self.pixels {
					gap + m.h > 0.0 && gap < px(self.view_h)
				} else {
					gap >= -0.5 && gap + m.h <= px(self.view_h) + 0.5
				}
				&& let Some(bar) = bar.filter(|bar| bar.state != BarState::Collapsed)
			{
				match &bar.bar.look {
					BarLook::Styled(look) => {
						styled.push((gap, prompt::styled_runs(look, screen.cols()), None));
					},
					BarLook::Shaped(look) => {
						let past = bar.state == BarState::Past;
						let (runs, plates) = prompt::shaped_runs(look, screen.cols(), past);
						styled.push((gap, runs, Some(plates)));
					},
					BarLook::Native { .. } => bars.push((gap, bar)),
				}
			}
		}
		// Styled and shaped bars paint as rows of their own after the grid's.
		frame.rows.resize_with(n + styled.len(), Row::default);
		for ((top, runs, plates), row) in styled.into_iter().zip(&mut frame.rows[n..]) {
			changed |= match plates {
				Some(plates) => row.set_shaped(runs, plates),
				None => row.set(runs),
			};
			tops.push(top);
		}
		// Rows the cursor shows on: whole, in the viewport.
		let on_view = |tops: &[f32], r: u16| {
			let top = tops.get(usize::from(r)).copied().unwrap_or(f32::MAX);
			self.shows(i64::from(r) - offset, top, m.h)
				&& top >= 0.0
				&& top + m.h <= px(self.view_h) + 0.5
		};
		// An IME composition at the terminal cursor paints over its row's
		// cells as a row of its own, last: (row, end column, caret column).
		let guessed = self.predict.cursor().filter(|_| offset == 0);
		let composition = self
			.preedit
			.as_ref()
			.filter(|_| self.caret_at.is_none())
			.and_then(|p| {
				let (r, c) = guessed.or_else(|| drawn.cursor_cell())?;
				Composition::lay_out(p, (r, c), screen.cols())
			})
			.filter(|c| on_view(&tops, c.row));
		let cursor = guessed
			.or_else(|| drawn.cursor())
			.filter(|&(r, _)| on_view(&tops, r));
		frame.composed = None;
		let composed = composition.map(|c| {
			frame.composed = Some(frame.rows.len());
			let mut row = Row::default();
			row.set(c.runs);
			frame.rows.push(row);
			tops.push(tops[usize::from(c.row)]);
			changed = true;
			(c.row, c.end, c.caret)
		});
		changed |= frame.tops != tops;
		drop(cells);
		let cell = term.screen().cell_size();
		let layers = term.screen_mut().layers();
		let pictures = self.uploads.pictures(ui, &layers, cell, m, &tops);
		let screen = term.screen();
		let drawn = screen.shown();
		let Some(mut cells) = ui.painted_mut::<Cells>(self.rows_el) else {
			return;
		};
		let Cells { frame, text } = &mut *cells;
		frame.tops = tops;
		if frame.pictures != pictures {
			frame.pictures = pictures;
			changed = true;
		}
		text.note(n, cursor, changed);
		self.blinking = frame
			.rows
			.iter()
			.filter_map(|row| row.runs.as_deref())
			.flatten()
			.any(|run| run.pen.attrs.contains(stencil_term::Attrs::BLINK));
		self.blinks = drawn.cursor_blink() && self.options.cursor.blink;
		// While composing the cursor sits at the IME's caret in the
		// composition (after it, as typing would leave it).
		let at = match composed {
			Some((r, _, caret)) => drawn.cursor().map(|_| (r, caret)),
			None => cursor,
		};
		let (ch, cols) = at
			.and_then(|(r, c)| {
				let row = match composed {
					Some((_, end, _)) if c < end => frame.composed?,
					_ => usize::from(r),
				};
				let runs = frame.rows.get(row)?.runs.as_deref()?;
				Some(cell_text(runs, c))
			})
			.unwrap_or_default();
		let field = composed
			.map(|(r, _, caret)| (r, caret))
			.or_else(|| guessed.or_else(|| drawn.cursor_cell()));
		let y = at
			.and_then(|(r, _)| frame.tops.get(usize::from(r)).copied())
			.unwrap_or(0.0);
		drop(cells);
		if changed {
			self.repaint(ui);
		}
		// The touch selection's handles and menu anchor follow the rows.
		touchsel::place(self, ui, screen);
		self.bars.clip(ui, px(self.view_h));
		self
			.bars
			.sync(ui, &bars, f32::from(screen.cols()) * m.w, m.w);
		// What the program asks for (shells' integration: a bar at every
		// prompt) against the host's pick.
		let program = drawn
			.cursor_shape_set()
			.then(|| match drawn.cursor_shape() {
				CursorShape::Block => CaretShape::Block,
				CursorShape::Beam => CaretShape::Bar,
				CursorShape::Underline => CaretShape::Underline,
			});
		// A lock fills the cursor's cell, whatever its shape.
		let lock = self.password;
		let (shape, cols) = if lock {
			(CaretShape::Block, 1)
		} else {
			(self.options.cursor.shape_for(program, CaretShape::Block), cols.max(1))
		};
		let caret = Caret { at, ch, cols, shape, y: y.to_bits(), field, lock };
		let moved = self.caret.as_ref() != Some(&caret);
		if moved {
			self.epoch = ui.now;
			if let Some((_, c)) = caret.at {
				let cell = gfx::Rect::new(f32::from(c) * m.w, y, f32::from(caret.cols) * m.w, m.h);
				let to = caret.shape.of(cell, THIN);
				match &self.seen {
					// The same cell (or the character under it changed): the
					// content scrolled under the cursor, or it showed again where
					// it was before being scrolled away.
					Some(seen)
						if seen.at == caret.at
							&& seen.shape == caret.shape
							&& seen.cols == caret.cols =>
					{
						self.travel.shift(y - f32::from_bits(seen.y));
					},
					Some(_) => {
						let now = ui.now;
						self.travel.moved(to, now);
						// The glide and effects step on the frames that follow.
						ui.wake_at(now);
					},
					None => self.travel.jump(to),
				}
				self.seen = Some(caret.clone());
				ui.remove_class(self.cursor, "gone");
				ui.toggle_class(self.cursor, "thin", !caret.shape.covers());
				ui.toggle_class(self.cursor, "soft", caret.shape == CaretShape::Soft);
				ui.toggle_class(self.cursor, "lock", caret.lock);
				// A covering cursor shows the character under it in its ink; a
				// powerline separator or branch drawing glyph as the cells draw
				// it, not as text. A lock shows neither.
				let covered = caret
					.shape
					.covers()
					.then_some(caret.ch.as_str())
					.filter(|_| !caret.lock);
				let sprite = covered.and_then(paint::Sprite::covered);
				if std::mem::replace(&mut self.cursor_sprite, sprite) != sprite {
					ui.update_painted::<paint::CursorSprite, _>(self.cursor, |s| s.0 = sprite);
				}
				// Its text shrinks into the cell as the cells' glyphs do.
				let (font, pixel) = (f32::from(m.font), 1.0 / ui.scale);
				self.cursor_font = covered.filter(|_| sprite.is_none()).and_then(|ch| {
					let style = text::TextStyle {
						size: font,
						..text_style(&ui.node(self.root).style().computed)
					};
					let pitch = f32::from(caret.cols) * m.room();
					paint::cell_fit(&mut ui.fonts, style, ch, pitch, pixel).map(|f| font * f)
				});
				self.place_cursor(ui);
				if caret.lock {
					self.show_lock(ui, m);
				} else {
					// The text replaces the lock icon.
					self.lock = None;
					let ch = covered.filter(|_| sprite.is_none()).unwrap_or("");
					ui.set_text(self.cursor, ch);
				}
			} else {
				self.travel.hide();
				ui.add_class(self.cursor, "gone");
			}
			self.caret = Some(caret);
		}
		if moved || recomposed {
			self.place_input(ui);
		}
		let up = if self.layout.segmented() {
			let back = self.tail() - self.scroll;
			if self.pos.follow || back < 0.5 {
				0
			} else {
				whole_rows(back / f64::from(m.h))
			}
		} else {
			screen.display_offset()
		};
		if up != self.up {
			self.state_class(ui, "scrolled", up > 0);
			if up > 0 {
				let lines = if up == 1 { "line" } else { "lines" };
				ui.set_text(self.back, &format!("{up} {lines} below"));
			}
			self.up = up;
		}
		let far = up > 0
			&& if self.layout.segmented() {
				self.tail() - self.scroll >= self.view_h
			} else {
				up >= usize::from(screen.rows())
			};
		if far != self.far {
			self.state_class(ui, "far", far);
			self.far = far;
		}
		self.sync_turn(ui);
		self.sync_edge(ui);
		self.sync_bar(ui, term.screen(), docked);
		let rows = i64::from(term.screen().rows());
		let shown = self.hit.and_then(|(r, c, n)| {
			let row = r.checked_add(offset)?;
			(0..rows)
				.contains(&row)
				.then(|| u16::try_from(row).ok())
				.flatten()
				.map(|row| (row, c, n))
		});
		let rehit = ui
			.painted_mut::<Cells>(self.rows_el)
			.is_some_and(|mut cells| std::mem::replace(&mut cells.frame.hit, shown) != shown);
		if rehit {
			self.repaint(ui);
		}
		if self.inline.is_some() {
			inline::sync(self, ui, term.screen(), m);
		}
	}

	/// Whether range row `range`, drawn `top` px down, shows as cells:
	/// inside the viewport and not replaced by a surface block.
	fn shows(&self, range: i64, top: f32, row_h: f32) -> bool {
		self.layout.block(range).is_none()
			&& range < self.layout.end
			&& if self.pixels {
				top < px(self.view_h)
			} else {
				top + row_h <= px(self.view_h) + 0.5
			}
			&& top + row_h > 0.0
	}

	/// Measures the surface blocks and the dock, lays the content out and
	/// settles the scroll position: tail-locked at the end, else on the line
	/// held inside the top block ([`Hold`]), which the engine keeps on the
	/// same content as it settles.
	///
	/// Sizes are read as last laid out, and may be passing (style or layout
	/// pending, a view remounting): the clamp to the content may cut the
	/// line's place short. The hold stays as it is, only where it was placed
	/// recorded; only the user's scrolling moves it. A view without one takes
	/// it here once it reads in a block on a current layout, unclamped. A
	/// hold the engine let go (another document in the block) follows the
	/// end.
	fn lay_out<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, m: Metrics) {
		let screen = term.screen();
		let was_pixels = self.pixels;
		self.pixels = self.options.smooth_scroll && !ui.reduced_motion && !screen.alt_screen();
		if screen.alt_screen() {
			self.motion.clear();
		}
		let rows = i64::from(screen.rows());
		let history = screen.history_len();
		let offset = screen.display_offset();
		// A live inline surface owns the pane like the alternate screen: its
		// anchor starts the content, and no scrollback, shell row or older
		// block shows around it.
		let owner = screen.owning_anchor();
		self.anchors = if screen.alt_screen() {
			Vec::new()
		} else {
			owner.map_or_else(|| screen.anchors(), |a| vec![a])
		};
		let row_h = f64::from(m.h);
		self.stale = !self.blocks.is_empty() && ui.needs_flush();
		let next = &mut self.spans.next;
		next.clear();
		next.extend(self.anchors.iter().map(|&(row, key)| {
			let h = self
				.blocks
				.iter_mut()
				.find(|b| b.key == key)
				.map_or_default(|b| {
					b.height = ui.box_size(b.el).h;
					b.height
				});
			Span { row, h: f64::from(h).max(row_h) }
		}));
		let used = i64::from(screen.used_rows());
		let cleared = owner.is_none() && screen.cleared();
		let first = owner.map_or_else(|| -i64::try_from(history).unwrap_or(i64::MAX), |(row, _)| row);
		// Prompt bars: a row's height above their rows, on the main screen.
		let regapped =
			self
				.spans
				.sync(screen, !(screen.alt_screen() || owner.is_some()), row_h, first, cleared);
		// A block or a bar on the screen ends the content at the rows in use,
		// so the transcript isn't followed by a screenful of blank rows (which
		// would push its top out of view). A cleared screen keeps all of them
		// below its top row, which the tail pins to the view's top: the blank
		// rows, not that row, go out of view under what blocks and bars add.
		let end = if let Some((row, _)) = owner {
			row + 1
		} else if !cleared && (self.anchors.iter().any(|&(row, _)| row >= 0) || self.spans.grid_bar) {
			used
		} else {
			rows
		};
		let dock = if self.blocks.is_empty() {
			0.0
		} else {
			ui.box_size(self.dock).h
		};
		// What ends above the dock takes its height itself: a custom property
		// on `.tv` would restyle every surface block whenever the dock grows.
		let docked = self.docked_for(ui, dock);
		if self.docked != Some(docked) {
			self.dock_styles(ui, docked);
			self.docked = Some(docked);
		}
		// The live bar stays in sight while its prompt is up; its command's
		// output may scroll it away.
		self.pin = if cleared {
			Some(0)
		} else {
			self.spans.live().filter(|_| screen.prompt_bar_up())
		};
		// Scrolled out of the viewport, the cursor is at most on the last
		// row in use.
		self.cursor_at = screen.cursor_cell().map_or_else(
			|| end.min(used) - 1,
			|(row, _)| i64::from(row) - i64::try_from(offset).unwrap_or(0),
		);
		let spans = &mut self.spans;
		if regapped
			|| spans.blocks != spans.next
			|| (self.layout.row_h, self.layout.first, self.layout.end) != (row_h, first, end)
		{
			std::mem::swap(&mut spans.blocks, &mut spans.next);
			self.layout = Layout::new(row_h, first, end, &spans.blocks, &spans.gaps);
		}
		// The dock sits on the pane's bottom edge, not on its last whole row:
		// ending at the rows instead would leave a gap above the dock that
		// grows with the pane's height and snaps shut a row at a time, the
		// tail-locked content lurching against a dock gliding with the edge.
		let floor = if dock > 0.0 {
			f64::from(ui.box_size(self.root).h - 2.0 * self.options.padding.1)
		} else {
			segments::rows(rows) * row_h
		};
		// Seated over a slot, the dock reserves no room at the bottom.
		let reserved = if self.slotted(ui).is_some() {
			0.0
		} else {
			dock
		};
		self.view_h = (floor - f64::from(reserved)).max(row_h);
		let back = i64::try_from(offset).unwrap_or(0);
		if !self.layout.segmented() && !self.pixels {
			self.pos = Pos { lead: 0, px: 0.0, follow: offset == 0 };
			self.scroll = self.layout.y(-back);
			self.spot = None;
			self.layout_blocks(ui);
			return;
		}
		// Someone else moved the terminal's view (find, keys): take its row.
		// Output moves it back by the lines it pushed, keeping the text.
		if let Some(was) = self.scrolled
			&& moved_by_other(was, (offset, screen.lines_pushed()))
		{
			self.pos = Pos { lead: 0, px: 0.0, follow: offset == 0 };
			self.spot = None;
			self.glide = None;
			self.motion.clear();
		}
		let mut top = self.pos.lead - back;
		if !self.pos.follow
			&& let Some(hold) = &mut self.spot
			&& let Some(&(row, _)) = self.anchors.iter().find(|&&(_, k)| k == hold.key)
		{
			// The view stays in its block wherever the block's row went:
			// output scrolling the live screen moves it up a row per line
			// while the display offset stays at the live end. The line is
			// where the layout as flushed left it.
			top = row;
			if let Some(y) = ui.scroll_anchor(hold.el) {
				self.pos.px = f64::from(y);
				hold.at = self.pos.px;
			} else {
				// Everything it held went: another document shows there.
				self.pos.follow = true;
			}
		}
		let s = if self.pos.follow {
			self.clamped = false;
			self.tail()
		} else {
			let want = self.layout.y(top) + self.pos.px;
			let max = self.layout.max_scroll(self.view_h);
			self.clamped = !(0.0..=max).contains(&want);
			want.clamp(0.0, max)
		};
		let s = if was_pixels && !self.pixels {
			self.layout.snap(s).0
		} else {
			s
		};
		self.settle(term, s);
		if self.pos.follow {
			self.spot = None;
			self.let_go(ui, None);
		} else if self.spot.is_none()
			&& !self.clamped
			&& !self.stale
			&& ui.node(self.root).layout().has_box
		{
			// A grid out of the render tree (a hidden tab's pane, drawn for
			// its thumbnails) has nothing laid out to anchor on, and a
			// clamped one would anchor on where the content ended for now.
			self.spot = self.hold(ui);
		}
		self.layout_blocks(ui);
	}

	/// Lets go of the lines held on every block but `except`'s element.
	fn let_go<A: 'static>(&self, ui: &mut Ui<A>, except: Option<NodeId>) {
		for block in self.blocks.iter().filter(|b| Some(b.el) != except) {
			ui.set_scroll_anchor(block.el, None);
		}
	}

	/// How the blocks lie under a dock `dock` px tall: under all of a
	/// floating one, else down to its floor's top ([`Grid::set_floor`]), else
	/// the underlap's own band under its top edge, fading out across that
	/// band above their end; none without an underlap or a dock.
	fn docked_for<A: 'static>(&self, ui: &Ui<A>, dock: f32) -> Docked {
		let docking = self.docking;
		if self.slotted(ui).is_some() {
			// Seated over a slot (Grid::set_slot): the blocks end at the
			// pane's bottom, nothing running on under the dock.
			return Docked { h: dock, under: dock, fade: 0.0, floor: dock, bare: dock, docking };
		}
		let Some(fade) = self.underlap.filter(|_| dock > 0.0) else {
			return Docked { h: dock, under: 0.0, fade: 0.0, floor: 0.0, bare: 0.0, docking };
		};
		let drawn = |&e: &NodeId| ui.contains(e) && ui.node(e).layout().has_box;
		let top = |e: NodeId| ui.offset_in(e, self.dock)[1];
		let floor = self.floor.filter(drawn).map(|f| top(f).clamp(0.0, dock));
		let under = match docking {
			Docking::Floating => dock,
			Docking::Flush => floor.unwrap_or(fade),
		};
		let floor = floor.unwrap_or(under);
		let bare = self
			.bare
			.filter(drawn)
			.map_or(floor, |b| top(b).clamp(0.0, floor));
		Docked { h: dock, under, fade: fade.min(under), floor, bare, docking }
	}

	/// Ends the blocks `docked.under` px under the dock's top edge, draws
	/// the scroll edge on them (its rows easing to their new height, at once
	/// for a first dock or under Reduce Motion), and places the scrollbar's
	/// track and the back pill for dock `docked`.
	fn dock_styles<A: 'static>(&mut self, ui: &mut Ui<A>, docked: Docked) {
		let Docked { h: dock, under, docking, .. } = docked;
		let bottom = format!("calc({}px + var(--tv-py, 0px))", dock - under);
		ui.style(self.blocks_el).text(P::Bottom, &bottom);
		let at_once = ui.reduced_motion || self.docked.is_none();
		self.rise.toward(docked.rows(), ui.now, at_once);
		self.edge_styles(ui, docked);
		// The scrollbar's track ends above a flush dock; the empty value
		// falls back to the sheet's.
		let bar = if dock > 0.0 && docking == Docking::Flush {
			format!("calc({dock}px + var(--tv-py, 0px) + {BAR_INSET}px)")
		} else {
			String::new()
		};
		ui.style(self.bar).text(P::Bottom, &bar);
		ui.style(self.pill).var("--tv-dock-h", Length::Px(dock));
		if let Some(inline) = &self.inline {
			ui.style(inline.step).var("--tv-dock-h", Length::Px(dock));
		}
	}

	/// Draws the scroll edge on the blocks for dock `docked`, its rows as
	/// risen by now ([`Docked::edge`]), while content runs on under the dock
	/// ([`Grid::sync_edge`]); clears it otherwise. Under Reduce Transparency
	/// the content only fades there: its blur is two more passes over the
	/// edge in every frame of a scroll.
	fn edge_styles<A: 'static>(&mut self, ui: &mut Ui<A>, docked: Docked) {
		let mut edge = if self.edged {
			docked.edge(self.rise.at(ui.now))
		} else {
			<(String, String)>::default()
		};
		if ui.reduces_transparency() {
			edge.1.clear();
		}
		if edge == self.edge {
			return;
		}
		ui.style(self.blocks_el)
			.text(P::MaskImage, &edge.0)
			.text(P::Filter, &edge.1);
		// Recorded as a fragment the blocks draw into a canvas of their own,
		// which the edge's mask and blur apply to as it composites: a change
		// redraws its tile there instead of the whole edge layer.
		let retention = if !edge.0.is_empty() || !edge.1.is_empty() {
			Retention::FRAGMENT
		} else {
			Retention::NONE
		};
		ui.set_retention(self.blocks_el, retention);
		self.edge = edge;
	}

	/// Shows the scroll edge while content runs on under the dock (the view
	/// short of its end) and drops it at the end, where the content ends at
	/// the dock's top: the effect would change nothing there, and without a
	/// mask and filter the blocks draw without an offscreen layer, so a
	/// view following streamed output redraws only what changed. The edge
	/// leaves the content above the dock as it is, so it comes and goes
	/// unseen.
	fn sync_edge<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let edged = self.layout.max_scroll(self.view_h) - self.scroll >= 0.5;
		if edged == self.edged {
			return;
		}
		self.edged = edged;
		if let Some(docked) = self.docked {
			self.edge_styles(ui, docked);
		}
	}

	/// One frame of the scroll edge following rows coming or going; true
	/// while it still eases.
	fn step_edge<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		let Some(docked) = self.docked.filter(|_| self.rise.live) else {
			return false;
		};
		self.edge_styles(ui, docked);
		self.rise.live = ui.now - self.rise.start < RISE_MS;
		self.rise.live
	}

	/// How far above the pane's bottom edge the scrollbar's track ends
	/// with the dock `docked` (px): above a dock it ends at
	/// ([`Grid::dock_styles`]), else the sheet's [`BAR_INSET`].
	fn bar_bottom(&self, docked: Option<Docked>) -> f32 {
		match docked {
			Some(Docked { h, docking: Docking::Flush, .. }) if h > 0.0 => {
				h + self.options.padding.1 + BAR_INSET
			},
			_ => BAR_INSET,
		}
	}

	/// The tail-locked scroll position: the content's end at the viewport's
	/// bottom, or higher when that would hide a cleared screen's top row or
	/// the live prompt's bar, but not the cursor.
	fn tail(&self) -> f64 {
		self
			.layout
			.tail(self.view_h, self.pin, Some(self.cursor_at))
	}

	/// Makes content y `s` the viewport's top: moves `term`'s display offset
	/// so its visible rows start at the first grid row the viewport shows,
	/// and keeps the position relative to it.
	fn settle(&mut self, term: &mut Terminal, s: f64) {
		let (top, px) = self.layout.at(s);
		let first_row = if self.layout.block(top).is_some() {
			top + 1
		} else {
			top
		};
		let screen = term.screen();
		let (history, pushed) = (screen.history_len(), screen.lines_pushed());
		let want = (-first_row).clamp(0, i64::try_from(history).unwrap_or(i64::MAX));
		let offset = i64::try_from(screen.display_offset()).unwrap_or(0);
		if want != offset {
			term.scroll(i32::try_from(want - offset).unwrap_or(0));
		}
		self.pos.lead = top + want;
		self.pos.px = px;
		self.scroll = s;
		self.scrolled = Some((usize::try_from(want).unwrap_or(0), pushed));
	}

	/// Places every block at its anchor row (and its mirror copies), or hides
	/// it while its anchor is not on the main screen.
	fn layout_blocks<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for block in &mut self.blocks {
			for el in std::iter::once(block.el).chain(block.copies.iter().map(|&(_, el)| el)) {
				window_content(ui, el);
			}
			let span = self
				.anchors
				.iter()
				.find(|(_, k)| *k == block.key)
				.and_then(|&(row, _)| self.layout.block(row));
			let shown = span.map(|s| (px(self.layout.y(s.row) - self.scroll), px(s.h)));
			if shown == block.shown {
				continue;
			}
			block.shown = shown;
			let els = std::iter::once(block.el).chain(block.copies.iter().map(|&(_, el)| el));
			for el in els {
				ui.toggle_class(el, "gone", shown.is_none());
				if let Some((top, _)) = shown {
					place_block(ui, el, top);
				}
			}
		}
	}

	/// Holds the viewport's top where it is now: a line on what lies there
	/// inside the block it falls in ([`Hold`]), the lines on other blocks
	/// let go; `None` on a grid row or a gap.
	fn hold<A: 'static>(&self, ui: &mut Ui<A>) -> Option<Hold> {
		let (row, into) = self.layout.at(self.scroll);
		let hold = self
			.anchors
			.iter()
			.find(|&&(r, _)| r == row)
			.and_then(|&(_, key)| self.blocks.iter().find(|b| b.key == key))
			.map(|b| Hold { key: b.key, el: b.el, at: into });
		self.let_go(ui, hold.map(|h| h.el));
		if let Some(h) = hold {
			ui.set_scroll_anchor(h.el, Some(h.at as f32));
		}
		hold
	}

	/// Scrolls the view to content y `s` (clamped) as the user asked,
	/// ending any glide: tail-locked when it reaches the end.
	fn scroll_to<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, s: f64) {
		self.glide = None;
		self.motion.clear();
		self.place(ui, term, s);
	}

	/// Makes content y `s` (clamped) the viewport's top and draws:
	/// tail-locked when it reaches the end.
	///
	/// `s` is read off the view as last drawn. While content has moved
	/// under that view's held line since (a layout flushed but not drawn on,
	/// as a program's output read between two frames leaves it), the line
	/// moves by the scroll from where it is now: one taken at `s` would sit
	/// on whatever slid under that place, and the draw would keep the
	/// content's move instead of holding the view through it.
	fn place<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, s: f64) {
		let tail = self.tail();
		let s = s.clamp(0.0, tail);
		// A clamped view's line holds content below the view, not at it.
		let moved = self
			.spot
			.filter(|_| !self.clamped && !self.anchor_held(ui))
			.and_then(|h| Some((h.key, f64::from(ui.scroll_anchor(h.el)?) + (s - self.scroll))));
		self.pos.follow = s >= tail - 0.5;
		self.settle(term, s);
		self.spot = self.hold(ui);
		if let Some(hold) = &mut self.spot
			&& let Some((key, y)) = moved
			&& hold.key == key
		{
			hold.at = y;
			ui.set_scroll_anchor(hold.el, Some(y as f32));
		}
		self.show_bar(ui);
		self.draw(ui, term);
	}

	/// Scrolls `lines` rows back into the scrollback (negative: towards the
	/// end), a surface block counting by the pixel.
	pub fn scroll_by<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, lines: i32) {
		self.glide = None;
		self.motion.clear();
		if self.layout.segmented() || self.pixels {
			let s = f64::from(lines).mul_add(-self.layout.row_h, self.scroll);
			let (s, _) = self.layout.snap(s);
			self.scroll_to(ui, term, s);
		} else {
			term.scroll(lines);
			self.draw(ui, term);
		}
	}

	/// Whether the program works on its last mark's turn (omp mid-turn):
	/// on a phone the back pill names that turn ("● turn 11", counted from
	/// the marks, [`Grid::set_marks`]).
	pub fn set_live<A: 'static>(&mut self, ui: &mut Ui<A>, live: bool) {
		if live != self.live {
			self.live = live;
			self.sync_turn(ui);
		}
	}

	/// Shows the live turn in the back pill: the count of marks while the
	/// program works, nothing otherwise (`.tv.live`).
	fn sync_turn<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let turns = if self.live {
			self.blocks.iter().map(|b| b.marks.len()).sum()
		} else {
			0
		};
		if turns != self.turns {
			ui.toggle_class(self.root, "live", turns > 0);
			if turns > 0 {
				ui.set_text(self.turn, &format!("turn {turns}"));
			}
			self.turns = turns;
		}
	}

	/// Back to the live end as a finger's tap on the back pill goes: a
	/// chat's view eases there (the wheel's glide, following output that
	/// arrives on the way) unless motion is reduced or smooth scrolling is
	/// off; elsewhere it jumps ([`Grid::scroll_to_end`]).
	pub fn glide_to_end<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		if !self.layout.segmented() || !self.options.smooth_scroll || ui.reduced_motion {
			self.scroll_to_end(ui, term);
			return;
		}
		self.glide = None;
		let end = self.tail();
		self.motion.clear();
		self
			.motion
			.push(end - self.scroll, ui.now, self.scroll, end);
		self.wheel_end = true;
		self.show_bar(ui);
	}

	/// Back to the live end, tail-locked.
	pub fn scroll_to_end<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		self.glide = None;
		self.motion.clear();
		self.follow();
		term.scroll(i32::MIN);
		self.draw(ui, term);
	}

	/// Scrolls the view `delta` prompts (shell integration marks): back for
	/// a negative `delta`, on for a positive one, to the last visited prompt
	/// for 0 ([`stencil_term::Screen::scroll_to_prompt`]). The view's own
	/// position moves with the terminal's, so a smooth or segmented view
	/// keeps the prompt at its top rather than settling back. Returns whether
	/// the view moved.
	pub fn scroll_to_prompt<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		delta: i32,
	) -> bool {
		let screen = term.screen_mut();
		if !screen.scroll_to_prompt(delta) {
			return false;
		}
		let row = -i64::try_from(screen.display_offset()).unwrap_or(0);
		self.glide = None;
		self.motion.clear();
		if self.layout.segmented() || self.pixels {
			let (to, _) = self.layout.snap(self.layout.y(row));
			self.scroll_to(ui, term, to);
		} else {
			self.draw(ui, term);
		}
		true
	}

	/// Folds or unfolds the long command output nearest the view
	/// ([`stencil_term::Screen::toggle_fold_in_view`]); false when there is
	/// none.
	pub fn toggle_fold<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) -> bool {
		if !term.screen_mut().toggle_fold_in_view() {
			return false;
		}
		self.draw(ui, term);
		true
	}

	/// Tail-locks the view from the next layout on.
	const fn follow(&mut self) {
		self.motion.clear();
		self.glide = None;
		self.pos.follow = true;
		self.spot = None;
	}

	/// Whether keys or text the user sends the program tail-lock the view,
	/// so the prompt and what was typed show, as in every terminal: not
	/// while a surface editor has the keys. The docked composer is always
	/// in view, and only `sending` from it (a plain Return) follows, as in
	/// a chat; a field in a block keeps the view on it.
	const fn follows_typing(&self, sending: bool) -> bool {
		self.field.is_none() && (!self.composer || sending)
	}

	/// Sends keys or text the user typed (`sending`: a plain Return) to the
	/// program through `send`: the view follows the live end
	/// ([`Grid::follows_typing`]), or keeps its place, taking back the
	/// terminal's return to the live end for any input
	/// ([`Terminal::write`]), and scrolls a field's caret scrolled out of
	/// view back into it.
	fn send_typed<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		sending: bool,
		send: impl FnOnce(&mut Terminal),
	) {
		if self.follows_typing(sending) {
			self.follow();
			send(term);
			return;
		}
		let was = i64::try_from(term.screen().display_offset()).unwrap_or(0);
		send(term);
		let offset = i64::try_from(term.screen().display_offset()).unwrap_or(0);
		if was != offset {
			term.scroll(i32::try_from(was - offset).unwrap_or(0));
		}
		self.reveal_field(ui, term);
	}

	/// Scrolls the focused field's caret in a block ([`Grid::set_caret`])
	/// into view by as little as it takes, while it is out of view.
	fn reveal_field<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		let Some(caret) = self.field.filter(|&c| ui.contains(c)) else {
			return;
		};
		let Some((key, el)) = self
			.blocks
			.iter()
			.find(|b| ui.ancestors(caret).any(|a| a == b.el))
			.map(|b| (b.key, b.el))
		else {
			return;
		};
		let Some(y) = self.block_y(key) else {
			return;
		};
		let (at, origin) = (ui.rect(caret), ui.rect(el));
		let top = at.y - origin.y;
		let caret_y = y + f64::from(top);
		if caret_y >= self.scroll && caret_y + f64::from(at.h) <= self.scroll + self.view_h {
			return;
		}
		self.reveal(ui, term, Target::Block { key, top, h: at.h }, Align::Nearest);
	}

	/// Back to the live end for text the host sends the program for the
	/// user (a paste, dropped or picked paths), as typing goes: the view
	/// stays put while the docked composer has the keys.
	pub fn show_input<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		if !self.composer {
			self.scroll_to_end(ui, term);
		}
	}

	/// Sends `bytes` the host's keymap binds to a key the user pressed (Tern's
	/// `text:` bindings: ⌘⌫ as `^U`), as a typed key goes: the view follows
	/// the live end ([`Grid::send_typed`]), the echo predictor takes them as
	/// a keystroke it can't guess, and the cursor stops blinking.
	pub fn type_bytes<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal, bytes: &[u8]) {
		self
			.predict
			.key(predict::Stroke::Other, term.screen(), ui.now);
		self.send_typed(ui, term, false, |term| term.write(bytes));
		self.epoch = ui.now;
		self.draw(ui, term);
		self.blink(ui, false);
	}

	/// Scrolls `target` into view, placed by `align`.
	pub fn reveal<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		target: Target,
		align: Align,
	) {
		self.glide = None;
		self.motion.clear();
		let (top, h) = match target {
			Target::Row(row) => (self.layout.y(row), self.layout.row_h),
			Target::Block { key, top, h } => {
				let Some(y) = self.block_y(key) else {
					return;
				};
				(y + f64::from(top), f64::from(h))
			},
		};
		let (s, view) = (self.scroll, self.view_h);
		let shows = top >= s && top + h <= s + view;
		let to = match align {
			Align::Start => top,
			Align::End => top + h - view,
			Align::Nearest | Align::Third if shows => s,
			Align::Nearest if top < s => top,
			Align::Nearest => top + h - view,
			Align::Third => top - (view / 3.0).floor(),
		};
		if self.layout.segmented() || self.pixels {
			let (to, _) = self.layout.snap(to);
			self.scroll_to(ui, term, to);
			return;
		}
		let (row, _) = self.layout.at(to.max(0.0));
		let screen = term.screen();
		let want = (-row).clamp(0, i64::try_from(screen.history_len()).unwrap_or(i64::MAX));
		let offset = i64::try_from(screen.display_offset()).unwrap_or(0);
		if want != offset {
			term.scroll(i32::try_from(want - offset).unwrap_or(0));
		}
		self.draw(ui, term);
	}

	/// The content y of surface `key`'s block, while it is laid out.
	fn block_y(&self, key: SurfaceId) -> Option<f64> {
		let &(row, _) = self.anchors.iter().find(|(_, k)| *k == key)?;
		Some(self.layout.y(row))
	}

	/// Where the view glides to for mark `index` of surface `key`'s block,
	/// or with `reply` for the reply after it (the child of the block's
	/// view after the mark's: [`Grid::scroll_to_reply`]); content y,
	/// snapped and clamped, while they exist.
	fn mark_scroll(&self, key: SurfaceId, index: usize, reply: bool) -> Option<f64> {
		let block = self.blocks.iter().find(|b| b.key == key)?;
		let mark = block.marks.get(index)?;
		let at = f64::from(if reply { mark.reply? } else { mark.top });
		let top = self.block_y(key)? + at - MARK_LEAD;
		Some(self.layout.snap(top.clamp(0.0, self.tail())).0)
	}

	/// Glides the view to mark `index` of surface `key`'s block (a tick
	/// pressed), or with `reply` to the reply after it, or jumps there
	/// under Reduce Motion.
	fn glide_to<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		key: SurfaceId,
		index: usize,
		reply: bool,
	) {
		self.motion.clear();
		let Some(to) = self.mark_scroll(key, index, reply) else {
			return;
		};
		if ui.reduced_motion || !self.layout.segmented() || (to - self.scroll).abs() < 1.0 {
			self.scroll_to(ui, term, to);
			return;
		}
		self.glide = Some(Glide { from: self.scroll, key, index, reply, start: ui.now });
		self.show_bar(ui);
	}

	/// Glides the view to the start of the reply above its top: of the
	/// children of a block's view that follow a mark ([`Grid::set_marks`]:
	/// a chat's prompts), the nearest starting above the view's top. A long
	/// reply read from its end goes back to its start, then on to the one
	/// before (from where a glide under way lands, so presses in a row
	/// step back reply by reply). False when no reply starts above it.
	pub fn scroll_to_reply<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) -> bool {
		let from = self
			.glide
			.and_then(|g| self.mark_scroll(g.key, g.index, g.reply))
			.unwrap_or(self.scroll);
		let mut found: Option<(f64, SurfaceId, usize)> = None;
		for block in &self.blocks {
			for index in 0..block.marks.len() {
				let Some(to) = self.mark_scroll(block.key, index, true) else {
					continue;
				};
				if to < from - 0.5 && found.is_none_or(|(best, ..)| to > best) {
					found = Some((to, block.key, index));
				}
			}
		}
		let Some((_, key, index)) = found else {
			return false;
		};
		self.glide_to(ui, term, key, index, true);
		true
	}

	/// One frame of the glide: eases toward its mark (found again, so it
	/// follows the content settling on the way) and lands on it at the
	/// end. A mark or layout gone ends it where it is.
	fn step_glide<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		let Some(glide) = self.glide else {
			return;
		};
		let to = self
			.layout
			.segmented()
			.then(|| self.mark_scroll(glide.key, glide.index, glide.reply))
			.flatten();
		let Some(to) = to else {
			self.glide = None;
			return;
		};
		let t = ((ui.now - glide.start) / GLIDE_MS).clamp(0.0, 1.0);
		if t >= 1.0 {
			self.scroll_to(ui, term, to);
			return;
		}
		#[expect(clippy::cast_possible_truncation, reason = "a progress in 0..1")]
		let eased = f64::from(stencil_kit::motion::OUT.evaluate(t as f32));
		let (s, _) = self
			.layout
			.snap((to - glide.from).mul_add(eased, glide.from));
		self.place(ui, term, s);
		self.show_bar(ui);
	}

	/// Places a tick on the track for every mark of the blocks laid out
	/// (`track` px tall over `total` px of content) as the rail's landmarks,
	/// labeled with the marks' labels, and lights the one being read: the
	/// last starting above [`READING`] of the viewport, or during a glide the
	/// mark it heads for, so the tick pressed lights at once instead of each
	/// one the glide passes. A tick moves only once it lands on another
	/// device pixel, so the sub-pixel drift of blocks re-measured while
	/// scrolling leaves it where it is drawn.
	fn sync_ticks<A: 'static>(&mut self, ui: &mut Ui<A>, track: f32, total: f64) {
		let lead = self.view_h.mul_add(READING, self.scroll);
		let scale = ui.scale;
		let device = |y: f32| (y * scale).round();
		let Self { anchors, blocks, layout, tick_at, glide, .. } = self;
		let mut n = 0;
		let mut reading = None;
		let mut target = None;
		for &(row, key) in anchors.iter() {
			let Some(block) = blocks.iter().find(|b| b.key == key) else {
				continue;
			};
			let base = layout.y(row);
			for (index, mark) in block.marks.iter().enumerate() {
				let content = base + f64::from(mark.top);
				if content <= lead {
					reading = Some(n);
				}
				if glide.is_some_and(|g| g.key == key && g.index == index) {
					target = Some(n);
				}
				let y = (px(content / total) * track).clamp(1.0, (track - 1.0).max(1.0));
				// Whole device px apart differ by at least 1.
				let y = match tick_at.get(n) {
					Some(t) if (device(t.y) - device(y)).abs() < 0.5 => t.y,
					_ => y,
				};
				let tick = Tick { key, index, y, label: Rc::clone(&mark.label) };
				if n < tick_at.len() {
					tick_at[n] = tick;
				} else {
					tick_at.push(tick);
				}
				n += 1;
			}
		}
		tick_at.truncate(n);
		let lit = target.or(reading);
		// The rail measures in content px ([`Grid::sync_bar`]).
		let unit = total / f64::from(track);
		let marks = self.tick_at.iter().enumerate().map(|(i, t)| {
			overview::Mark::new(f64::from(t.y) * unit, 0.0, overview::Tone::Landmark)
				.lit(Some(i) == lit)
				.label(Rc::clone(&t.label))
		});
		overview::set_marks(ui, self.bar, marks);
	}

	/// Emphasizes the search hit at (range row, column, columns) — the
	/// find's current match, in [`stencil_term::Screen::marker_hits`]'s
	/// terms — or none; it follows the view as it scrolls.
	pub fn set_hit<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: &mut Terminal,
		hit: Option<(i64, u16, u16)>,
	) {
		self.hit = hit;
		self.draw(ui, term);
	}

	/// The viewport rectangle of the emphasized search hit while it is on
	/// screen.
	pub fn hit_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<gfx::Rect> {
		let (row, col, cols) = ui.painted::<Cells>(self.rows_el)?.frame.hit?;
		self.cell_rect(ui, row, col, cols)
	}

	/// Gives the scrollbar's rail the view and the ticks for the content (in
	/// content px: the viewport's height, the content's and the scroll
	/// position) and reveals the bar when a plain grid's view scrolled (not
	/// when output merely kept a scrolled-back view on its text; scrolls
	/// through surface blocks reveal it themselves). The track is measured
	/// as last laid out, with the dock it was laid out for (`docked`,
	/// [`Grid::docked`]), even before the bar shows, so placing the ticks
	/// needs no layout pass.
	fn sync_bar<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		screen: &stencil_term::Screen,
		docked: Option<Docked>,
	) {
		let now = (screen.display_offset(), screen.lines_pushed());
		if !self.layout.segmented()
			&& let Some(was) = self.scrolled
			&& moved_by_other(was, now)
		{
			self.show_bar(ui);
		}
		self.scrolled = Some(now);
		let total = self.layout.total();
		let shown = total > self.view_h && !screen.alt_screen();
		ui.toggle_class(self.bar, "has", shown);
		if !shown {
			self.tick_at.clear();
			overview::set_view(ui, self.bar, 0.0, 0.0, 0.0);
			overview::set_marks(ui, self.bar, std::iter::empty());
			overview::release(ui, self.bar);
			rail::cancel(ui, self);
			self.bar_until = 0.0;
			ui.remove_class(self.bar, "on");
			return;
		}
		// The track stays laid out while invisible. A dock this draw moved
		// moves its end by the same amount, through the pane's transforms.
		let r = ui.rect_now(self.bar);
		let scale = match ui.box_size(self.bar).h {
			h if h > 0.0 => r.h / h,
			_ => 1.0,
		};
		let track = (self.bar_bottom(docked) - self.bar_bottom(self.docked)).mul_add(scale, r.h);
		self.sync_ticks(ui, track, total);
		overview::set_view(ui, self.bar, self.view_h, total, self.scroll);
	}

	/// Shows the scrollbar for a moment (it fades [`BAR_HOLD_MS`] after the
	/// last call).
	fn show_bar<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.bar_until = ui.now + BAR_HOLD_MS;
		ui.add_class(self.bar, "on");
	}

	/// The viewport rectangle of `cols` cells from visible (`row`, `col`),
	/// once the cell is measured (hosts place overlays on cells with it).
	pub fn cell_rect<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		row: u16,
		col: u16,
		cols: u16,
	) -> Option<gfx::Rect> {
		let m = self.metrics?;
		let origin = ui.rect(self.rows_el);
		Some(gfx::Rect::new(
			origin.x + f32::from(col) * m.w,
			origin.y + self.row_top(ui, row),
			f32::from(cols) * m.w,
			m.h,
		))
	}

	/// Whether visible row `row` showed as cells in the last draw, the
	/// terminal scrolled `offset` rows back: in the viewport above the dock,
	/// not replaced by a surface block, inside the content (a live inline
	/// surface owning the pane shows no row around its anchor) and not under
	/// a screen surface's cover. [`Grid::cell_rect`] places hidden rows too;
	/// hosts marking text check this first.
	pub fn row_shows<A: 'static>(&self, ui: &Ui<A>, row: u16, offset: usize) -> bool {
		let Some(m) = self.metrics else {
			return false;
		};
		let range = i64::from(row) - i64::try_from(offset).unwrap_or(i64::MAX);
		!ui.has_class(self.root, "covered") && self.shows(range, self.row_top(ui, row), m.h)
	}

	/// Flashes the selected cells and raises the "Copied" chip from the
	/// selection's first row, starting this frame.
	fn flash_copied<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(m) = self.metrics else {
			return;
		};
		let spans: Vec<(usize, u16, u16)> = ui
			.painted::<Cells>(self.rows_el)
			.iter()
			.flat_map(|cells| cells.frame.rows.iter().enumerate())
			.filter_map(|(r, row)| {
				let runs = row.runs.as_deref()?;
				let from = runs.iter().filter(|x| x.selected).map(|x| x.col).min()?;
				let to = runs
					.iter()
					.filter(|x| x.selected)
					.map(|x| x.col + x.cols)
					.max()?;
				Some((r, from, to))
			})
			.collect();
		let rects: Vec<gfx::Rect> = spans
			.iter()
			.map(|&(r, from, to)| {
				let top = u16::try_from(r).map_or_default(|r| self.row_top(ui, r));
				gfx::Rect::new(f32::from(from) * m.w, top, f32::from(to - from) * m.w, m.h)
			})
			.collect();
		let top_row = spans.first().is_some_and(|&(first, ..)| first == 0);
		self.show_copied(ui, &rects, top_row);
	}

	/// Flashes the document selection's text inside surface blocks and
	/// raises the "Copied" chip from its first line, starting this frame.
	fn flash_selection<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let host = ui.rect(self.flashes);
		let rects: Vec<gfx::Rect> = stencil_ui::input::selection_rects(ui)
			.into_iter()
			.map(|r| gfx::Rect::new(r.x - host.x, r.y - host.y, r.w, r.h))
			.filter(|r| r.y + r.h > 0.0 && r.y < host.h && r.w > 0.0)
			.collect();
		let top_edge = rects.first().is_some_and(|r| r.y < CHIP_ROOM);
		self.show_copied(ui, &rects, top_edge);
	}

	/// Flashes `rect` (viewport px: the node a surface's `copy` action
	/// copied) and raises the "Copied" chip from it, starting this frame.
	/// Both draw over the surface's overlays (`.over`), since the node may
	/// sit in a sheet; nothing shows when the node is out of sight.
	pub fn flash_copied_at<A: 'static>(&mut self, ui: &mut Ui<A>, rect: gfx::Rect) {
		let pane = ui.rect(self.root);
		let shown = rect.intersect(&pane);
		if shown.is_empty() {
			return;
		}
		let host = ui.rect(self.flashes);
		let local = shown.translate(-host.x, -host.y);
		self.show_copied(ui, &[local], shown.y - pane.y < CHIP_ROOM);
		for node in [self.chip, self.flashes] {
			ui.add_class(node, "over");
		}
	}

	/// Shows the copy feedback over `rects` (grid-local px): a flash per
	/// rectangle and the chip above the first, or below it when `below`
	/// (the selection starts at the top edge), at the grid's level under
	/// the surface's overlays ([`Grid::flash_copied_at`] lifts them).
	fn show_copied<A: 'static>(&mut self, ui: &mut Ui<A>, rects: &[gfx::Rect], below: bool) {
		ui.clear_children(self.flashes);
		let Some(&first) = rects.first() else {
			return;
		};
		let host = self.flashes;
		for r in rects {
			let flash = ui!(ui, host => <div class="tv-flash"/>).root;
			ui.set_style(
				flash,
				InlineStyle::new()
					.with(P::Left, r.x)
					.with(P::Top, r.y)
					.with(P::Width, r.w)
					.with(P::Height, r.h),
			);
		}
		let top = if below {
			first.y + first.h + 4.0
		} else {
			first.y - CHIP_ROOM
		};
		ui.set_style(self.chip, InlineStyle::new().with(P::Left, first.x).with(P::Top, top));
		self.copy_odd = !self.copy_odd;
		ui.toggle_class(self.chip, "below", below);
		for node in [self.chip, self.flashes] {
			ui.toggle_class(node, "a", self.copy_odd);
			ui.toggle_class(node, "b", !self.copy_odd);
			ui.add_class(node, "on");
			ui.remove_class(node, "over");
		}
		self.copied = ui.now + COPIED_MS;
	}

	/// A frame's writes: moves a glide on, shows IME composition (inline in
	/// the cells at the terminal cursor, in the IME field at a surface
	/// caret), reports focus changes to the program and blinks the cursor;
	/// following element resizes is [`Grid::fit`]'s, once the frame is laid
	/// out. `window`: the window has key focus.
	/// Returns whether frames are needed (a glide, a flick's coast, the
	/// scroll edge easing, or an echo prediction awaiting judging); the
	/// cursor's next blink and the bar's and the chip's timeouts are
	/// wake-ups instead ([`stencil_ui::Document::wake_at`]).
	pub fn tick<A: TermHost>(
		&mut self,
		ui: &mut Ui<A>,
		term: Option<&mut Terminal>,
		window: bool,
	) -> bool {
		let _span = tracing::trace_span!("grid_tick", id = self.id).entered();
		self.window = window;
		let recomposed = ui.node(self.input).input().preedit() != self.preedit.as_ref();
		if let Some(term) = term {
			// An overdue echo is judged on a frame, output or not.
			let judged = self.predict.pending() && self.predict.cull(term.screen(), ui.now);
			if judged || recomposed || std::mem::take(&mut self.restyled) {
				self.draw(ui, term);
			}
			self.animate(ui, term);
			self.step_glide(ui, term);
			self.step_wheel(ui, term);
			coast(ui, self, term);
			if !self.keyless {
				let _ = term.focus(window && self.focused(ui));
			}
		} else {
			self.motion.clear();
			self.coast = None;
			if recomposed {
				self.preedit = ui.node(self.input).input().preedit().cloned();
				self.place_input(ui);
			}
		}
		let now = ui.now;
		if self.bar_until > 0.0 && now >= self.bar_until && !overview::held(ui, self.bar) {
			self.bar_until = 0.0;
			ui.remove_class(self.bar, "on");
		}
		if self.copied > 0.0 && now >= self.copied {
			self.copied = 0.0;
			ui.remove_class(self.chip, "on");
			ui.remove_class(self.flashes, "on");
			ui.clear_children(self.flashes);
		}
		// Past its time the bar waits for the grab's release (an event).
		for due in [self.bar_until, self.copied] {
			if due > now {
				ui.wake_at(due);
			}
		}
		// Focus coming back (the window's or the input's) restarts the blink.
		let live = window && self.focused(ui);
		if live && !self.was_live {
			self.epoch = ui.now;
		}
		self.was_live = live;
		self.blink(ui, true);
		let cursor = self.step_cursor(ui);
		let edge = self.step_edge(ui);
		self.predict.pending()
			|| self.glide.is_some()
			|| self.motion.active()
			|| self.coast.is_some()
			|| cursor
			|| edge
	}

	/// Shows the cursor element at its box as of now: on its way while it
	/// glides (never under reduced motion).
	fn place_cursor<A: 'static>(&mut self, ui: &mut Ui<A>) {
		let Some(to) = self.travel.target() else {
			return;
		};
		let ms = if ui.reduced_motion {
			0
		} else {
			self.options.cursor.glide_ms
		};
		let at = self.travel.place(to, ui.now, ms);
		let mut style = InlineStyle::new()
			.with(P::Left, at.x)
			.with(P::Top, at.y)
			.with(P::Width, at.w)
			.with(P::Height, at.h);
		if let Some(size) = self.cursor_font {
			style = style.with(P::FontSize, size);
		}
		ui.set_style(self.cursor, style);
	}

	/// A frame of the cursor's and the composer caret's glides and of their
	/// trails and pulses, which run only while the grid has focus in a
	/// focused window and motion is not reduced; true while any goes on.
	fn step_cursor<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		if self.travel.gliding() {
			self.place_cursor(ui);
		}
		let live = !ui.reduced_motion && self.window && self.focused(ui);
		let still = |style: CursorStyle| if live { style } else { style.still() };
		let row = self.metrics.map_or_default(|m| m.h);
		let now = ui.now;
		let (drew, draws) = ui
			.painted_mut::<Effects>(self.fx)
			.map_or((false, false), |mut fx| {
				let drew = !fx.0.is_empty();
				self
					.travel
					.effects(now, still(self.options.cursor), row, &mut fx.0);
				(drew, !fx.0.is_empty())
			});
		// Effects say nothing the accessibility tree shows.
		if drew || draws {
			ui.mark_repaint(self.fx);
		}
		// The composer's caret: while it glides, a stand-in on its way over
		// the dock and the caret itself hidden. A caret the host draws
		// stands still.
		let hosted = self.composer_hosted(ui);
		if hosted {
			self.composer_fx.hide();
		}
		let style = if hosted {
			self.options.composer.still()
		} else {
			still(self.options.composer)
		};
		let gliding = self.composer_fx.gliding();
		let glide = self.composer_fx.target().filter(|_| gliding).map(|to| {
			let at = self.composer_fx.place(to, now, style.glide_ms);
			(to, at)
		});
		let row = self.composer_fx.target().map_or(row, |t| t.h);
		let mid = glide.filter(|(to, at)| at != to);
		let (drew_top, draws_top) =
			ui.painted_mut::<Effects>(self.fx_top)
				.map_or((false, false), |mut top| {
					let drew = !top.0.is_empty();
					self.composer_fx.effects(now, style, row, &mut top.0);
					if let Some((_, at)) = mid {
						let radius = style.shape.map_or(1.0, |s| {
							let [rx, ry] = s.radii(at).tl;
							rx.min(ry)
						});
						top.0
							.push(caret::Shape::Fill { rect: at, radius, alpha: 1.0 });
					}
					(drew, !top.0.is_empty())
				});
		if let Some(c) = self.composer_at.filter(|&c| ui.contains(c)) {
			ui.toggle_class(c, "tv-gliding", mid.is_some());
		}
		if drew_top || draws_top {
			ui.mark_repaint(self.fx_top);
		}
		self.travel.gliding() || draws || self.composer_fx.gliding() || draws_top
	}

	/// Moves the shown kitty graphics animations to the current frame on the
	/// document clock, redrawing when one changed, and wakes the document
	/// when the next is due.
	fn animate<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		if self.anim_due > ui.now {
			ui.wake_at(self.anim_due);
			return;
		}
		let next = term.screen_mut().graphics_animate(ui.now);
		let was = self.anim_due;
		self.anim_due = next.map_or_default(|at| at.max(ui.now + 1.0));
		if self.anim_due > 0.0 {
			ui.wake_at(self.anim_due);
		}
		if was > 0.0 || next.is_some() {
			self.draw(ui, term);
		}
	}

	/// Applies one frame of discrete wheel travel relative to the anchored
	/// view, so output arriving during the animation does not move its goal.
	fn step_wheel<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) {
		if !self.motion.active() {
			return;
		}
		if term.screen().alt_screen() {
			self.motion.clear();
			return;
		}
		let animate = self.options.smooth_scroll && !ui.reduced_motion;
		let end = self.tail();
		if self.wheel_end {
			// Wheeled to the end: the end output moved on since is the goal,
			// or the glide would stop short of it and no longer follow.
			let to = self.motion.target(self.scroll, f64::INFINITY);
			if end > to {
				self.motion.push(end - to, ui.now, self.scroll, end);
			}
		}
		let delta = self.motion.step(ui.now, animate);
		if delta == 0.0 {
			return;
		}
		let target = (self.scroll + delta).clamp(0.0, end);
		if target == 0.0 || target == end {
			self.motion.clear();
		}
		let s = if animate {
			target
		} else {
			self.layout.snap(target).0
		};
		self.place(ui, term, s);
	}

	/// Sets the link to a far-away program for predictive local echo
	/// ([`predict`]); `None` (a local program) turns it off.
	pub fn set_echo(&mut self, echo: Option<predict::Echo>) {
		self.predict.set_echo(echo);
	}

	/// Whether the program reads a password (a line without echo,
	/// [`Terminal::password_input`]): its cursor draws as a lock in the
	/// cursor's color, blinking, hollow and hidden as the cursor would.
	pub fn set_password_input<A: 'static>(&mut self, ui: &mut Ui<A>, on: bool) {
		if self.password != on {
			self.password = on;
			self.restyled = true;
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Shows the lock icon in the cursor element, as tall as the cell
	/// (`m`) and centered on it.
	fn show_lock<A: 'static>(&mut self, ui: &mut Ui<A>, m: Metrics) {
		let cursor = self.cursor;
		let svg = *self.lock.get_or_insert_with(|| {
			ui.set_text(cursor, "");
			let svg = Component::<A>::mount(Icon::Lock, ui, cursor).root;
			ui.set_attr(svg, "aria-hidden", "true");
			svg
		});
		ui.set_style(
			svg,
			InlineStyle::new()
				.with(P::Left, Length::Px((m.w - m.h) / 2.0))
				.with(P::Width, Length::Px(m.h))
				.with(P::Height, Length::Px(m.h)),
		);
	}

	/// Selects everything `term` keeps (Edit › Select All,
	/// [`stencil_term::Screen::select_all`]) and draws it; false when no
	/// line holds text.
	pub fn select_all<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) -> bool {
		let selected = term.screen_mut().select_all();
		self.mode = SelectionMode::Char;
		self.draw(ui, term);
		selected
	}

	/// Puts `term`'s selection on the clipboard (a surface anchor inside it
	/// contributes the surface's text), flashing it and raising a "Copied"
	/// chip; without one, the text selected inside a surface block. False
	/// when nothing is selected.
	pub fn copy<A: 'static>(&mut self, ui: &mut Ui<A>, term: Option<&Terminal>) -> bool {
		let text = term
			.and_then(|t| t.screen().selection_text())
			.filter(|t| !t.is_empty());
		if let Some(text) = text {
			ui.copy(text);
			self.flash_copied(ui);
			return true;
		}
		// Text selected inside a surface block is the document's selection.
		let text = stencil_ui::input::selection_text(ui);
		if text.is_empty() {
			return false;
		}
		ui.copy(text);
		self.flash_selection(ui);
		true
	}

	/// Shows the cursor solid while the input has focus in a focused window
	/// and hollow otherwise; `animate` (frame ticks) applies the blink phase
	/// and asks for a frame at the next one, other callers show it on. Idle
	/// [`CARET_BLINK_TIMEOUT_MS`] past [`Self::epoch`] no off phase starts:
	/// the cursor holds on and `.caret-idle` on the root stills the carets
	/// of the grid's content (`termview.css`); blinking text blinks on.
	fn blink<A: 'static>(&self, ui: &mut Ui<A>, animate: bool) {
		let focused = self.window && self.focused(ui);
		let live = animate && focused;
		let phases = ((ui.now - self.epoch).max(0.0) / BLINK_MS).floor();
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative phase count"
		)]
		let phase = phases as u64;
		let odd = !phase.is_multiple_of(2);
		let start = phases.mul_add(BLINK_MS, self.epoch);
		let next = start + BLINK_MS;
		let stop = self.epoch + CARET_BLINK_TIMEOUT_MS;
		let cursor_off = odd && start < stop;
		let idle = live && ui.now >= stop;
		let classes = [!focused, live && self.blinks && cursor_off, idle];
		if self.blink_classes.replace(Some(classes)) != Some(classes) {
			ui.toggle_class(self.cursor, "hollow", classes[0]);
			ui.toggle_class(self.cursor, "off", classes[1]);
			ui.toggle_class(self.root, "caret-idle", classes[2]);
		}
		let blink_off = live && odd && self.blinking;
		let blinked = ui
			.painted_mut::<Cells>(self.rows_el)
			.is_some_and(|mut cells| {
				std::mem::replace(&mut cells.frame.blink_off, blink_off) != blink_off
			});
		// Blinking text changes nothing the accessibility tree shows.
		if blinked {
			ui.mark_repaint(self.rows_el);
		}
		if live {
			if self.blinking || (self.blinks && (cursor_off || next < stop)) {
				ui.wake_at(next);
			}
			if !idle {
				ui.wake_at(stop);
			}
		}
	}

	/// The visible (row, column) under viewport point (`x`, `y`), clamped
	/// to the grid, and the point's pixel offset from the grid's origin.
	fn cell_at<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		term: &Terminal,
		x: f32,
		y: f32,
	) -> Option<((u16, u16), (u32, u32))> {
		let m = self.metrics?;
		let origin = ui.rect(self.rows_el);
		let screen = term.screen();
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "clamped to the grid before the cast"
		)]
		let clamp = |v: f32, cell: f32, n: u16| {
			(v / cell)
				.floor()
				.clamp(0.0, f32::from(n.saturating_sub(1))) as u16
		};
		let (dx, dy) = (x - origin.x, y - origin.y);
		// In device pixels, as the cell size programs are told ([`Grid::fit`]).
		let scale = ui.scale;
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped at 0")]
		let px = ((dx.max(0.0) * scale) as u32, (dy.max(0.0) * scale) as u32);
		let col = clamp(dx, m.w, screen.cols());
		if !self.layout.segmented() && !self.pixels {
			return Some(((clamp(dy, m.h, screen.rows()), col), px));
		}
		// Through the layout: a point on a block selects up to its anchor
		// row's start or end, one in the gap above a row (a prompt bar) from
		// the row's start.
		let y = f64::from(dy).clamp(0.0, (self.view_h - 0.001).max(0.0));
		let (row, into) = self.layout.at(y + self.scroll);
		let col = match self.layout.block(row) {
			_ if into < 0.0 => 0,
			Some(b) if into < b.h * 0.5 => 0,
			Some(_) => screen.cols().saturating_sub(1),
			None => col,
		};
		let visible = row + i64::try_from(screen.display_offset()).unwrap_or(0);
		let last = i64::from(screen.rows().saturating_sub(1))
			+ i64::from(self.pixels && screen.display_offset() > 0);
		let visible = u16::try_from(visible.clamp(0, last)).unwrap_or(0);
		Some(((visible, col), px))
	}

	/// Whether `target` is surface content (a block, the dock, an overlay
	/// or a covering surface) rather than the cells.
	fn on_surface<A: 'static>(ui: &Ui<A>, target: NodeId) -> bool {
		ui.closest(target, ".tv-block,.tv-dock,.tv-layer,.tv-cover")
			.is_some()
	}
}

/// A content length as px on screen.
#[expect(clippy::cast_possible_truncation, reason = "viewport-sized values")]
const fn px(v: f64) -> f32 {
	v as f32
}

/// Records what block host `el` holds into windowed fragments
/// ([`stencil_ui::retention::Recording::Windowed`]), each the part near
/// what shows: moving the host with the scroll ([`place_block`]) then only
/// places their recordings anew, the content as it was not painted again,
/// however tall it is.
fn window_content<A: 'static>(ui: &mut Ui<A>, el: NodeId) {
	for i in 0..ui.children(el).len() {
		let child = ui.children(el)[i];
		if !ui.node(child).is_text() {
			ui.set_retention(child, Retention::WINDOWED);
		}
	}
}

/// Puts block host `el` at viewport y `top`. Never a custom property that
/// changes with the scroll: every element of the block would inherit it and
/// restyle each frame (a block's chrome keeps in sight with `sticky`).
fn place_block<A: 'static>(ui: &mut Ui<A>, el: NodeId, top: f32) {
	ui.style(el).set(P::Top, top);
}

/// A non-negative row count rounded up.
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "clamped non-negative, rounded up"
)]
const fn whole_rows(v: f64) -> usize {
	v.max(0.0).ceil() as usize
}

/// Whether a terminal's display offset went from `was` to `now` (offset,
/// [`stencil_term::Screen::lines_pushed`]) by other than output: output
/// moves a scrolled-back view back by the lines it pushed into the
/// scrollback, its cap reached or not, keeping its text in view (and leaves
/// the live end be); find or keys move it anywhere.
const fn moved_by_other(
	(was_offset, was_pushed): (usize, u64),
	(offset, pushed): (usize, u64),
) -> bool {
	offset != was_offset
		&& (offset as u64).wrapping_sub(was_offset as u64) != pushed.wrapping_sub(was_pushed)
}

/// The columns × rows of `m`-sized cells that fit a `w`×`h` element minus
/// its `(x, y)` padding; `None` while it has no size.
fn grid_size(w: f32, h: f32, m: Metrics, (pad_x, pad_y): (f32, f32)) -> Option<(u16, u16)> {
	if w <= 0.0 || h <= 0.0 {
		return None;
	}
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 2..=u16::MAX before the cast"
	)]
	let fit = |space: f32, cell: f32, min: f32| {
		(space / cell).floor().clamp(min, f32::from(u16::MAX)) as u16
	};
	Some((fit(w - 2.0 * pad_x, m.w, 2.0), fit(h - 2.0 * pad_y, m.h, 1.0)))
}

// ---------------------------------------------------------------- handlers

/// The input's keydown: sends terminal keys (consuming them so the app's
/// shortcuts don't fire), copies on ⌘C (Ctrl+Shift+C on PCs) and leaves text
/// to the text input.
/// Without a running program every key is left to the app.
///
/// A host whose own control inside a surface holds the keyboard over grid
/// `id` (Tern's chat tray) passes the keys it leaves through here: a key
/// that went to the program, or to the text input, comes back stopped, and
/// the host gives the input the keyboard back for what follows.
pub fn keydown<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(pressed) = ev.key_press() else {
		return;
	};
	if app.grid_keeps(&pressed) {
		return;
	}
	let pages = app.grid_pages(id);
	let press = {
		let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
			return;
		};
		let composing = ui.node(grid.input).input().preedit().is_some();
		let option = grid.options.option_as_alt.unwrap_or_else(|| {
			if ev.mods.alt {
				OptionAsAlt::for_layout(
					ui.host_config()
						.caps
						.keyboard_layout
						.map(Atom::text)
						.as_deref(),
				)
			} else {
				OptionAsAlt::Off
			}
		});
		let kitty = term.screen().key_flags() != 0;
		let press = press(grid.options.keyboard, &pressed, composing, option, kitty);
		if pages || term.screen().at_prompt() {
			page_scrollback(press)
		} else {
			press
		}
	};
	if let Press::Send(key, mods) = press {
		app.grid_sending(id, Sending::Key(key, mods));
	}
	let Some(GridMut { ui, grid, mut term }) = app.grid(id) else {
		return;
	};
	let typed = !matches!(press, Press::Copy);
	match press {
		Press::App => return,
		Press::Text => {
			ev.stop();
			return;
		},
		Press::Copy => {
			if !grid.copy(ui, term.as_deref()) {
				return;
			}
		},
		Press::Send(key, mods) => {
			if let Some(term) = term.as_deref_mut() {
				grid.predict.key(stroke(key, mods), term.screen(), ui.now);
				// A plain Return follows the live end even from the
				// composer: sending brings the reply into view, like a chat.
				let sending = key == TermKey::Enter && mods == Mods::EMPTY;
				let base = pressed.us_char();
				grid.send_typed(ui, term, sending, |term| send_key(term, key, mods, base));
			}
		},
		Press::Page(dir) => {
			if let Some(term) = term.as_deref_mut() {
				let screen = term.screen();
				if screen.alt_screen() {
					let code = if dir > 0 {
						TermKey::PageUp
					} else {
						TermKey::PageDown
					};
					send_key(term, code, Mods::SHIFT, None);
				} else {
					let page = i32::from(screen.rows().saturating_sub(1).max(1));
					grid.scroll_by(ui, term, dir * page);
				}
			}
		},
	}
	ev.prevent();
	ev.stop();
	grid.epoch = ui.now;
	if let Some(term) = term {
		grid.draw(ui, term);
	}
	grid.blink(ui, false);
	if typed {
		app.grid_typed(id);
	}
}

/// Whether text the input committed goes to the program as a paste
/// ([`TermHost::grid_paste`]) rather than as typed: several characters
/// holding a line break or another control character, which a program
/// could run as keys. Anything else is typing, an input method's committed
/// word or dictated sentence too, written at once and so in order with the
/// keys around it: a paste may reach the program later (one that reads
/// pastes itself asks for the text first), and a space typed after a word
/// would land before it.
fn commits_as_paste(text: &str) -> bool {
	let mut chars = text.chars();
	chars.next().is_some() && chars.next().is_some() && text.contains(char::is_control)
}

/// The input's `input`: writes what the text input committed (typed text
/// as is, several characters with a line break or control character as a
/// paste, [`commits_as_paste`]) and empties it.
fn input<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	let text = {
		let Some(GridMut { ui, .. }) = app.grid(id) else {
			return;
		};
		let text = ui.input_value(ev.target).to_owned();
		if text.is_empty() {
			return;
		}
		ui.set_input_value(ev.target, "");
		text
	};
	if app.grid_text(id, &text) {
		return;
	}
	app.grid_sending(
		id,
		if commits_as_paste(&text) {
			Sending::Paste(&text)
		} else {
			Sending::Text(&text)
		},
	);
	let pasted = {
		let Some(GridMut { ui, grid, term }) = app.grid(id) else {
			return;
		};
		grid.epoch = ui.now;
		let mut pasted = false;
		if let Some(term) = term {
			let mut chars = text.chars();
			let typed = match (chars.next(), chars.next()) {
				(Some(ch), None) => predict::Stroke::Char(ch),
				_ => predict::Stroke::Other,
			};
			grid.predict.key(typed, term.screen(), ui.now);
			if commits_as_paste(&text) {
				pasted = true;
			} else {
				grid.send_typed(ui, term, false, |term| term.write(text.as_bytes()));
				grid.draw(ui, term);
			}
		}
		grid.blink(ui, false);
		pasted
	};
	if pasted {
		app.grid_paste(id, &text);
		if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
			grid.draw(ui, term);
		}
	}
	app.grid_typed(id);
}

/// What a key sent to the program means to the echo predictor.
const fn stroke(key: TermKey, mods: Mods) -> predict::Stroke {
	if !mods.is_empty() {
		return predict::Stroke::Other;
	}
	match key {
		TermKey::Backspace => predict::Stroke::Backspace,
		TermKey::Left => predict::Stroke::Left,
		TermKey::Right => predict::Stroke::Right,
		TermKey::Enter => predict::Stroke::Enter,
		_ => predict::Stroke::Other,
	}
}

/// The terminal button for a pointer button.
const fn mouse_button(button: PointerButton) -> MouseButton {
	match button {
		PointerButton::Primary => MouseButton::Left,
		PointerButton::Secondary => MouseButton::Right,
		PointerButton::Auxiliary => MouseButton::Middle,
		PointerButton::Back => MouseButton::Button8,
		PointerButton::Forward => MouseButton::Button9,
	}
}

/// What a press on the grid turned into, decided while the grid is
/// borrowed.
enum Pressed {
	/// Nothing more to do.
	Done,
	/// Open the context menu (with a selection to copy or not, the link
	/// under the press and the URL the selection is).
	Menu { selected: bool, link: Option<CellUrl>, selection_url: Option<String> },
	/// Open this URL.
	Url(CellUrl),
	/// The Back side button no program took: the host goes back.
	Back,
	/// A finger's long press on the cells, no URL under it, with touch
	/// selection on: the host may take it, else it selects the word there.
	Hold,
	/// A finger grabbed a touch selection handle.
	Grabbed,
}

/// Press on the grid: focuses it; reports the press to a program tracking
/// the mouse (unless shift is held), opens a URL on ⌘-click, else the
/// primary button selects (double-click: word, triple: line, shift:
/// extend), the secondary opens the context menu, the middle button pastes
/// the primary selection and the Back side button goes back
/// ([`TermHost::grid_back`]). On surface content the secondary opens the
/// context menu, the middle button pastes and Back goes back too (a node
/// with its own `menu` actions stopped the press before it got here).
fn pointerdown<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	let plain = app.plain_links();
	let touch_select = app.touch_select();
	let (x, y) = (ev.x, ev.y);
	let pressed = {
		let Some(GridMut { ui, grid, mut term }) = app.grid(id) else {
			return;
		};
		grid.motion.clear();
		grid.glide = None;
		grid.coast = None;
		// The touch selection's handles and the host's menu over them.
		if let Some(pressed) = touchsel::press(ui, grid, term.as_deref(), ev) {
			pressed
		} else
		// Surface content keeps the press (its actions, text selection);
		// keys still go to the program, so the press's default action must
		// not move focus off the grid (it would blur: surface content has
		// no text field of its own).
		if Grid::on_surface(ui, ev.target) {
			grid.focus(ui);
			ev.keep_focus();
			// The middle button pastes into the program (a chat's composer),
			// the selections staying.
			if ev.button == PointerButton::Auxiliary {
				ev.prevent();
				ui.paste_primary();
				return;
			}
			if let Some(term) = term.as_deref_mut() {
				term.screen_mut().clear_selection();
				grid.draw(ui, term);
			}
			if ev.button == PointerButton::Back {
				ev.prevent();
				Pressed::Back
			} else if !secondary(ev) {
				grid.surface_press = ev.button == PointerButton::Primary;
				// A finger (or a pen that touches as one) on a chat's
				// transcript pans it like the cells ([`pointermove`]); a tap
				// still clicks what it landed on.
				if ui.direct(ev.pointer) && grid.surface_press {
					grid.touch = Some(Touch::new(ev));
				}
				return;
			} else {
				// Keeps the document selection a ⌃-click would clear.
				ev.prevent();
				let text = stencil_ui::input::selection_text(ui);
				Pressed::Menu {
					selected:      !text.is_empty(),
					link:          link_at(ui, ev.target).map(|url| CellUrl { url, hyperlink: false }),
					selection_url: term.as_deref().and_then(|term| term.screen().url_of(&text)),
				}
			}
		} else if ui.direct(ev.pointer) && ev.button == PointerButton::Primary {
			// Not prevented: a long press opens the menu, a pan past the
			// slop comes back as moves that scroll ([`pointermove`]).
			ui.clear_selection();
			grid.focus(ui);
			grid.touch = Some(Touch::new(ev));
			// A touch selection stays while the finger pans; its lift
			// decides ([`touchsel::lift`]).
			if let Some(term) = term
				&& !grid.touch_selection()
			{
				term.screen_mut().clear_selection();
				grid.draw(ui, term);
			}
			Pressed::Done
		} else if touch_select && ui.direct(ev.pointer) && secondary(ev) {
			// A finger's long press: a URL keeps the menu with it, anything
			// else is the host's or selects (in mouse-tracking programs too).
			ev.prevent();
			grid.touch = None;
			let url = term.as_deref().and_then(|term| {
				let (at, _) = grid.cell_at(ui, term, ev.x, ev.y)?;
				term.screen().url_at(at.0, at.1)
			});
			match url {
				Some(link) => Pressed::Menu {
					selected:      false,
					link:          Some(link),
					selection_url: None,
				},
				None => Pressed::Hold,
			}
		} else if ev.pointer.activating && ev.button == PointerButton::Primary && !secondary(ev) {
			// The click that brought the window forward (macOS) only focuses
			// the grid: the selections stay and the program sees no press.
			ev.prevent();
			grid.focus(ui);
			Pressed::Done
		} else {
			ev.prevent();
			ui.clear_selection();
			grid.focus(ui);
			let Some(term) = term else {
				return;
			};
			grid_press(ui, grid, term, ev, plain)
		}
	};
	match pressed {
		Pressed::Done => {},
		// The press opened the menu: a document-level "press outside closes
		// the menu" listener must not see it.
		Pressed::Menu { selected, link, selection_url } => {
			ev.stop();
			let hyperlink = link.as_ref().is_some_and(|l| l.hyperlink);
			let link = link.map(|l| l.url);
			app.grid_menu(id, GridMenu { x, y, selected, link, hyperlink, selection_url });
		},
		Pressed::Url(link) => open_link(app, id, &link, ev.mods),
		Pressed::Back => app.grid_back(id),
		Pressed::Hold => {
			ev.stop();
			touchsel::hold(app, id, x, y);
		},
		Pressed::Grabbed => app.grid_touch_select(id, TouchSelect::Grabbed),
	}
}

/// Opens `link`, pressed in grid `id`: a hyperlink through
/// [`TermHost::open_hyperlink`], a detected URL through
/// [`TermHost::open_url`].
fn open_link<A: TermHost>(app: &mut A, id: u64, link: &CellUrl, mods: Modifiers) {
	if link.hyperlink {
		app.open_hyperlink(id, &link.url, mods);
	} else {
		app.open_url(id, &link.url, mods);
	}
}

/// Whether `ev` asks for the context menu: the secondary button, or ⌃-click
/// on Apple systems.
fn secondary(ev: &Event) -> bool {
	ev.button == PointerButton::Secondary
		|| (Keymap::HOST.ctrl_click_is_secondary()
			&& ev.button == PointerButton::Primary
			&& ev.mods.secondary)
}

/// [`pointerdown`] on a borrowed grid; `plain`: [`TermHost::plain_links`].
fn grid_press<A: 'static>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	term: &mut Terminal,
	ev: &Event,
	plain: bool,
) -> Pressed {
	grid.link = None;
	grid.marker = None;
	let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) else {
		return Pressed::Done;
	};
	let primary = ev.button == PointerButton::Primary;
	// The platform's shortcut key: ⌘, or Ctrl on PCs (reported as `meta`).
	if ev.mods.primary
		&& primary
		&& let Some(url) = term.screen().url_at(at.0, at.1)
	{
		return Pressed::Url(url);
	}
	let reporting = term.screen().mouse_reporting();
	// A plain click opens on release: a drag from the URL still selects.
	if plain && primary && !ev.mods.shift && !reporting && ev.clicks == 1 {
		grid.link = term.screen().url_at(at.0, at.1);
	}
	// A marker of long output clicks on release, without ⌘, the same way.
	if primary && !ev.mods.shift && !reporting && ev.clicks == 1 && term.screen().marker_at(at.0) {
		grid.marker = Some(at.0);
	}
	if reporting && !ev.mods.shift {
		let button = mouse_button(ev.button);
		let event = MouseEvent {
			action: MouseAction::Press,
			button: Some(button),
			mods:   term_mods(grid.options.keyboard, ev.mods),
			col:    at.1,
			row:    at.0,
			x:      px.0,
			y:      px.1,
		};
		if term.mouse(&event) {
			grid.held = Some(button);
			return Pressed::Done;
		}
	}
	if secondary(ev) {
		let screen = term.screen();
		let selected = screen.selection_text().is_some_and(|t| !t.is_empty());
		return Pressed::Menu {
			selected,
			link: screen.url_at(at.0, at.1),
			selection_url: screen.selection_url(),
		};
	}
	match ev.button {
		PointerButton::Primary => {},
		PointerButton::Back => return Pressed::Back,
		// The middle button: the host pastes the primary selection at the
		// program's cursor, as Edit › Paste pastes the clipboard.
		PointerButton::Auxiliary => {
			ui.paste_primary();
			return Pressed::Done;
		},
		_ => return Pressed::Done,
	}
	let screen = term.screen_mut();
	match ev.clicks {
		2 => {
			screen.select_word(at);
			grid.mode = SelectionMode::Word;
		},
		n if n >= 3 => {
			screen.select_line(at.0);
			grid.mode = SelectionMode::Line;
		},
		// Shift extends the selection from its anchor, by what made it.
		_ if ev.mods.shift && screen.selection_text().is_some() => {
			screen.extend_selection(at, grid.mode);
		},
		_ => {
			screen.clear_selection();
			grid.mode = SelectionMode::Char;
		},
	}
	grid.press = Some(at);
	grid.pointer = Some((ev.x, ev.y));
	grid.draw(ui, term);
	Pressed::Done
}

/// Moves a selection drag's loose end to visible cell `at`: the first move
/// of a plain drag selects from the press, later ones (and word or line
/// drags) extend from the anchor by the drag's mode.
fn drag_to(grid: &Grid, term: &mut Terminal, at: (u16, u16)) {
	let Some(from) = grid.press else {
		return;
	};
	let screen = term.screen_mut();
	if grid.mode == SelectionMode::Char && screen.selection_text().is_none() {
		if at != from {
			screen.select(from, at);
		}
	} else {
		screen.extend_selection(at, grid.mode);
	}
}

impl Grid {
	/// How far viewport y `y` is past the rows' top (`true`) or bottom
	/// edge, in px; 0 inside.
	fn beyond<A: 'static>(&self, ui: &mut Ui<A>, y: f32) -> (bool, f32) {
		if self.metrics.is_none() {
			return (false, 0.0);
		}
		let top = ui.rect(self.rows_el).y;
		let bottom = top + px(self.view_h);
		if y < top {
			(true, top - y)
		} else {
			(false, (y - bottom).max(0.0))
		}
	}
}

/// One auto-scroll tick of a selection drag held past an edge: scrolls
/// toward the pointer (faster the further out it is), extends the selection
/// to the edge row and schedules the next tick while the drag lasts.
fn autoscroll<A: TermHost>(app: &mut A, id: u64) {
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	grid.auto = false;
	let (Some(_), Some((x, y)), Some(m)) = (grid.press, grid.pointer, grid.metrics) else {
		return;
	};
	let (up, beyond) = grid.beyond(ui, y);
	let lines = i32::try_from(scrollbar::auto_lines(beyond, m.h)).unwrap_or(0);
	if lines == 0 {
		return;
	}
	grid.scroll_by(ui, term, if up { lines } else { -lines });
	if let Some((at, _)) = grid.cell_at(ui, term, x, y) {
		drag_to(grid, term, at);
	}
	grid.draw(ui, term);
	grid.auto = true;
	ui.after(AUTO_MS, move |app: &mut A| autoscroll(app, id));
}

/// Motion: a finger's travel scrolls like the wheel (the content follows
/// it); reported to a program tracking it; while the primary button is
/// held for a selection, selects from the press anchor to the cell under the
/// pointer.
fn pointermove<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	if touchsel::moving(app, id, ev) {
		return;
	}
	let plain = app.plain_links();
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	if let Some(url) = url_hover(ui, grid, term, ev, plain) {
		ui.after(LINK_REST_MS, move |app: &mut A| link_rest(app, id, &url));
	}
	grab_hover(ui, grid, term, ev);
	if let Some(touch) = &mut grid.touch {
		// A finger that long-pressed surface text extends that selection.
		if ui.input().selecting_text() {
			return;
		}
		let dy = touch.y - ev.y;
		touch.y = ev.y;
		#[expect(clippy::cast_possible_truncation, reason = "a frame's milliseconds")]
		let dt = (ev.time - touch.last) as f32;
		if dt > 0.0 {
			touch.speed = touch.speed.mul_add(0.4, dy / dt * 0.6);
			touch.last = ev.time;
		}
		let (x0, y0) = touch.start;
		touch.panned |= (ev.x - x0).hypot(ev.y - y0) > ui.host_config().tuning.touch_slop;
		if touch.panned {
			scroll_by(ui, grid, term, id, ev, dy, true);
		}
		return;
	}
	if grid.press.is_none() && !term.screen().mouse_reporting() {
		return;
	}
	let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) else {
		return;
	};
	if grid.press.is_some() {
		grid.pointer = Some((ev.x, ev.y));
		drag_to(grid, term, at);
		grid.draw(ui, term);
		if !grid.auto && grid.beyond(ui, ev.y).1 > 0.0 {
			grid.auto = true;
			ui.after(AUTO_MS, move |app: &mut A| autoscroll(app, id));
		}
		return;
	}
	let _ = term.mouse(&MouseEvent {
		action: MouseAction::Motion,
		button: grid.held,
		mods:   term_mods(grid.options.keyboard, ev.mods),
		col:    at.1,
		row:    at.0,
		x:      px.0,
		y:      px.1,
	});
}

/// Shows the hand over a URL a click would open (`.tv.url`): any URL under
/// `plain` unless the program tracks the mouse, else one under ⌘. Not while
/// a selection drag or a finger is down, nor over surface content.
///
/// The URL under the pointer, with or without ⌘, titles the root: resting
/// on it shows where it leads as a tooltip (an OSC 8 link's text need not
/// say). The link is read again only when the pointer reaches another cell
/// or output was drawn since. Returns the URL when the pointer just came
/// onto it.
fn url_hover<A: 'static>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	term: &Terminal,
	ev: &Event,
	plain: bool,
) -> Option<String> {
	let mut came = None;
	let screen = term.screen();
	let opens = ev.mods.primary || (plain && !ev.mods.shift && !screen.mouse_reporting());
	// A marker of long output clicks without ⌘.
	let marks = !ev.mods.shift && !screen.mouse_reporting();
	let at = (grid.press.is_none() && grid.touch.is_none() && !Grid::on_surface(ui, ev.target))
		.then(|| grid.cell_at(ui, term, ev.x, ev.y).map(|(at, _)| at))
		.flatten();
	if at.is_none() || at != grid.tip_at {
		grid.tip_at = at;
		let url = at
			.and_then(|at| screen.url_at(at.0, at.1))
			.map(|link| link.url);
		if url != grid.tip {
			match &url {
				Some(url) => {
					ui.set_attr(grid.root, "title", link_title(url, plain && !screen.mouse_reporting()))
				},
				None => ui.remove_attr(grid.root, "title"),
			}
			came.clone_from(&url);
			grid.tip = url;
		}
	}
	let on = (opens || marks)
		&& at.is_some_and(|at| (opens && grid.tip.is_some()) || (marks && screen.marker_at(at.0)));
	if on != grid.on_url {
		grid.on_url = on;
		ui.toggle_class(grid.root, "url", on);
	}
	came
}

/// [`LINK_REST_MS`] after the pointer came onto `url` in grid `id`: tells
/// the host it rests there, unless it moved off since.
fn link_rest<A: TermHost>(app: &mut A, id: u64, url: &str) {
	let resting = app
		.grid(id)
		.is_some_and(|grid| grid.grid.tip.as_deref() == Some(url));
	if resting {
		app.link_rested(id, url);
	}
}

/// A link's tooltip: its target and, unless a plain click opens it
/// ([`TermHost::plain_links`]), the modifier that does (as chat links say).
fn link_title(url: &str, plain: bool) -> String {
	if plain {
		return url.to_owned();
	}
	let key = match Keymap::HOST {
		Keymap::Apple => "⌘",
		Keymap::Pc => "Ctrl",
	};
	format!("{url}  {key}-click to open")
}

/// Shows the arrow while the program tracks the mouse (`.tv.grabbed`), as
/// kitty and iTerm2 do: its clicks go to the program, not to a text
/// selection. ⇧, which selects text past the program, brings the I-beam back.
fn grab_hover<A: 'static>(ui: &mut Ui<A>, grid: &mut Grid, term: &Terminal, ev: &Event) {
	let grabbed = term.screen().mouse_reporting() && !ev.mods.shift;
	if grabbed != grid.grabbed {
		grid.grabbed = grabbed;
		ui.toggle_class(grid.root, "grabbed", grabbed);
	}
}

/// Release: ends a selection drag (telling the host when it selected
/// text, which becomes the primary selection), opens the URL a plain click
/// pressed
/// ([`TermHost::plain_links`]) or clicks the marker it pressed (long
/// output folds or unfolds, or the host gets the whole output,
/// [`TermHost::grid_output`]), or reports the release of a button the
/// program saw pressed.
fn pointerup<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	if touchsel::lift(app, id, ev) {
		return;
	}
	let (selected, link, output) = {
		let Some(GridMut { ui, grid, mut term }) = app.grid(id) else {
			return;
		};
		let link = grid.link.take();
		let marker = grid.marker.take();
		let dragged = grid.press.take().is_some();
		let surface = std::mem::take(&mut grid.surface_press);
		// Surface text the press selected (a drag, or a finger's long press:
		// no tap).
		let surface_text = surface
			.then(|| stencil_ui::input::selection_text(ui))
			.filter(|t| !t.is_empty());
		let surface_selected = surface_text.is_some();
		let touch = grid.touch.take();
		let tap = touch.is_some_and(|t| !t.panned) && !surface_selected;
		grid.pointer = None;
		// A pan the finger flicked off coasts on.
		if let Some(t) = touch.filter(|t| t.panned)
			&& ev.time - t.last <= FLICK_REST_MS
			&& t.speed.abs() >= ui.host_config().tuning.fling_min
			&& !ui.reduced_motion
		{
			// Its steps are momentum: an end bounces it once.
			let mut lift = ev.clone();
			lift.momentum = ScrollPhase::Changed;
			grid.coast = Some(Coast { speed: t.speed, last: ui.now, lift });
		}
		// A tap clicks where it landed in a program tracking the mouse
		// (the finger's press went unreported: it might have panned).
		if tap
			&& let Some(term) = term.as_deref_mut()
			&& term.screen().mouse_reporting()
			&& let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y)
		{
			for action in [MouseAction::Press, MouseAction::Release] {
				let _ = term.mouse(&MouseEvent {
					action,
					button: Some(MouseButton::Left),
					mods: term_mods(grid.options.keyboard, ev.mods),
					col: at.1,
					row: at.0,
					x: px.0,
					y: px.1,
				});
			}
		}
		let drag_text = term
			.as_deref()
			.filter(|_| dragged)
			.and_then(|t| t.screen().selection_text())
			.filter(|t| !t.is_empty());
		let drag_selected = drag_text.is_some();
		let selected = drag_selected || surface_selected;
		// What a middle click pastes (Linux; other hosts drop it).
		if let Some(text) = drag_text.or(surface_text) {
			ui.set_primary_selection(text);
		}
		let link = link.filter(|_| !drag_selected && ev.button == PointerButton::Primary);
		// Released on the row it pressed, as a click.
		let marker = marker.filter(|&row| {
			!drag_selected
				&& ev.button == PointerButton::Primary
				&& term
					.as_deref()
					.and_then(|t| grid.cell_at(ui, t, ev.x, ev.y))
					.is_some_and(|(at, _)| at.0 == row)
		});
		let mut output = None;
		if let Some(row) = marker
			&& let Some(term) = term.as_deref_mut()
		{
			match term.screen_mut().click_marker(row) {
				Some(MarkerClick::Output(text)) => output = Some(text),
				Some(_) => grid.draw(ui, term),
				None => {},
			}
		}
		if let (Some(button), Some(term)) = (grid.held.take(), term)
			&& let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y)
		{
			let _ = term.mouse(&MouseEvent {
				action: MouseAction::Release,
				button: Some(button),
				mods:   term_mods(grid.options.keyboard, ev.mods),
				col:    at.1,
				row:    at.0,
				x:      px.0,
				y:      px.1,
			});
		}
		(selected, link, output)
	};
	if selected {
		app.grid_selected(id);
	}
	if let Some(link) = link {
		open_link(app, id, &link, ev.mods);
	}
	if let Some(text) = output {
		app.grid_output(id, text);
	}
}

/// Press on the scrollbar ([`overview::press`]): glides to a pressed mark's
/// tick, holds the thumb, or pages toward the press in the track. Never
/// reaches the grid (no selection, no focus change).
fn bar_down<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.prevent();
	ev.stop();
	if rail::down(app, id, ev) {
		return;
	}
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	let at = match overview::press(ui, grid.bar, ev) {
		Some(Hit::Mark(i)) => {
			if let Some(&Tick { key, index, .. }) = grid.tick_at.get(i) {
				grid.glide_to(ui, term, key, index, false);
			}
			return;
		},
		Some(Hit::Track(at)) => Some(at),
		Some(Hit::Thumb) => None,
		None => return,
	};
	grid.glide = None;
	grid.motion.clear();
	grid.show_bar(ui);
	// The rail measures in content px: a press above the thumb lies above
	// the scroll position.
	if let Some(at) = at {
		let page = i32::from(term.screen().rows().saturating_sub(1).max(1));
		grid.scroll_by(ui, term, if at < grid.scroll { page } else { -page });
	}
}

/// A move over the scrollbar: drags the held thumb to the line under it
/// ([`overview::drag`]), or follows the pointer over the ticks
/// ([`overview::hover`]: the one under it lengthens and names its mark).
fn bar_move<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.stop();
	if rail::moved(app, id, ev) {
		return;
	}
	let Some(GridMut { ui, grid, term }) = app.grid(id) else {
		return;
	};
	if !overview::held(ui, grid.bar) {
		overview::hover(ui, grid.bar, Some(ev.y));
		return;
	}
	let Some(term) = term else {
		return;
	};
	// The rail measures in content px: the thumb's offset is the scroll
	// position.
	let Some(Drag::Thumb(offset)) = overview::drag(ui, grid.bar, ev) else {
		return;
	};
	let back = grid.layout.max_scroll(grid.view_h) - offset;
	if grid.layout.segmented() || grid.pixels {
		let (s, _) = grid.layout.snap(offset);
		if (s - grid.scroll).abs() >= 0.5 {
			grid.scroll_to(ui, term, s);
		}
	} else {
		let screen = term.screen();
		let to = whole_rows((back / grid.layout.row_h - 0.5).max(0.0));
		let (to, from) = (i64::try_from(to), i64::try_from(screen.display_offset()));
		if let (Ok(to), Ok(from)) = (to, from)
			&& let Ok(delta) = i32::try_from(to - from)
			&& delta != 0
		{
			term.scroll(delta);
			grid.draw(ui, term);
		}
	}
	grid.show_bar(ui);
}

/// Release of the scrollbar ([`overview::release`]): a click on a tick
/// under the thumb glides to its mark; the bar fades after the usual pause.
fn bar_up<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.stop();
	if rail::up(app, id, ev) {
		return;
	}
	let Some(GridMut { ui, grid, term }) = app.grid(id) else {
		return;
	};
	if let Some(i) = overview::release(ui, grid.bar)
		&& let Some(term) = term
		&& let Some(&Tick { key, index, .. }) = grid.tick_at.get(i)
	{
		grid.glide_to(ui, term, key, index, false);
	}
	grid.show_bar(ui);
}

/// Follows a trackpad or finger scroll step of `delta` px (web convention)
/// on the cells' rubber band ([`scroll::Band`]); `past` when the scrollback
/// had nothing left that way. Stretches the band and schedules the spring
/// back, or springs it back when the fingers lift.
fn overscroll<A: TermHost>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	id: u64,
	ev: &Event,
	delta: f32,
	past: bool,
) {
	let restart = match grid.band.pull(delta, past, ev.phase, ev.momentum) {
		Pull::Keep => return,
		Pull::Release => {
			if let Some(timer) = grid.settle.take() {
				ui.cancel_timer(timer);
			}
			spring_back(ui, grid);
			return;
		},
		Pull::Stretch => true,
		Pull::Coast => grid.settle.is_none(),
	};
	ui.remove_class(grid.body, "settle");
	ui.style(grid.body)
		.set(P::Transform, TransformFn::translate_y(grid.band.over));
	if !restart {
		return;
	}
	if let Some(timer) = grid.settle.take() {
		ui.cancel_timer(timer);
	}
	grid.settle = Some(ui.after(SETTLE_MS, move |app: &mut A| {
		let Some(GridMut { ui, grid, .. }) = app.grid(id) else {
			return;
		};
		grid.settle = None;
		grid.band.release();
		spring_back(ui, grid);
	}));
}

/// Eases the cells back to rest (the band was just released).
fn spring_back<A: 'static>(ui: &mut Ui<A>, grid: &Grid) {
	ui.add_class(grid.body, "settle");
	ui.style(grid.body)
		.set(P::Transform, TransformFn::translate_y(0.0));
}

/// A frame's step of a flick's [`Coast`]: the travel its decaying speed
/// covers since the last one, scrolled as the finger would; it goes on while
/// faster than the document's fling stop speed and short of an end.
fn coast<A: TermHost>(ui: &mut Ui<A>, grid: &mut Grid, term: &mut Terminal) {
	let Some(mut c) = grid.coast.take() else {
		return;
	};
	#[expect(clippy::cast_possible_truncation, reason = "a frame's milliseconds")]
	let dt = (ui.now - c.last) as f32;
	// The frame the finger lifted in.
	if dt <= 0.0 {
		grid.coast = Some(c);
		return;
	}
	let _span = tracing::trace_span!("coast", dt).entered();
	c.last = ui.now;
	let tuning = &ui.host_config().tuning;
	let (rate, stop) = (tuning.fling_decay, tuning.fling_stop);
	// Exponential decay: the distance is the speed's integral over `dt`.
	let decay = rate.powf(dt);
	let travel = c.speed * (1.0 - decay) / -rate.ln();
	c.speed *= decay;
	let id = grid.id;
	scroll_by(ui, grid, term, id, &c.lift, travel, true);
	// At an end, the band takes the rest of the flick and springs back.
	if c.speed.abs() >= stop && grid.band.over == 0.0 {
		grid.coast = Some(c);
	}
}

/// Wheel: reported to a program tracking the mouse, else scrolls the
/// scrollback by pixels or whole lines, or sends arrow keys to a full-screen
/// program (alternate screen).
fn wheel<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	// The grid scrolls only vertically: mostly sideways travel stays with the
	// DOM, where a surface block's wide code fence or table scrolls itself.
	if ev.delta[0].abs() > ev.delta[1].abs() {
		return;
	}
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	// A covering surface (a settings page) and surface overlays (pickers)
	// scroll their own content, as does a scrollable box in the dock (the todo
	// popover): leave the wheel to the DOM.
	if ui.closest(ev.target, ".tv-cover,.tv-layer").is_some() || in_dock_scroller(ui, ev.target) {
		return;
	}
	ev.prevent();
	ev.stop();
	grid.coast = None;
	scroll_by(ui, grid, term, id, ev, ev.delta[1], ev.precise);
}

/// Whether `target` sits in a vertically scrollable box inside the dock; the
/// rest of the dock (the composer, status chips) scrolls the scrollback.
fn in_dock_scroller<A: 'static>(ui: &Ui<A>, target: NodeId) -> bool {
	ui.closest(target, ".tv-dock").is_some_and(|dock| {
		ui.inclusive_ancestors(target)
			.take_while(|&n| n != dock)
			.any(|n| ui.user_scrollable(n)[1])
	})
}

/// Scrolls by `dy` px of wheel travel (positive: toward the live screen) at
/// `ev`'s pointer, as [`wheel`] does; `precise` travel (a trackpad, a
/// finger) rubber-bands past the ends.
fn scroll_by<A: TermHost>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	term: &mut Terminal,
	id: u64,
	ev: &Event,
	dy: f32,
	precise: bool,
) {
	if wheel_scrollback(ui, grid, term, id, ev, dy, precise) {
		return;
	}
	let Some(m) = grid.metrics else {
		return;
	};
	grid.wheel += dy / m.h;
	let whole = grid.wheel.trunc();
	if whole == 0.0 {
		return;
	}
	grid.wheel -= whole;
	#[expect(clippy::cast_possible_truncation, reason = "a wheel event's line count")]
	let lines = whole as i32;
	let count = lines.abs().min(WHEEL_MAX);
	if term.screen().mouse_reporting() && !ev.mods.shift {
		if let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) {
			let button = if lines > 0 {
				MouseButton::WheelDown
			} else {
				MouseButton::WheelUp
			};
			for _ in 0..count {
				let _ = term.mouse(&MouseEvent {
					action: MouseAction::Press,
					button: Some(button),
					mods:   term_mods(grid.options.keyboard, ev.mods),
					col:    at.1,
					row:    at.0,
					x:      px.0,
					y:      px.1,
				});
			}
		}
		return;
	}
	// The alternate screen: full-screen programs scroll by arrow keys.
	let code = if lines > 0 {
		TermKey::Down
	} else {
		TermKey::Up
	};
	for _ in 0..count {
		send_key(term, code, Mods::EMPTY, None);
	}
	grid.draw(ui, term);
}

/// The scrollback's share of [`scroll_by`]: pixel scrolling with eased wheel
/// steps when enabled, otherwise whole rows; ⌥ multiplies wheel travel by
/// [`FAST_WHEEL`]. Pushing
/// past either end under a trackpad or finger rubber-bands the cells
/// (unless motion is reduced). Returns false for programs that take the
/// wheel themselves (mouse tracking, the alternate screen).
fn wheel_scrollback<A: TermHost>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	term: &mut Terminal,
	id: u64,
	ev: &Event,
	dy: f32,
	precise: bool,
) -> bool {
	let screen = term.screen();
	if (screen.mouse_reporting() && !ev.mods.shift) || screen.alt_screen() {
		grid.motion.clear();
		grid.glide = None;
		return false;
	}
	let Some(m) = grid.metrics else {
		return true;
	};
	let (offset, history) = (screen.display_offset(), screen.history_len());
	let max = grid.tail();
	// A finger's pan (a pointer move) always follows the finger.
	let travel = if ev.kind == EventKind::Wheel && ev.mods.alt {
		dy * FAST_WHEEL
	} else {
		dy
	};
	let smooth = grid.options.smooth_scroll && !ui.reduced_motion;
	if precise && dy != 0.0 {
		grid.motion.clear();
	}
	let position = if smooth {
		grid.motion.target(grid.scroll, max)
	} else {
		grid.scroll
	};
	let past = if grid.layout.segmented() || smooth {
		(dy < 0.0 && position <= 0.0) || (dy > 0.0 && position >= max)
	} else {
		(dy < 0.0 && offset >= history) || (dy > 0.0 && offset == 0)
	};
	if precise && scroll::bounces(ui) {
		overscroll(ui, grid, id, ev, dy, past);
	}
	if past {
		// Nothing to scroll that way: travel goes to the rubber band.
		grid.wheel = 0.0;
		if max > 0.0 {
			grid.show_bar(ui);
		}
		return true;
	}
	grid.glide = None;
	if smooth {
		grid.wheel = 0.0;
		if precise {
			grid.scroll_to(ui, term, grid.scroll + f64::from(travel));
		} else if travel != 0.0 {
			grid
				.motion
				.push(f64::from(travel), ui.now, grid.scroll, max);
			grid.wheel_end = travel > 0.0 && grid.motion.target(grid.scroll, max) >= max - 0.5;
			grid.show_bar(ui);
		}
		return true;
	}
	grid.motion.clear();
	if grid.layout.segmented() {
		// Surface blocks scroll by the pixel, grid rows whole: the snap's
		// remainder carries to the next event.
		let target = grid.scroll + f64::from(travel + grid.wheel * m.h);
		let (s, rest) = grid.layout.snap(target.clamp(0.0, max));
		grid.wheel = px(rest) / m.h;
		if (s - grid.scroll).abs() >= 0.5 {
			grid.scroll_to(ui, term, s);
		}
		return true;
	}
	grid.wheel += travel / m.h;
	let whole = grid.wheel.trunc();
	if whole != 0.0 {
		grid.wheel -= whole;
		#[expect(clippy::cast_possible_truncation, reason = "a wheel event's line count")]
		let lines = whole as i32;
		term.scroll(-lines);
		grid.draw(ui, term);
	}
	true
}

#[cfg(test)]
mod tests {
	use stencil_ui::Tag;

	use super::*;

	#[test]
	fn stylesheet_parses() {
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let (_, errors) = stencil_ui::css::parse_stylesheet(SHEET.css, SHEET.name);
		assert!(errors.is_empty(), "{errors:?}");
	}

	struct BarApp {
		ui: Ui<Self>,
	}

	impl HasUi for BarApp {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl TermHost for BarApp {
		fn grid(&mut self, _id: u64) -> Option<GridMut<'_, Self>> {
			panic!("scrollbar test does not dispatch grid input")
		}

		fn grid_menu(&mut self, _id: u64, _menu: GridMenu) {
			panic!("scrollbar test does not open menus")
		}

		fn open_url(&mut self, _id: u64, _url: &str, _mods: Modifiers) {
			panic!("scrollbar test does not open links")
		}
	}

	#[test]
	fn the_back_pill_names_the_live_turn_only_while_the_program_works() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		let key = SurfaceId::new(1).unwrap();
		grid.block(&mut ui, key);
		let mark = |top| Mark { top, reply: None, label: Rc::from("prompt") };
		grid.set_marks(key, vec![mark(0.0), mark(40.0)]);
		grid.set_live(&mut ui, true);
		assert!(ui.has_class(grid.root(), "live"));
		assert_eq!(ui.text_content(grid.turn), "turn 2");
		grid.set_live(&mut ui, false);
		assert!(!ui.has_class(grid.root(), "live"));
	}

	#[test]
	fn minimap_and_thumb_reset_when_overflow_ends_or_alt_screen_starts() {
		for alternate in [false, true] {
			<stencil_effects::Effects as stencil_ui::Plugin>::register();
			<stencil_kit::Kit as stencil_ui::Plugin>::register();
			let mut ui = Ui::<BarApp>::new();
			ui.add_compiled(&SHEET);
			ui.set_viewport(800.0, 600.0, 1.0);
			let body = ui.body();
			let mut grid = Grid::mount(&mut ui, body, 1);
			ui.set_style(grid.root(), "width:800px;height:600px");
			let mut screen = stencil_term::Screen::new(80, 24);
			let key = SurfaceId::new(1).unwrap();
			grid.block(&mut ui, key);
			grid.set_marks(key, vec![Mark { top: 20.0, reply: None, label: Rc::from("prompt") }]);
			grid.anchors.push((0, key));
			grid.layout = Layout::new(20.0, 0, 24, &[Span { row: 0, h: 1200.0 }], &[]);
			grid.view_h = 600.0;
			ui.update(0.0);
			grid.show_bar(&mut ui);
			grid.sync_bar(&mut ui, &screen, None);
			let geometry = |ui: &mut Ui<BarApp>, grid: &Grid| {
				overview::geometry(ui, grid.bar).expect("the bar is a rail")
			};
			let shown = geometry(&mut ui, &grid);
			assert_eq!(grid.tick_at.len(), 1);
			assert_eq!(shown.marks.len(), 1);
			assert!(shown.thumb.is_some());
			if alternate {
				screen.feed(b"\x1b[?1049h");
			} else {
				grid.layout = Layout::new(20.0, 0, 24, &[], &[]);
			}
			grid.sync_bar(&mut ui, &screen, None);
			assert!(grid.tick_at.is_empty());
			assert_eq!(geometry(&mut ui, &grid), overview::Geometry::default());
			assert_eq!(grid.bar_until, 0.0);
			assert!(!ui.has_class(grid.bar, "has"));
			assert!(!ui.has_class(grid.bar, "marked"));
			assert!(!ui.has_class(grid.bar, "on"));
			ui.flush();
			assert_eq!(
				ui.node(grid.bar).style().computed.keyword(P::Visibility),
				Some(stencil_ui::css::Keyword::Hidden)
			);
			// Returning to overflow rebuilds live marks and thumb geometry.
			if alternate {
				screen.feed(b"\x1b[?1049l");
			}
			grid.layout = Layout::new(20.0, 0, 24, &[Span { row: 0, h: 1200.0 }], &[]);
			grid.sync_bar(&mut ui, &screen, None);
			assert_eq!(grid.tick_at.len(), 1);
			assert_eq!(geometry(&mut ui, &grid), shown);
		}
	}

	/// A program served nowhere: the test hands the terminal its output.
	struct Silent;

	impl stencil_term::Link for Silent {
		fn write(&mut self, _bytes: &[u8]) {}

		fn resize(&mut self, _cols: u16, _rows: u16, _width: u16, _height: u16) {}

		fn paste(&mut self, _text: &str, _flavors: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	#[test]
	fn a_bar_stays_live_through_its_command_and_the_next_prompt_supersedes_it_in_one_draw() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		// A shell's prompt: the bar first, then the marks around two blank
		// columns.
		let prompt = |bar: &str| format!("\x1b_npp;p;{bar}\x1b\\\x1b]133;A\x07  \x1b]133;B\x07");
		let native = |dir: &str| {
			format!(r#"{{"v":1,"left":[{{"k":"dir","t":[{{"t":"{dir}","s":"anchor"}}]}}]}}"#)
		};
		// A transient p10k bar: styled, its prompt `❯ `.
		let transient = r#"{"v":1,"ephemeral":true,"styled":{"left":["three"],"input":"❯ "}}"#;
		// Each shown native bar's directory and whether it is drawn past.
		let shown = |ui: &mut Ui<BarApp>, grid: &mut Grid, term: &mut Terminal| {
			term.pump();
			grid.draw(ui, term);
			ui.update(0.0);
			let mut bars: Vec<(String, bool)> = ui
				.query_all(".tv-pb:not(.gone)")
				.expect("selector")
				.into_iter()
				.map(|el| (ui.text_content(el), ui.has_class(el, "past")))
				.collect();
			bars.sort();
			bars
		};
		let at = |dir: &str, past: bool| (dir.to_owned(), past);
		inbox.push(prompt(&native("one")).as_bytes());
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [at("one", false)]);
		// Enter: the command runs and prints under the bar, which looks the same.
		inbox.push(b"ls\r\n\x1b]133;C\x07out\r\n");
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [at("one", false)]);
		// The next prompt: the earlier bar turns past in the same draw.
		inbox.push(b"\x1b]133;D;0\x07");
		inbox.push(prompt(&native("two")).as_bytes());
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [at("one", true), at("two", false)]);
		// A transient bar collapses when superseded: no gap, its prompt kept.
		inbox.push(format!("pwd\r\n\x1b]133;C\x07/\r\n{}", prompt(transient)).as_bytes());
		shown(&mut ui, &mut grid, &mut term);
		let row = term.screen().cursor().expect("a cursor").0;
		let gap = grid.layout.gap(i64::from(row));
		inbox.push(format!("pwd\r\n\x1b]133;C\x07/\r\n{}", prompt(&native("four"))).as_bytes());
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [
			at("four", false),
			at("one", true),
			at("two", true)
		]);
		assert!(gap > 0.0, "the live transient bar had a gap");
		assert_eq!(grid.layout.gap(i64::from(row)), 0.0, "the collapsed one has none");
		let cells = ui.painted::<Cells>(grid.rows_el).expect("the cells");
		let runs = cells.frame.rows[usize::from(row)]
			.runs
			.as_deref()
			.expect("drawn");
		let text: String = runs.iter().map(|r| r.text.as_str()).collect();
		assert!(text.starts_with("❯ pwd"), "{text:?}");
		drop(cells);
		// Enter on the empty prompt: the draw after the shell's newline shows
		// the next prompt's bar on the new row already, and the bar above it
		// past; the real prompt then only refreshes it (no frame without a
		// live bar, no shift).
		term.write(b"\r");
		inbox.push(b"\r\n");
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [
			at("four", false),
			at("four", true),
			at("one", true),
			at("two", true)
		]);
		let row = term.screen().cursor().expect("a cursor").0;
		let gap = grid.layout.gap(i64::from(row));
		assert!(gap > 0.0, "the predicted bar has its gap");
		// The caret is where the next prompt's input starts already, not at
		// the row's start where the shell's newline left the cursor.
		let caret = |grid: &Grid| grid.caret.as_ref().and_then(|c| c.at);
		assert_eq!(caret(&grid), Some((row, 2)));
		inbox.push(prompt(&native("four")).as_bytes());
		assert_eq!(shown(&mut ui, &mut grid, &mut term), [
			at("four", false),
			at("four", true),
			at("one", true),
			at("two", true)
		]);
		assert_eq!(term.screen().cursor().expect("a cursor").0, row);
		assert_eq!(grid.layout.gap(i64::from(row)), gap, "nothing moved");
		assert_eq!(caret(&grid), Some((row, 2)), "the caret didn't move");
	}

	#[test]
	fn a_shaped_bar_draws_its_blocks_as_shapes_without_powerline_glyphs() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		let bar = r#"{"v":1,"shaped":{"input":"❯ ","left":[{"bg":"236","text":"\u001b[38;5;31m ~/w "},{"bg":"236","text":" main "}],"right":[{"bg":"1","text":" ✘ "}]}}"#;
		inbox.push(format!("\x1b_npp;p;{bar}\x1b\\\x1b]133;A\x07  \x1b]133;B\x07").as_bytes());
		term.pump();
		grid.draw(&mut ui, &mut term);
		ui.update(0.0);
		assert!(
			ui.query_all(".tv-pb:not(.gone)")
				.expect("selector")
				.is_empty(),
			"no chips"
		);
		let cells = ui.painted::<Cells>(grid.rows_el).expect("the cells");
		let row = cells
			.frame
			.rows
			.iter()
			.find(|row| !row.plates().strips.is_empty())
			.expect("a row with the bar's blocks");
		assert_eq!(row.plates().strips.len(), 2, "both sides");
		let runs = row.runs.as_deref().expect("drawn");
		let text: String = runs.iter().map(|r| r.text.as_str()).collect();
		assert!(text.contains("~/w") && text.contains("main") && text.contains('✘'), "{text:?}");
		assert!(
			!text.chars().any(|c| ('\u{e0a0}'..='\u{e0d7}').contains(&c)),
			"no powerline glyphs: {text:?}"
		);
		let dir = runs
			.iter()
			.find(|r| r.text.contains('~'))
			.expect("the directory");
		let indexed = stencil_term::Color::Indexed;
		assert_eq!((dir.pen.fg, dir.pen.bg), (indexed(31), indexed(236)));
		// A payload without a shape of its own draws Rounded.
		assert_eq!(row.plates().form, stencil_term::PromptShape::Rounded.form());
	}

	#[test]
	fn prompt_jumps_move_a_smooth_view_to_the_marks_and_hold_there() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.set_options(&mut ui, Options { smooth_scroll: true, ..Options::default() });
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		// Tern's native prompt: a bar above each prompt, so the view lays
		// its rows out in segments around the bars' gaps.
		let bar = r#"{"v":1,"left":[{"k":"dir","t":[{"t":"~","s":"anchor"}]}]}"#;
		let prompt = format!("\x1b_npp;p;{bar}\x1b\\\x1b]133;A\x07$ \x1b]133;B\x07");
		for n in 0..3 {
			inbox.push(format!("{prompt}cmd{n}\r\n\x1b]133;C\x07").as_bytes());
			for i in 0..30 {
				inbox.push(format!("out{n}-{i}\r\n").as_bytes());
			}
			inbox.push(b"\x1b]133;D;0\x07");
		}
		inbox.push(prompt.as_bytes());
		let frame = |ui: &mut Ui<BarApp>, grid: &mut Grid, term: &mut Terminal| {
			term.pump();
			grid.draw(ui, term);
			ui.update(0.0);
			grid.draw(ui, term);
		};
		frame(&mut ui, &mut grid, &mut term);
		assert!(grid.pixels, "a smooth view");
		assert!(grid.layout.segmented(), "laid out around the bars");
		let top = |term: &Terminal| -> String {
			term
				.screen()
				.runs(0)
				.into_iter()
				.map(|run| run.text)
				.collect()
		};
		assert_eq!(term.screen().display_offset(), 0);
		let jumps = [(-1, "$ cmd2"), (-1, "$ cmd1"), (-1, "$ cmd0"), (1, "$ cmd1"), (-1, "$ cmd0")];
		for (delta, want) in jumps {
			assert!(grid.scroll_to_prompt(&mut ui, &mut term, delta));
			// The next frames keep the view on the prompt.
			frame(&mut ui, &mut grid, &mut term);
			frame(&mut ui, &mut grid, &mut term);
			assert_eq!(top(&term), want, "after {delta}");
		}
		assert!(!grid.scroll_to_prompt(&mut ui, &mut term, -1), "no prompt above the first");
	}

	/// A flick moves the view on every frame, by that frame's own time. A
	/// display refreshes a hair faster than a 120 Hz timer comes due (a
	/// phone's every 8.327 ms), which left a timer-stepped coast still on
	/// every other frame.
	#[test]
	fn a_flick_coasts_on_every_frame_of_a_display_a_hair_faster_than_120_hz() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.set_options(&mut ui, Options { smooth_scroll: true, ..Options::default() });
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		for i in 0..200 {
			inbox.push(format!("line {i}\r\n").as_bytes());
		}
		term.pump();
		grid.draw(&mut ui, &mut term);
		ui.update(0.0);
		grid.draw(&mut ui, &mut term);
		let mut lift = Event::new(EventKind::PointerUp, grid.root);
		lift.momentum = ScrollPhase::Changed;
		// Toward the history, as a finger flicking down throws it.
		grid.coast = Some(Coast { speed: -2.0, last: ui.now, lift });
		let (mut at, mut now) = (grid.scroll, ui.now);
		for frame in 0..24 {
			now += 8.327;
			ui.set_time(now);
			assert!(grid.tick(&mut ui, Some(&mut term), true), "frame {frame}: it asks for the next");
			assert!(grid.scroll < at, "frame {frame} moved the view: {} from {at}", grid.scroll);
			at = grid.scroll;
		}
	}

	#[test]
	fn typing_into_a_field_in_the_content_keeps_the_view_where_it_is() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.set_options(&mut ui, Options { smooth_scroll: true, ..Options::default() });
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		let bar = r#"{"v":1,"left":[{"k":"dir","t":[{"t":"~","s":"anchor"}]}]}"#;
		let prompt = format!("\x1b_npp;p;{bar}\x1b\\\x1b]133;A\x07$ \x1b]133;B\x07");
		for n in 0..3 {
			inbox.push(format!("{prompt}cmd{n}\r\n\x1b]133;C\x07").as_bytes());
			for i in 0..30 {
				inbox.push(format!("out{n}-{i}\r\n").as_bytes());
			}
			inbox.push(b"\x1b]133;D;0\x07");
		}
		inbox.push(prompt.as_bytes());
		let frame = |ui: &mut Ui<BarApp>, grid: &mut Grid, term: &mut Terminal| {
			term.pump();
			grid.draw(ui, term);
			ui.update(0.0);
			grid.draw(ui, term);
		};
		frame(&mut ui, &mut grid, &mut term);
		assert!(grid.layout.segmented(), "laid out around the bars");
		assert!(grid.scroll_to_prompt(&mut ui, &mut term, -1));
		frame(&mut ui, &mut grid, &mut term);
		frame(&mut ui, &mut grid, &mut term);
		let back = term.screen().display_offset();
		assert!(back > 0, "scrolled back");
		// A focused surface editor outside the dock has the keys (a field
		// in a block): what is typed into it leaves the view where it is.
		let field = grid.root();
		grid.set_caret(&mut ui, Some(field));
		grid.type_bytes(&mut ui, &mut term, b"1");
		frame(&mut ui, &mut grid, &mut term);
		frame(&mut ui, &mut grid, &mut term);
		assert_eq!(term.screen().display_offset(), back, "the view stayed");
		// At the terminal cursor typing follows the live end.
		grid.set_caret(&mut ui, None);
		grid.type_bytes(&mut ui, &mut term, b"2");
		frame(&mut ui, &mut grid, &mut term);
		assert_eq!(term.screen().display_offset(), 0, "back at the live end");
	}

	/// The composer's caret glides as a stand-in over the dock, unless the
	/// host draws it (its editor `.hosted`, `UIKit`'s caret on iPhone and iPad):
	/// Tern then shows no caret of its own beside the host's.
	#[test]
	fn a_hosted_composer_caret_glides_no_stand_in() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		let composer = CursorStyle { glide_ms: 150, ..CursorStyle::PLAIN };
		grid.set_options(&mut ui, Options { composer, ..Options::default() });
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let editor = ui.create(Tag::Div);
		ui.add_class(editor, "sf-editor");
		ui.append(grid.dock(), editor);
		let caret = ui.create(Tag::Span);
		ui.add_class(caret, "sf-caret");
		ui.append(editor, caret);
		grid.focus(&mut ui);
		let mut now = 0.0;
		// The caret moves 40 px along its line: whether Tern glides a stand-in.
		let mut glides = |ui: &mut Ui<BarApp>, grid: &mut Grid, hosted: bool| {
			ui.toggle_class(editor, "hosted", hosted);
			for left in [0, 40] {
				now += 100.0;
				ui.set_style(
					caret,
					format!("display:inline-block;width:2px;height:17px;margin-left:{left}px"),
				);
				ui.update(now);
				grid.set_caret(ui, Some(caret));
				grid.tick(ui, None, true);
			}
			ui.has_class(caret, "tv-gliding")
		};
		assert!(glides(&mut ui, &mut grid, false), "Tern's caret glides");
		assert!(!glides(&mut ui, &mut grid, true), "the host's caret stands alone");
	}

	/// The field corrects words at the composer's caret only, and not at all
	/// with autocorrect off, which applies at once to the caret it is at.
	#[test]
	fn the_composer_spellchecks_unless_autocorrect_is_off() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let caret = ui.create(Tag::Span);
		ui.append(grid.dock(), caret);
		let input = grid.input();
		assert!(!ui.spellchecks(input), "the cells take commands");
		grid.set_caret(&mut ui, Some(caret));
		assert!(ui.spellchecks(input), "the composer takes prose");
		grid.set_options(&mut ui, Options { autocorrect: false, ..Options::default() });
		assert!(!ui.spellchecks(input), "turned off where the caret is");
		grid.set_caret(&mut ui, None);
		grid.set_caret(&mut ui, Some(caret));
		assert!(!ui.spellchecks(input), "and stays off at the composer");
		grid.set_options(&mut ui, Options::default());
		assert!(ui.spellchecks(input), "back on at once");
		grid.set_caret(&mut ui, None);
		assert!(!ui.spellchecks(input), "off at the cells");
	}

	#[test]
	fn the_input_field_follows_the_cursor() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		inbox.push(b"$ ");
		ui.update(0.0);
		grid.focus(&mut ui);
		term.pump();
		grid.draw(&mut ui, &mut term);
		let before = ui.rect(grid.input);
		inbox.push(b"ls");
		term.pump();
		grid.draw(&mut ui, &mut term);
		let after = ui.rect(grid.input);
		assert_eq!([after.x - before.x, after.y - before.y], [16.0, 0.0], "two cells right");
		// Drawn again where it is, the field is left alone.
		let generation = ui.generation();
		grid.place_input(&mut ui);
		assert_eq!(ui.generation(), generation, "nothing marked");
	}

	#[test]
	fn the_cursor_stops_blinking_once_idle_until_typing_or_focus() {
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		ui.set_style(grid.root(), "width:800px;height:600px");
		grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		inbox.push(b"$ ");
		ui.update(0.0);
		grid.focus(&mut ui);
		term.pump();
		grid.draw(&mut ui, &mut term);
		let tick = |ui: &mut Ui<BarApp>, grid: &mut Grid, term: &mut Terminal, now: f64, window| {
			ui.update(now);
			grid.tick(ui, Some(term), window);
		};
		// The first focused tick restarts the blink (focus gained): at 0, as the
		// focus did.
		tick(&mut ui, &mut grid, &mut term, 0.0, true);
		tick(&mut ui, &mut grid, &mut term, BLINK_MS + 10.0, true);
		assert!(ui.has_class(grid.cursor, "off"), "it blinks");
		let past = 21.0 * BLINK_MS + 10.0; // an odd phase starting past the timeout
		tick(&mut ui, &mut grid, &mut term, past, true);
		assert!(!ui.has_class(grid.cursor, "off"), "idle, it holds on");
		assert!(ui.has_class(grid.root, "caret-idle"));
		assert!(
			ui.next_timer_due()
				.is_none_or(|due| due >= past + 2.0 * BLINK_MS),
			"and wakes nothing"
		);
		grid.type_bytes(&mut ui, &mut term, b"x");
		assert!(!ui.has_class(grid.root, "caret-idle"), "typing wakes it");
		tick(&mut ui, &mut grid, &mut term, past + BLINK_MS + 10.0, true);
		assert!(ui.has_class(grid.cursor, "off"), "and it blinks again");
		// Away from the window past the timeout, then back: it blinks from the
		// refocus.
		tick(&mut ui, &mut grid, &mut term, past + 2.0 * BLINK_MS, false);
		let back = past + 30_000.0;
		tick(&mut ui, &mut grid, &mut term, back, true);
		tick(&mut ui, &mut grid, &mut term, back + BLINK_MS + 10.0, true);
		assert!(ui.has_class(grid.cursor, "off"), "the window back, it blinks again");
	}

	#[test]
	fn pointer_option_picks_the_cells_cursor_and_links_keep_the_hand() {
		use stencil_ui::css::Keyword;
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		let cursor = |ui: &mut Ui<BarApp>, grid: &Grid| {
			ui.flush();
			let of = |n: NodeId| ui.node(n).style().computed.keyword(P::Cursor);
			let (root, rows) = (of(grid.root), of(grid.rows_el));
			assert_eq!(root, rows, "the cells take the grid's pointer");
			root
		};
		assert_eq!(cursor(&mut ui, &grid), Some(Keyword::Text), "the I-beam by default");
		let arrow = Options { pointer: Pointer::Arrow, ..Options::default() };
		grid.set_options(&mut ui, arrow);
		assert_eq!(cursor(&mut ui, &grid), Some(Keyword::Default), "the arrow on a mounted grid");
		ui.toggle_class(grid.root, "url", true);
		assert_eq!(cursor(&mut ui, &grid), Some(Keyword::Pointer), "a link shows the hand");
		ui.toggle_class(grid.root, "url", false);
		grid.set_options(&mut ui, Options::default());
		assert_eq!(cursor(&mut ui, &grid), Some(Keyword::Text), "back to the I-beam");
	}

	#[test]
	fn mouse_tracking_shows_the_arrow_until_shift_bypasses_it() {
		use stencil_ui::css::Keyword;
		<stencil_effects::Effects as stencil_ui::Plugin>::register();
		<stencil_kit::Kit as stencil_ui::Plugin>::register();
		let mut ui = Ui::<BarApp>::new();
		ui.add_compiled(&SHEET);
		ui.set_viewport(800.0, 600.0, 1.0);
		let body = ui.body();
		let mut grid = Grid::mount(&mut ui, body, 1);
		let inbox = stencil_term::Inbox::new();
		let mut term = Terminal::remote(stencil_term::Screen::new(80, 24), Box::new(Silent), &inbox);
		let mut cursor = |grid: &mut Grid, term: &Terminal, shift: bool| {
			let mut ev = Event::new(EventKind::PointerMove, grid.root);
			ev.mods.shift = shift;
			grab_hover(&mut ui, grid, term, &ev);
			ui.flush();
			ui.node(grid.rows_el).style().computed.keyword(P::Cursor)
		};
		assert_eq!(cursor(&mut grid, &term, false), Some(Keyword::Text), "no tracking: I-beam");
		for mode in ["1000", "1002", "1003"] {
			inbox.push(format!("\x1b[?{mode}h").as_bytes());
			term.pump();
			assert_eq!(cursor(&mut grid, &term, false), Some(Keyword::Default), "{mode}: arrow");
			assert_eq!(cursor(&mut grid, &term, true), Some(Keyword::Text), "{mode}: ⇧ selects");
			inbox.push(format!("\x1b[?{mode}l").as_bytes());
			term.pump();
			assert_eq!(cursor(&mut grid, &term, false), Some(Keyword::Text), "{mode} off: I-beam");
		}
	}

	#[test]
	fn dock_wheel_goes_to_a_scrollable_popover_only() {
		use stencil_ui::Tag;
		let mut ui = Ui::<()>::new();
		let css =
			".pop{height:50px;overflow-y:auto}.i{height:100px}.short{height:200px;overflow-y:auto}";
		assert!(ui.add_sheet("t.css", css).is_empty());
		let body = ui.body();
		let dock = ui.create(Tag::Div);
		ui.add_class(dock, "tv-dock");
		ui.append(body, dock);
		let add = |ui: &mut Ui<()>, parent: NodeId, class: &str| {
			let n = ui.create(Tag::Div);
			ui.add_class(n, class);
			ui.append(parent, n);
			n
		};
		let pop = add(&mut ui, dock, "pop");
		let item = add(&mut ui, pop, "i");
		let chip = add(&mut ui, dock, "chip");
		// Scrollable, but with nothing to scroll: the wheel stays the terminal's.
		let short = add(&mut ui, dock, "short");
		let line = add(&mut ui, short, "i");
		let outside = add(&mut ui, body, "i");
		ui.update(0.0);
		assert!(in_dock_scroller(&ui, item));
		assert!(!in_dock_scroller(&ui, chip));
		assert!(!in_dock_scroller(&ui, line));
		assert!(!in_dock_scroller(&ui, outside));
	}

	#[test]
	fn grid_size_fits_whole_cells_inside_the_padding() {
		let m = Metrics { font: 12, w: 7.5, h: 17.0, advance: 7.5 };
		let pad = (14.0, 8.0);
		let (w, h) = (2.0f32.mul_add(pad.0, 7.5 * 80.0 + 3.0), 2.0f32.mul_add(pad.1, 17.0 * 24.0));
		assert_eq!(grid_size(w, h, m, pad), Some((80, 24)));
		assert_eq!(grid_size(0.0, h, m, pad), None);
		assert_eq!(grid_size(10.0, 10.0, m, pad), Some((2, 1)));
		// Less padding fits more.
		assert_eq!(grid_size(w, h, m, (10.0, 4.0)), Some((81, 24)));
	}

	#[test]
	fn committed_words_are_typed_and_only_line_breaks_paste() {
		// An input method's word, CJK text or a dictated sentence is typing,
		// in order with the keys after it.
		assert!(!commits_as_paste("this"));
		assert!(!commits_as_paste("你好"));
		assert!(!commits_as_paste("hello there, world"));
		assert!(!commits_as_paste("\n"), "one key is typed as it is");
		assert!(commits_as_paste("ls\nrm -rf x"));
		assert!(commits_as_paste("a\tb"));
	}

	/// A pane read inside a flow surface's block: the block's view lays out
	/// a column of children (`heights`, as styled), a keyed list as a
	/// transcript's view mounts its blocks.
	struct Reader {
		ui:       Ui<BarApp>,
		grid:     Grid,
		term:     Terminal,
		key:      SurfaceId,
		column:   NodeId,
		children: Vec<NodeId>,
		heights:  Vec<f32>,
	}

	impl Reader {
		/// Twenty 100 px children, read from 1000 px down the block: the
		/// top of child 10, as the user scrolled there.
		fn new() -> Self {
			<stencil_effects::Effects as stencil_ui::Plugin>::register();
			<stencil_kit::Kit as stencil_ui::Plugin>::register();
			let mut ui = Ui::<BarApp>::new();
			ui.add_compiled(&SHEET);
			ui.set_viewport(800.0, 600.0, 1.0);
			let body = ui.body();
			let mut grid = Grid::mount(&mut ui, body, 1);
			ui.set_style(grid.root(), "width:800px;height:600px");
			grid.adopt_cell(&mut ui, Cell(Metrics { font: 13, w: 8.0, h: 17.0, advance: 8.0 }));
			let config = stencil_term::Config { surfaces: true, ..stencil_term::Config::default() };
			let mut screen = stencil_term::Screen::with_config(80, 24, config);
			screen.feed(b"$ tool\r\n\x1b_tsp;o;{\"id\":\"s1\",\"mode\":\"flow\"}\x1b\\");
			let anchors = screen.anchors();
			assert_eq!(anchors.len(), 1, "the surface's anchor row");
			let key = anchors[0].1;
			let term = Terminal::remote(screen, Box::new(Silent), &stencil_term::Inbox::new());
			let block = grid.block(&mut ui, key);
			let column = ui.create(stencil_ui::Tag::Div);
			ui.set_style(column, "display:flex;flex-direction:column");
			ui.append(block, column);
			let children = (0..20)
				.map(|_| {
					let el = ui.create(stencil_ui::Tag::Div);
					ui.append(column, el);
					el
				})
				.collect();
			ui.sync_items(column, (0..20).map(|k| (k, 0)), |_, _| 100.0);
			let mut reader = Self { ui, grid, term, key, column, children, heights: Vec::new() };
			reader.style(|_| 100.0);
			reader.mount();
			reader.settle();
			assert!(reader.grid.pos.follow, "a surface first shown follows its end");
			let to = reader.grid.block_y(key).expect("the block laid out") + 1000.0;
			reader.grid.scroll_to(&mut reader.ui, &mut reader.term, to);
			reader.settle();
			assert!(!reader.grid.pos.follow);
			assert_eq!(reader.read(), 1000.0);
			assert_eq!(reader.held(), 1000.0);
			reader
		}

		/// Styles child `i` `h(i)` px tall.
		fn style(&mut self, h: impl Fn(usize) -> f32) {
			self.heights = (0..self.children.len()).map(h).collect();
			for (&el, px) in self.children.iter().zip(&self.heights) {
				self.ui.set_style(el, format!("height:{px}px;flex:none"));
			}
		}

		/// Reports every child mounted, as the view does after a sync.
		fn mount(&mut self) {
			self.ui.set_mounted_items(self.column, 0, &self.children);
		}

		/// Draws until the grid is laid out on the layout as it is now, as a
		/// host's frame pass does.
		fn settle(&mut self) {
			for _ in 0..4 {
				self.grid.draw(&mut self.ui, &mut self.term);
				if self.grid.laid_out(&mut self.ui) {
					return;
				}
			}
			panic!("the grid never laid out");
		}

		/// How far down the block the view's top is (px).
		fn read(&self) -> f32 {
			self.grid.block_view(self.key).expect("the block shown").0
		}

		/// The line the reading position is held on, in the block (px).
		fn held(&self) -> f32 {
			let hold = self.grid.spot.expect("held in the block");
			self.ui.scroll_anchor(hold.el).expect("the engine holds it")
		}
	}

	#[test]
	fn a_block_shrinking_for_a_moment_clamps_the_view_and_gives_back_the_content_read() {
		let mut r = Reader::new();
		// The children below the one read collapse: the content ends above
		// where the view was read.
		r.style(|i| if i > 10 { 10.0 } else { 100.0 });
		r.settle();
		let max = r.grid.layout.max_scroll(r.grid.view_h);
		assert_eq!(r.grid.scroll, max, "clamped to the content's end");
		assert!(r.read() < 1000.0);
		assert!(!r.grid.pos.follow, "a clamp is no reason to follow the end");
		assert_eq!(r.held(), 1000.0, "the hold stays on what was read");
		r.settle();
		assert_eq!(r.held(), 1000.0);
		assert!(!r.grid.pos.follow);
		// The children grow back: on the content read, not at the end the
		// view was clamped to.
		r.style(|_| 100.0);
		r.settle();
		assert_eq!(r.read(), 1000.0);
		assert!(!r.grid.pos.follow);
		assert_eq!(r.held(), 1000.0);
	}

	#[test]
	fn the_reading_position_holds_through_content_settling_and_children_remounting() {
		let mut r = Reader::new();
		// A child above settles taller: the view stays on child 10.
		r.style(|i| if i == 5 { 300.0 } else { 100.0 });
		for _ in 0..3 {
			r.settle();
			assert_eq!(r.read(), 1200.0, "on child 10, moved down with it");
		}
		// The view remounts child 10 (a new element) while child 4 settles
		// shorter: still on child 10.
		let read = r.children[10];
		let remounted = r.ui.create(stencil_ui::Tag::Div);
		r.ui
			.insert_before(r.column, remounted, Some(r.children[11]));
		r.ui.remove(read);
		r.children[10] = remounted;
		r.style(|i| match i {
			4 => 50.0,
			5 => 300.0,
			_ => 100.0,
		});
		r.mount();
		r.settle();
		assert_eq!(r.read(), 1150.0);
		assert!(!r.grid.pos.follow);
	}

	#[test]
	fn another_document_in_the_block_starts_at_its_end() {
		let mut r = Reader::new();
		// The view shows another list in its place: every child it held
		// went.
		r.ui
			.sync_items(r.column, (100..120).map(|k| (k, 0)), |_, _| 100.0);
		for el in std::mem::take(&mut r.children) {
			r.ui.remove(el);
		}
		r.children = (0..20)
			.map(|_| {
				let el = r.ui.create(stencil_ui::Tag::Div);
				r.ui.append(r.column, el);
				el
			})
			.collect();
		r.style(|_| 100.0);
		r.mount();
		r.settle();
		assert!(r.grid.pos.follow, "tail-locked, as a document first shown");
	}
}
