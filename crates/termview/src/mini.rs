//! Small read-only terminals painted inline.
//!
//! A [`Mini`] is a [`stencil_term::Screen`] fed program output, sized to its
//! element's width and painted with the grid painter, one row per line of
//! output, with no cursor or input.
//!
//! The mouse selects like the grid: a drag selects cells from the press,
//! linearly across lines, a double click a word, a triple click a line, and
//! shift extends the selection by what made it. The selection is the
//! screen's own (painted as the grid paints its own) and becomes the
//! document's ([`stencil_ui::input::PaintedSelection`]), so whatever copies
//! the document selection copies it: the grid's copy chords and menu, Copy
//! on select. The next press anywhere else ends it.
//!
//! Hosts embed them where output belongs inside other content: Tern Surface
//! Protocol `ansi` blocks (tool output that wraps and reflows natively) and
//! `rows` fallbacks (pre-rendered rows at a fixed width). The element is as
//! tall as the output ([`Mini::lines`] rows); only the window of rows
//! [`Mini::show`] names is extracted and painted, so a long log costs the
//! rows on screen.
//!
//! ```ignore
//! let mut mini = Mini::mount(ui, parent);
//! mini.set_cell(ui, 12, (7.2, 17.0), 7.2);
//! mini.feed(b"\x1b[32mok\x1b[0m\r\n");
//! mini.fit(ui, 640.0);            // columns from the element's width
//! mini.show(ui, 0, mini.lines()); // paint every row
//! ```

use std::{cell::RefCell, rc::Rc};

use stencil_term::{Config, Run, Screen, SelectionMode};
use stencil_ui::{
	Document, Event, EventKind, HasUi, InlineStyle, NodeId, PointerButton, Tag, Ui,
	css::{Length, Property as P},
	gfx,
	input::PaintedSelection,
};

use crate::{
	Metrics,
	paint::{Frame, Row},
};

/// Grid rows of the embedded screen; everything above them is scrollback.
/// Programs position within the last screenful only (`\r`, cursor-up
/// progress bars), which this covers.
const SCREEN_ROWS: u16 = 24;
/// Scrollback lines a mini terminal keeps.
const HISTORY: usize = 100_000;

/// One mounted mini terminal (see the module docs).
pub struct Mini {
	/// The output and its painted window, shared with the pointer handlers
	/// and with the document while it holds this terminal's selection.
	inner: Rc<RefCell<Inner>>,
	/// `.tv-mini`: as tall as the output.
	root:  NodeId,
}

/// What a [`Mini`] shares with its handlers and its [`Claim`].
struct Inner {
	/// The output, parsed.
	screen:  Screen,
	/// The cell size, once set (the painted [`Frame`]'s too).
	metrics: Option<Metrics>,
	/// `.tv-mini-rows`: the painted window, offset to its first row; its
	/// [`Frame`] holds the shown window's rows.
	rows_el: NodeId,
	/// The shown window: first line and line count.
	window:  (usize, usize),
	/// Whether rows changed since the window was last extracted.
	stale:   bool,
	/// The selection drag under way, while the primary button is down.
	drag:    Option<Drag>,
	/// What the last press selected by (double click: words, triple:
	/// lines), which a drag and a shift-click extend by.
	mode:    SelectionMode,
}

/// A selection drag: the (line, column) pressed and the last one the
/// pointer was over.
#[derive(Clone, Copy)]
struct Drag {
	/// The cell pressed.
	from:      (usize, u16),
	/// The cell the selection last reached.
	at:        (usize, u16),
	/// Whether it selected yet: a plain press selects nothing until the
	/// pointer leaves its cell.
	selecting: bool,
}

/// The selection of one [`Mini`] as the document's
/// ([`Document::claim_selection`]).
struct Claim(Rc<RefCell<Inner>>);

