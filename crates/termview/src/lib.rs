//! Terminal grids on `stencil-ui`: a [`Grid`] draws one
//! [`stencil_term::Terminal`] and routes input back to its program.
//!
//! The grid is one element per visible row holding one span per attribute
//! run (the 16 ANSI colours from the theme-aware palette in
//! [`SHEET`], 256-colour and truecolour inline), a cursor in the program's
//! shape (block, beam, underline) that blinks while focused and turns hollow
//! when not, and a visually hidden `<textarea>` at the cursor that owns
//! keyboard focus. Rows re-render only when their runs change.
//!
//! Input: key presses are encoded for the program (xterm or the kitty
//! keyboard protocol, whichever it asked for), typed and IME-committed text
//! is written, pastes go through bracketed paste, ⌘ chords stay with the app
//! except ⌘C (copy) and the macOS line-editing chords. The mouse selects
//! (drag, double-click word, triple-click line, shift-click extends) unless
//! the program tracks the mouse (then presses, drags and the wheel are
//! reported to it; shift forces a local selection); ⌘-click opens a URL; the
//! wheel scrolls the scrollback or sends arrows to full-screen programs.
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
//! 	fn grid_menu(&mut self, id: u64, x: f32, y: f32, selected: bool) { … }
//! }
//! let grid = Grid::mount(&mut app.ui, parent, id);
//! ```
//!
//! Each frame the app calls [`Grid::tick`] (fits the grid to its element,
//! blinks the cursor, reports focus) and after new output [`Grid::draw`].

mod keys;
mod look;

use stencil_term::{
	CellSize, CursorShape, Key as TermKey, MouseAction, MouseButton, MouseEvent, Mods, Palette,
	Terminal,
};
use stencil_ui::{Event, HasUi, Key, Modifiers, NodeId, PointerButton, Tag, Ui, ui};

use self::{
	keys::{Press, press_with, send_key, term_mods},
	look::{cell_text, look},
};

/// The grid stylesheet (`name`, source): palette tokens for both themes,
/// rows, runs, cursor, IME field and the back-to-live pill. Apps load it with
/// their own sheets.
pub const SHEET: (&str, &str) = ("termview.css", include_str!("../styles/termview.css"));

/// Cursor blink half-period (ms).
const BLINK_MS: f64 = 530.0;
/// Characters in the cell-width probe.
const PROBE: usize = 64;
/// Smallest and largest font sizes the grid accepts (px).
pub const FONT_RANGE: (u16, u16) = (8, 32);
/// Most arrow presses or wheel reports one wheel event sends to a program.
const WHEEL_MAX: i32 = 24;
/// Width of the beam cursor and height of the underline cursor (px).
const THIN: f32 = 2.0;

/// The app document hosting grids: gives the grid's handlers the grid and
/// its terminal by id, and receives what only the app can do (menus,
/// focus bookkeeping, opening URLs).
pub trait TermHost: HasUi + Sized + 'static {
	/// Grid `id` with the document and its terminal (`None` while no program
	/// runs); `None` when the grid is gone.
	fn grid(&mut self, id: u64) -> Option<GridMut<'_, Self>>;

	/// The secondary button (or ⌃-click on macOS) on grid `id` at viewport
	/// (`x`, `y`); `selected`: the grid has selected text to offer copying.
	fn grid_menu(&mut self, id: u64, x: f32, y: f32, selected: bool);

	/// A press landed on grid `id`, before it focuses and selects: hosts
	/// with several grids make it the active one here.
	fn grid_pressed(&mut self, _id: u64) {}

	/// Keys the app keeps while a grid has focus, beyond the ⌘ chords that
	/// always stay with it (Kraken's ⌃\` drawer toggle).
	fn grid_keeps(&self, _key: &Key, _mods: Modifiers) -> bool {
		false
	}

	/// ⌘-click (⌃-click off macOS) on a URL: opens it in the default app.
	/// Hosts route it to the platform (e.g. `stencil_window::System::open_url`).
	fn open_url(&mut self, url: &str);
}

/// How a grid draws and reads keys; [`Grid::set_options`] applies them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
	/// Inset of the cells from the element's left/right and top/bottom
	/// edges (px).
	pub padding:        (f32, f32),
	/// Row height as a multiple of the font size.
	pub line_height:    f32,
	/// Bold text in ANSI colours 0–7 uses the bright colours 8–15.
	pub bold_is_bright: bool,
	/// Option with any character sends it ESC-prefixed (Meta) instead of
	/// typing the layout's symbol; without it only letters are Meta.
	pub option_as_alt:  bool,
}

