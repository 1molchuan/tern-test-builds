//! Small read-only terminals painted inline.
//!
//! A [`Mini`] is a [`stencil_term::Screen`] fed program output, sized to its
//! element's width and painted with the grid painter, one row per line of
//! output and no cursor, selection or input.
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
//! mini.set_cell(ui, 12, 7.2, 17.0);
//! mini.feed(b"\x1b[32mok\x1b[0m\r\n");
//! mini.fit(ui, 640.0);            // columns from the element's width
//! mini.show(ui, 0, mini.lines()); // paint every row
//! ```

use std::{cell::RefCell, rc::Rc};

use stencil_term::{Config, Run, Screen};
use stencil_ui::{
	InlineStyle, NodeId, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	Metrics,
	paint::{Frame, Row, painter},
};

/// Grid rows of the embedded screen; everything above them is scrollback.
/// Programs position within the last screenful only (`\r`, cursor-up
/// progress bars), which this covers.
const SCREEN_ROWS: u16 = 24;
/// Scrollback lines a mini terminal keeps.
const HISTORY: usize = 100_000;

/// One mounted mini terminal (see the module docs).
pub struct Mini {
	/// The output, parsed.
	screen:  Screen,
	/// What the painter draws: the shown window's rows.
	frame:   Rc<RefCell<Frame>>,
	/// `.tv-mini`: as tall as the output.
	root:    NodeId,
	/// `.tv-mini-rows`: the painted window, offset to its first row.
	rows_el: NodeId,
	/// The shown window: first line and line count.
	window:  (usize, usize),
	/// Whether rows changed since the window was last extracted.
	stale:   bool,
}

