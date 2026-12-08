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
//! key's chords stay with the app. Input the host holds back from a program
//! not ready for it ([`TermHost::grid_holds`]) waits in the grid with what
//! is typed after it, its text drawn at the cursor as a composition is,
//! until [`release_ready`] or [`release_held`] sends it in order. The mouse
//! selects (drag, double-click word, triple-click line, shift-click extends)
//! unless the program tracks the mouse (then presses, drags and the wheel are
//! reported to it; shift forces a local selection). A finished selection
//! becomes the primary selection, which a middle click pastes, on surface
//! content too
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
//! successive frames. Off, deltas add up to whole rows. A wheel with ⌥
//! held scrolls five times as far; the ends rubber-band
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
//! `--tv-sel-a`/`--tv-sel-b` tint the selection with a vertical gradient
//! between them ([`contrast::selection_tint`]) instead of the flat `--tv-sel`.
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
mod copy;
mod cursor;
mod dock;
mod draw;
mod fit;
mod i18n;
mod images;
mod inline;
mod keys;
mod layout;
mod look;
pub mod mini;
mod paint;
pub mod pathlink;
mod pointer;
mod powerline;
pub mod predict;
mod prompt;
mod rail;
mod scrolling;
mod segments;
mod shape;
mod surfaces;
mod touchsel;
mod track;
mod typing;
mod wheel;

use std::{collections::VecDeque, rc::Rc};

use stencil_icons::Icon;
use stencil_kit::{
	caret::{self, CaretShape, CursorStyle},
	cell::CellAdjust,
	rail::{self as overview, Drag, Hit},
	scroll::{self, AUTO_MS, Pull, SETTLE_MS},
	scrollbar,
};
use stencil_math::{Size, Vec2};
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
	surfaces::Cover,
	track::bar_down,
	typing::{keydown, release_held, release_ready},
};
use self::{
	compose::Composition,
	keys::{Press, page_scrollback, press, send_key, term_mods},
	look::cell_text,
	paint::{Face, Frame, Row, Source},
	pointer::{pointerdown, pointermove, pointerup},
	segments::{Layout, Pos, Span},
	track::{bar_move, bar_up},
	typing::input,
	wheel::wheel,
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
/// The width the "Copied" chip is given room for (px): a selection whose
/// row ends closer to the right edge puts it above the selection.
const CHIP_ROOM: f32 = 84.0;
/// The "Copied" chip's height (px, `.tv-copied`).
const CHIP_H: f32 = 22.0;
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
	cols:   u16,
	rows:   u16,
	cell:   CellSize,
	/// Whether the program hears of it now: a shell at its prompt waits for
	/// the size to hold ([`PROMPT_HOLD_MS`]).
	tell:   bool,
	settle: bool,
}

