//! The minimap: a thin rail beside the rows painting the change bands of
//! the whole document scaled to its height, the viewport window, the
//! current hunk and find hits. Pressing (and dragging) on it scrolls there.
//! Over the whole file it paints the code view's changes by line
//! ([`file_marks`]) and scrubs the code view.

use std::{cell::RefCell, rc::Rc};

use stencil_color::{Rgb8, Rgba};
use stencil_ui::{Event, PaintCx, PointerButton, ScrollBehavior, gfx};

use super::{
	Kraken,
	model::{self, Band, Vis},
};

/// What the minimap paints.
#[derive(Clone, Debug, Default)]
pub struct Mini {
	/// Change runs over the visual rows: `(first, count, band)`.
	bands:    Vec<(usize, usize, Band)>,
	/// Visual rows.
	total:    usize,
	/// Viewport: first visible row and rows visible (fractional).
	pub view: (f32, f32),
	/// The current hunk's visual rows.
	hunk:     Option<(usize, usize)>,
	/// Visual rows of find hits, and of the current one.
	hits:     Vec<usize>,
	/// The current hit's visual row.
	cur:      Option<usize>,
	/// Dark theme colours.
	dark:     bool,
	/// A press is scrubbing.
	drag:     bool,
}

impl Mini {
	/// Forgets everything (nothing to paint).
	pub fn clear(&mut self) {
		*self = Self::default();
	}
}

