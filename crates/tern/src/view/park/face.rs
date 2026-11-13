//! Cards' faces: each parked pane as it last looked.
//!
//! A face is a recording of its pane's fragment (its `.tn-pane` paints into
//! one, `stage`), kept as a still copy ([`thumbs::keep`]) that the card's
//! painter draws at the card's scale: the renderer rasterizes it there, so
//! a face costs no offscreen render.
//!
//! A pane parked from the stage is captured as it leaves: it paints once
//! more out of sight (`.still`, as tab stills do in `thumbs`) and the next
//! paint records it. Later captures lay a parked pane out out of sight at
//! the size of its last capture, draw its grid there without resizing its
//! program ([`surface::refresh_hidden`]) and capture that; while its views
//! are still settling (a pane this window never showed, such as one parked
//! before a restart: their windows measure what they show only after a
//! painted frame), the capture's frame lets them and it is taken again, up
//! to [`SETTLE_TRIES`] times. What a still mounts shows as arrived
//! (`stage.css`). Captures run one at a time from a queue ([`want`]) in the
//! post-layout pass ([`fit`]), never while the hand moves, and only for a
//! card that shows (in the pile's front or the hand): a big deck takes the
//! faces of the few cards in sight, not of every parked pane. A failed one
//! keeps the old face, and like a taken one it marks the screen version it
//! tried ([`stale`]): looking for changed faces never takes an unchanged
//! pane again, so nothing asks for frames while no pane changes. Browser
//! pages are native views no capture sees: their cards show their tile and
//! are never queued.
//!
//! A face shows its pane from where its content starts ([`content_left`]):
//! a terminal's rows at its left edge, omp's chat on the measure it
//! centers in a wide pane.

use std::sync::Arc;

use stencil_termview::Grid;
use stencil_ui::{
	InlineStyle, NodeId, PaintCx, Painted, css::Property as P, gfx, snapshot::SnapshotError,
};

use super::{Parts, Tern, paint, pile};
use crate::view::{surface, thumbs};

/// A pane's last captured recording.
pub(super) struct Face {
	/// The pane.
	pub pane:     u64,
	/// Its box when captured (px).
	size:         [f32; 2],
	/// How far into the box its content started (px, [`content_left`]):
	/// the face shows it from there.
	left:         f32,
	/// How far down the box its caret's row ended (px): the face shows the
	/// rows up to there, where a terminal's latest output is.
	caret:        Option<f32>,
	/// The recording, once one succeeded.
	pub fragment: Option<Arc<gfx::Fragment>>,
	/// The screen version it shows, or a failed capture last tried (none:
	/// no grid).
	version:      Option<u64>,
}

impl Face {
	/// The face's painter: the pane scaled to cover the card's face from
	/// where its content starts, down to its caret's row (else from its
	/// top).
	pub fn painter(&self) -> Option<Cover> {
		let fragment = self.fragment.clone()?;
		Some(Cover { fragment, left: self.left, caret: self.caret })
	}
}

/// A face's recording covering a card's face ([`Face::painter`]).
pub(super) struct Cover {
	fragment: Arc<gfx::Fragment>,
	left:     f32,
	caret:    Option<f32>,
}

impl Painted for Cover {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		cover(&self.fragment, self.left, self.caret, cx.scene, cx.content);
	}
}

/// How many captures a hidden pane's face takes at most to settle
/// ([`take`]).
const SETTLE_TRIES: u8 = 4;
/// Room left under the caret's row in a face (px of the pane).
const BELOW_CARET: f32 = 10.0;
/// The smallest a face draws its pane, so its text stays legible: a face
/// then shows the start of the rows by the caret, not the whole pane.
const MIN_SCALE: f32 = 0.42;

/// The scale a face of `rect` draws a `size` px pane at: covering it, and
/// no smaller than [`MIN_SCALE`].
fn scale(size: [f32; 2], rect: [f32; 2]) -> f32 {
	(rect[0] / size[0]).max(rect[1] / size[1]).max(MIN_SCALE)
}

/// The top of the part of a `size` px pane a face `shown` px of the pane
/// tall shows: the rows down to `caret` (and a little room), else the top.
fn top_shown(size: [f32; 2], caret: Option<f32>, shown: f32) -> f32 {
	let end = caret.map_or(shown, |c| c + BELOW_CARET);
	(end - shown).clamp(0.0, (size[1] - shown).max(0.0))
}

/// The left of the part of a `size` px pane a face `shown` px of the pane
/// wide shows: from `left` ([`content_left`]), as far as its right edge
/// allows.
fn left_shown(size: [f32; 2], left: f32, shown: f32) -> f32 {
	left.clamp(0.0, (size[0] - shown).max(0.0))
}

