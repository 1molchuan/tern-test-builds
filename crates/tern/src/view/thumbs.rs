//! Retained tab frames shared by Peek and Mission Control.
//!
//! Cards contain only chrome and an image painter. At rest, one dirty tab
//! starts per 100 ms; a fair round prioritizes the selection, then visible
//! missing cards, visible dirty cards, and older offscreen frames. A single
//! darkroom scene owns mirrors/copies and native stills until their actual
//! virtualized windows are ready and the GPU capture completes. Motion
//! cancels this work. Closing tears it down and thaws pages, but retains up
//! to 48 successful images. Old images are dropped, never `release()`d:
//! strip and grid painters can still own their shared GPU lease.
//!
//! Capture tokens guard every completion and timer. The committed stamp is
//! taken with the content prepared for that capture, not in its callback;
//! output arriving in flight therefore remains dirty. No timer runs once
//! every eligible frame is clean. Cold opens use the same bounded queue,
//! rather than the plan's unbounded opening-frame capture batch.

use std::{
	collections::hash_map::DefaultHasher,
	fmt::Write as _,
	hash::{Hash, Hasher},
	rc::Rc,
};

use stencil_term::SurfaceId;
use stencil_ui::{
	InlineStyle, NodeId, PaintCx, Painter,
	css::{Length, Property as P},
	gfx,
	snapshot::{Snapshot, SnapshotStatus},
	ui,
};

use super::{Tern, peek, surface};
use crate::{layout::Rect, settings::Settings};

/// Maximum retained tab frames; an in-flight replacement is transient.
pub const MAX_FRAMES: usize = 48;
/// Minimum spacing between starts, independent of how many panes a tab has.
pub const THUMB_MS: f64 = 100.0;
/// Native page snapshot timeout; hosts without capture draw their page card.
pub const PAGE_STILL_MS: f64 = 300.0;

/// A retained frame and the source layout it represents.
struct Frame {
	tab:      u64,
	panes:    Vec<(u64, Rect)>,
	focus:    u64,
	pips:     Vec<u64>,
	shape:    u64,
	native:   u64,
	native_revision: u64,
	shot:     Option<Snapshot>,
	stamp:    u64,
	geometry: u64,
	taken:    f64,
	shown:    f64,
}

/// The bounded cache; owned by Tern, not by an overlay card.
#[derive(Default)]
pub struct Thumbs {
	room:       NodeId,
	frames:     Vec<Frame>,
	job:        Option<Job>,
	epoch:      u64,
	geometry:   u64,
	settings:   Option<Settings>,
	appearance: Option<(bool, bool, u32)>,
	wake:       Option<(u64, f64)>,
	last_start: Option<f64>,
	round:      Round,
	frozen:     Vec<Frozen>,
	completed:  u64,
}

/// A round admits each dirty tab at most once before returning to selection.
#[derive(Default)]
struct Round {
	served: Vec<u64>,
}

#[derive(Clone, Copy)]
struct Candidate {
	tab:     u64,
	visible: bool,
	missing: bool,
	taken:   f64,
}

impl Round {
	fn pick(&mut self, dirty: &[Candidate], selected: Option<u64>) -> Option<u64> {
		if dirty.is_empty() {
			return None;
		}
		if dirty.iter().all(|c| self.served.contains(&c.tab)) {
			self.served.clear();
		}
		let best = dirty
			.iter()
			.filter(|c| !self.served.contains(&c.tab))
			.min_by(|a, b| {
				let rank = |c: &Candidate| {
					(c.tab != selected.unwrap_or(u64::MAX), !c.visible, !(c.visible && c.missing))
				};
				rank(a)
					.cmp(&rank(b))
					.then_with(|| a.taken.total_cmp(&b.taken))
			});
		let tab = best?.tab;
		self.served.push(tab);
		Some(tab)
	}
}

struct Frozen {
	pane: u64,
	asked: f64,
	waiting: bool,
}

struct Native {
	pane:    u64,
	body:    NodeId,
	shot:    Option<Snapshot>,
	waiting: bool,
	asked:   f64,
}

