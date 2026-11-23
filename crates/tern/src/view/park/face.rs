//! The pile's cards' faces: each parked pane as it last looked.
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
//! program ([`surface::refresh_hidden`]) and capture that. Views that never
//! painted (a pane this window never showed, such as one parked before a
//! restart) learn what their windows show only from a painted frame, so a
//! capture counts once its views are settled both going into its frame and
//! by what that frame painted ([`whole`]); until then the frame lets them
//! settle and it is taken again, up to [`SETTLE_TRIES`] times. What a still
//! mounts shows as arrived (`stage.css`).
//!
//! Captures run one at a time from a queue ([`want`]) in the post-layout
//! pass ([`fit`]), never while the hand moves, and only for a card that
//! shows (in the pile's front): a big deck takes the faces of the few
//! cards in sight, not of every parked pane. The hand's cards show no
//! faces: its hover preview does ([`Face::content`]). Output schedules a
//! new frame only for the pane under the pointer ([`refresh_preview`]).
//! Put away, the hand has the ones that went stale meanwhile taken again
//! ([`want_changed`]). A failed one keeps the
//! old face, and like a taken one it marks the screen version it tried
//! ([`stale`]): looking for changed faces never takes an unchanged pane
//! again, so nothing asks for frames while no pane changes. Browser pages
//! are native views no capture sees: their cards show their tile and are
//! never queued.
//!
//! A pane is taken only once it can show itself ([`sitting`]). A window
//! opened over the panes its daemon kept draws its first frames before
//! their screens come, and a recording of a pane still empty is a face like
//! any other: nothing later could tell that it shows nothing. Such a pane
//! stays queued instead, its card showing its tile, and is taken on the
//! first frame it can be.
//!
//! A face shows its pane from where its content starts ([`content_left`]):
//! a terminal's rows at its left edge, omp's chat on the measure it
//! centers in a wide pane.

use std::sync::Arc;

use stencil_ui::{
	InlineStyle, NodeId, PaintCx, Painted, css::Property as P, gfx, snapshot::SnapshotError,
};

use super::{
	Tern, hand,
	pile::{self, paint},
};
use crate::view::{stage, surface, thumbs};

/// A pane's last captured recording.
pub(super) struct Face {
	/// The pane.
	pub pane:     u64,
	/// Its box when captured (px).
	size:         [f32; 2],
	/// How far into the box its content started (px, [`content_left`]):
	/// the face shows it from there.
	left:         f32,
	/// How far down the box its latest rows ended (px, [`latest_end`]): the
	/// face shows the rows up to there.
	latest:       Option<f32>,
	/// The recording, once one succeeded.
	pub fragment: Option<Arc<gfx::Fragment>>,
	/// The screen version it shows, or a failed capture last tried (none:
	/// no grid).
	version:      Option<u64>,
}

impl Face {
	/// The face's painter: the pane scaled to cover the card's face from
	/// where its content starts, down to its latest rows (else from its
	/// top).
	pub fn painter(&self) -> Option<Cover> {
		let fragment = self.fragment.clone()?;
		Some(Cover { fragment, left: self.left, latest: self.latest, scale: None })
	}

	/// The hand's preview's painter: the pane at `scale` from where its
	/// content starts, down to its latest rows, else its foot.
	pub fn glimpse(&self, scale: f32) -> Option<Cover> {
		let fragment = self.fragment.clone()?;
		Some(Cover { fragment, left: self.left, latest: self.latest, scale: Some(scale) })
	}

	/// The part of the pane's box its content takes (px): a box of these
	/// proportions shows the pane whole under [`Self::painter`], less the
	/// empty room beside a measure centered in a wide pane (as much on its
	/// right as [`content_left`] found on its left).
	pub fn content(&self) -> [f32; 2] {
		let [w, h] = self.size;
		[(w - 2.0 * self.left).max(w * CONTENT), h]
	}
}