/// Draws recording `fragment` of a pane over `rect`, covering it from
/// `left` ([`left_shown`]) down to `caret` ([`top_shown`]).
fn cover(
	fragment: &Arc<gfx::Fragment>,
	left: f32,
	caret: Option<f32>,
	scene: &mut gfx::Scene,
	rect: gfx::Rect,
) {
	let size = fragment.size;
	if size[0] <= 0.0 || size[1] <= 0.0 {
		return;
	}
	let k = scale(size, [rect.w, rect.h]);
	let x = rect.x - left_shown(size, left, rect.w / k) * k;
	let y = rect.y - top_shown(size, caret, rect.h / k) * k;
	scene.push_clip(rect, gfx::Radii::ZERO);
	scene.fragment(gfx::Rect::new(x, y, size[0] * k, size[1] * k), fragment);
	scene.pop_clip();
}

/// How far down pane view `root` its caret's row ends (px), when its grid
/// shows a caret.
fn caret_end(app: &mut Tern, pane: u64, root: NodeId) -> Option<f32> {
	let Tern { ui, session, stage, .. } = app;
	let (row, _) = session.pane(pane)?.term.as_ref()?.screen().cursor()?;
	let cell = stage.grid(pane)?.cell_rect(ui, row, 0, 1)?;
	Some(cell.y + cell.h - ui.rect(root).y)
}

/// How far into pane view `root` its content starts (px), less the room a
/// terminal's rows have from its edge (the grid's padding): where its
/// surfaces lay out what they show across it ([`surface::left`]), as omp's
/// chat reads on a measure centered in a wide pane; else its left edge.
fn content_left(app: &mut Tern, pane: u64, root: NodeId) -> f32 {
	let Tern { ui, session, stage, .. } = app;
	let Some(views) = stage.surfaces(pane) else {
		return 0.0;
	};
	let room = session.settings.padding().0;
	let r = ui.rect(root);
	surface::left(ui, views, [r.y, r.y + r.h]).map_or_default(|x| (x - r.x - room).max(0.0))
}

/// A capture under way.
pub(super) struct Taking {
	/// The pane.
	pub pane: u64,
	/// Its completion's token.
	token:    u64,
	/// Its `.tn-pane`.
	root:     NodeId,
	/// Its box (px).
	size:     [f32; 2],
	/// Where its content starts ([`Face::left`]).
	left:     f32,
	/// Where its caret's row ends ([`Face::caret`]).
	caret:    Option<f32>,
	/// The screen version it captures.
	version:  Option<u64>,
	/// The pane was laid out out of sight for it: its inline style and
	/// whether it was paused before, to restore.
	hidden:   Option<(Option<Box<InlineStyle>>, bool)>,
	/// Its views had settled when it was asked for.
	settled:  bool,
	/// Which capture of the pane in a row this is (from 1).
	tries:    u8,
}

/// Pane `pane`'s screen version (none: no grid).
fn version(app: &Tern, pane: u64) -> Option<u64> {
	app.session
		.pane(pane)
		.and_then(|p| p.term.as_ref().or(p.ended.as_ref()))
		.map(|t| t.screen().version())
}

/// The box a parked pane without a face is laid out at (a window reopened
/// over panes parked before, whose faces were never taken here): its
/// terminal's columns and rows at its grid's cell, which a grid that never
/// laid out adopts from the focused one, as `thumbs` does; else the stage.
fn first_size(app: &mut Tern, pane: u64) -> Option<[f32; 2]> {
	let shared = app
		.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.and_then(Grid::cell);
	let Tern { ui, session, stage, .. } = app;
	let stage_size = ui.box_size(stage.root());
	let stage_size = [stage_size.w, stage_size.h];
	let screen = session
		.pane(pane)
		.and_then(|p| p.term.as_ref().or(p.ended.as_ref()))
		.map(|t| (t.screen().cols(), t.screen().rows()));
	if let (Some(grid), Some((cols, rows))) = (stage.grid_mut(pane), screen) {
		if grid.cell().is_none()
			&& let Some(cell) = shared
		{
			grid.adopt_cell(ui, cell);
		}
		if let Some(cell) = grid.cell() {
			let (w, h) = cell.size();
			let (px, py) = session.settings.padding();
			return Some([f32::from(cols) * w + 2.0 * px, f32::from(rows) * h + 2.0 * py]);
		}
	}
	(stage_size[0] > 0.0 && stage_size[1] > 0.0).then_some(stage_size)
}