/// The sole live work scene. Pending Snapshot handles are canceled on drop.
struct Job {
	tab:       u64,
	token:     u64,
	scene:     NodeId,
	mirrors:   Vec<(u64, NodeId)>,
	natives:   Vec<Native>,
	hidden:    Vec<(u64, NodeId, Option<Box<InlineStyle>>, bool)>,
	capture:   Option<Snapshot>,
	stamp:     u64,
	geometry:  u64,
	native:    (u64, u64),
	native_stale: bool,
	sequences: Vec<(u64, Vec<(SurfaceId, u64)>)>,
}

impl Thumbs {
	/// Last successful image, even while its replacement is pending.
	pub fn snapshot(&self, tab: u64) -> Option<Snapshot> {
		self.frames.iter().find(|f| f.tab == tab)?.shot.clone()
	}

	/// A frame of the current geometry; dirty content does not block readiness.
	pub fn ready(&self, tab: u64) -> bool {
		self.frames.iter().any(|f| {
			f.tab == tab
				&& f.geometry == self.geometry
				&& f
					.shot
					.as_ref()
					.is_some_and(|s| s.status() == SnapshotStatus::Ready)
		})
	}
}

/// Registers the undisplayed work host mounted by peek.
pub fn mount(app: &mut Tern, room: NodeId) {
	app.thumbs.room = room;
}

/// Scales a tab frame into a card's content box.
pub fn painter(shot: Snapshot) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		shot.draw(cx.scene, cx.content, 1.0);
	})
}

/// Draws a native body's image at its captured layout size inside the scene.
fn native_painter(shot: Snapshot) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		if let Some(info) = shot.info() {
			let r = info.local_bounds;
			shot.draw(cx.scene, gfx::Rect::new(cx.origin[0] + r.x, cx.origin[1] + r.y, r.w, r.h), 1.0);
		}
	})
}

/// Hashes native DOM content on structural renders, not every output batch.
/// CSS clock values and dirty bits are deliberately excluded: animation is
/// not a content signal and must not turn a static native card into a loop.
fn native_stamp(app: &Tern, node: NodeId, hash: &mut DefaultHasher) {
	struct Sink<'a>(&'a mut DefaultHasher);
	impl std::fmt::Write for Sink<'_> {
		fn write_str(&mut self, s: &str) -> std::fmt::Result {
			self.0.write(s.as_bytes());
			Ok(())
		}
	}
	let n = app.ui.node(node);
	let _ = write!(Sink(hash), "{:?}{:?}{:?}{:?}", n.kind, n.classes, n.attrs, n.inline);
	for v in n.scroll {
		v.to_bits().hash(hash);
	}
	for &child in &n.children {
		native_stamp(app, child, hash);
	}
}