impl Mini {
	/// Mounts an empty mini terminal (80 columns until [`Mini::fit`]) into
	/// `parent`, its pointer selecting text.
	pub fn mount<A: HasUi>(ui: &mut Ui<A>, parent: NodeId) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "tv-mini");
		let rows_el = ui.create(Tag::Div);
		ui.add_class(rows_el, "tv-mini-rows");
		ui.append(root, rows_el);
		ui.append(parent, root);
		ui.set_painted(rows_el, Frame::default());
		let config = Config { scrollback_lines: HISTORY, ..Config::default() };
		let inner = Rc::new(RefCell::new(Inner {
			screen: Screen::with_config(80, SCREEN_ROWS, config),
			metrics: None,
			rows_el,
			window: (0, 0),
			stale: true,
			drag: None,
			mode: SelectionMode::Char,
		}));
		hook(ui, root, &inner);
		Self { inner, root }
	}

	/// The `.tv-mini` element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Parses more output.
	pub fn feed(&mut self, bytes: &[u8]) {
		let mut inner = self.inner.borrow_mut();
		inner.screen.feed(bytes);
		inner.stale = true;
	}

	/// Forgets all output (keeps the width).
	pub fn clear(&mut self) {
		let mut inner = self.inner.borrow_mut();
		let config = Config { scrollback_lines: HISTORY, ..Config::default() };
		inner.screen = Screen::with_config(inner.screen.cols(), SCREEN_ROWS, config);
		inner.drag = None;
		inner.stale = true;
	}

	/// Uses the host terminal's cell: font size `font` px, cells `w`×`h` px
	/// for a face advancing `advance` px (its glyphs centered in cells its
	/// Cell width made narrower or wider, [`crate::Cell::advance`]). Rows
	/// repaint at the new size.
	pub fn set_cell<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		font: u16,
		(w, h): (f32, f32),
		advance: f32,
	) {
		let m = Metrics { font, w, h, advance };
		let mut inner = self.inner.borrow_mut();
		if inner.metrics == Some(m) {
			return;
		}
		inner.metrics = Some(m);
		ui.update_painted::<Frame, _>(inner.rows_el, |frame| {
			frame.metrics = Some(m);
			frame.invalidate();
		});
		inner.stale = true;
		drop(inner);
		ui.style(self.root)
			.var("--tv-fs", Length::Px(f32::from(font)))
			.var("--tv-lh", Length::Px(h));
	}

	/// The columns of cells that fit `width` px (at least 1), `None` before
	/// [`Mini::set_cell`].
	pub fn cols_for(&self, width: f32) -> Option<u16> {
		let m = self.inner.borrow().metrics()?;
		if m.w <= 0.0 {
			return None;
		}
		let cols = (width / m.w).floor().clamp(1.0, f32::from(u16::MAX));
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to u16")]
		Some(cols as u16)
	}

	/// Rewraps the output to `cols` columns; true when the width changed.
	pub fn set_cols(&mut self, cols: u16) -> bool {
		let mut inner = self.inner.borrow_mut();
		if cols == inner.screen.cols() {
			return false;
		}
		inner.screen.resize(cols, SCREEN_ROWS);
		inner.stale = true;
		true
	}

	/// Columns the output wraps at.
	pub fn cols(&self) -> u16 {
		self.inner.borrow().screen.cols()
	}

	/// Lines of output: the scrollback plus the screen rows down to the last
	/// one holding text or the cursor.
	pub fn lines(&self) -> usize {
		self.inner.borrow().lines()
	}

	/// Row height in px (0 before [`Mini::set_cell`]).
	pub fn line_height(&self) -> f32 {
		self.inner.borrow().metrics().map_or_default(|m| m.h)
	}

	/// Paints lines `first .. first + count` (clamped to the output) and
	/// sizes the element to `total` lines; rows outside the window stay
	/// blank.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, first: usize, count: usize, total: usize) {
		let _span = tracing::trace_span!("mini_update", count).entered();
		let mut inner = self.inner.borrow_mut();
		let lines = inner.lines();
		let first = first.min(lines);
		let count = count.min(lines - first);
		let h = inner.metrics().map_or_default(|m| m.h);
		#[expect(clippy::cast_precision_loss, reason = "line counts far below 2^24")]
		let (top, height, total_h) = (first as f32 * h, count as f32 * h, total as f32 * h);
		ui.style(self.root).set(P::Height, total_h);
		ui.set_style(inner.rows_el, InlineStyle::new().with(P::Top, top).with(P::Height, height));
		if !inner.stale && inner.window == (first, count) {
			return;
		}
		inner.window = (first, count);
		inner.repaint(ui);
	}

	/// The output as plain text, lines joined by `\n` (soft wraps joined).
	pub fn text(&self) -> String {
		self.inner.borrow().screen.scrollback_text()
	}

	/// The hyperlink (OSC 8) under px (`x`, `y`) of the element, if any.
	pub fn link_at(&mut self, x: f32, y: f32) -> Option<String> {
		let mut inner = self.inner.borrow_mut();
		let m = inner.metrics()?;
		if x < 0.0 || y < 0.0 || m.w <= 0.0 || m.h <= 0.0 {
			return None;
		}
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative pixel offsets"
		)]
		let (line, col) = ((y / m.h) as usize, (x / m.w) as u16);
		if line >= inner.lines() {
			return None;
		}
		let runs = inner.extract(line, 1).pop()?;
		let run = runs
			.iter()
			.find(|r| (r.col..r.col + r.cols).contains(&col))?;
		(run.link != 0)
			.then(|| inner.screen.hyperlink(run.link).map(str::to_owned))
			.flatten()
	}
}