/// Captures pane `pane`'s face now: from the stage while it shows, else
/// laid out out of sight at the size it was last captured at (the first
/// time, [`first_size`]), again while its views settle ([`SETTLE_TRIES`]).
pub(super) fn take(app: &mut Tern, pane: u64) {
	shoot(app, pane, 1);
}

/// [`take`]'s capture number `tries` of pane `pane`.
fn shoot(app: &mut Tern, pane: u64, tries: u8) {
	if app.park.taking.iter().any(|t| t.pane == pane) {
		return;
	}
	app.park.due.retain(|&p| p != pane);
	let Some(root) = app.stage.pane_root(pane) else {
		return;
	};
	if app.stage.web(pane).is_some() {
		return;
	}
	let off = app.ui.has_class(root, "off");
	let hidden = if off {
		let known = app
			.park
			.face(pane)
			.map(|f| f.size)
			.filter(|s| s[0] > 0.0 && s[1] > 0.0);
		let Some(size) = known.or_else(|| first_size(app, pane)) else {
			return;
		};
		let inline = app.ui.node(root).inline.clone();
		let paused = app.ui.has_class(root, "sf-paused");
		app.ui.set_style(
			root,
			InlineStyle::new()
				.with(P::Left, 0.0)
				.with(P::Top, 0.0)
				.with(P::Width, size[0])
				.with(P::Height, size[1]),
		);
		app.ui.add_class(root, "sf-paused");
		Some((inline, paused))
	} else {
		None
	};
	app.ui.add_class(root, "still");
	crate::view::stage::retime_still(&mut app.ui, root);
	let settled = !off || draw_hidden(app, pane);
	let size = app.ui.box_size(root);
	let size = [size.w, size.h];
	if size[0] <= 0.0 || size[1] <= 0.0 {
		restore(app, root, hidden);
		return;
	}
	let version = version(app, pane);
	let left = content_left(app, pane, root);
	let caret = caret_end(app, pane, root);
	app.park.token = app.park.token.wrapping_add(1);
	let token = app.park.token;
	app.ui
		.record_fragment_then(root, move |app: &mut Tern, recorded| {
			develop(app, token, recorded);
		});
	app.park.taking.push(Taking {
		pane,
		token,
		root,
		size,
		left,
		caret,
		version,
		hidden,
		settled,
		tries,
	});
}

/// Whether pane `pane`'s card shows: in the pile's front or the hand.
fn shown(app: &Tern, pane: u64) -> bool {
	app.park.cards.iter().any(|c| c.pane == pane) || pile::parts(app, pane).is_some()
}

/// Whether pane `pane`'s face shows an older screen than the pane's, or it
/// has none: no capture tried that screen yet.
pub(super) fn stale(app: &Tern, pane: u64) -> bool {
	let now = version(app, pane);
	app.park.face(pane).is_none_or(|f| f.version != now)
}

/// Draws hidden pane `pane`'s grid at the box it was just laid out at,
/// without resizing its program; returns whether its views have settled
/// there.
fn draw_hidden(app: &mut Tern, pane: u64) -> bool {
	let cx = surface::Cx::of(app, false);
	let Tern { ui, stage, session, .. } = app;
	let (Some((grid, views)), Some(p)) = (stage.surfaces_mut(pane), session.pane_mut(pane)) else {
		ui.flush();
		return true;
	};
	let caption = p.label();
	let me = surface::PaneCx {
		id:       pane,
		dir:      p.cwd.clone(),
		focused:  false,
		caption:  &caption,
		place:    None,
		run_code: false,
		attach:   false,
		profile:  "",
		pull:     None,
	};
	if let Some(term) = p.term.as_mut().or(p.ended.as_mut()) {
		surface::refresh_hidden(ui, grid, views, term, &me, &cx)
	} else {
		ui.flush();
		true
	}
}

/// Puts pane view `root` back as it was before a capture laid it out.
fn restore(app: &mut Tern, root: NodeId, hidden: Option<(Option<Box<InlineStyle>>, bool)>) {
	if !app.ui.contains(root) {
		return;
	}
	app.ui.remove_class(root, "still");
	crate::view::stage::retime_still(&mut app.ui, root);
	let Some((inline, paused)) = hidden else {
		return;
	};
	if !paused {
		app.ui.remove_class(root, "sf-paused");
	}
	// A pane dealt back in flight has already received its live geometry.
	if app.ui.has_class(root, "off") {
		app.ui
			.set_style(root, inline.map_or_else(InlineStyle::new, |s| *s));
	}
}