impl Mini {
	/// Mounts an empty mini terminal (80 columns until [`Mini::fit`]) into
	/// `parent`.
	pub fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "tv-mini");
		let rows_el = ui.create(Tag::Div);
		ui.add_class(rows_el, "tv-mini-rows");
		ui.append(root, rows_el);
		ui.append(parent, root);
		let frame = Rc::new(RefCell::new(Frame::default()));
		ui.set_painter(rows_el, Some(painter(Rc::clone(&frame))));
		let config = Config { scrollback_lines: HISTORY, ..Config::default() };
		Self {
			screen: Screen::with_config(80, SCREEN_ROWS, config),
			frame,
			root,
			rows_el,
			window: (0, 0),
			stale: true,
		}
	}

	/// The `.tv-mini` element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Parses more output.
	pub fn feed(&mut self, bytes: &[u8]) {
		self.screen.feed(bytes);
		self.stale = true;
	}

	/// Forgets all output (keeps the width).
	pub fn clear(&mut self) {
		let config = Config { scrollback_lines: HISTORY, ..Config::default() };
		self.screen = Screen::with_config(self.screen.cols(), SCREEN_ROWS, config);
		self.stale = true;
	}

	/// Uses the host terminal's cell: font size `font` px, cells `w`×`h` px.
	/// Rows repaint at the new size.
	pub fn set_cell<A: 'static>(&mut self, ui: &mut Ui<A>, font: u16, w: f32, h: f32) {
		let m = Metrics { font, w, h };
		let mut frame = self.frame.borrow_mut();
		if frame.metrics == Some(m) {
			return;
		}
		frame.metrics = Some(m);
		frame.invalidate();
		drop(frame);
		ui.style(self.root)
			.var("--tv-fs", Length::Px(f32::from(font)))
			.var("--tv-lh", Length::Px(h));
		self.stale = true;
	}

	/// The columns of cells that fit `width` px (at least 1), `None` before
	/// [`Mini::set_cell`].
	pub fn cols_for(&self, width: f32) -> Option<u16> {
		let m = self.frame.borrow().metrics?;
		if m.w <= 0.0 {
			return None;
		}
		let cols = (width / m.w).floor().clamp(1.0, f32::from(u16::MAX));
		#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to u16")]
		Some(cols as u16)
	}

	/// Rewraps the output to `cols` columns; true when the width changed.
	pub fn set_cols(&mut self, cols: u16) -> bool {
		if cols == self.screen.cols() {
			return false;
		}
		self.screen.resize(cols, SCREEN_ROWS);
		self.stale = true;
		true
	}

	/// Columns the output wraps at.
	pub const fn cols(&self) -> u16 {
		self.screen.cols()
	}

	/// Lines of output: the scrollback plus the screen rows down to the last
	/// one holding text or the cursor.
	pub fn lines(&self) -> usize {
		let history = self.screen.history_len();
		let rows = self.screen.rows();
		let used = (0..rows)
			.rev()
			.find(|&r| !self.screen.runs(r).is_empty())
			.map_or(0, |r| r + 1);
		let cursor = self
			.screen
			.cursor()
			.map_or(0, |(r, c)| if c > 0 { r + 1 } else { r });
		history + usize::from(used.max(cursor))
	}

	/// Row height in px (0 before [`Mini::set_cell`]).
	pub fn line_height(&self) -> f32 {
		self.frame.borrow().metrics.map_or(0.0, |m| m.h)
	}

	/// Paints lines `first .. first + count` (clamped to the output) and
	/// sizes the element to `total` lines; rows outside the window stay
	/// blank.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, first: usize, count: usize, total: usize) {
		let _span = tracing::trace_span!("mini_update", count).entered();
		let lines = self.lines();
		let first = first.min(lines);
		let count = count.min(lines - first);
		let h = self.line_height();
		#[expect(clippy::cast_precision_loss, reason = "line counts far below 2^24")]
		let (top, height, total_h) = (first as f32 * h, count as f32 * h, total as f32 * h);
		ui.style(self.root).set(P::Height, total_h);
		ui.set_style(self.rows_el, InlineStyle::new().with(P::Top, top).with(P::Height, height));
		if !self.stale && self.window == (first, count) {
			return;
		}
		self.window = (first, count);
		self.stale = false;
		let runs = self.extract(first, count);
		let mut frame = self.frame.borrow_mut();
		frame.rows.resize_with(runs.len(), Row::default);
		let mut changed = false;
		for (row, runs) in frame.rows.iter_mut().zip(runs) {
			changed |= row.set(runs);
		}
		drop(frame);
		if changed {
			ui.mark_paint(self.rows_el);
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
			// Line `line` is visible row `line - (history - offset)`.
			let offset = history.saturating_sub(line);
			self.scroll_to(offset);
			let top = history - offset;
			for r in (line - top)..rows {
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

	/// The output as plain text, lines joined by `\n` (soft wraps joined).
	pub fn text(&self) -> String {
		self.screen.scrollback_text()
	}

	/// The hyperlink (OSC 8) under px (`x`, `y`) of the element, if any.
	pub fn link_at(&mut self, x: f32, y: f32) -> Option<String> {
		let m = self.frame.borrow().metrics?;
		if x < 0.0 || y < 0.0 || m.w <= 0.0 || m.h <= 0.0 {
			return None;
		}
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative pixel offsets"
		)]
		let (line, col) = ((y / m.h) as usize, (x / m.w) as u16);
		if line >= self.lines() {
			return None;
		}
		let runs = self.extract(line, 1).pop()?;
		let run = runs
			.iter()
			.find(|r| (r.col..r.col + r.cols).contains(&col))?;
		(run.link != 0)
			.then(|| self.screen.hyperlink(run.link).map(str::to_owned))
			.flatten()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A click below the output (the element can be taller than its lines)
	/// finds no link instead of spinning in `extract`; one on the link row
	/// still finds it.
	#[test]
	fn link_at_past_output() {
		let mut ui = Ui::<()>::new();
		let body = ui.document().body();
		let mut mini = Mini::mount(&mut ui, body);
		mini.set_cell(&mut ui, 12, 10.0, 20.0);
		mini.feed(b"\x1b]8;;https://stencil.so\x1b\\link\x1b]8;;\x1b\\\r\n");
		assert_eq!(mini.link_at(5.0, 5.0).as_deref(), Some("https://stencil.so"));
		assert_eq!(mini.link_at(5.0, 20.0 * 30.0), None);
		assert!(mini.extract(1_000, 5).is_empty());
	}
}
