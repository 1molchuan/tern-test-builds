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
//! let bytes = b"status\t\x1b[32mok\x1b[0m\r\n";
//! let mut mini = Mini::mount(doc, parent, 3);
//! mini.set_cell(doc, 12, Size::new(7.2, 17.0), 7.2);
//! mini.feed(bytes);
//! let cols = mini.cols_for(640.0).unwrap();
//! mini.fit(cols, 3, |mini| mini.feed(bytes));
//! mini.show(doc, 0, mini.lines(), mini.lines());
//! ```

use std::{cell::RefCell, num::NonZeroU8, rc::Rc};

use stencil_math::Size;
use stencil_term::{Config, Run, Screen, SelectionMode};
use stencil_ui::{
	Document, Event, EventKind, InlineStyle, NodeId, PointerButton, Tag,
	css::{Length, Property as P},
	gfx,
	input::PaintedSelection,
};

use crate::{
	Metrics,
	paint::{Frame, Row, Source},
	pointer::shown_scale,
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
	inner:     Rc<RefCell<Inner>>,
	/// `.tv-mini`: as tall as the output.
	root:      NodeId,
	/// Default tab stop interval of this output screen.
	tab_width: NonZeroU8,
	/// Resizing output that contained HT must parse it at the new stops.
	has_tabs:  bool,
}

/// What a [`Mini`] shares with its handlers and its [`Claim`].
struct Inner {
	/// A mirrored screen has only a viewport; paint its changed rows by stamp.
	mirrored: bool,
	/// The output, parsed.
	screen:   Screen,
	/// The cell size, once set (the painted [`Frame`]'s too).
	metrics:  Option<Metrics>,
	/// `.tv-mini-rows`: the painted window, offset to its first row; its
	/// [`Frame`] holds the shown window's rows.
	rows_el:  NodeId,
	/// The shown window: first line and line count.
	window:   (usize, usize),
	/// Whether rows changed since the window was last extracted.
	stale:    bool,
	/// Last cell under the pointer while dragging.
	drag:     Option<(usize, u16)>,
	/// What the last press selected by (double click: words, triple:
	/// lines), which a drag and a shift-click extend by.
	mode:     SelectionMode,
}

/// The selection of one [`Mini`] as the document's
/// ([`Document::claim_selection`]).
struct Claim(Rc<RefCell<Inner>>);

fn screen(cols: u16, tab_width: NonZeroU8) -> Screen {
	let config =
		Config { output_tab_width: Some(tab_width), scrollback_lines: HISTORY, ..Config::default() };
	Screen::with_config(cols, SCREEN_ROWS, config)
}

impl Mini {
	/// Mounts an empty mini terminal (80 columns until [`Mini::fit`]) into
	/// `parent`, with a tab stop every `tab_width` columns (at least one).
	pub fn mount(doc: &mut Document, parent: NodeId, tab_width: u8) -> Self {
		let root = doc.create(Tag::Div);
		doc.add_class(root, "tv-mini");
		let rows_el = doc.create(Tag::Div);
		doc.add_class(rows_el, "tv-mini-rows");
		doc.append(root, rows_el);
		doc.append(parent, root);
		doc.set_painted(rows_el, Frame::default());
		let tab_width = NonZeroU8::new(tab_width).unwrap_or(NonZeroU8::MIN);
		let inner = Rc::new(RefCell::new(Inner {
			mirrored: false,
			screen: screen(80, tab_width),
			metrics: None,
			rows_el,
			window: (0, 0),
			stale: true,
			drag: None,
			mode: SelectionMode::Char,
		}));
		hook(doc, root, &inner);
		Self { inner, root, tab_width, has_tabs: false }
	}

	/// The `.tv-mini` element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Parses more output.
	pub fn feed(&mut self, bytes: &[u8]) {
		self.has_tabs = self.has_tabs || bytes.contains(&b'\t');
		let mut inner = self.inner.borrow_mut();
		inner.mirrored = false;
		inner.screen.feed(bytes);
		inner.stale = true;
	}