impl Default for Options {
	fn default() -> Self {
		Self { padding: (14.0, 8.0), line_height: 1.42, bold_is_bright: false, option_as_alt: false }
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

/// The mono cell at the current font size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
	/// Font size (px) the cell was measured at.
	font: u16,
	/// Cell width (px).
	w:    f32,
	/// Cell (row) height (px).
	h:    f32,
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
	/// The program's cursor shape.
	shape: CursorShape,
}

/// One mounted terminal grid (see the crate docs).
#[derive(Default)]
pub struct Grid {
	/// The host's id for this grid.
	id:       u64,
	/// Drawing and key options.
	options:  Options,
	/// `.tv`: pointer and wheel target, measured for the grid size.
	root:     NodeId,
	/// `.tv-rows`: the row elements' parent.
	rows_el:  NodeId,
	/// The cursor.
	cursor:   NodeId,
	/// The hidden `<textarea>` holding keyboard focus.
	input:    NodeId,
	/// The cell-width probe.
	probe:    NodeId,
	/// "N lines up" in the back-to-live pill.
	back:     NodeId,
	/// One element per visible row.
	rows:     Vec<NodeId>,
	/// The runs each row element shows (`None`: never drawn).
	shown:    Vec<Option<Vec<stencil_term::Run>>>,
	/// Requested font size (px).
	font:     u16,
	/// The measured cell.
	metrics:  Option<Metrics>,
	/// What the cursor element shows.
	caret:    Option<Caret>,
	/// The program wants a blinking cursor.
	blinks:   bool,
	/// Document time the blink phase starts from (last input or cursor
	/// move).
	epoch:    f64,
	/// The window has key focus (last [`Grid::tick`]).
	window:   bool,
	/// The selection anchor while the primary button is down.
	press:    Option<(u16, u16)>,
	/// Where the last click landed (shift-click extends from it).
	anchor:   Option<(u16, u16)>,
	/// The button reported to the program as held (mouse tracking).
	held:     Option<MouseButton>,
	/// Wheel travel not yet turned into whole lines.
	wheel:    f32,
	/// Some shown run has blinking text (SGR 5).
	blinking: bool,
	/// The xterm palette resolving 256-colour entries (0–15 come from the
	/// theme's CSS).
	palette:  Palette,
}

impl Grid {
	/// Mounts grid `id` (the host's key for [`TermHost::grid`]) into
	/// `parent`, which it fills.
	pub fn mount<A: TermHost>(ui: &mut Ui<A>, parent: NodeId, id: u64) -> Self {
		let probe = "0".repeat(PROBE);
		let r = ui!(ui, parent =>
			<div class="tv"
				on:pointerdown={move |app: &mut A, ev| pointerdown(app, id, ev)}
				on:pointermove={move |app: &mut A, ev| pointermove(app, id, ev)}
				on:pointerup={move |app: &mut A, ev| pointerup(app, id, ev)}
				on:wheel={move |app: &mut A, ev| wheel(app, id, ev)}>
				<div class="tv-grid">
					<div ref=rows class="tv-rows"/>
					<div ref=cursor class="tv-cursor gone"/>
					<textarea ref=input class="tv-input" aria-label="Terminal input" spellcheck="false"
						autocomplete="off"
						on:keydown={move |app: &mut A, ev| keydown(app, id, ev)}
						on:input={move |app: &mut A, ev| input(app, id, ev)}/>
					<span ref=probe class="tv-probe">{probe}</span>
				</div>
				<button class="tv-back" title="Back to the live screen"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}
					on:click={move |app: &mut A, _| {
						if let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) {
							term.scroll(i32::MIN);
							grid.draw(ui, term);
						}
					}}>
					<span ref=back/><i:chev/>
				</button>
			</div>
		);
		let mut grid = Self {
			id,
			root: r.root,
			rows_el: r.rows,
			cursor: r.cursor,
			input: r.input,
			probe: r.probe,
			back: r.back,
			font: 12,
			blinks: true,
			window: true,
			..Self::default()
		};
		grid.set_options(ui, Options::default());
		grid
	}

	/// Applies `options`; a padding change refits on the next
	/// [`Grid::fit`], a colour change redraws every row.
	pub fn set_options<A: 'static>(&mut self, ui: &mut Ui<A>, options: Options) {
		let (x, y) = options.padding;
		ui.set_style_prop(self.root, "--tv-px", &format!("{x}px"));
		ui.set_style_prop(self.root, "--tv-py", &format!("{y}px"));
		if options.bold_is_bright != self.options.bold_is_bright {
			self.shown.iter_mut().for_each(|s| *s = None);
		}
		if options.line_height != self.options.line_height {
			self.metrics = None;
		}
		self.options = options;
	}

	/// The `.tv` element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The host's id for this grid.
	pub const fn id(&self) -> u64 {
		self.id
	}

	/// Sets the font size (px, clamped to [`FONT_RANGE`]); the next
	/// [`Grid::fit`] re-measures the cell and resizes the terminal.
	pub fn set_font(&mut self, px: u16) {
		self.font = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
	}

	/// Whether the grid's input has keyboard focus.
	pub fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.focused() == Some(self.input)
	}

	/// Gives the grid keyboard focus.
	pub fn focus<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if ui.focused() != Some(self.input) {
			ui.focus(self.input);
		}
		self.epoch = ui.now;
	}

	/// Forgets everything drawn (a restarted program, another terminal).
	pub fn reset<A: 'static>(&mut self, ui: &mut Ui<A>) {
		ui.clear_children(self.rows_el);
		self.rows.clear();
		self.shown.clear();
		self.caret = None;
		self.press = None;
		self.anchor = None;
		self.held = None;
		self.wheel = 0.0;
		ui.add_class(self.cursor, "gone");
		ui.remove_class(self.root, "scrolled");
	}

	/// Measures the cell when the font size changed and resizes `term` to
	/// the columns and rows that fit the element (telling the program the
	/// cell's pixel size); true when the grid size changed.
	pub fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, term: &mut Terminal) -> bool {
		let font = self.font;
		if self.metrics.is_none_or(|m| m.font != font) {
			let h = line_height(font, self.options.line_height);
			ui.set_style_prop(self.root, "--tv-fs", &format!("{font}px"));
			ui.set_style_prop(self.root, "--tv-lh", &format!("{h}px"));
			#[expect(clippy::cast_precision_loss, reason = "a small constant")]
			let w = ui.rect(self.probe).w / PROBE as f32;
			if w <= 0.0 {
				return false;
			}
			self.metrics = Some(Metrics { font, w, h });
			self.shown.iter_mut().for_each(|s| *s = None);
			self.caret = None;
		}
		let Some(m) = self.metrics else {
			return false;
		};
		let body = ui.rect(self.root);
		let Some((cols, rows)) = grid_size(body.w, body.h, m, self.options.padding) else {
			return false;
		};
		let screen = term.screen();
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "cell sizes are small positive pixel counts"
		)]
		let cell = CellSize::new(m.w.round() as u32, m.h.round() as u32);
		if (cols, rows) == (screen.cols(), screen.rows()) && screen.cell_size() == cell {
			return false;
		}
		term.resize_pixels(cols, rows, cell);
		true
	}

	/// Redraws the rows whose runs changed, the cursor and the back-to-live
	/// pill from `term`.
	pub fn draw<A: 'static>(&mut self, ui: &mut Ui<A>, term: &Terminal) {
		let Some(m) = self.metrics else {
			return;
		};
		let screen = term.screen();
		let n = usize::from(screen.rows());
		while self.rows.len() < n {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "tv-row");
			ui.append(self.rows_el, row);
			self.rows.push(row);
			self.shown.push(None);
		}
		while self.rows.len() > n {
			if let Some(row) = self.rows.pop() {
				ui.remove(row);
			}
			self.shown.pop();
		}
		for (i, &row) in self.rows.iter().enumerate() {
			#[expect(clippy::cast_possible_truncation, reason = "i < screen.rows(), a u16")]
			let runs = screen.runs(i as u16);
			if self.shown[i].as_ref() != Some(&runs) {
				render_row(ui, row, &runs, m.w, &self.palette, self.options.bold_is_bright);
				self.shown[i] = Some(runs);
			}
		}
		self.blinking = self
			.shown
			.iter()
			.flatten()
			.flatten()
			.any(|run| run.pen.attrs.contains(stencil_term::Attrs::BLINK));
		self.blinks = screen.cursor_blink();
		let at = screen.cursor();
		let (ch, cols) = at
			.and_then(|(r, c)| {
				self.shown
					.get(usize::from(r))?
					.as_deref()
					.map(|runs| cell_text(runs, c))
			})
			.unwrap_or_default();
		let caret = Caret { at, ch, cols: cols.max(1), shape: screen.cursor_shape() };
		if self.caret.as_ref() != Some(&caret) {
			self.epoch = ui.now;
			if let Some((r, c)) = caret.at {
				let (x, y) = (f32::from(c) * m.w, f32::from(r) * m.h);
				let w = f32::from(caret.cols) * m.w;
				let (w, top, h) = match caret.shape {
					CursorShape::Block => (w, y, m.h),
					CursorShape::Beam => (THIN, y, m.h),
					CursorShape::Underline => (w, y + m.h - THIN, THIN),
				};
				ui.remove_class(self.cursor, "gone");
				ui.toggle_class(self.cursor, "thin", caret.shape != CursorShape::Block);
				ui.set_style(
					self.cursor,
					format!("left:{x}px;top:{top}px;width:{w}px;height:{h}px").as_str(),
				);
				let ch = if caret.shape == CursorShape::Block { caret.ch.as_str() } else { "" };
				ui.set_text(self.cursor, ch);
				ui.set_style(self.input, format!("left:{x}px;top:{y}px").as_str());
			} else {
				ui.add_class(self.cursor, "gone");
			}
			self.caret = Some(caret);
		}
		let offset = screen.display_offset();
		ui.toggle_class(self.root, "scrolled", offset > 0);
		if offset > 0 {
			let lines = if offset == 1 { "line" } else { "lines" };
			ui.set_text(self.back, &format!("{offset} {lines} up"));
		}
	}

	/// A frame: follows element resizes (redrawing after one), shows IME
	/// composition, reports focus changes to the program and blinks the
	/// cursor. `window`: the window has key focus. Returns whether frames
	/// are needed (the cursor blinks).
	pub fn tick<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		term: Option<&mut Terminal>,
		window: bool,
	) -> bool {
		self.window = window;
		if let Some(term) = term {
			if self.fit(ui, term) {
				self.draw(ui, term);
			}
			let _ = term.focus(window && self.focused(ui));
		}
		let composing = ui.node(self.input).input.preedit.is_some();
		ui.toggle_class(self.input, "ime", composing);
		self.blink(ui, true)
	}

	/// Puts `term`'s selection on the clipboard; false when nothing is
	/// selected.
	pub fn copy<A: 'static>(&self, ui: &mut Ui<A>, term: Option<&Terminal>) -> bool {
		let text = term
			.and_then(|t| t.screen().selection_text())
			.filter(|t| !t.is_empty());
		let copied = text.is_some();
		if copied {
			ui.input.copied = text;
		}
		copied
	}

	/// Shows the cursor solid while the input has focus in a focused window
	/// and hollow otherwise; `animate` (frame ticks) applies the blink phase,
	/// other callers show it on. Returns whether it blinks.
	fn blink<A: 'static>(&self, ui: &mut Ui<A>, animate: bool) -> bool {
		let focused = self.window && self.focused(ui);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative phase count"
		)]
		let phase = ((ui.now - self.epoch).max(0.0) / BLINK_MS) as u64;
		let off = animate && focused && self.blinks && !phase.is_multiple_of(2);
		ui.toggle_class(self.cursor, "hollow", !focused);
		ui.toggle_class(self.cursor, "off", off);
		ui.toggle_class(self.root, "blink-off", animate && focused && !phase.is_multiple_of(2) && self.blinking);
		focused && (self.blinks || self.blinking)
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
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped at 0")]
		let px = (dx.max(0.0) as u32, dy.max(0.0) as u32);
		Some(((clamp(dy, m.h, screen.rows()), clamp(dx, m.w, screen.cols())), px))
	}
}

