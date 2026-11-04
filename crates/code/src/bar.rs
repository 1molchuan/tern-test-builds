//! The code view's painted overlay scrollbar.
//!
//! Kit's geometry ([`stencil_kit::scrollbar`], `f64` content) is drawn by a
//! painter, so a scroll frame only repaints the bar — no inline style is
//! rewritten. The thumb and the ticks (find matches, or the selection's
//! occurrences) share the track; CSS styles the track (fade in/out, widening
//! under the pointer and while dragged) through the bar element's classes and
//! `--ed-thumb` / `--ed-tick` / `--ed-occur-tick`.

use std::{cell::RefCell, rc::Rc};

use stencil_kit::scrollbar;
use stencil_ui::{PaintCx, Painted, VarColor, color::Rgba, gfx};

/// Most ticks drawn (one per track pixel at most).
pub const TICKS: usize = 2_048;

/// What the bar painter draws.
#[derive(Default)]
pub struct BarFrame {
	/// Viewport height (px).
	view:    f64,
	/// Content height (px).
	total:   f64,
	/// Scroll offset (px).
	offset:  f64,
	/// Visual rows (tick positions are rows).
	rows:    u64,
	/// Match ticks as visual rows, sorted.
	ticks:   Vec<u64>,
	/// The ticks are the selection's occurrences, not find matches.
	occur:   bool,
	/// Ticks changed since the last check.
	changed: bool,
	/// Thumb, find tick and occurrence tick colors, read from their
	/// properties when they change.
	colors:  [VarColor; 3],
}

/// Thumb and tick color while their property is unset.
const PLAIN: Rgba = Rgba::new(0.5, 0.5, 0.5, 0.5);

impl BarFrame {
	/// Sets the geometry; true when it changed.
	pub fn set(&mut self, view: f64, total: f64, offset: f64, rows: u64) -> bool {
		let changed = (view, total, offset, rows) != (self.view, self.total, self.offset, self.rows);
		(self.view, self.total, self.offset, self.rows) = (view, total, offset, rows);
		changed
	}

	/// Replaces the ticks (visual rows, sorted; `occur`: the selection's
	/// occurrences); at most [`TICKS`] are kept, evenly.
	pub fn set_ticks(&mut self, rows: impl Iterator<Item = u64>, occur: bool) {
		let before = self.ticks.len();
		let mut same = self.occur == occur;
		self.occur = occur;
		let mut n = 0;
		for (i, row) in rows.take(TICKS).enumerate() {
			if self.ticks.get(i) != Some(&row) {
				same = false;
				self.ticks.truncate(i);
				self.ticks.push(row);
			}
			n = i + 1;
		}
		if n < before {
			self.ticks.truncate(n);
			same = false;
		}
		self.changed |= !same;
	}

	/// Whether the ticks changed since the last call.
	pub fn ticks_changed(&mut self) -> bool {
		std::mem::take(&mut self.changed)
	}

	/// The thumb's (top, length) in the current track of height `track` (px).
	pub fn thumb(&self, track: f32) -> Option<(f32, f32)> {
		scrollbar::thumb(track, self.view, self.total, self.offset)
	}
}

/// Painted content drawing a shared `frame` in the bar element's content box.
pub struct BarPainted(pub Rc<RefCell<BarFrame>>);

impl Painted for BarPainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let mut f = self.0.borrow_mut();
		let track = cx.content;
		f.colors[0].sync(cx.style, "--ed-thumb");
		f.colors[1].sync(cx.style, "--ed-tick");
		f.colors[2].sync(cx.style, "--ed-occur-tick");
		let thumb = f.colors[0].get(PLAIN);
		let tick = f.colors[if f.occur { 2 } else { 1 }].get(PLAIN);
		if !f.ticks.is_empty() && f.rows > 0 {
			let tick = gfx::Paint::Solid(tick);
			let mut last = -1.0f32;
			for &row in &f.ticks {
				let y = (track.y + (row as f64 / f.rows as f64 * f64::from(track.h)) as f32).round();
				if y != last {
					cx.scene
						.fill(gfx::Rect::new(track.x, y, track.w, 2.0), gfx::Radii::all(1.0), &tick);
					last = y;
				}
			}
		}
		if let Some((top, len)) = scrollbar::thumb(track.h, f.view, f.total, f.offset) {
			let rect = gfx::Rect::new(track.x, track.y + top, track.w, len);
			cx.scene
				.fill(rect, gfx::Radii::all(track.w * 0.5), &gfx::Paint::Solid(thumb));
		}
	}
}