/// Structural invalidation and pruning, including while the overlay is closed.
pub fn sync(app: &mut Tern) {
	let appearance = (app.session.surface_env().dark, app.ui.reduced_motion, app.ui.scale.to_bits());
	if app.thumbs.settings.as_ref() != Some(&app.session.settings)
		|| app.thumbs.appearance != Some(appearance)
	{
		app.thumbs.settings = Some(app.session.settings.clone());
		app.thumbs.appearance = Some(appearance);
		geometry_changed(app);
	}
	if app
		.thumbs
		.job
		.as_ref()
		.is_some_and(|job| !app.session.tabs.iter().any(|t| t.id == job.tab))
	{
		cancel(app);
	}
	app.thumbs
		.frames
		.retain(|f| app.session.tabs.iter().any(|t| t.id == f.tab));
	let (size, _) = peek::capture_geometry(app);
	let mut cancel_job = false;
	for tab in &app.session.tabs {
		let mut panes = if tab.zoomed {
			vec![(tab.zoom_target(), Rect::FULL)]
		} else {
			tab.root.layout(Rect::FULL).0
		};
		panes.extend(super::pip::thumbs(tab, size));
		let pips: Vec<_> = tab.pips.iter().map(|p| p.pane).collect();
		let mut hash = DefaultHasher::new();
		tab.focus.hash(&mut hash);
		pips.hash(&mut hash);
		for &(id, r) in &panes {
			id.hash(&mut hash);
			for v in [r.x, r.y, r.w, r.h] {
				v.to_bits().hash(&mut hash);
			}
		}
		let shape = hash.finish();
		let mut hash = DefaultHasher::new();
		for &(id, _) in &panes {
			if let Some((_, body)) = app.stage.native_body(id) {
				native_stamp(app, body, &mut hash);
			}
		}
		let native = hash.finish();
		if let Some(f) = app.thumbs.frames.iter_mut().find(|f| f.tab == tab.id) {
			if f.shape != shape {
				cancel_job |= app.thumbs.job.as_ref().is_some_and(|j| j.tab == tab.id);
				f.panes = panes;
				f.pips = pips;
				f.focus = tab.focus;
				f.shape = shape;
			}
			f.native = native;
		} else {
			app.thumbs.frames.push(Frame {
				tab: tab.id,
				panes,
				focus: tab.focus,
				pips,
				shape,
				native,
				native_revision: 0,
				shot: None,
				stamp: 0,
				geometry: 0,
				taken: f64::NEG_INFINITY,
				shown: f64::NEG_INFINITY,
			});
		}
	}
	if cancel_job { cancel(app); }
}

/// Current source content, without constructing cards or walking transcripts.
fn stamp(app: &Tern, f: &Frame) -> u64 {
	stamp_native(app, f, (f.native, f.native_revision))
}

fn stamp_native(app: &Tern, f: &Frame, native: (u64, u64)) -> u64 {
	let mut hash = DefaultHasher::new();
	app.thumbs.geometry.hash(&mut hash);
	f.shape.hash(&mut hash);
	native.hash(&mut hash);
	for &(id, _) in &f.panes {
		id.hash(&mut hash);
		let Some(pane) = app.session.pane(id) else {
			continue;
		};
		let Some(term) = pane.term.as_ref().or(pane.ended.as_ref()) else {
			continue;
		};
		let screen = term.screen();
		screen.version().hash(&mut hash);
		screen.graphics_generation().hash(&mut hash);
		screen.display_offset().hash(&mut hash);
		for s in screen.surfaces().iter() {
			s.key().hash(&mut hash);
			s.seq().hash(&mut hash);
			s.sheets_version().hash(&mut hash);
			if let Some(grid) = app.stage.grid(id) {
				if let Some((top, bottom)) = grid.block_view(s.key()) {
					top.to_bits().hash(&mut hash);
					bottom.to_bits().hash(&mut hash);
				}
				for &main in app.ui.children(grid.cover()) {
					for v in app.ui.node(main).scroll {
						v.to_bits().hash(&mut hash);
					}
				}
			}
		}
	}
	hash.finish()
}

/// Invalidates geometry/font/theme without blanking already drawn cards.
pub fn geometry_changed(app: &mut Tern) {
	cancel(app);
	app.thumbs.geometry = app.thumbs.geometry.wrapping_add(1);
	app.thumbs.round.served.clear();
}

/// Selects the bounded working set. More than 48 tabs cannot thrash the GPU
/// cache: offscreen evicted frames wait until their cards become visible.
fn dirty(app: &mut Tern) -> (Option<u64>, Vec<Candidate>) {
	let (selected, mut cards) = peek::candidates(app);
	cards.sort_by_key(|&(id, visible)| (!visible, Some(id) != selected));
	cards.truncate(MAX_FRAMES);
	let mut dirty = Vec::new();
	for (id, visible) in cards {
		let Some(at) = app.thumbs.frames.iter().position(|f| f.tab == id) else {
			continue;
		};
		if visible {
			app.thumbs.frames[at].shown = app.ui.now;
		}
		let f = &app.thumbs.frames[at];
		if f.shot.is_none() || f.stamp != stamp(app, f) {
			dirty.push(Candidate { tab: id, visible, missing: f.shot.is_none(), taken: f.taken });
		}
	}
	(selected, dirty)
}