/// The row height for font size `font`.
fn line_height(font: u16, line: f32) -> f32 {
	(f32::from(font) * line).round()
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

/// Rebuilds row element `row` from `runs`: one span per run, `w` px per
/// column.
fn render_row<A: 'static>(
	ui: &mut Ui<A>,
	row: NodeId,
	runs: &[stencil_term::Run],
	w: f32,
	palette: &Palette,
	bold_bright: bool,
) {
	use std::fmt::Write as _;
	ui.clear_children(row);
	for run in runs {
		let look = look(run, palette, bold_bright);
		let span = ui.create(Tag::Span);
		for class in &look.classes {
			ui.add_class(span, class);
		}
		let mut style = look.style;
		let _ = write!(style, "width:{}px", f32::from(run.cols) * w);
		ui.set_style(span, style.as_str());
		ui.append_text(span, &run.text);
		ui.append(row, span);
	}
}

// ---------------------------------------------------------------- handlers

/// The input's keydown: sends terminal keys (consuming them so the app's
/// shortcuts don't fire), copies on ⌘C and leaves text to the text input.
/// Without a running program every key is left to the app.
fn keydown<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if app.grid_keeps(&key, ev.mods) {
		return;
	}
	let Some(GridMut { ui, grid, mut term }) = app.grid(id) else {
		return;
	};
	if term.is_none() {
		return;
	}
	let composing = ui.node(grid.input).input.preedit.is_some();
	match press_with(&key, ev.mods, composing, grid.options.option_as_alt) {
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
				send_key(term, key, mods);
			}
		},
		Press::Bytes(bytes) => {
			if let Some(term) = term.as_deref_mut() {
				term.write(bytes);
			}
		},
		Press::Page(dir) => {
			if let Some(term) = term.as_deref_mut() {
				let screen = term.screen();
				if screen.alt_screen() {
					let code = if dir > 0 { TermKey::PageUp } else { TermKey::PageDown };
					send_key(term, code, Mods::SHIFT);
				} else {
					let page = i32::from(screen.rows().saturating_sub(1).max(1));
					term.scroll(dir * page);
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
}

/// The input's `input`: writes what the text input committed (one
/// character typed as is, more — a paste or an IME commit — as a paste) and
/// empties it.
fn input<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(GridMut { ui, grid, term }) = app.grid(id) else {
		return;
	};
	let text = ui.input_value(ev.target).to_owned();
	if text.is_empty() {
		return;
	}
	ui.set_input_value(ev.target, "");
	grid.epoch = ui.now;
	if let Some(term) = term {
		if text.chars().count() == 1 {
			term.write(text.as_bytes());
		} else {
			term.paste(&text);
		}
		grid.draw(ui, term);
	}
	grid.blink(ui, false);
}

/// The terminal button for a pointer button.
const fn mouse_button(button: PointerButton) -> MouseButton {
	match button {
		PointerButton::Primary => MouseButton::Left,
		PointerButton::Secondary => MouseButton::Right,
		PointerButton::Auxiliary => MouseButton::Middle,
	}
}

/// What a press on the grid turned into, decided while the grid is
/// borrowed.
enum Pressed {
	/// Nothing more to do.
	Done,
	/// Open the context menu (with a selection to copy or not).
	Menu(bool),
	/// Open this URL.
	Url(String),
}

/// Press on the grid: focuses it; reports the press to a program tracking
/// the mouse (unless shift is held), opens a URL on ⌘-click, else the
/// primary button selects (double-click: word, triple: line, shift:
/// extend) and the secondary opens the context menu.
fn pointerdown<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.prevent();
	app.grid_pressed(id);
	let (x, y) = (ev.x, ev.y);
	let pressed = {
		let Some(GridMut { ui, grid, term }) = app.grid(id) else {
			return;
		};
		grid.focus(ui);
		let Some(term) = term else {
			return;
		};
		grid_press(ui, grid, term, ev)
	};
	match pressed {
		Pressed::Done => {},
		Pressed::Menu(selected) => app.grid_menu(id, x, y, selected),
		Pressed::Url(url) => app.open_url(&url),
	}
}