/// Installs the painter on the rail.
pub fn install(app: &mut Kraken) {
	let mini = Rc::clone(&app.diff.body.mini);
	let node = app.diff.n.mini;
	app.ui
		.set_painter(node, Some(Rc::new(move |cx: &mut PaintCx<'_>| paint(cx, &mini))));
}

/// A colour from 8-bit channels and alpha.
fn rgba(r: u8, g: u8, b: u8, a: f32) -> gfx::Paint {
	gfx::Paint::Solid(Rgba::from(Rgb8::new(r, g, b)).with_alpha(a))
}

/// Paints the rail.
fn paint(cx: &mut PaintCx<'_>, mini: &RefCell<Mini>) {
	let m = mini.borrow();
	if m.total == 0 {
		return;
	}
	let c = cx.content;
	let total = m.total as f32;
	let y = |i: f32| c.y + (i / total).clamp(0.0, 1.0) * c.h;
	let (view, edge, add, del, chg, hunk, hit) = if m.dark {
		(
			rgba(255, 255, 255, 0.06),
			rgba(255, 255, 255, 0.16),
			rgba(62, 207, 142, 0.75),
			rgba(255, 97, 102, 0.75),
			rgba(245, 165, 36, 0.75),
			rgba(79, 134, 255, 1.0),
			rgba(250, 204, 21, 1.0),
		)
	} else {
		(
			rgba(24, 26, 44, 0.06),
			rgba(24, 26, 44, 0.16),
			rgba(47, 174, 116, 0.8),
			rgba(229, 72, 77, 0.8),
			rgba(217, 138, 11, 0.8),
			rgba(61, 111, 255, 1.0),
			rgba(234, 179, 8, 1.0),
		)
	};
	let (top, rows) = m.view;
	if rows < total {
		let (a, z) = (y(top), y(top + rows));
		let h = (z - a).max(14.0);
		let a = a.min(c.y + c.h - h);
		cx.scene
			.fill(gfx::Rect::new(c.x, a, c.w, h), gfx::Radii::all(4.0), &view);
		cx.scene
			.fill(gfx::Rect::new(c.x, a, c.w, 1.0), gfx::Radii::ZERO, &edge);
		cx.scene
			.fill(gfx::Rect::new(c.x, a + h - 1.0, c.w, 1.0), gfx::Radii::ZERO, &edge);
	}
	for &(first, n, band) in &m.bands {
		let paint = match band {
			Band::Added => &add,
			Band::Deleted => &del,
			Band::Changed => &chg,
		};
		let (a, z) = (y(first as f32), y((first + n) as f32));
		cx.scene.fill(
			gfx::Rect::new(c.x + 4.0, a, c.w - 7.0, (z - a).max(2.0)),
			gfx::Radii::all(1.0),
			paint,
		);
	}
	if let Some((a, z)) = m.hunk {
		let (a, z) = (y(a as f32), y(z as f32));
		cx.scene.fill(
			gfx::Rect::new(c.x + 0.5, a, 2.0, (z - a).max(4.0)),
			gfx::Radii::all(1.0),
			&hunk,
		);
	}
	for &h in &m.hits {
		let tall = if m.cur == Some(h) { 3.0 } else { 2.0 };
		cx.scene.fill(
			gfx::Rect::new(c.x + c.w - 3.0, y(h as f32), 3.0, tall),
			gfx::Radii::ZERO,
			&hit,
		);
	}
}

/// Recomputes the bands for new rows.
pub fn rebuild(app: &mut Kraken, dark: bool) {
	let b = &app.diff.body;
	let layout = b.layout();
	let bands = b
		.doc_ref()
		.map_or_else(Vec::new, |doc| model::bands(layout.len(), |i| model::band(doc, layout.vis[i])));
	let total = layout.len();
	let mut m = b.mini.borrow_mut();
	m.bands = bands;
	m.total = total;
	m.dark = dark;
	drop(m);
	marks(app);
}

/// The whole file's marks: its `lines`, the code view's `hunks` as `(first
/// line, lines, kind)`, the one at the caret and the viewport as fractions
/// of the content `(top, height)`.
pub fn file_marks(
	app: &mut Kraken,
	lines: usize,
	hunks: &[(usize, usize, stencil_editor::code::git::Kind)],
	cur: Option<usize>,
	view: (f32, f32),
) {
	use stencil_editor::code::git::Kind;
	let dark = app.theme == stencil_kit::Theme::Dark;
	let mut m = app.diff.body.mini.borrow_mut();
	m.total = lines.max(1);
	m.dark = dark;
	m.bands = hunks
		.iter()
		.map(|&(first, n, kind)| {
			let band = match kind {
				Kind::Added => Band::Added,
				Kind::Modified => Band::Changed,
				Kind::Deleted => Band::Deleted,
			};
			(first, n, band)
		})
		.collect();
	#[expect(clippy::cast_precision_loss, reason = "line counts as rail positions")]
	let total = m.total as f32;
	m.view = (view.0 * total, view.1 * total);
	m.hunk = cur
		.and_then(|i| hunks.get(i))
		.map(|&(first, n, _)| (first, first + n));
	m.hits.clear();
	m.cur = None;
	drop(m);
	app.ui.mark_paint(app.diff.n.mini);
}

/// Updates the current hunk and find hits.
pub fn marks(app: &mut Kraken) {
	let Some(open) = super::open(app) else {
		return;
	};
	let b = &app.diff.body;
	let layout = b.layout();
	let mut m = b.mini.borrow_mut();
	m.hunk = None;
	m.hits.clear();
	m.cur = None;
	if let Some(doc) = b.doc_ref() {
		if let Some(h) = doc.hunks.get(open.hunk) {
			let start = layout.at(h.row);
			let end = doc
				.hunks
				.get(open.hunk + 1)
				.map_or(layout.len(), |next| layout.at(next.row));
			m.hunk = Some((start, end));
		}
		if let Some(search) = &open.search {
			m.hits = search.hits.iter().map(|&r| layout.at(r)).collect();
			m.cur = search.hits.get(search.cur).map(|&r| layout.at(r));
		}
	}
	drop(m);
	app.ui.mark_paint(app.diff.n.mini);
}

/// Starts scrubbing: scrolls to the pressed row.
pub fn press(app: &mut Kraken, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	app.diff.body.mini.borrow_mut().drag = true;
	app.ui.set_pointer_capture(app.diff.n.mini);
	scrub(app, ev.y, ScrollBehavior::Smooth);
}

/// Follows the pointer while scrubbing.
pub fn drag(app: &mut Kraken, ev: &mut Event) {
	if app.diff.body.mini.borrow().drag {
		scrub(app, ev.y, ScrollBehavior::Instant);
	}
}

/// Ends scrubbing.
pub fn release(app: &mut Kraken, _: &mut Event) {
	app.diff.body.mini.borrow_mut().drag = false;
}

/// Centres the rows on the rail position at viewport `y` and makes the
/// hunk there current.
fn scrub(app: &mut Kraken, y: f32, behavior: ScrollBehavior) {
	let rail = app.ui.rect(app.diff.n.mini);
	if crate::view::editor::shown(app) {
		if rail.h > 0.0 {
			crate::view::editor::scrub(app, ((y - rail.y) / rail.h).clamp(0.0, 1.0));
		}
		return;
	}
	let b = &app.diff.body;
	let total = b.layout().len();
	if total == 0 || rail.h <= 0.0 {
		return;
	}
	let frac = ((y - rail.y) / rail.h).clamp(0.0, 1.0);
	let vis = ((frac * total as f32) as usize).min(total - 1);
	let row = match b.layout().vis[vis] {
		Vis::File { .. } => None,
		v => v.row(),
	};
	let hunk = row.and_then(|row| {
		b.doc_ref()
			.map(|d| d.hunks.iter().rposition(|h| h.row <= row).unwrap_or(0))
	});
	if let Some(hunk) = hunk
		&& let Some(open) = app.session.repo_mut().and_then(|r| r.open.as_mut())
		&& open.hunk != hunk
	{
		open.hunk = hunk;
		app.render();
	}
	let scroll = app.diff.n.scroll;
	let h = app.ui.rect(scroll).h;
	let rh = app.diff.body.row_height();
	let top = (vis as f32).mul_add(rh, -(h / 2.0)).max(0.0);
	app.ui.scroll_to(scroll, 0.0, top, behavior);
}