/// Coalesces output into one due timer. A clean cache installs no timer.
pub fn schedule(app: &mut Tern) {
	if !peek::resting(app) || app.thumbs.job.is_some() || app.thumbs.wake.is_some() {
		return;
	}
	let (_, candidates) = dirty(app);
	if candidates.is_empty() {
		return;
	}
	let due = app
		.thumbs
		.last_start
		.map_or(app.ui.now, |last| (last + THUMB_MS).max(app.ui.now));
	let token = app.thumbs.epoch;
	app.thumbs.wake = Some((token, due));
	app.ui
		.after((due - app.ui.now).max(0.0), move |app: &mut Tern| {
			if app.thumbs.wake != Some((token, due)) {
				return;
			}
			app.thumbs.wake = None;
			if !peek::resting(app) || app.thumbs.job.is_some() {
				return;
			}
			let (selected, dirty) = dirty(app);
			if let Some(tab) = app.thumbs.round.pick(&dirty, selected) {
				start(app, tab);
			}
		});
}

/// Lays out an out-of-sight primary at its true pane rectangle, never at
/// zero-size display:none geometry. Its existing anchor/ruler stays intact.
fn show_hidden(app: &mut Tern, job: &mut Job, pane: u64, rect: Rect) {
	let Some(root) = app.stage.pane_root(pane) else {
		return;
	};
	if !app.ui.has_class(root, "off") {
		return;
	}
	let inline = app.ui.node(root).inline.clone();
	let paused = app.ui.has_class(root, "sf-paused");
	app.ui.set_style(root, rect_style(rect));
	app.ui.add_class(root, "shot");
	app.ui.add_class(root, "sf-paused");
	job.hidden.push((pane, root, inline, paused));
}

fn rect_style(r: Rect) -> InlineStyle {
	InlineStyle::new()
		.with(P::Left, Length::Percent(r.x * 100.0))
		.with(P::Top, Length::Percent(r.y * 100.0))
		.with(P::Width, Length::Percent(r.w * 100.0))
		.with(P::Height, Length::Percent(r.h * 100.0))
}

fn start(app: &mut Tern, tab: u64) {
	let Some(f) = app.thumbs.frames.iter().find(|f| f.tab == tab) else {
		return;
	};
	let (panes, pips, focus, native) =
		(f.panes.clone(), f.pips.clone(), f.focus, (f.native, f.native_revision));
	let (size, _) = peek::capture_geometry(app);
	if size[0] <= 0.0 || size[1] <= 0.0 {
		return;
	}
	app.thumbs.last_start = Some(app.ui.now);
	app.thumbs.epoch = app.thumbs.epoch.wrapping_add(1);
	let token = app.thumbs.epoch;
	let room = app.thumbs.room;
	let ui = &mut app.ui;
	let scene = ui!(ui, room => <div class="tp-scene shoot sf-paused"/>).root;
	ui.set_style(
		scene,
		InlineStyle::new()
			.with(P::Width, size[0])
			.with(P::Height, size[1]),
	);
	let mut job = Job {
		tab,
		token,
		scene,
		mirrors: Vec::new(),
		natives: Vec::new(),
		hidden: Vec::new(),
		capture: None,
		stamp: 0,
		geometry: app.thumbs.geometry,
		native,
		native_stale: false,
		sequences: Vec::new(),
	};
	let cell = app
		.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.and_then(|grid| grid.cell());
	let multi = panes.iter().filter(|(id, _)| !pips.contains(id)).count() > 1;
	for &(id, r) in &panes {
		show_hidden(app, &mut job, id, r);
		let ui = &mut app.ui;
		let pane = ui!(ui, scene => <div class="tp-pane"><div ref=body class="tp-body"/></div>);
		ui.set_style(pane.root, rect_style(r));
		let pip = pips.contains(&id);
		ui.toggle_class(pane.root, "tp-pip", pip);
		ui.toggle_class(pane.root, "multi", multi && !pip);
		ui.toggle_class(pane.root, "on", multi && !pip && focus == id);
		if let Some(grid) = app.stage.grid_mut(id) {
			if let Some(cell) = cell {
				grid.adopt_cell(&mut app.ui, cell);
			}
			let mirror = grid.mirror(&mut app.ui, pane.body);
			job.mirrors.push((id, mirror));
			surface::mirror(app, id, mirror);
		} else if app.stage.native_body(id).is_some() {
			let waiting = freeze_page(app, id);
			job.natives.push(Native {
				pane: id,
				body: pane.body,
				shot: None,
				waiting,
				asked: app.thumbs.frozen.iter().find(|p| p.pane == id).map_or(app.ui.now, |p| p.asked),
			});
		}
	}
	app.thumbs.job = Some(job);
	// A native-only tab must still reach the paid post-layout fit pass.
	let now = app.ui.now;
	app.ui.wake_at(now);
}