/// A face's recording covering a card's face ([`Face::painter`]), or drawn
/// at a set scale in the hand's preview ([`Face::glimpse`]).
pub(super) struct Cover {
	fragment: Arc<gfx::Fragment>,
	left:     f32,
	latest:   Option<f32>,
	/// The preview's scale; none covers the box ([`covering`]).
	scale:    Option<f32>,
}

impl Cover {
	/// Displays this recording, replacing the live preview's painter in place.
	pub(super) fn install(self, ui: &mut stencil_ui::Ui<Tern>, node: NodeId) {
		if let Some(mut current) = ui.painted_mut::<Self>(node) {
			if Arc::ptr_eq(&current.fragment, &self.fragment) && current.scale == self.scale {
				return;
			}
			*current = self;
		} else {
			ui.set_painted(node, self);
			return;
		}
		ui.mark_paint(node);
	}
}

impl Painted for Cover {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		cover(self, cx.scene, cx.content);
	}
}

/// How many captures a hidden pane's face takes at most to settle
/// ([`take`]): one for a pane whose views painted before, a few for one
/// this window never showed (a long omp transcript's window takes three),
/// each frame painting what the last one found missing. Past them the last
/// recording is kept: views that never settle show what they have.
const SETTLE_TRIES: u8 = 16;
/// Room left under the latest rows in a face (px of the pane).
const BELOW_LATEST: f32 = 10.0;
/// The smallest a face draws its pane, so its text stays legible: a face
/// then shows the start of the rows by its latest, not the whole pane.
const MIN_SCALE: f32 = 0.42;
/// The least share of a pane's width its content counts as taking
/// ([`Face::content`]).
const CONTENT: f32 = 0.4;

/// The scale a face of `rect` draws a `size` px pane at: covering it, and
/// no smaller than [`MIN_SCALE`].
fn covering(size: [f32; 2], rect: [f32; 2]) -> f32 {
	(rect[0] / size[0]).max(rect[1] / size[1]).max(MIN_SCALE)
}

/// Where the rows a face shows end (px of the pane): its latest rows (and a
/// little room), else `otherwise`.
fn rows_end(latest: Option<f32>, otherwise: f32) -> f32 {
	latest.map_or(otherwise, |end| end + BELOW_LATEST)
}

/// The top of the part of a `size` px pane a face `shown` px of the pane
/// tall shows, ending at `end` ([`rows_end`]) as far as the pane allows.
fn top_shown(size: [f32; 2], end: f32, shown: f32) -> f32 {
	(end - shown).clamp(0.0, (size[1] - shown).max(0.0))
}

/// The left of the part of a `size` px pane a face `shown` px of the pane
/// wide shows: from `left` ([`content_left`]), as far as its right edge
/// allows.
fn left_shown(size: [f32; 2], left: f32, shown: f32) -> f32 {
	left.clamp(0.0, (size[0] - shown).max(0.0))
}

/// Draws `face`'s recording of a pane over `rect` from where its content
/// starts ([`left_shown`]): a card's face covered by it down to its latest
/// rows, else from its top; the preview at its scale, down to its latest
/// rows, else to its foot ([`top_shown`]).
fn cover(face: &Cover, scene: &mut gfx::Scene, rect: gfx::Rect) {
	let size = face.fragment.size;
	if size[0] <= 0.0 || size[1] <= 0.0 {
		return;
	}
	let (k, end) = if let Some(k) = face.scale {
		(k, rows_end(face.latest, size[1]))
	} else {
		let k = covering(size, [rect.w, rect.h]);
		(k, rows_end(face.latest, rect.h / k))
	};
	let x = rect.x - left_shown(size, face.left, rect.w / k) * k;
	let y = rect.y - top_shown(size, end, rect.h / k) * k;
	scene.push_clip(rect, gfx::Radii::ZERO);
	scene.fragment(gfx::Rect::new(x, y, size[0] * k, size[1] * k), &face.fragment);
	scene.pop_clip();
}