/// Keeps capture `token`'s recording as its pane's face when it succeeded
/// (one taken before its views settled is taken again first), and wakes
/// the next capture waiting.
fn develop(app: &mut Tern, token: u64, recorded: Result<Arc<gfx::Fragment>, SnapshotError>) {
	let Some(at) = app.park.taking.iter().position(|t| t.token == token) else {
		return;
	};
	let t = app.park.taking.swap_remove(at);
	restore(app, t.root, t.hidden);
	let parked = app.session.parked(t.pane);
	match recorded {
		Ok(_) if parked && !t.settled && t.tries < SETTLE_TRIES => {
			shoot(app, t.pane, t.tries + 1);
		},
		Ok(fragment) if parked => {
			let face = Face {
				pane:     t.pane,
				size:     t.size,
				left:     t.left,
				caret:    t.caret,
				fragment: Some(thumbs::keep(&fragment)),
				version:  t.version,
			};
			match app.park.faces.iter_mut().find(|f| f.pane == t.pane) {
				Some(f) => *f = face,
				None => app.park.faces.push(face),
			}
			repaint(app, t.pane);
		},
		Ok(_) => {},
		Err(error) => {
			tracing::debug!(pane = t.pane, ?error, "parked face not captured");
			if parked {
				// Tried at this screen: kept until the pane changes.
				match app.park.faces.iter_mut().find(|f| f.pane == t.pane) {
					Some(f) => f.version = t.version,
					None => app.park.faces.push(Face {
						pane:     t.pane,
						size:     t.size,
						left:     t.left,
						caret:    t.caret,
						fragment: None,
						version:  t.version,
					}),
				}
			}
		},
	}
	if !app.park.due.is_empty() {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

/// Installs pane `pane`'s face on its cards.
fn repaint(app: &mut Tern, pane: u64) {
	let parts: Vec<Parts> = app
		.park
		.cards
		.iter()
		.filter(|c| c.pane == pane)
		.map(|c| c.parts)
		.chain(pile::parts(app, pane))
		.collect();
	for parts in parts {
		paint(app, parts, pane);
	}
}

/// Queues pane `pane`'s face for a capture, when its card shows and a
/// capture can see it.
pub(super) fn want(app: &mut Tern, pane: u64) {
	if !shown(app, pane)
		|| app.stage.web(pane).is_some()
		|| app.park.due.contains(&pane)
		|| app.park.taking.iter().any(|t| t.pane == pane)
	{
		return;
	}
	app.park.due.push(pane);
	let now = app.ui.now;
	app.ui.wake_at(now);
}

/// Queues every parked pane whose screen changed since its face.
pub(super) fn want_changed(app: &mut Tern) {
	let changed: Vec<u64> = app
		.session
		.park()
		.cards()
		.filter(|&pane| stale(app, pane))
		.collect();
	for pane in changed {
		want(app, pane);
	}
}

/// Paid post-layout pass: starts the next waiting capture once none runs
/// and the hand is still, dropping those whose cards no longer show.
pub fn fit(app: &mut Tern) {
	if !app.park.taking.is_empty() || app.park.moving() {
		return;
	}
	while !app.park.due.is_empty() {
		let pane = app.park.due.remove(0);
		if app.session.parked(pane) && shown(app, pane) {
			take(app, pane);
			if !app.park.taking.is_empty() {
				return;
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_face_frames_the_rows_down_to_the_caret() {
		let size = [800.0, 600.0];
		// A full terminal: its caret near the bottom shows the bottom.
		assert_eq!(top_shown(size, Some(590.0), 200.0), 400.0);
		// A fresh one: the caret near the top keeps the top.
		assert_eq!(top_shown(size, Some(60.0), 200.0), 0.0);
		// No caret (a full-screen program, a native block): the top.
		assert_eq!(top_shown(size, None, 200.0), 0.0);
		// A face taller than the pane shows it whole.
		assert_eq!(top_shown(size, Some(590.0), 900.0), 0.0);
	}

	#[test]
	fn a_face_starts_where_the_content_does() {
		let size = [1800.0, 600.0];
		// A terminal's rows start at its left edge.
		assert_eq!(left_shown(size, 0.0, 350.0), 0.0);
		// A chat's measure centered in a wide pane: from where it starts.
		assert_eq!(left_shown(size, 450.0, 350.0), 450.0);
		// No further than the pane's right edge allows.
		assert_eq!(left_shown(size, 1700.0, 350.0), 1450.0);
		// A face wider than the pane shows it whole.
		assert_eq!(left_shown(size, 460.0, 2000.0), 0.0);
	}
}