	/// Show a live terminal's current viewport without attaching an input
	/// route. Its cells are mirrored; the selection belongs to this view.
	pub fn mirror(&mut self, doc: &mut Document, source: &Screen) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.screen.mirror_cells(source);
			inner.mirrored = true;
			inner.stale = true;
			let recolor = doc
				.painted_mut::<Frame>(inner.rows_el)
				.is_some_and(|mut frame| {
					if frame.palette.palette_table() == source.palette().palette_table() {
						return false;
					}
					frame.palette.clone_from(source.palette());
					frame.invalidate();
					true
				});
			if recolor {
				doc.mark_paint(inner.rows_el);
			}
		}
		let rows = usize::from(source.rows());
		self.show(doc, 0, rows, rows);
	}

	/// Forgets all output (keeps the columns and tab stops).
	pub fn clear(&mut self) {
		self.reset(self.cols());
	}

	fn reset(&mut self, cols: u16) {
		self.has_tabs = false;
		let mut inner = self.inner.borrow_mut();
		inner.screen = screen(cols, self.tab_width);
		inner.mirrored = false;
		inner.drag = None;
		inner.stale = true;
	}

	/// Uses the host terminal's cell: font size `font` px, cells `w`×`h` px
	/// for a face advancing `advance` px (its glyphs centered in cells its
	/// Cell width made narrower or wider, [`crate::Cell::advance`]). Rows
	/// repaint at the new size.
	pub fn set_cell(&mut self, doc: &mut Document, font: u16, size: Size, advance: f32) {
		let m = Metrics { font, w: size.w, h: size.h, advance };
		let mut inner = self.inner.borrow_mut();
		if inner.metrics == Some(m) {
			return;
		}
		inner.metrics = Some(m);
		doc.update_painted::<Frame, _>(inner.rows_el, |frame| {
			frame.metrics = Some(m);
			frame.invalidate();
		});
		inner.stale = true;
		drop(inner);
		doc.style(self.root)
			.var("--tv-fs", Length::Px(f32::from(font)))
			.var("--tv-lh", Length::Px(size.h));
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

	/// Fits the output to `cols` columns and `tab_width`-column stops.
	/// A stop change, or a resize after HT, needs the original output again:
	/// `replay` feeds it into the new empty screen. Other resizes reflow in
	/// place. An unchanged fit keeps the screen and its selection untouched.
	pub fn fit(&mut self, cols: u16, tab_width: u8, replay: impl FnOnce(&mut Self)) {
		let tab_width = NonZeroU8::new(tab_width).unwrap_or(NonZeroU8::MIN);
		let cols = cols.max(1);
		if self.tab_width == tab_width && self.cols() == cols {
			return;
		}
		if self.tab_width != tab_width || self.has_tabs {
			self.tab_width = tab_width;
			self.reset(cols);
			replay(self);
		} else {
			let mut inner = self.inner.borrow_mut();
			inner.screen.resize(cols, SCREEN_ROWS);
			inner.stale = true;
		}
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
	pub fn show(&mut self, doc: &mut Document, first: usize, count: usize, total: usize) {
		let _span = tracing::trace_span!("mini_update", count).entered();
		let mut inner = self.inner.borrow_mut();
		let lines = inner.lines();
		let first = first.min(lines);
		let count = count.min(lines - first);
		let h = inner.metrics().map_or_default(|m| m.h);
		#[expect(clippy::cast_precision_loss, reason = "line counts far below 2^24")]
		let (top, height, total_h) = (first as f32 * h, count as f32 * h, total as f32 * h);
		doc.style(self.root).set(P::Height, total_h);
		doc.set_style(inner.rows_el, InlineStyle::new().with(P::Top, top).with(P::Height, height));
		if !inner.stale && inner.window == (first, count) {
			return;
		}
		inner.window = (first, count);
		inner.repaint(doc);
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
		if self.mirrored {
			return usize::from(self.screen.rows());
		}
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
		if self.mirrored {
			let screen = self.screen.shown();
			let changed = doc
				.painted_mut::<Frame>(self.rows_el)
				.is_some_and(|mut frame| {
					let mut changed = frame.rows.len() != count;
					frame.rows.resize_with(count, Row::default);
					for (i, row) in frame.rows.iter_mut().enumerate() {
						let at = u16::try_from(first + i).expect("visible row");
						changed |= row.set_from(
							Source { stamp: screen.row_stamp(at), abs: screen.abs_row(at) },
							|| screen.runs(at),
						);
					}
					changed
				});
			if changed {
				doc.mark_paint(self.rows_el);
			}
			return;
		}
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
	/// whose top-left is at `origin`, shown `zoom` times its layout size
	/// ([`shown_scale`]), clamped to the output; `None` before there is
	/// any.
	fn cell_at(&self, origin: gfx::Rect, zoom: f32, x: f32, y: f32) -> Option<(usize, u16)> {
		let m = self.metrics().filter(|m| m.w > 0.0 && m.h > 0.0)?;
		let (x, y) = ((x - origin.x) / zoom, (y - origin.y) / zoom);
		let last = self.lines().checked_sub(1)?;
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			clippy::cast_precision_loss,
			reason = "clamped to the output before the casts; line counts far below 2^24"
		)]
		let at = (
			(y / m.h).floor().clamp(0.0, last as f32) as usize,
			(x / m.w)
				.floor()
				.clamp(0.0, f32::from(self.screen.cols().saturating_sub(1))) as u16,
		);
		Some(at)
	}

	/// A primary press at cell `at` with `clicks` and `shift`: a double
	/// click selects the word, a triple click the line, shift extends the
	/// selection and a plain press drops it; a drag goes on from here.
	fn press(&mut self, at: (usize, u16), clicks: u32, shift: bool) {
		let row = self.reveal(at.0);
		match clicks {
			2 => {
				self.screen.select_word((row, at.1));
				self.mode = SelectionMode::Word;
			},
			n if n >= 3 => {
				self.screen.select_line(row);
				self.mode = SelectionMode::Line;
			},
			_ if shift && self.screen.has_selection() => {
				self.screen.extend_selection((row, at.1), self.mode);
			},
			_ => {
				self.screen.begin_selection((row, at.1));
				self.mode = SelectionMode::Char;
			},
		}
		self.scroll_to(0);
		self.drag = Some(at);
	}

	/// Moves a drag's loose end to cell `at`: the first move of a plain
	/// drag off its cell selects from the press, later ones (and word or
	/// line drags) extend from the anchor. Whether the selection changed.
	fn drag_to(&mut self, at: (usize, u16)) -> bool {
		if self.drag.is_none_or(|last| last == at) {
			return false;
		}
		let row = self.reveal(at.0);
		self.screen.extend_selection((row, at.1), self.mode);
		self.scroll_to(0);
		self.drag = Some(at);
		true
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
		let origin = doc.rect_now(inner.rows_el).raw();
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
		inner.screen.finish_selection();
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
fn hook(doc: &mut Document, root: NodeId, inner: &Rc<RefCell<Inner>>) {
	let claim: Rc<dyn PaintedSelection> = Rc::new(Claim(Rc::clone(inner)));
	let pressed = Rc::clone(inner);
	doc.on_event(root, EventKind::PointerDown, move |doc: &mut Document, ev: &mut Event| {
		if ev.button != PointerButton::Primary
			|| doc.direct(ev.pointer)
			|| crate::pointer::secondary(ev)
		{
			return;
		}
		// No document selection starts under the press: this one is.
		ev.prevent();
		doc.claim_selection(Rc::clone(&claim));
		let (origin, zoom) = (doc.rect(root).raw(), shown_scale(doc, root));
		let Ok(mut inner) = pressed.try_borrow_mut() else {
			return;
		};
		let Some(at) = inner.cell_at(origin, zoom, ev.x, ev.y) else {
			inner.drag = None;
			return;
		};
		inner.press(at, ev.clicks, ev.mods.shift);
		inner.repaint(doc);
	});
	let moved = Rc::clone(inner);
	doc.on_event(root, EventKind::PointerMove, move |doc: &mut Document, ev: &mut Event| {
		if moved
			.try_borrow()
			.ok()
			.is_none_or(|inner| inner.drag.is_none())
		{
			return;
		}
		let (origin, zoom) = (doc.rect(root).raw(), shown_scale(doc, root));
		let Ok(mut inner) = moved.try_borrow_mut() else {
			return;
		};
		if let Some(at) = inner.cell_at(origin, zoom, ev.x, ev.y)
			&& inner.drag_to(at)
		{
			inner.repaint(doc);
		}
	});
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		let released = Rc::clone(inner);
		doc.on_event(root, kind, move |_doc: &mut Document, _ev: &mut Event| {
			if let Ok(mut inner) = released.try_borrow_mut() {
				inner.drag = None;
				inner.screen.finish_selection();
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use std::fmt::Write as _;

	use stencil_ui::input::selection_text;

	use super::*;

	/// A mini terminal with 10×20 px cells in a fresh document.
	fn mounted() -> (Document, Mini) {
		let mut doc = Document::new();
		let body = doc.body();
		let mut mini = Mini::mount(&mut doc, body, 3);
		mini.set_cell(&mut doc, 12, Size::new(10.0, 20.0), 10.0);
		(doc, mini)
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
		mini.fit(10, 3, |_| unreachable!());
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

	#[test]
	fn native_leaf_terminal_mirrors_visible_cells_and_keeps_its_own_selection() {
		let (mut doc, mut mini) = mounted();
		let mut source = Screen::new(12, 3);
		source.feed(b"alpha beta\r\nsecond");
		mini.mirror(&mut doc, &source);
		mini.inner.borrow_mut().press((0, 7), 2, false);
		let claim = Claim(Rc::clone(&mini.inner));
		assert_eq!(claim.text(), "beta");
		assert!(!source.has_selection());
		source.feed(b"\r\nthird");
		mini.mirror(&mut doc, &source);
		assert!(mini.text().contains("third"));
		assert_eq!(claim.text(), "beta");
		source.feed(b"\r\nfourth");
		mini.mirror(&mut doc, &source);
		assert!(!mini.text().contains("alpha"));
		assert_eq!(claim.text(), "");
	}

	/// Dragging within a tab highlights and copies the whole tab. Shift
	/// extends to the adjacent real spaces without turning them into a tab.
	#[test]
	fn a_tab_is_one_painted_selection_unit() {
		let (mut doc, mut mini) = mounted();
		let bytes = b"\t  x";
		mini.feed(bytes);
		let claim = Claim(Rc::clone(&mini.inner));
		mini.inner.borrow_mut().press((0, 1), 1, false);
		mini.inner.borrow_mut().drag_to((0, 2));
		mini.fit(80, 3, |_| unreachable!());
		mini.show(&mut doc, 0, 1, 1);
		assert_eq!(claim.text(), "\t");
		assert_eq!(claim.rects(&doc)[0].w, 30.0);
		mini.inner.borrow_mut().press((0, 4), 1, true);
		assert_eq!(claim.text(), "\t  ");
	}

	/// A stop depends on the column reached *after* wrapping. Changing the
	/// tab or wrap width recomputes it from the stream rather than carrying
	/// the previous row's gap across the wrap.
	#[test]
	fn tab_stops_follow_wrap_and_preference_changes() {
		let (_app, mut mini) = mounted();
		let bytes = b"abcdefg\tX";
		mini.feed(bytes);
		assert_eq!(mini.inner.borrow().screen.cursor(), Some((0, 10)));
		mini.fit(6, 3, |mini| mini.feed(bytes));
		assert_eq!(mini.inner.borrow().screen.cursor(), Some((1, 4)));
		mini.fit(6, 4, |mini| mini.feed(bytes));
		assert_eq!(mini.inner.borrow().screen.cursor(), Some((1, 5)));
	}

	/// A double click's word is the document's selection, so copying takes
	/// it, until the document clears it, which drops the highlight too.
	#[test]
	fn the_selection_is_the_documents_until_cleared() {
		let (mut doc, mut mini) = mounted();
		mini.feed(b"alpha beta\r\n");
		doc.claim_selection(Rc::new(Claim(Rc::clone(&mini.inner))));
		mini.inner.borrow_mut().press((0, 7), 2, false);
		assert_eq!(selection_text(&doc), "beta");
		doc.clear_selection();
		assert_eq!(selection_text(&doc), "");
		assert!(!mini.inner.borrow().screen.has_selection());
	}
}
