//! The code view's overlay scrollbar: kit's geometry
//! ([`stencil_kit::scrollbar`], `f64` content) drawn by a painter, so a
//! scroll frame only repaints the bar — no inline style is rewritten. The
//! thumb and the find-match ticks share the track; CSS styles the track
//! (fade in/out, widening under the pointer and while dragged) through the
//! bar element's classes and `--ed-thumb` / `--ed-tick`.

use std::{cell::RefCell, rc::Rc};

use stencil_kit::scrollbar;
use stencil_ui::{
	PaintCx, Painter,
	color::Rgba,
	css::{Property, Value},
	gfx,
};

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
	/// The track height the thumb was last computed for (px).
	track:   f32,
	/// Match ticks as visual rows, sorted.
	ticks:   Vec<u64>,
	/// Ticks changed since the last check.
	changed: bool,
	/// Thumb and tick colours with the property texts they came from.
	colors:  [(Option<Box<str>>, Rgba); 2],
}

/// The colour of custom property `name`, re-parsed only when its text
/// changed since `cached`.
fn color(
	style: &stencil_ui::ComputedStyle,
	name: &str,
	cached: &mut (Option<Box<str>>, Rgba),
) -> Rgba {
	let now = style.var(name);
	if cached.0.as_deref() != now || cached.0.is_none() {
		cached.0 = Some(now.unwrap_or_default().into());
		cached.1 = match now.map(|v| stencil_ui::css::parse_value(Property::Color, v.trim())) {
			Some(Ok(Value::Color(c))) => c,
			_ => Rgba::new(0.5, 0.5, 0.5, 0.5),
		};
	}
	cached.1
}

impl BarFrame {
	/// Sets the geometry; true when it changed.
	pub fn set(&mut self, view: f64, total: f64, offset: f64, rows: u64) -> bool {
		let changed = (view, total, offset, rows) != (self.view, self.total, self.offset, self.rows);
		(self.view, self.total, self.offset, self.rows) = (view, total, offset, rows);
		changed
	}

	/// Replaces the match ticks (visual rows, sorted); at most [`TICKS`]
	/// are kept, evenly.
	pub fn set_ticks(&mut self, rows: impl Iterator<Item = u64>) {
		let before = self.ticks.len();
		let mut same = true;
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

	/// The thumb's (top, length) in the last painted track.
	pub fn thumb(&self) -> Option<(f32, f32)> {
		scrollbar::thumb(self.track, self.view, self.total, self.offset)
	}
}

/// A painter drawing `frame` in the bar element's content box.
pub fn painter(frame: Rc<RefCell<BarFrame>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut f = frame.borrow_mut();
		let track = cx.content;
		f.track = track.h;
		let thumb = color(cx.style, "--ed-thumb", &mut f.colors[0]);
		let tick = color(cx.style, "--ed-tick", &mut f.colors[1]);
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
	})
}