impl Inner {
	/// The cell size, once set.
	const fn metrics(&self) -> Option<Metrics> {
		self.metrics
	}

	/// [`Mini::lines`].
	fn lines(&self) -> usize {
		let history = self.screen.history_len();
		let rows = self.screen.rows();
		let used = (0..rows)
			.rev()
			.find(|&r| !self.screen.runs(r).is_empty())
			.map_or_default(|r| r + 1);
		let cursor = self
			.screen
			.cursor()
			.map_or_default(|(r, c)| if c > 0 { r + 1 } else { r });
		history + usize::from(used.max(cursor))
	}

	/// Extracts the shown window's rows again (their text and selection)
	/// and repaints them when they changed.
	fn repaint(&mut self, doc: &mut Document) {
		self.stale = false;
		let (first, count) = self.window;
		let runs = self.extract(first, count);
		let changed = doc
			.painted_mut::<Frame>(self.rows_el)
			.is_some_and(|mut frame| {
				frame.rows.resize_with(runs.len(), Row::default);
				let mut changed = false;
				for (row, runs) in frame.rows.iter_mut().zip(runs) {
					changed |= row.set(runs);
				}
				changed
			});
		if changed {
			doc.mark_paint(self.rows_el);
		}
	}

	/// The runs of lines `first .. first + count`, reading the scrollback
	/// through the display offset one screenful at a time; lines past the
	/// screen's last row are not returned.
	fn extract(&mut self, first: usize, count: usize) -> Vec<Vec<Run>> {
		let history = self.screen.history_len();
		let rows = usize::from(self.screen.rows());
		let count = count.min((history + rows).saturating_sub(first));
		let mut out = Vec::with_capacity(count);
		let mut line = first;
		while out.len() < count {
			let row = self.reveal(line);
			for r in usize::from(row)..rows {
				if out.len() == count {
					break;
				}
				#[expect(clippy::cast_possible_truncation, reason = "r < SCREEN_ROWS")]
				out.push(self.screen.runs(r as u16));
				line += 1;
			}
		}
		self.scroll_to(0);
		out
	}

	/// Scrolls the display so line `line` shows and returns its visible row
	/// (the screen's selection and runs take visible rows).
	fn reveal(&mut self, line: usize) -> u16 {
		let history = self.screen.history_len();
		// Line `line` is visible row `line - (history - offset)`.
		let offset = history.saturating_sub(line);
		self.scroll_to(offset);
		u16::try_from(line - (history - offset)).unwrap_or(u16::MAX)
	}

	/// Sets the display offset to `offset` lines up.
	fn scroll_to(&mut self, offset: usize) {
		let now = self.screen.display_offset();
		if now == offset {
			return;
		}
		let delta =
			i64::try_from(offset).unwrap_or(i64::MAX) - i64::try_from(now).unwrap_or(i64::MAX);
		self
			.screen
			.scroll_display(i32::try_from(delta).unwrap_or(i32::MAX));
	}