/// [`pointerdown`] on a borrowed grid.
fn grid_press<A: 'static>(
	ui: &mut Ui<A>,
	grid: &mut Grid,
	term: &mut Terminal,
	ev: &Event,
) -> Pressed {
	let secondary = ev.button == PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.button == PointerButton::Primary && ev.mods.ctrl);
	let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) else {
		return Pressed::Done;
	};
	let link = if cfg!(target_os = "macos") { ev.mods.meta } else { ev.mods.ctrl };
	if link
		&& ev.button == PointerButton::Primary
		&& let Some(url) = term.screen().url_at(at.0, at.1)
	{
		return Pressed::Url(url);
	}
	if term.screen().mouse_reporting() && !ev.mods.shift {
		let button = mouse_button(ev.button);
		let event = MouseEvent {
			action: MouseAction::Press,
			button: Some(button),
			mods: term_mods(ev.mods),
			col: at.1,
			row: at.0,
			x: px.0,
			y: px.1,
		};
		if term.mouse(&event) {
			grid.held = Some(button);
			return Pressed::Done;
		}
	}
	if secondary {
		let selected = term.screen().selection_text().is_some_and(|t| !t.is_empty());
		return Pressed::Menu(selected);
	}
	if ev.button != PointerButton::Primary {
		return Pressed::Done;
	}
	let screen = term.screen_mut();
	grid.press = None;
	match ev.clicks {
		2 => screen.select_word(at),
		n if n >= 3 => screen.select_line(at.0),
		_ => {
			if let Some(anchor) = grid.anchor.filter(|_| ev.mods.shift) {
				screen.select(anchor, at);
				grid.press = Some(anchor);
			} else {
				screen.clear_selection();
				grid.anchor = Some(at);
				grid.press = Some(at);
			}
		},
	}
	grid.draw(ui, term);
	Pressed::Done
}