impl Resize {
	/// Resizes `term`, rewrapping its screen.
	pub fn apply(self, term: &mut Terminal) {
		if self.settle {
			term.settle_reflow();
			if self.tell || term.size_untold() {
				term.resize_pixels(self.cols, self.rows, self.cell);
			}
		} else {
			term.resize_interactive(self.cols, self.rows, self.cell, self.tell);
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

	/// Whether grid `id`'s program is not ready for `input` yet (Tern: an
	/// agent still starting, which takes keys only once it draws and a Return
	/// only once its composer submits). The grid keeps it, and whatever is
	/// typed after it, in typing order, its text drawn at the cursor; never a
	/// paste or a key that signals. The host sends what it lets go with
	/// [`release_ready`], which asks again of each, and everything with
	/// [`release_held`] ahead of input it sends the program itself.
	fn grid_holds(&mut self, _id: u64, _input: Sending<'_>) -> bool {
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
	/// Inset of the cells from the element's left/right (x) and top/bottom
	/// (y) edges (px).
	pub padding:        Vec2,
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
	/// Scrolls by pixels and eases discrete wheel steps (on by default).
	/// Precise trackpad and touch input follows the pointer.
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
			padding:        Vec2::new(14.0, 8.0),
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
/// [`Grid::fit`] fits the new box, and the dock's content reads the pane's
/// height as `--tv-h` (px; a composer keeps to its share of it).
fn resized<A: TermHost>(app: &mut A, root: NodeId, size: gfx::Size) {
	let Some(&GridKey(id)) = app.ui().state::<GridKey>(root) else {
		return;
	};
	if let Some(GridMut { ui, grid, .. }) = app.grid(id) {
		let old = grid.sizing.size.replace(size);
		if old.is_none_or(|old| old.h.to_bits() != size.h.to_bits()) {
			ui.style(grid.dock.el).var("--tv-h", Length::Px(size.h));
		}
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
	pub const fn size(self) -> Size {
		Size::new(self.0.w, self.0.h)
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
		caret::draw(cx.scene, &self.0, ink, [cx.content.x, cx.content.y].into());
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
	id:        u64,
	/// Drawing and key options.
	options:   Options,
	/// `.tv`: pointer and wheel target, measured for the grid size.
	root:      NodeId,
	/// `.tv-grid`: the cells' box, moved by the rubber band.
	body:      NodeId,
	/// The terminal cursor and its blink.
	cursor:    Cursor,
	/// The focused surface editor's caret.
	editor:    Editor,
	/// Keyboard and IME input.
	typing:    Typing,
	/// The font, the measured cell and the element's box.
	sizing:    Sizing,
	/// The painted cells and what paints with them.
	drawn:     Drawn,
	/// The layout and the scroll position kept across draws.
	view:      Viewport,
	/// Wheel, glide and rubber band motion.
	scrolling: Scrolling,
	/// The surface blocks, the layer and the cover.
	surfaces:  Surfaces,
	/// The dock and the scroll edge.
	dock:      Dock,
	/// The overlay scrollbar.
	track:     Track,
	/// The back-to-live pill.
	pill:      Pill,
	/// The pointer's presses, hover and drags.
	mouse:     Mouse,
	/// Touches, flicks and touch controls.
	fingers:   Fingers,
	/// The copy feedback.
	flash:     Flash,
}

/// The terminal cursor: its element, glide, lock and blink.
#[derive(Default)]
struct Cursor {
	/// The cursor's element (`.tv-cursor`).
	el:            NodeId,
	/// The powerline separator or branch drawing glyph under a covering
	/// cursor, which its element paints as the cells do rather than as its
	/// text ([`paint::CursorSprite`]).
	sprite:        Option<paint::Sprite>,
	/// The covering cursor's font size (px) while the character under it
	/// draws wider than its cell, shrunk as the cells shrink it
	/// ([`paint::cell_fit`]); `None` keeps the grid's.
	font:          Option<f32>,
	/// `.tv-fx`: the cursor's trails and pulses, under the cursor
	/// ([`Effects`]).
	fx:            NodeId,
	/// Where the cursor shows mid-glide and the boxes its effects run
	/// between.
	travel:        caret::Motion,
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
	/// The window has key focus (last [`Grid::tick`]).
	window:        bool,
}

/// A focused surface editor's caret, which the IME field follows.
#[derive(Default)]
struct Editor {
	/// `.tv-fx.top`: the composer caret's trails, pulses and glide, over the
	/// dock ([`Effects`]).
	fx_top:        NodeId,
	/// The composer's caret element while it has focus.
	composer_at:   Option<NodeId>,
	/// Where the composer's caret shows mid-glide and the boxes its effects
	/// run between (`.tv` px).
	composer_fx:   caret::Motion,
	/// The dock's caret shape and blink classes as
	/// [`Grid::style_composer`] last set them.
	caret_classes: std::cell::Cell<Option<[bool; 6]>>,
	/// The focused surface editor's caret in the cells' own px (from
	/// `.tv-rows`' origin, before transforms, whole): the IME field follows
	/// it instead of the terminal cursor.
	caret_at:      Option<Vec2>,
	/// The focused surface editor sits in the dock (the program's
	/// composer): a plain Return in it sends, so it re-locks the tail.
	composer:      bool,
	/// A plain Return in the composer keeps the view: its sends are answered
	/// away from the live end ([`Grid::set_composer_stays`]).
	stays:         bool,
	/// The focused surface editor's caret element outside the dock (a field
	/// in a block): typing into it keeps the view on it, not at the live
	/// end ([`Grid::send_typed`]).
	field:         Option<NodeId>,
	/// The program keeps the keys for what its surface draws, no editor
	/// focused (an ask walking its options): they move what shows there,
	/// so the view stays ([`Grid::set_keys_held`]).
	held:          bool,
}

/// Keyboard input: the focused field, IME composition and echo.
#[derive(Default)]
struct Typing {
	/// The hidden `<textarea>` holding keyboard focus.
	input:   NodeId,
	/// The grid never takes keyboard focus nor reports focus to its
	/// program ([`Grid::set_keyless`]).
	keyless: bool,
	/// The IME composition as last drawn: inline at the terminal cursor
	/// ([`compose`]); at a surface caret the host draws it in the editor
	/// ([`Grid::composition`]).
	preedit: Option<Preedit>,
	/// Typing held back from the program, in typing order
	/// ([`TermHost::grid_holds`]).
	held:    VecDeque<typing::Held>,
	/// Predictive local echo for a far-away program ([`predict`]).
	predict: predict::Predictor,
}

/// What fits the cells to the element: font, cell and box.
#[derive(Default)]
struct Sizing {
	/// Requested font size (px).
	font:         u16,
	/// The measured cell.
	metrics:      Option<Metrics>,
	/// The computed font and features the cell was measured in.
	face:         Option<Face>,
	/// A new registered face can change the cell even with the same CSS.
	font_cascade: u64,
	/// The device scale the cell was measured at: rows are whole device
	/// pixels, so another scale measures again.
	scale:        f32,
	/// Row height last published as `--tv-lh`, including before measurement.
	styled_row_h: Option<f32>,
	/// Document time the grid last changed size.
	sized:        f64,
	/// The element's layout box (before transforms: a grid moved or scaled
	/// by a transform, a host's peek or zoom animation, never reflows), as
	/// its size observer last told it ([`resized`]).
	size:         Option<gfx::Size>,
	/// The element's height as last fitted (px): the dock rides its bottom
	/// edge, so the content above it moves with every px, not whole rows.
	box_h:        f32,
	/// Width reserved at the right edge for a sheet in the layer (px,
	/// [`Grid::set_aside`]).
	aside:        f32,
}

/// The cells' element and mirrors, and what paints with the runs.
#[derive(Default)]
struct Drawn {
	/// `.tv-rows`: the painted cells.
	rows_el:  NodeId,
	/// Some shown run has blinking text (SGR 5).
	blinking: bool,
	/// Elements painting the same cells ([`Grid::mirror`]).
	mirrors:  Vec<NodeId>,
	/// The emphasized search hit: (range row, column, columns).
	hit:      Option<(i64, u16, u16)>,
	/// The hit `.tv-hitpulse` last popped in for.
	pulsed:   Option<(i64, u16, u16)>,
	/// The native prompt bars over their rows.
	bars:     prompt::Bars,
	/// The shown kitty graphics frames on the GPU.
	uploads:  images::Uploads,
	/// Document time the next animated image frame is due (0: none).
	anim_due: f64,
}

/// The content as last laid out and the viewport's place in it.
#[derive(Default)]
struct Viewport {
	/// The (offset, lines pushed into the scrollback) last drawn, to tell
	/// scrolling from output ([`stencil_term::Screen::lines_pushed`]).
	scrolled:  Option<(usize, u64)>,
	/// This frame uses pixel positions, including partial grid rows.
	pixels:    bool,
	/// The content as last laid out.
	layout:    Layout,
	/// What the layout was built from.
	spans:     Spans,
	/// The range row the tail never scrolls past the top of (its gap
	/// included) as last laid out: a cleared screen's first row, else the
	/// row under the live prompt bar.
	pin:       Option<i64>,
	/// The cursor's range row as last laid out: the tail keeps it in view
	/// before the pinned row.
	cursor_at: i64,
	/// The scroll position kept across draws.
	pos:       Pos,
	/// Content y of the viewport's top as last drawn (px).
	scroll:    f64,
	/// Height of the viewport the content ends in (above the dock, px).
	view_h:    f64,
	/// The last [`Grid::draw`] laid the blocks out from sizes as last
	/// flushed, with style and layout pending: [`Grid::laid_out`] asks for
	/// a draw on the flushed layout.
	stale:     bool,
	/// Where the viewport's top is held inside the block it falls in, which
	/// places the viewport from layout to layout: the reading position,
	/// chosen by the user's scrolling ([`Grid::place`]) and maintained by
	/// the UI engine across layouts.
	spot:      Option<Hold>,
	/// The last layout cut the position it wanted short at the content's
	/// ends (the held content below what is laid out): the hold stays for
	/// when the content is tall enough again.
	clamped:   bool,
}

/// Scrolling under way: wheel travel, glides and the rubber band.
#[derive(Default)]
struct Scrolling {
	/// Rubber band past an end (`over` px, positive: pulled down).
	band:      scroll::Band,
	/// The spring-back after the overscroll.
	settle:    Option<TimerId>,
	/// Wheel travel not yet turned into whole lines.
	wheel:     f32,
	/// Discrete wheel travel easing toward its destination.
	motion:    WheelScroll,
	/// [`Self::motion`] heads for the content's end: output arriving while
	/// it glides moves its destination along, so it lands tail-locked.
	wheel_end: bool,
	/// A glide to a mark under way.
	glide:     Option<Glide>,
}

/// Surface content: the blocks, the overlay layer and the cover.
#[derive(Default)]
struct Surfaces {
	/// `.tv-blocks`: the surface blocks' hosts, under the cursor.
	blocks_el: NodeId,
	/// `.tv-layer`: surface overlays over the whole pane.
	layer:     NodeId,
	/// `.tv-cover`: a screen-mode surface over the whole pane.
	cover:     NodeId,
	/// Surface blocks by surface.
	blocks:    Vec<Block>,
	/// The anchor rows as last laid out: (range row, surface).
	anchors:   Vec<(i64, SurfaceId)>,
}

/// The live surface's dock: its seat and the scroll edge under it.
#[derive(Default)]
struct Dock {
	/// `.tv-dock`: the live surface's dock, pinned to the pane's bottom.
	el:       NodeId,
	/// The band the blocks fade out across where they end under the dock
	/// (px, [`Grid::set_underlap`]).
	underlap: Option<f32>,
	/// The dock element whose top the underlapping blocks end at
	/// ([`Grid::set_floor`]).
	floor:    Option<NodeId>,
	/// The first of the dock's rows floating over its floor drawn without
	/// a fill of its own, which the scroll edge blurs behind
	/// ([`Grid::set_bare`]).
	bare:     Option<NodeId>,
	/// The element in a surface block the dock sits over instead of the
	/// pane's bottom ([`Grid::set_slot`]).
	slot:     Option<NodeId>,
	/// Where the dock sits over the slot, as last styled ([`Grid::place_seat`]).
	seat:     Option<Seat>,
	/// The dock the dock's styles were last set for ([`Grid::dock_styles`]).
	docked:   Option<Docked>,
	/// How the dock sits in the pane ([`Grid::set_docking`]).
	docking:  Docking,
	/// The floating rows as the scroll edge draws them.
	rise:     Rise,
	/// The scroll edge's `mask-image` and `filter` as last written on the
	/// blocks ([`Grid::edge_styles`]).
	edge:     (String, String),
	/// Content runs on under the dock: the edge shows ([`Grid::sync_edge`]).
	edged:    bool,
	/// How much of the pane shows, from its top (px, [`Grid::set_shown`]);
	/// `None`: all of it.
	shown:    Option<f32>,
	/// The pane's hidden foot as last styled (px, [`Grid::place_seat`]): the
	/// dock, unseated, stands on it and the overlay layer ends at it.
	cut:      f32,
}

/// The overlay scrollbar: its fade, the marks' ticks and the turn rail.
#[derive(Default)]
struct Track {
	/// `.tv-bar`, the overlay scrollbar: a kit rail ([`overview`]) painting
	/// the thumb and the marks' ticks.
	bar:       NodeId,
	/// Document time the scrollbar fades at (0: hidden).
	bar_until: f64,
	/// The turn rail's scrubber in the track ([`rail`]).
	grip:      rail::Grip,
	/// A finger on the turn rail ([`rail`]).
	finger:    Option<rail::Finger>,
	/// The ticks on the track, one per mark shown, in content order: the
	/// rail's marks, in its order ([`Hit::Mark`]).
	tick_at:   Vec<Tick>,
}

/// The back-to-live pill: how far back the view is and the live turn.
#[derive(Default)]
struct Pill {
	/// "N lines below" in the back-to-live pill.
	back:  NodeId,
	/// `.tv-back`, the back-to-live pill (it floats above the dock).
	el:    NodeId,
	/// The pill's live turn ("turn 11"), shown while the program works
	/// ([`Grid::set_live`]) on a phone.
	turn:  NodeId,
	/// The program works on its last mark's turn ([`Grid::set_live`]).
	live:  bool,
	/// The marks the live turn was last counted from (the pill's "turn N").
	turns: usize,
	/// The view is a screen or more back from the live end (`.far`): a
	/// phone shows the back pill only from there.
	far:   bool,
	/// Rows between the view and the live end, as the back pill counts
	/// them (0: at the end, pill hidden).
	up:    usize,
}

/// The pointer on the cells: presses, links, drags and mouse reports.
#[derive(Default)]
struct Mouse {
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
	/// The cell the pointer's link was last read at
	/// ([`url_hover`](pointer::url_hover)); `None` reads it again on the next
	/// move (output drawn since may have moved it).
	tip_at:        Option<(u16, u16)>,
	/// The root's `title` while the pointer rests on a URL: the link's
	/// target, shown as its tooltip.
	tip:           Option<String>,
	/// The program tracks the mouse and ⇧ does not bypass it (`.tv.grabbed`:
	/// the arrow, kitty's `pointer_shape_when_grabbed`).
	grabbed:       bool,
	/// What the drag extends by (double-click: words, triple: lines).
	mode:          SelectionMode,
	/// The pointer during a selection drag (viewport px), for auto-scroll.
	pointer:       Option<Vec2>,
	/// An auto-scroll tick is scheduled.
	auto:          bool,
	/// The button reported to the program as held (mouse tracking).
	held:          Option<MouseButton>,
}

/// Fingers on the grid: pans, flicks, touch selection and controls.
#[derive(Default)]
struct Fingers {
	/// The finger on the grid, while one is down.
	touch:  Option<Touch>,
	/// A flick coasting on after the finger lifted ([`coast`](wheel::coast)).
	coast:  Option<Coast>,
	/// The touch selection's handles, loupe and menu anchor, once a long
	/// press made one ([`TermHost::touch_select`]).
	tsel:   Option<touchsel::TouchSel>,
	/// The touch controls over the cells, while the host wants them
	/// ([`Grid::set_touch`]).
	inline: Option<inline::Inline>,
}

/// The copy feedback: flashes over what was copied and the chip.
#[derive(Default)]
struct Flash {
	/// `.tv-flashes`, the copy flash rectangles' host.
	flashes:    NodeId,
	/// `.tv-copied`, the chip a copy raises.
	chip:       NodeId,
	/// `.tv-hitpulse`, the find's current match popping in as it moves.
	pulse:      NodeId,
	/// The hit pulse's last box, `None` while hidden.
	pulse_rect: Option<gfx::Rect>,
	/// Document time the copy feedback ends (0: none).
	copied:     f64,
	/// The copy animation's phase (alternates so each copy restarts it).
	copy_odd:   bool,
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

/// How tall the pane must be to show its live surface's content
/// ([`Grid::content_fit`]), the dock and the paddings included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentFit {
	/// All of it (px).
	pub whole:   f32,
	/// From its last mark on (px): a chat's latest prompt and what came of
	/// it; `whole` without a mark.
	pub latest:  f32,
	/// Its marks ([`Grid::set_marks`]): a chat's prompts.
	pub marks:   usize,
	/// The dock sits over a slot in it ([`Grid::set_slot`]: an empty chat).
	pub seated:  bool,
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
	start:  Vec2,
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
		Self {
			start:  Vec2::new(ev.x, ev.y),
			y:      ev.y,
			panned: false,
			last:   ev.time,
			speed:  0.0,
		}
	}
}

/// A finger's flick coasting on after it lifted, slowing by the document's
/// [`InputTuning::fling_decay`](stencil_ui::InputTuning::fling_decay) per ms
/// as a scroll view's momentum does, until slower than its
/// [`InputTuning::fling_stop`](stencil_ui::InputTuning::fling_stop), at an
/// end, or stopped by a press or the wheel. It steps once a frame
/// ([`coast`](wheel::coast), from [`Grid::tick`]) by the frame's own time: a
/// timer of a refresh's length comes due a frame late whenever the display's
/// interval is a hair shorter, which moved the content every other frame.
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
	/// The pane's px hidden below what shows of it ([`Grid::set_shown`]):
	/// the dock, the blocks' end and the track stand that much higher.
	cut:     f32,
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
					<div ref=rows class="tv-rows" aria-label={stencil_i18n::tr!("grid.label")}/>
					<div ref=pbars class="tv-pbars" aria-hidden="true"/>
					<div ref=blocks class="tv-blocks"/>
					<div ref=flashes class="tv-flashes" aria-hidden="true"/>
					<span ref=chip class="tv-copied" aria-hidden="true">
						<i:check/>{stencil_i18n::tr!("grid.copied")}
					</span>
					<div ref=pulse class="tv-hitpulse" aria-hidden="true"/>
					<div ref=fx class="tv-fx" aria-hidden="true"/>
					<div ref=cursor class="tv-cursor gone"/>
					<textarea ref=input class="tv-input"
						aria-label={stencil_i18n::tr!("grid.input")} spellcheck="false"
						autocomplete="off"
						on:keydown={move |app: &mut A, ev| keydown(app, id, ev)}
						on:input={move |app: &mut A, ev| input(app, id, ev)}/>
				</div>
				<button ref=pill class="tv-back" aria-label={stencil_i18n::tr!("grid.back_to_live")}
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
					<span class="latest">{stencil_i18n::tr!("grid.latest")}</span>
					<span ref=turn class="turn"/>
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
				grid.fingers.touch = None;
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
				overview::release(ui, grid.track.bar);
			}
		});
		ui.on(r.bar, EventKind::PointerLeave, move |app: &mut A, _: &mut Event| {
			if let Some(GridMut { ui, grid, .. }) = app.grid(id) {
				overview::hover(ui, grid.track.bar, None);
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
			options: Options::default(),
			root: r.root,
			body: r.body,
			cursor: Cursor { el: r.cursor, fx: r.fx, blinks: true, window: true, ..Cursor::default() },
			editor: Editor { fx_top: r.fx_top, ..Editor::default() },
			typing: Typing { input: r.input, ..Typing::default() },
			sizing: Sizing { font: 12, ..Sizing::default() },
			drawn: Drawn {
				rows_el: r.rows,
				bars: prompt::Bars::new(r.pbars, A::prompt_glyphs()),
				..Drawn::default()
			},
			view: Viewport::default(),
			scrolling: Scrolling::default(),
			surfaces: Surfaces {
				blocks_el: r.blocks,
				layer: r.layer,
				cover: r.cover,
				..Surfaces::default()
			},
			dock: Dock { el: r.dock, ..Dock::default() },
			track: Track {
				bar: r.bar,
				grip: rail::Grip { el: r.grip, title: r.grip_title, sub: r.grip_sub },
				..Track::default()
			},
			pill: Pill { el: r.pill, back: r.back, turn: r.turn, ..Pill::default() },
			mouse: Mouse::default(),
			fingers: Fingers::default(),
			flash: Flash { flashes: r.flashes, chip: r.chip, pulse: r.pulse, ..Flash::default() },
		};
		grid.set_options(ui, Options::default());
		grid
	}

	/// Applies `options`; a padding change refits on the next
	/// [`Grid::fit`], a color change redraws every row.
	pub fn set_options<A: 'static>(&mut self, ui: &mut Ui<A>, options: Options) {
		if self.options == options && self.sizing.metrics.is_some() {
			return;
		}
		let padding = options.padding;
		ui.style(self.root)
			.var("--tv-px", Length::Px(padding.x))
			.var("--tv-py", Length::Px(padding.y));
		if options.bold_is_bright != self.options.bold_is_bright {
			ui.update_painted::<Cells, _>(self.drawn.rows_el, |cells| {
				cells.frame.bold_bright = options.bold_is_bright;
				cells.frame.invalidate();
			});
			self.repaint(ui);
		}
		let sizing = |o: &Options| (o.line_height, o.cell_width, o.cell_height);
		if sizing(&options) != sizing(&self.options) {
			self.sizing.metrics = None;
		}
		ui.set_ime(self.typing.input, options.ime);
		ui.toggle_class(self.root, "smooth-blink", options.cursor.smooth_blink);
		ui.toggle_class(self.root, "arrow", options.pointer == Pointer::Arrow);
		ui.toggle_class(self.track.bar, "always", options.scrollbar == Scrollbar::Always);
		ui.toggle_class(self.track.bar, "never", options.scrollbar == Scrollbar::Never);
		let (old, new) = (self.options.cursor, options.cursor);
		self.cursor.restyled |=
			(old.shape, old.programs, old.blink) != (new.shape, new.programs, new.blink);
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
		self.typing.input
	}

	/// `.tv-bar`, the overlay scrollbar: a [`stencil_kit::rail`] (hosts read
	/// its [`stencil_kit::rail::geometry`] for their state reports).
	pub const fn bar(&self) -> NodeId {
		self.track.bar
	}

	/// Whether the input field sits at the caret of a surface editor in the
	/// dock, the program's composer ([`Grid::set_caret`]).
	pub const fn at_composer(&self) -> bool {
		self.editor.composer
	}

	/// The host's id for this grid.
	pub const fn id(&self) -> u64 {
		self.id
	}
}

/// A content length as px on screen.
#[expect(clippy::cast_possible_truncation, reason = "viewport-sized values")]
const fn px(v: f64) -> f32 {
	v as f32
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

#[cfg(test)]
mod tests;