	/// The (line, column) under viewport point (`x`, `y`) of an element
	/// whose top-left is at `origin`, clamped to the output; `None` before
	/// there is any.
	fn cell_at(&self, origin: gfx::Rect, x: f32, y: f32) -> Option<(usize, u16)> {
		let m = self.metrics().filter(|m| m.w > 0.0 && m.h > 0.0)?;
		let last = self.lines().checked_sub(1)?;
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			clippy::cast_precision_loss,
			reason = "clamped to the output before the casts; line counts far below 2^24"
		)]
		let at = (
			((y - origin.y) / m.h).floor().clamp(0.0, last as f32) as usize,
			((x - origin.x) / m.w)
				.floor()
				.clamp(0.0, f32::from(self.screen.cols().saturating_sub(1))) as u16,
		);
		Some(at)
	}

	/// A primary press at cell `at` with `clicks` and `shift`: a double
	/// click selects the word, a triple click the line, shift extends the
	/// selection and a plain press drops it; a drag goes on from here.
	fn press(&mut self, at: (usize, u16), clicks: u32, shift: bool) {
		let selecting = match clicks {
			2 => {
				let row = self.reveal(at.0);
				self.screen.select_word((row, at.1));
				self.mode = SelectionMode::Word;
				true
			},
			n if n >= 3 => {
				let row = self.reveal(at.0);
				self.screen.select_line(row);
				self.mode = SelectionMode::Line;
				true
			},
			_ if shift && self.screen.has_selection() => {
				self.extend(at);
				true
			},
			_ => {
				self.screen.clear_selection();
				self.mode = SelectionMode::Char;
				false
			},
		};
		self.scroll_to(0);
		self.drag = Some(Drag { from: at, at, selecting });
	}

	/// Moves a drag's loose end to cell `at`: the first move of a plain
	/// drag off its cell selects from the press, later ones (and word or
	/// line drags) extend from the anchor. Whether the selection changed.
	fn drag_to(&mut self, at: (usize, u16)) -> bool {
		let Some(drag) = self.drag else {
			return false;
		};
		if drag.at == at {
			return false;
		}
		let selecting = if drag.selecting {
			self.extend(at);
			true
		} else if at != drag.from {
			// Anchor at the press, then reach `at`: the two may not show in
			// one screenful.
			let row = self.reveal(drag.from.0);
			self.screen.select((row, drag.from.1), (row, drag.from.1));
			self.extend(at);
			true
		} else {
			false
		};
		self.scroll_to(0);
		self.drag = Some(Drag { at, selecting, ..drag });
		true
	}

	/// Extends the selection from its anchor to cell `at` by the mode.
	fn extend(&mut self, at: (usize, u16)) {
		let row = self.reveal(at.0);
		self.screen.extend_selection((row, at.1), self.mode);
	}
}

impl PaintedSelection for Claim {
	fn text(&self) -> String {
		self
			.0
			.try_borrow()
			.ok()
			.and_then(|inner| inner.screen.selection_text())
			.unwrap_or_default()
	}

	fn rects(&self, doc: &Document) -> Vec<gfx::Rect> {
		let Ok(inner) = self.0.try_borrow() else {
			return Vec::new();
		};
		let Some(m) = inner.metrics() else {
			return Vec::new();
		};
		if !doc.contains(inner.rows_el) {
			return Vec::new();
		}
		let origin = doc.rect_now(inner.rows_el);
		let Some(frame) = doc.painted::<Frame>(inner.rows_el) else {
			return Vec::new();
		};
		frame
			.rows
			.iter()
			.enumerate()
			.filter_map(|(r, row)| {
				let selected = || row.runs.iter().flatten().filter(|run| run.selected);
				let from = selected().map(|run| run.col).min()?;
				let to = selected().map(|run| run.col + run.cols).max()?;
				#[expect(clippy::cast_precision_loss, reason = "row counts far below 2^24")]
				let top = origin.y + r as f32 * m.h;
				Some(gfx::Rect::new(
					f32::from(from).mul_add(m.w, origin.x),
					top,
					f32::from(to - from) * m.w,
					m.h,
				))
			})
			.collect()
	}

	fn release(&self, doc: &mut Document) {
		let Ok(mut inner) = self.0.try_borrow_mut() else {
			return;
		};
		inner.drag = None;
		if inner.screen.has_selection() {
			inner.screen.clear_selection();
			inner.repaint(doc);
		}
	}
}