/// Motion: reported to a program tracking it; while the primary button is
/// held for a selection, selects from the press anchor to the cell under the
/// pointer.
fn pointermove<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	if grid.press.is_none() && !term.screen().mouse_reporting() {
		return;
	}
	let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) else {
		return;
	};
	if let Some(from) = grid.press {
		term.screen_mut().select(from, at);
		grid.draw(ui, term);
		return;
	}
	let _ = term.mouse(&MouseEvent {
		action: MouseAction::Motion,
		button: grid.held,
		mods: term_mods(ev.mods),
		col: at.1,
		row: at.0,
		x: px.0,
		y: px.1,
	});
}

/// Release: ends a selection drag, or reports the release of a button the
/// program saw pressed.
fn pointerup<A: TermHost>(app: &mut A, id: u64, ev: &Event) {
	let Some(GridMut { ui, grid, term }) = app.grid(id) else {
		return;
	};
	grid.press = None;
	let (Some(button), Some(term)) = (grid.held.take(), term) else {
		return;
	};
	if let Some((at, px)) = grid.cell_at(ui, term, ev.x, ev.y) {
		let _ = term.mouse(&MouseEvent {
			action: MouseAction::Release,
			button: Some(button),
			mods: term_mods(ev.mods),
			col: at.1,
			row: at.0,
			x: px.0,
			y: px.1,
		});
	}
}