/// How far down pane view `root` its latest rows end (px): where what its
/// surfaces show ends ([`surface::bottom`]), an omp chat's transcript above
/// its dock however short; else its caret's row, where a terminal's latest
/// output is.
fn latest_end(app: &mut Tern, pane: u64, root: NodeId) -> Option<f32> {
	let views_end = {
		let Tern { ui, stage, .. } = &mut *app;
		stage
			.surfaces(pane)
			.and_then(|views| surface::bottom(ui, views))
			.map(|y| y - ui.rect(root).y)
	};
	views_end.or_else(|| caret_end(app, pane, root))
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
	/// Where its latest rows end ([`latest_end`]).
	latest:   Option<f32>,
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

/// Whether pane `pane` shows by now what a face of it would: a program
/// still running has its terminal. A window opened over the panes its
/// daemon kept gets their screens after its first frames, the parked ones'
/// after those of the tab it shows
/// ([`crate::session::Session::sync_order`]), and a remote host's come as
/// it connects; until then the pane is empty.
fn arrived(app: &Tern, pane: u64) -> bool {
	app.session
		.pane(pane)
		.is_some_and(|p| p.term.is_some() || !p.body.is_program() || !p.alive())
}

/// The box a parked pane without a face is laid out at (a window reopened
/// over panes parked before, whose faces were never taken here): its
/// terminal's columns and rows at its grid's cell, which a grid that never
/// laid out adopts from one that measured its own ([`stage::measured`]),
/// none until one did; a pane that draws no terminal, the stage's box.
fn first_size(app: &mut Tern, pane: u64) -> Option<[f32; 2]> {
	let measured = stage::measured(app);
	let Tern { ui, session, stage, .. } = app;
	let screen = session
		.pane(pane)
		.and_then(|p| p.term.as_ref().or(p.ended.as_ref()))
		.map(|t| (t.screen().cols(), t.screen().rows()));
	if let (Some(grid), Some((cols, rows))) = (stage.grid_mut(pane), screen) {
		if let Some(cell) = measured {
			grid.adopt_cell(ui, cell);
		}
		let (w, h) = grid.cell()?.size();
		let (px, py) = session.settings.padding();
		return Some([f32::from(cols) * w + 2.0 * px, f32::from(rows) * h + 2.0 * py]);
	}
	let room = ui.box_size(stage.root());
	Some([room.w, room.h])
}

/// Where a face of pane `pane` can be taken now: its `.tn-pane` and, while
/// it is out of sight, the box to lay it out at there (the size of its last
/// capture; the first time, [`first_size`]). None while the pane cannot
/// show itself: no view of it is mounted, its screen has not come
/// ([`arrived`]), or nothing gives it a box yet (no grid measured a cell,
/// the stage is not laid out).
fn sitting(app: &mut Tern, pane: u64) -> Option<(NodeId, Option<[f32; 2]>)> {
	let root = app.stage.pane_root(pane)?;
	if !arrived(app, pane) {
		return None;
	}
	if !app.ui.has_class(root, "off") {
		return Some((root, None));
	}
	let room = app.ui.box_size(app.stage.root());
	if room.w <= 0.0 || room.h <= 0.0 {
		return None;
	}
	let known = app
		.park
		.face(pane)
		.map(|f| f.size)
		.filter(|s| s[0] > 0.0 && s[1] > 0.0);
	let size = match known {
		Some(size) => size,
		None => first_size(app, pane)?,
	};
	(size[0] > 0.0 && size[1] > 0.0).then_some((root, Some(size)))
}

/// What asking for a capture of a pane came to ([`shoot`]).
enum Shot {
	/// Under way: [`develop`] gets its recording.
	Taking,
	/// The pane cannot show itself yet ([`sitting`]): it stays in the queue,
	/// and each frame asks again ([`fit`]).
	Waits,
	/// No face comes of it: no capture sees it (a browser page), or it laid
	/// out no box (tried at this screen, as a failed recording is).
	Skipped,
}

/// Captures pane `pane`'s face: from the stage while it shows, else laid
/// out out of sight at the size it was last captured at (the first time,
/// [`first_size`]), again while its views settle ([`SETTLE_TRIES`]). A pane
/// that cannot show itself yet ([`sitting`]) is queued, and taken once it
/// can ([`fit`]).
pub(super) fn take(app: &mut Tern, pane: u64) {
	shoot(app, pane, 1);
}

/// [`take`]'s capture number `tries` of pane `pane`, which leaves the queue
/// unless it [`Shot::Waits`].
fn shoot(app: &mut Tern, pane: u64, tries: u8) -> Shot {
	if app.park.taking.iter().any(|t| t.pane == pane) {
		return Shot::Taking;
	}
	if app.stage.web(pane).is_some() {
		app.park.due.retain(|&p| p != pane);
		return Shot::Skipped;
	}
	let Some((root, at)) = sitting(app, pane) else {
		if !app.park.due.contains(&pane) {
			app.park.due.push(pane);
		}
		return Shot::Waits;
	};
	app.park.due.retain(|&p| p != pane);
	let hidden = at.map(|size| {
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
		(inline, paused)
	});
	app.ui.add_class(root, "still");
	stage::retime_still(&mut app.ui, root);
	let settled = hidden.is_none() || draw_hidden(app, pane);
	let size = app.ui.box_size(root);
	let size = [size.w, size.h];
	let version = version(app, pane);
	let left = content_left(app, pane, root);
	let latest = latest_end(app, pane, root);
	if size[0] <= 0.0 || size[1] <= 0.0 {
		restore(app, root, hidden);
		missed(app, Face { pane, size, left, latest, fragment: None, version });
		return Shot::Skipped;
	}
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
		latest,
		version,
		hidden,
		settled,
		tries,
	});
	Shot::Taking
}