/// Hooks the pointer of mini terminal `root`: a primary press makes its
/// selection the document's and selects (see the module docs), moves while
/// it is down drag the selection, and the release or a cancel ends the drag.
/// Secondary presses (the context menu) and touches (fingers, and pens
/// where they touch the screen) leave the selection alone.
fn hook<A: HasUi>(ui: &mut Ui<A>, root: NodeId, inner: &Rc<RefCell<Inner>>) {
	let claim: Rc<dyn PaintedSelection> = Rc::new(Claim(Rc::clone(inner)));
	let pressed = Rc::clone(inner);
	ui.on(root, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
		if ev.button != PointerButton::Primary || app.ui().direct(ev.pointer) || crate::secondary(ev)
		{
			return;
		}
		// No document selection starts under the press: this one is.
		ev.prevent();
		let ui = app.ui();
		ui.claim_selection(Rc::clone(&claim));
		let origin = ui.rect(root);
		let Ok(mut inner) = pressed.try_borrow_mut() else {
			return;
		};
		let Some(at) = inner.cell_at(origin, ev.x, ev.y) else {
			inner.drag = None;
			return;
		};
		inner.press(at, ev.clicks, ev.mods.shift);
		inner.repaint(ui);
	});
	let moved = Rc::clone(inner);
	ui.on(root, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
		if moved
			.try_borrow()
			.ok()
			.is_none_or(|inner| inner.drag.is_none())
		{
			return;
		}
		let ui = app.ui();
		let origin = ui.rect(root);
		let Ok(mut inner) = moved.try_borrow_mut() else {
			return;
		};
		if let Some(at) = inner.cell_at(origin, ev.x, ev.y)
			&& inner.drag_to(at)
		{
			inner.repaint(ui);
		}
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		let released = Rc::clone(inner);
		ui.on(root, kind, move |_app: &mut A, _ev: &mut Event| {
			if let Ok(mut inner) = released.try_borrow_mut() {
				inner.drag = None;
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use std::fmt::Write as _;

	use stencil_ui::input::selection_text;

	use super::*;

	/// A host for the pointer handlers.
	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// A mini terminal with 10×20 px cells in a fresh document.
	fn mounted() -> (App, Mini) {
		let mut app = App { ui: Ui::new() };
		let body = app.ui.document().body();
		let mut mini = Mini::mount(&mut app.ui, body);
		mini.set_cell(&mut app.ui, 12, (10.0, 20.0), 10.0);
		(app, mini)
	}

	/// A click below the output (the element can be taller than its lines)
	/// finds no link instead of spinning in `extract`; one on the link row
	/// still finds it.
	#[test]
	fn link_at_past_output() {
		let (_app, mut mini) = mounted();
		mini.feed(b"\x1b]8;;https://stencil.so\x1b\\link\x1b]8;;\x1b\\\r\n");
		assert_eq!(mini.link_at(5.0, 5.0).as_deref(), Some("https://stencil.so"));
		assert_eq!(mini.link_at(5.0, 20.0 * 30.0), None);
		assert!(mini.inner.borrow_mut().extract(1_000, 5).is_empty());
	}

	/// A drag selects linearly from the press to the pointer's cell, lines
	/// apart in the scrollback included, one line of text per output line;
	/// a plain press alone selects nothing.
	#[test]
	fn drag_selects_across_the_scrollback() {
		let (_app, mut mini) = mounted();
		mini.set_cols(10);
		for i in 0..60 {
			mini.feed(format!("line {i}\r\n").as_bytes());
		}
		let mut inner = mini.inner.borrow_mut();
		inner.press((3, 5), 1, false);
		assert!(!inner.screen.has_selection());
		assert!(inner.drag_to((50, 3)));
		let mut want = String::from("3\n");
		for i in 4..50 {
			let _ = writeln!(want, "line {i}");
		}
		want.push_str("line");
		assert_eq!(inner.screen.selection_text().as_deref(), Some(want.as_str()));
		assert_eq!(inner.screen.display_offset(), 0, "reading rows sees the live screen");
	}

	/// A double click's word is the document's selection, so copying takes
	/// it, until the document clears it, which drops the highlight too.
	#[test]
	fn the_selection_is_the_documents_until_cleared() {
		let (mut app, mut mini) = mounted();
		mini.feed(b"alpha beta\r\n");
		app.ui
			.claim_selection(Rc::new(Claim(Rc::clone(&mini.inner))));
		mini.inner.borrow_mut().press((0, 7), 2, false);
		assert_eq!(selection_text(&app.ui), "beta");
		app.ui.clear_selection();
		assert_eq!(selection_text(&app.ui), "");
		assert!(!mini.inner.borrow().screen.has_selection());
	}
}