/// Wheel: reported to a program tracking the mouse, else scrolls the
/// scrollback by whole lines, or sends arrow keys to a full-screen program
/// (alternate screen).
fn wheel<A: TermHost>(app: &mut A, id: u64, ev: &mut Event) {
	ev.prevent();
	ev.stop();
	let Some(GridMut { ui, grid, term: Some(term) }) = app.grid(id) else {
		return;
	};
	let Some(m) = grid.metrics else {
		return;
	};
	grid.wheel += ev.delta[1] / m.h;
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
			let button = if lines > 0 { MouseButton::WheelDown } else { MouseButton::WheelUp };
			for _ in 0..count {
				let _ = term.mouse(&MouseEvent {
					action: MouseAction::Press,
					button: Some(button),
					mods: term_mods(ev.mods),
					col: at.1,
					row: at.0,
					x: px.0,
					y: px.1,
				});
			}
		}
		return;
	}
	if term.screen().alt_screen() {
		let code = if lines > 0 { TermKey::Down } else { TermKey::Up };
		for _ in 0..count {
			send_key(term, code, Mods::EMPTY);
		}
	} else {
		term.scroll(-lines);
	}
	grid.draw(ui, term);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stylesheet_parses() {
		let (name, css) = SHEET;
		let (_, errors) = stencil_ui::css::parse_stylesheet(css, name, 0);
		assert!(errors.is_empty(), "{name}: {errors:?}");
	}

	#[test]
	fn grid_size_fits_whole_cells_inside_the_padding() {
		let m = Metrics { font: 12, w: 7.5, h: 17.0 };
		let pad = (14.0, 8.0);
		let (w, h) = (2.0f32.mul_add(pad.0, 7.5 * 80.0 + 3.0), 2.0f32.mul_add(pad.1, 17.0 * 24.0));
		assert_eq!(grid_size(w, h, m, pad), Some((80, 24)));
		assert_eq!(grid_size(0.0, h, m, pad), None);
		assert_eq!(grid_size(10.0, 10.0, m, pad), Some((2, 1)));
		// Less padding fits more.
		assert_eq!(grid_size(w, h, m, (10.0, 4.0)), Some((81, 24)));
	}
}