/// Marks the capture `tried` stands for, which came to nothing, as tried at
/// its screen: its pane's card keeps the face it has (none: `tried`, which
/// holds no recording) until the pane changes.
fn missed(app: &mut Tern, tried: Face) {
	match app.park.faces.iter_mut().find(|f| f.pane == tried.pane) {
		Some(face) => face.version = tried.version,
		None => app.park.faces.push(tried),
	}
}

/// Whether pane `pane`'s face shows: its card is in the pile's front, or
/// the hand previews it.
fn shown(app: &Tern, pane: u64) -> bool {
	pile::parts(app, pane).is_some() || app.park.hand.previewed() == Some(pane)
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
		dir:      p.dir.path.clone(),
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
	stage::retime_still(&mut app.ui, root);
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

/// Whether hidden pane `pane` shows all it would in the box a capture laid
/// it out at, now that the capture's frame is painted
/// ([`surface::settled_hidden`]): views that never painted (a pane this
/// window never showed) find out what their windows show from that frame,
/// whatever [`draw_hidden`] made of them before it.
fn whole(app: &mut Tern, pane: u64) -> bool {
	let Tern { ui, stage, .. } = app;
	stage
		.grid(pane)
		.zip(stage.surfaces(pane))
		.is_none_or(|(grid, views)| surface::settled_hidden(ui, grid, views))
}

/// Keeps capture `token`'s recording as its pane's face when it succeeded
/// (one whose views had not settled, before its frame or by what that frame
/// painted, is taken again first: [`whole`]), and wakes the next capture
/// waiting.
fn develop(app: &mut Tern, token: u64, recorded: Result<Arc<gfx::Fragment>, SnapshotError>) {
	let Some(at) = app.park.taking.iter().position(|t| t.token == token) else {
		return;
	};
	let t = app.park.taking.swap_remove(at);
	// Before the pane leaves the box the recording was painted in.
	let settled = t.settled && (t.hidden.is_none() || whole(app, t.pane));
	restore(app, t.root, t.hidden);
	let parked = app.session.parked(t.pane);
	match recorded {
		Ok(_) if parked && !settled && t.tries < SETTLE_TRIES => {
			shoot(app, t.pane, t.tries + 1);
		},
		Ok(fragment) if parked => {
			let face = Face {
				pane:     t.pane,
				size:     t.size,
				left:     t.left,
				latest:   t.latest,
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
				let tried = Face {
					pane:     t.pane,
					size:     t.size,
					left:     t.left,
					latest:   t.latest,
					fragment: None,
					version:  t.version,
				};
				missed(app, tried);
			}
		},
	}
	if app.park.hand.previewed() == Some(t.pane) {
		// Output can arrive after the capture started. Publish this frame,
		// then capture the newest screen without waiting for another wake.
		refresh_preview(app);
	}
	if !app.park.due.is_empty() {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

/// Installs pane `pane`'s face on its card, and in the hand's preview of
/// it.
fn repaint(app: &mut Tern, pane: u64) {
	if let Some(parts) = pile::parts(app, pane) {
		paint(app, parts, pane);
	}
	hand::pictured(app, pane);
}

/// Queues pane `pane`'s face for a capture, when it shows ([`shown`]) and a
/// capture can see it.
pub(super) fn want(app: &mut Tern, pane: u64) {
	if !shown(app, pane)
		|| app.stage.web(pane).is_some()
		|| app.park.due.contains(&pane)
		|| app.park.taking.iter().any(|t| t.pane == pane)
	{
		return;
	}
	if app.park.hand.previewed() == Some(pane) {
		app.park.due.insert(0, pane);
	} else {
		app.park.due.push(pane);
	}
	let now = app.ui.now;
	app.ui.wake_at(now);
}

/// Queues a new frame for the hovered pane when its screen has changed.
pub(super) fn refresh_preview(app: &mut Tern) {
	if let Some(pane) = app.park.hand.previewed()
		&& stale(app, pane)
	{
		want(app, pane);
	}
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

/// Whether a queued capture can start: its pane's screen has come
/// ([`arrived`]). Scenarios wait for those, not for a screen still to come.
pub(super) fn pending(app: &Tern) -> bool {
	app.park.due.iter().any(|&pane| arrived(app, pane))
}

/// Paid post-layout pass: starts the first queued capture whose pane can
/// show itself ([`sitting`]) once none runs and the hand is still, dropping
/// those whose cards no longer show. The others stay queued for the frames
/// to come, which ask for none themselves: what they wait for brings one (a
/// screen that comes, with its render: [`super::sync`]).
pub fn fit(app: &mut Tern) {
	if app.park.due.is_empty() || !app.park.taking.is_empty() || app.park.hand.moving() {
		return;
	}
	let mut next = 0;
	while let Some(&pane) = app.park.due.get(next) {
		if !app.session.parked(pane) || !shown(app, pane) {
			app.park.due.remove(next);
			continue;
		}
		match shoot(app, pane, 1) {
			Shot::Taking => return,
			Shot::Waits => next += 1,
			Shot::Skipped => {},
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
		assert_eq!(top_shown(size, rows_end(Some(590.0), 200.0), 200.0), 400.0);
		// A fresh one: the caret near the top keeps the top.
		assert_eq!(top_shown(size, rows_end(Some(60.0), 200.0), 200.0), 0.0);
		// Nothing known (a full-screen program): a card's face
		// shows the top, the preview the foot, where the latest output is.
		assert_eq!(top_shown(size, rows_end(None, 200.0), 200.0), 0.0);
		assert_eq!(top_shown(size, rows_end(None, size[1]), 200.0), 400.0);
		// A face taller than the pane shows it whole.
		assert_eq!(top_shown(size, rows_end(Some(590.0), 900.0), 900.0), 0.0);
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