/// Freezes only the live tab at opening, so a native page cannot sit above
/// the moving overlay. Hidden pages are requested with their one-tab job.
pub fn open(app: &mut Tern) {
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	for id in visible { freeze_page(app, id); }
}

fn freeze_page(app: &mut Tern, id: u64) -> bool {
	if cfg!(target_arch = "wasm32") { return false; }
	if let Some(page) = app.thumbs.frozen.iter().find(|p| p.pane == id) {
		return page.waiting;
	}
	let Tern { ui, stage, thumbs, .. } = app;
	let Some(view) = stage.web_mut(id) else {
		return false;
	};
	if view.frozen() || ui.web_slot(view.page()).is_none_or(|s| s.url.is_empty()) {
		return false;
	}
	view.prepare(ui);
	view.freeze(ui);
	thumbs.frozen.push(Frozen { pane: id, asked: ui.now, waiting: true });
	true
}

/// Browser still callback. Only the current job can consume the answer;
/// a late still also invalidates the retained native frame for the next job.
pub fn page_still(app: &mut Tern, id: u64) {
	let Some(page) = app.thumbs.frozen.iter_mut().find(|p| p.pane == id) else { return };
	page.waiting = false;
	for f in &mut app.thumbs.frames {
		if f.panes.iter().any(|(pane, _)| *pane == id) {
			f.native_revision = f.native_revision.wrapping_add(1);
		}
	}
	if let Some(job) = &mut app.thumbs.job {
		for native in &mut job.natives {
			if native.pane == id {
				native.waiting = false;
				job.native_stale |= native.shot.is_some();
			}
		}
		if !job.native_stale
			&& let Some(f) = app.thumbs.frames.iter().find(|f| f.tab == job.tab)
		{
			// The page landed before its body was captured: that still is
			// part of this job, not another reason to recapture the tab.
			job.native.1 = f.native_revision;
		}
	}
	if peek::resting(app) {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

/// Advances one job after the window's real layout and primary fit passes.
pub fn fit(app: &mut Tern) {
	if app
		.thumbs
		.appearance
		.is_some_and(|a| a.2 != app.ui.scale.to_bits())
	{
		sync(app);
	}
	if !peek::resting(app) {
		cancel(app);
		return;
	}
	let Some(mut job) = app.thumbs.job.take() else {
		schedule(app);
		return;
	};
	if job.capture.is_some() {
		app.thumbs.job = Some(job);
		return;
	}
	let Some(frame) = app.thumbs.frames.iter().find(|f| f.tab == job.tab) else {
		cleanup(app, job);
		return;
	};
	let focus = frame.focus;
	let cx = surface::Cx::of(app, false);
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	let mut ready = true;
	job.sequences.clear();
	for &(id, _) in &job.mirrors {
		let Tern { ui, stage, session, .. } = app;
		let (Some((grid, views)), Some(pane)) = (stage.surfaces_mut(id), session.pane_mut(id)) else {
			continue;
		};
		let caption = pane.label();
		let me = surface::PaneCx { id, focused: focus == id, caption: &caption, place: "" };
		let Some(term) = pane.term.as_mut().or(pane.ended.as_mut()) else {
			continue;
		};
		if !visible.contains(&id) {
			ready &= surface::refresh_hidden(ui, grid, views, term, &me, &cx);
		}
		ready &= surface::sync_copies(ui, grid, views, term, &me, &cx);
	}
	let copies_ready = ready;
	let (_, zoom) = peek::capture_geometry(app);
	for native in &mut job.natives {
		if native.waiting && app.ui.now - native.asked >= PAGE_STILL_MS {
			native.waiting = false;
		}
		if native.waiting {
			ready = false;
			continue;
		}
		if native.shot.is_none() {
			let Some((_, body)) = app.stage.native_body(native.pane) else {
				continue;
			};
			let (token, id, node) = (job.token, native.pane, native.body);
			let shot = app
				.ui
				.capture_subtree_local_then(body, zoom, move |app: &mut Tern, shot| {
					if !app
						.thumbs
						.job
						.as_ref()
						.is_some_and(|job| job.token == token)
					{
						return;
					}
					if shot.status() == SnapshotStatus::Ready && app.ui.contains(node) {
						app.ui.set_painter(node, Some(native_painter(shot.clone())));
					} else {
						tracing::debug!(id, status = ?shot.status(), "native thumbnail capture failed");
					}
					let now = app.ui.now;
					app.ui.wake_at(now);
				});
			native.shot = Some(shot);
		}
		ready &= native
			.shot
			.as_ref()
			.is_some_and(|s| s.status() == SnapshotStatus::Ready);
	}
	if job.natives.iter().any(|n| n.shot.as_ref().is_some_and(|s|
		!matches!(s.status(), SnapshotStatus::Pending | SnapshotStatus::Ready)))
	{
		cleanup(app, job);
		schedule(app);
		return;
	}
	if ready {
		if let Some(f) = app.thumbs.frames.iter().find(|f| f.tab == job.tab) {
			job.stamp = stamp_native(app, f, job.native);
		}
		for &(id, _) in &job.mirrors {
			if let Some(pane) = app.session.pane(id)
				&& let Some(term) = pane.term.as_ref().or(pane.ended.as_ref())
			{
				job.sequences.push((id, term.screen().surfaces().iter()
					.map(|s| (s.key(), s.seq())).collect()));
			}
		}
		let token = job.token;
		job.capture = Some(app.ui.capture_subtree_local_then(
			job.scene,
			zoom,
			move |app: &mut Tern, shot| complete(app, token, shot),
		));
	} else if !copies_ready && app.session.files.headless {
		// Virtual windows prefetch after their first paint. Untimed headless
		// sessions paint only requested captures, so merely waking another
		// fit would wait forever. This discarded capture advances that paint
		// barrier without publishing placeholders or acknowledging a frame.
		let token = job.token;
		job.capture = Some(app.ui.capture_subtree_local_then(
			job.scene,
			zoom,
			move |app: &mut Tern, _shot| {
				let Some(job) = app.thumbs.job.as_mut().filter(|job| job.token == token) else {
					return;
				};
				job.capture = None;
				let now = app.ui.now;
				app.ui.wake_at(now);
			},
		));
	}
	app.thumbs.job = Some(job);
	if !ready {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

fn complete(app: &mut Tern, token: u64, shot: Snapshot) {
	if !app.thumbs.job.as_ref().is_some_and(|j| j.token == token) {
		return;
	}
	let job = app.thumbs.job.take().expect("matched capture job");
	let tab = job.tab;
	if shot.status() == SnapshotStatus::Ready
		&& peek::resting(app)
		&& job.geometry == app.thumbs.geometry
		&& let Some(f) = app.thumbs.frames.iter_mut().find(|f| f.tab == tab)
	{
		f.shot = Some(shot);
		f.stamp = job.stamp;
		f.geometry = job.geometry;
		f.taken = app.ui.now;
		app.thumbs.completed += 1;
		for (id, sequences) in &job.sequences {
			if let (Some((_, views)), Some(pane)) =
				(app.stage.surfaces_mut(*id), app.session.pane_mut(*id))
				&& let Some(term) = pane.term.as_mut()
			{
				surface::acknowledge(views, term, sequences);
			}
		}
		peek::paint_tab(app, tab);
	}
	cleanup(app, job);
	evict(app);
	schedule(app);
}

fn evict(app: &mut Tern) {
	while app
		.thumbs
		.frames
		.iter()
		.filter(|f| f.shot.is_some())
		.count()
		> MAX_FRAMES
	{
		let at = app
			.thumbs
			.frames
			.iter()
			.enumerate()
			.filter(|(_, f)| f.shot.is_some())
			.min_by(|(_, a), (_, b)| {
				a.shown
					.total_cmp(&b.shown)
					.then_with(|| a.taken.total_cmp(&b.taken))
			})
			.map(|(at, _)| at);
		let Some(at) = at else { break };
		let f = &mut app.thumbs.frames[at];
		f.shot = None;
		let tab = f.tab;
		peek::paint_tab(app, tab);
	}
}

fn cleanup(app: &mut Tern, mut job: Job) {
	// Cancel pending operations only. Releasing a Ready snapshot would
	// invalidate cache/card clones, so successful images are simply dropped.
	if let Some(shot) = job
		.capture
		.take()
		.filter(|s| s.status() == SnapshotStatus::Pending)
	{
		shot.release();
	}
	for native in &job.natives {
		if let Some(shot) = &native.shot
			&& shot.status() == SnapshotStatus::Pending
		{
			shot.release();
		}
	}
	for (id, mirror) in job.mirrors {
		surface::unmirror(app, id, mirror);
		if let Some(grid) = app.stage.grid_mut(id) {
			grid.unmirror(&mut app.ui, mirror);
		}
	}
	app.ui.remove(job.scene);
	for (_, root, inline, paused) in job.hidden {
		if !app.ui.contains(root) {
			continue;
		}
		app.ui.remove_class(root, "shot");
		if !paused {
			app.ui.remove_class(root, "sf-paused");
		}
		// A pane activated in flight has already received its live geometry.
		if app.ui.has_class(root, "off") {
			app.ui
				.set_style(root, inline.map_or_else(InlineStyle::new, |s| *s));
		}
	}
}

fn cancel(app: &mut Tern) {
	app.thumbs.epoch = app.thumbs.epoch.wrapping_add(1);
	app.thumbs.wake = None;
	if let Some(job) = app.thumbs.job.take() {
		cleanup(app, job);
	}
}

/// Releases work and browser freezes, but retains ready tab images.
pub fn close(app: &mut Tern) {
	cancel(app);
	app.thumbs.round.served.clear();
	let Tern { ui, stage, thumbs, .. } = app;
	for page in thumbs.frozen.drain(..) {
		if let Some(view) = stage.web_mut(page.pane) {
			view.thaw(ui);
		}
	}
}

/// Compact deterministic diagnostics for scenarios and bounded-work tests.
pub fn state(app: &Tern) -> serde_json::Value {
	serde_json::json!({
		"cached": app.thumbs.frames.iter().filter(|f| f.shot.is_some()).count(),
		"inFlight": app.thumbs.job.as_ref().map(|job| job.tab),
		"completed": app.thumbs.completed,
		"ready": app.thumbs.frames.iter().filter(|f| app.thumbs.ready(f.tab)).map(|f| f.tab).collect::<Vec<_>>(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn selected_priority_and_visible_first_are_bounded_by_a_fair_round() {
		let dirty: Vec<_> = (0..8)
			.map(|tab| Candidate { tab, visible: tab < 4, missing: true, taken: 0.0 })
			.collect();
		let mut round = Round::default();
		for _ in 0..3 {
			let picked: Vec<_> = (0..8)
				.map(|_| round.pick(&dirty, Some(2)).unwrap())
				.collect();
			assert_eq!(picked[0], 2);
			assert!(picked[..4].iter().all(|id| *id < 4));
			let mut sorted = picked;
			sorted.sort_unstable();
			assert_eq!(sorted, (0..8).collect::<Vec<_>>());
		}
		assert_eq!(round.pick(&[], Some(2)), None);
	}
}
