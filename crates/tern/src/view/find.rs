//! The find bar: search a pane's scrollback.
//!
//! A glass bar floats over the focused pane's top-right corner (over the
//! cells, never a toolbar that reflows them). It marks every
//! case-insensitive match in the scrollback and screen (folded command
//! output holding one unfolds), counts them, and
//! steps through them one at a time (↵ older, ⇧↵ newer, starting at the
//! newest): the current match is emphasised by the grid and scrolled into
//! view about a third down the pane. When the bar would cover the current
//! match it springs about a row below it, and back once the match moves on;
//! while the pointer rests on the bar it stays put (its buttons never move
//! under the cursor) and settles when the pointer leaves. Esc or closing
//! clears the marks; the query is kept for the next ⌘F. Program surfaces
//! (`super::surface`) are searched too, a command block's lens in the native
//! view it shows (`ls`, `git status`: their rows and cells): every occurrence
//! of the query in a node's text is a match, in place among the cells' (at
//! its surface's anchor row). The current one is opened by its view when
//! folded away
//! (a collapsed tool card, a folded work run) and marked there
//! ([`stencil_surface::find`]); once the view has measured it, the pane
//! scrolls it into view, a node not drawn yet first brought near by its
//! estimated place.
//!
//! On the phone ([`super::phone::on`]) the bar docks at the foot instead, in
//! the thumb's reach (`styles/term-find.css`): 56pt over the keyboard (in
//! place of the key row, which shows only while the cells have the keys)
//! or over the home indicator, the count inside the field's pill, 44pt ↑
//! (older) and ↓ (newer) and Done. It never dodges: the pane stops above it
//! (`#panel.ph-finding`), so the current match, a third down, is never
//! under it. Each step ticks, a step that wraps around gives a light
//! impact, and a query matching nothing a warning.

#[cfg(native)]
use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};

use stencil_code::find::{FindAction, FindBar, FindDirection, FindSkin};
use stencil_i18n::tr;
use stencil_math::Vec2;
use stencil_surface::find::{self as surface_find, Query};
use stencil_term::Marker;
use stencil_termview::{Align, Target};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Document, Event, EventKind, InlineStyle, Key, NodeId,
	css::{Calc, CssBox, Length, Property as P, Transform},
	gfx, ui,
};

#[cfg(native)]
use super::services::Capability;
use super::{
	Tern, phone,
	reactive::{self, Change, Phase, Reaction},
	surface::NodeHit,
	touch::{self, Haptic},
};

/// One match.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Hit {
	/// Cells: (range row, column, columns), in
	/// [`stencil_term::Screen::marker_hits`]'s terms.
	Cells(i64, u16, u16),
	/// A surface node.
	Node(NodeHit),
}

impl Hit {
	/// The range row it sits on (a node: its surface's anchor row).
	const fn row(&self) -> i64 {
		match self {
			Self::Cells(row, ..) => *row,
			Self::Node(n) => n.row,
		}
	}
}

/// Gap between a covered match and the bar moved below it (px).
const DODGE_GAP: f32 = 6.0;
/// Scrollback length above which interactive typing debounces and searches
/// off the UI thread over a shared [`stencil_term::SearchSnapshot`].
#[cfg(native)]
const ASYNC_SEARCH_THRESHOLD: usize = 1024;
/// Debounce interval for off-thread scrollback search (ms, document clock).
#[cfg(native)]
const SEARCH_DEBOUNCE_MS: f64 = 40.0;

/// Cached identity of the last completed search so `n`/`N` steps in O(1)
/// while the screen is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchCache {
	pane:           u64,
	query:          String,
	screen_version: u64,
}

/// Completed off-thread scrollback search handed back via [`Capability::Find`].
#[cfg(native)]
struct SearchDone {
	generation:     u64,
	pane:           u64,
	screen_version: u64,
	query:          String,
	hits:           Vec<(i64, u16, u16)>,
}

/// The mounted find bar and its state.
#[derive(Default)]
pub struct Find {
	/// Owns the query, its clear control and the live match count.
	bar:        Option<FindBar>,
	/// The pane searched, while open.
	pane:       Option<u64>,
	/// The query searched, when not empty.
	query:      Option<Query>,
	/// Every match of the query, oldest first.
	hits:       Vec<Hit>,
	/// The current match.
	current:    Option<usize>,
	/// The current match is in a surface whose view has yet to measure it:
	/// [`follow`] scrolls to it once it has.
	pending:    bool,
	/// The pointer rests on the bar.
	hovered:    bool,
	/// How far the bar is moved down, out of the current match's way (px).
	nudge:      f32,
	/// The bar's place in the stage (right, top), as percentages.
	place:      Vec2,
	/// Monotonic counter invalidating stale debounced or background searches.
	generation: u64,
	/// Identity of `hits` so stepping on an unchanged screen skips re-scan.
	cached:     Option<SearchCache>,
	/// Cancellation flag for the active background search worker.
	#[cfg(native)]
	cancel:     Arc<AtomicBool>,
	/// Channel receiving the active background search's cell hits.
	#[cfg(native)]
	pending_rx: Option<flume::Receiver<SearchDone>>,
}

impl Find {
	fn bar(&self) -> &FindBar {
		self.bar.as_ref().expect("mounted find bar")
	}
}

const TERM_FIND: stencil_ui::Sheet = stencil_ui::sheet!(
	"term-find.css",
	"../../styles/term-find.css",
	tokens = "styles/sheets.tokens"
);
const OVERLAY_LAYOUT: stencil_ui::Sheet = stencil_ui::sheet!(
	"term-overlay-layout.css",
	"../../styles/term-overlay-layout.css",
	tokens = "styles/sheets.tokens"
);

impl Reaction for Find {
	type Props = ();

	const PHASE: Phase = Phase::Overlays;
	const SCREENS: bool = true;
	const SHEET: Option<(&'static str, &'static stencil_ui::Sheet)> = Some(("tn-find", &TERM_FIND));

	fn react(app: &mut Tern, _: NodeId, _: &(), _: Change) {
		sync(app);
	}
}

pub(in crate::view) fn install(app: &mut Tern) {
	let root = app.find.bar().nodes().root;
	stencil_kit::add_sheets(&mut app.ui, &[OVERLAY_LAYOUT]);
	reactive::install::<Find>(&mut app.ui, root, ());
	#[cfg(native)]
	app.subscribe_tracked(root, &[Capability::Find], super::services::find_results);
}

#[cfg(native)]
#[derive(Clone, Copy)]
struct AsyncSearchAction(u64);

/// Mounts the hidden bar into the stage (its panes' coordinates, whatever
/// the layout keeps above them).
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let bar = FindBar::mount(ui, stage, FindSkin::EDITOR, false);
	let nodes = bar.nodes();
	ui.add_class(nodes.root, "tn-find");
	ui.add_class(nodes.root, "on");
	// It floats over its pane's content: a web page showing there (a
	// chat's) leaves it uncovered.
	ui.set_native_hole(nodes.root, true);
	ui.set_attr(nodes.root, "hidden", true);
	ui.set_attr(nodes.query, "placeholder", tr!("stage.find.find_in_scrollback"));
	ui.set_attr(nodes.query, "aria-label", tr!("stage.find.find_in_scrollback"));
	for node in [nodes.case, nodes.word, nodes.regex, nodes.within, nodes.replace_row] {
		ui.set_attr(node, "hidden", true);
	}
	// The phone's own controls (shown by `term-find.css` only there): ↑
	// steps up the scrollback to older matches, ↓ down to newer ones.
	ui!(retain ui, nodes.row =>
		<span class="tn-find-ph">
			<button class="tn-find-step tp-press tp-btn" aria-label={tr!("stage.find.previous_match")}
				 on:click={FindAction::Step(FindDirection::Next)}><i:chev-up/></button>
			<button class="tn-find-step down tp-press tp-btn" aria-label={tr!("stage.find.next_match")}
				 on:click={FindAction::Step(FindDirection::Previous)}><i:chev-up/></button>
			<button class="tn-find-done tp-press tp-btn"
				 on:click={FindAction::Close}>{tr!("stage.find.done")}</button>
		</span>
	);
	ui.on(nodes.root, EventKind::KeyDown, bar_keydown);
	// Tab and ⇧Tab cycle the bar's field and buttons, never into a grid.
	ui.set_focus_boundary(nodes.root, true);
	ui.on(nodes.root, EventKind::PointerEnter, |doc, _| {
		crate::view::defer(doc, |app| app.find.hovered = true);
	});
	ui.on(nodes.root, EventKind::PointerLeave, |doc, _| {
		crate::view::defer(doc, |app| {
			app.find.hovered = false;
			follow(app);
		});
	});
	ui.on_action::<FindAction>(nodes.root, |doc, act| match act {
		FindAction::Changed => {
			crate::view::defer(doc, apply);
			true
		},
		FindAction::Step(direction) => {
			let back = *direction == FindDirection::Next;
			crate::view::defer(doc, move |app| step(app, back));
			true
		},
		FindAction::Close => {
			crate::view::defer(doc, close);
			true
		},
		FindAction::Toggle(_)
		| FindAction::Replace(_)
		| FindAction::SubmitGoto
		| FindAction::OpenReplace => false,
	});
	#[cfg(native)]
	ui.on_action::<AsyncSearchAction>(nodes.root, |doc, act| {
		let generation = act.0;
		crate::view::defer(doc, move |app| start_async_search(app, generation));
		true
	});
	app.find.bar = Some(bar);
}

/// Opens the bar on the focused pane (moves it there when open on
/// another), focuses the query and selects it, so typing replaces the
/// last search.
pub fn open(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	super::menus::close(app);
	if let Some(old) = app.find.pane.filter(|&p| p != id) {
		unmark(app, old);
	}
	app.find.pane = Some(id);
	let nodes = app.find.bar().nodes();
	let (root, input) = (nodes.root, nodes.query);
	app.ui.remove_attr(root, "hidden");
	app.ui.show_top_layer(
		root,
		stencil_ui::top_layer::LayerTier::StageOverlay,
		stencil_ui::top_layer::InputTrap::None,
	);
	app.ui
		.on_layer_dismiss(root, |doc| crate::view::defer(doc, close));
	let on_phone = phone::on(app);
	docked(app, on_phone);
	sync(app);
	app.ui.focus(input);
	app.ui.select_input(input);
	apply(app);
}

/// Find pressed again while the bar has the keyboard (⌘F ⌘F): the bar
/// closes and its query goes on to the project search
/// ([`super::search::widen`]).
pub fn widen(app: &mut Tern) {
	let query = app.find.bar().query(&app.ui).to_owned();
	close(app);
	super::search::widen(app, &query);
}

/// Closes the bar and clears the marks.
pub fn close(app: &mut Tern) {
	let Some(id) = app.find.pane.take() else {
		return;
	};
	unmark(app, id);
	docked(app, false);
	let root = app.find.bar().nodes().root;
	let inside = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|n| n == root));
	app.ui.hide_top_layer(root);
	app.ui.set_attr(root, "hidden", true);
	if inside {
		// Focus never stays on the hidden bar: back to the pane searched.
		app.ui.blur();
		super::stage::focus_grid(app);
	}
	app.render();
}

/// Marks the phone's docked bar open (`on`) or closed: `#panel.ph-finding`,
/// which stops the pane above it.
fn docked(app: &mut Tern, on: bool) {
	app.ui.toggle_class(app.regions.panel, "ph-finding", on);
}

/// Whether the bar is open.
pub const fn is_open(app: &Tern) -> bool {
	app.find.pane.is_some()
}

/// Whether the bar (its query field or a button) has keyboard focus.
pub fn has_focus(app: &Tern) -> bool {
	is_open(app)
		&& app.ui.focused().is_some_and(|f| {
			let root = app.find.bar().nodes().root;
			app.ui.inclusive_ancestors(f).any(|n| n == root)
		})
}

/// The query, match count, current match (1-based) and how far the bar
/// moved out of its way (automation state).
pub fn state(app: &Tern) -> Option<(String, usize, Option<usize>, f32)> {
	let f = &app.find;
	f.pane
		.map(|_| (f.bar().query(&app.ui).to_owned(), f.hits.len(), f.current.map(|i| i + 1), f.nudge))
}

/// Types `query` into the open bar (automation).
pub fn set_query(app: &mut Tern, query: &str) {
	app.find.bar().set_query(&mut app.ui, query);
	apply_sync(app);
}

/// Keeps the bar at its pane's top-right corner; closes it when the pane is
/// gone or no longer visible.
pub fn sync(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	let floating = super::pip::rect_of(app, id);
	let rect = floating.or_else(|| {
		app.session.tab().and_then(|t| {
			if t.zoomed {
				return (t.focus == id).then_some(crate::layout::FULL);
			}
			t.root
				.layout(crate::layout::FULL)
				.0
				.into_iter()
				.find(|(p, _)| *p == id)
				.map(|(_, r)| r)
		})
	});
	let root = app.find.bar().nodes().root;
	let Some(r) = rect else {
		app.find.pane = None;
		unmark(app, id);
		docked(app, false);
		app.ui.set_attr(root, "hidden", true);
		return;
	};
	app.find.place = Vec2::new((1.0 - r.x - r.w) * 100.0, r.y * 100.0);
	place(app);
	let multi = app.session.tab().is_some_and(|t| t.laid().len() > 1);
	let headed = app.session.settings.pane_headers.shows(multi);
	app.ui
		.toggle_class(root, "below-head", headed && floating.is_none());
	app.ui.toggle_class(root, "below-strip", floating.is_some());
}

/// Writes the bar's position: its corner of the pane, moved down by the
/// nudge (window px, written over the bar's zoom: `super::zoom`). The
/// phone's docked bar has its place in `term-find.css`.
fn place(app: &mut Tern) {
	let root = app.find.bar().nodes().root;
	let Find { nudge, place: Vec2 { x: right, y: top }, .. } = app.find;
	if phone::on(app) {
		app.ui.set_style(root, "");
		return;
	}
	let nudge = nudge / super::zoom::factor(app);
	let edge = |pct: f32, px: f32| {
		Length::Calc(CssBox::new(Calc::Sum(
			CssBox::new(Calc::Leaf(Length::Percent(pct))),
			CssBox::new(Calc::Leaf(Length::Px(px))),
		)))
	};
	app.ui.set_style(
		root,
		InlineStyle::new()
			.with(P::Right, edge(right, 12.0))
			.with(P::Top, edge(top, 10.0))
			.with(P::Transform, Transform::translate_y(nudge)),
	);
}

/// A frame while open: moves the bar out of the current match's way (or
/// back) unless the pointer rests on it.
pub fn follow(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	let current = app.find.current.and_then(|i| app.find.hits.get(i)).cloned();
	if app.find.pending
		&& let Some(Hit::Node(n)) = &current
	{
		let Tern { ui, session, stage, find, .. } = &mut *app;
		if let Some((top, h)) = stage.surfaces(id).and_then(|views| views.hit_offset(n.key))
			&& let (Some(term), Some(handle)) =
				(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_handle(id))
		{
			handle.with_term(ui, Some(term), |grid, ui, term| {
				if let Some(term) = term {
					grid.reveal(ui, term, Target::Block { key: n.key, top, h }, Align::Third);
				}
			});
			find.pending = false;
		}
	}
	if app.find.hovered || phone::on(app) {
		return;
	}
	let Tern { ui, stage, find, .. } = app;
	let hit: Option<gfx::Rect> = match current {
		Some(Hit::Node(n)) => stage
			.surfaces(id)
			.and_then(|views| views.hit_rect(ui, n.key)),
		_ => stage
			.grid_handle(id)
			.and_then(|h| h.with_grid(ui, |g, ui| g.hit_rect(ui)))
			.flatten(),
	};
	let bar = ui.rect(find.bar().nodes().root).raw();
	// The bar where it sits without the nudge.
	let top = bar.y - find.nudge;
	// Where the stage ends: a match too tall to step past (a whole block
	// running to the foot) keeps the bar home instead of sending it out of
	// the window.
	let bounds = ui.rect(stage.root()).raw();
	let foot = bounds.y + bounds.h;
	let wanted = hit.map_or_default(|h| {
		let across = h.x < bar.x + bar.w && h.x + h.w > bar.x;
		let covers = h.y < top + bar.h + DODGE_GAP && h.y + h.h > top - DODGE_GAP;
		let step = (h.y + h.h + DODGE_GAP - top).max(0.0);
		if across && covers && top + step + bar.h <= foot {
			step
		} else {
			0.0
		}
	});
	if (wanted - app.find.nudge).abs() >= 0.5 {
		app.find.nudge = wanted;
		app.ui
			.toggle_class(app.find.bar().nodes().root, "dodged", wanted > 0.0);
		place(app);
	}
}

/// Clears pane `id`'s marks and the current match.
/// Cancels any debounced or running background scrollback search.
#[cfg_attr(wasm, expect(clippy::missing_const_for_fn, reason = "native also stops the worker"))]
fn cancel_search(app: &mut Tern) {
	app.find.generation = app.find.generation.wrapping_add(1);
	#[cfg(native)]
	{
		app.find.cancel.store(true, Ordering::Relaxed);
		app.find.pending_rx = None;
	}
}

fn unmark(app: &mut Tern, id: u64) {
	cancel_search(app);
	app.find.cached = None;
	app.find.hits.clear();
	app.find.current = None;
	app.find.pending = false;
	app.find.nudge = 0.0;
	app.ui.remove_class(app.find.bar().nodes().root, "dodged");
	let Tern { ui, session, stage, .. } = app;
	if let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.screen_mut().set_marker(None);
		if let Some(handle) = stage.grid_handle(id) {
			handle.with_grid(ui, |grid, ui| grid.set_hit(ui, term, None));
		}
		if let Some(views) = stage.surfaces_only_mut(id) {
			views.set_hit(ui, None);
		}
	}
}

/// Marks the query in pane `id` and collects its matches synchronously; false
/// without a running program.
fn search(app: &mut Tern, id: u64) -> bool {
	let _span = tracing::trace_span!("pane_find", id).entered();
	cancel_search(app);
	let text = app.find.bar().query(&app.ui).to_owned();
	let marker = (!text.is_empty())
		.then(|| Marker::itext(&text, 1).ok())
		.flatten();
	let query = Query::new(&text);
	let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) else {
		return false;
	};
	let screen = term.screen_mut();
	// Folded command output holding a match opens, so its matches are
	// marked and counted with the rest.
	if let Some(marker) = &marker {
		screen.unfold_matches(marker);
	}
	screen.set_marker(marker);
	let screen_version = screen.version();
	let mut hits: Vec<Hit> = screen
		.marker_hits()
		.into_iter()
		.map(|(r, c, n)| Hit::Cells(r, c, n))
		.collect();
	if let (Some(query), Some(views)) = (&query, app.stage.surfaces(id)) {
		hits.extend(
			super::surface::find_hits(term, views, query)
				.into_iter()
				.map(Hit::Node),
		);
	}
	// Stable: nodes keep document order at their anchor row.
	hits.sort_by_key(Hit::row);
	app.find.hits = hits;
	app.find.query = query;
	app.find.cached = Some(SearchCache { pane: id, query: text, screen_version });
	true
}

/// Marks the query synchronously, updates the count, and reveals the newest
/// match.
fn apply_sync(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	search(app, id);
	// Matching nothing now (the bar not yet saying so) warns.
	let root = app.find.bar().nodes().root;
	if app.find.query.is_some() && app.find.hits.is_empty() && !app.ui.has_class(root, "none") {
		touch::haptic(app, Haptic::Warning);
	}
	app.find.current = app.find.hits.len().checked_sub(1);
	show(app, id);
}

/// Marks the query in the pane, counts the matches and makes the newest
/// the current one. Large scrollbacks highlight visible matches immediately
/// via the O(1) virtual marker and debounce the full scan onto a worker pool.
fn apply(app: &mut Tern) {
	let Some(id) = app.find.pane else {
		return;
	};
	#[cfg(wasm)]
	let _ = id;
	#[cfg(native)]
	{
		let text = app.find.bar().query(&app.ui).to_owned();
		let history_len = app
			.session
			.pane(id)
			.and_then(|p| p.term.as_ref())
			.map_or(0, |t| t.screen().history_len());
		if !text.is_empty() && history_len > ASYNC_SEARCH_THRESHOLD {
			cancel_search(app);
			app.find.cached = None;
			let marker = Marker::itext(&text, 1).ok();
			if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
				// O(1) virtual marker highlights visible rows on frame 0.
				term.screen_mut().set_marker(marker);
			}
			let generation = app.find.generation;
			let root = app.find.bar().nodes().root;
			app.ui.debounce(root, SEARCH_DEBOUNCE_MS, move |doc| {
				doc.emit(root, AsyncSearchAction(generation));
			});
			return;
		}
	}
	apply_sync(app);
}

/// Dispatches an off-thread scrollback scan over an [`Arc`]-shared
/// [`stencil_term::SearchSnapshot`] once the typing debounce settles.
#[cfg(native)]
fn start_async_search(app: &mut Tern, generation: u64) {
	if app.find.generation != generation {
		return;
	}
	let Some(id) = app.find.pane else {
		return;
	};
	let text = app.find.bar().query(&app.ui).to_owned();
	if text.is_empty() {
		apply_sync(app);
		return;
	}
	let Some(marker) = Marker::itext(&text, 1).ok() else {
		return;
	};
	let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) else {
		return;
	};
	let screen = term.screen_mut();
	screen.unfold_matches(&marker);
	screen.set_marker(Some(marker.clone()));
	let screen_version = screen.version();
	let snap = screen.search_snapshot();
	let cancel = Arc::new(AtomicBool::new(false));
	app.find.cancel = Arc::clone(&cancel);
	let (tx, rx) = flume::bounded(1);
	app.find.pending_rx = Some(rx);
	let wake = app.service_wake(Capability::Find);
	stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
		if let Some(hits) = snap.find_hits(&marker, &cancel) {
			let _ = tx.send(SearchDone { generation, pane: id, screen_version, query: text, hits });
			wake.wake();
		}
	});
}

/// Applies completed background scrollback search results
/// ([`Capability::Find`]).
#[cfg_attr(
	wasm,
	expect(clippy::missing_const_for_fn, reason = "native takes the worker's results")
)]
pub fn poll(app: &mut Tern) -> bool {
	#[cfg(wasm)]
	{
		let _ = app;
		false
	}
	#[cfg(native)]
	{
		let done = match app.find.pending_rx.as_ref().map(flume::Receiver::try_recv) {
			Some(Ok(done)) => {
				app.find.pending_rx = None;
				done
			},
			Some(Err(flume::TryRecvError::Disconnected)) => {
				app.find.pending_rx = None;
				return false;
			},
			Some(Err(flume::TryRecvError::Empty)) | None => return false,
		};
		if done.generation != app.find.generation || app.find.pane != Some(done.pane) {
			return false;
		}
		let query = Query::new(&done.query);
		let mut hits: Vec<Hit> = done
			.hits
			.into_iter()
			.map(|(r, c, n)| Hit::Cells(r, c, n))
			.collect();
		if let (Some(query), Some(term), Some(views)) = (
			&query,
			app.session.pane(done.pane).and_then(|p| p.term.as_ref()),
			app.stage.surfaces(done.pane),
		) {
			hits.extend(
				super::surface::find_hits(term, views, query)
					.into_iter()
					.map(Hit::Node),
			);
		}
		hits.sort_by_key(Hit::row);
		app.find.hits = hits;
		app.find.query = query;
		app.find.cached = Some(SearchCache {
			pane:           done.pane,
			query:          done.query,
			screen_version: done.screen_version,
		});
		let root = app.find.bar().nodes().root;
		if app.find.query.is_some() && app.find.hits.is_empty() && !app.ui.has_class(root, "none") {
			touch::haptic(app, Haptic::Warning);
		}
		app.find.current = app.find.hits.len().checked_sub(1);
		show(app, done.pane);
		true
	}
}

/// Moves to the older (`back`) or newer match, wrapping around; reuses the
/// cached hit list in O(1) while the screen has not changed since.
pub fn step(app: &mut Tern, back: bool) {
	let Some(id) = app.find.pane else {
		return;
	};
	let was = app.find.current.and_then(|i| app.find.hits.get(i).cloned());
	let text = app.find.bar().query(&app.ui);
	let screen_version = app
		.session
		.pane(id)
		.and_then(|p| p.term.as_ref())
		.map(|t| t.screen().version());
	let cache_hit = screen_version.is_some_and(|v| {
		app.find
			.cached
			.as_ref()
			.is_some_and(|c| c.pane == id && c.screen_version == v && c.query == text)
	});
	if !cache_hit && !search(app, id) {
		return;
	}
	let n = app.find.hits.len();
	let feel = if n == 0 {
		app.find.current = None;
		Haptic::Warning
	} else {
		// Where the previous match is now (new output may have shifted it).
		let at = was.and_then(|w| app.find.hits.iter().position(|h| *h == w));
		let wraps = if back {
			at == Some(0)
		} else {
			at == Some(n - 1)
		};
		app.find.current = Some(match (at, back) {
			(Some(i), true) => (i + n - 1) % n,
			(Some(i), false) => (i + 1) % n,
			(None, _) => n - 1,
		});
		if wraps {
			Haptic::Light
		} else {
			Haptic::Selection
		}
	};
	touch::haptic(app, feel);
	show(app, id);
}

/// Shows the count, scrolls the current match into view and emphasises it.
fn show(app: &mut Tern, id: u64) {
	let query_empty = app.find.bar().query(&app.ui).is_empty();
	let (n, current) = (app.find.hits.len(), app.find.current);
	let (at_text, of_text) = match (query_empty, n, current) {
		(true, ..) => (String::new(), String::new()),
		(false, 0, _) => (String::new(), tr!("stage.find.no_matches").into_owned()),
		(false, n, Some(i)) => ((i + 1).to_string(), tr!("stage.find.of_total", count = n)),
		(false, n, None) => (String::new(), tr!("stage.find.matches", count = n)),
	};
	let root = app.find.bar().nodes().root;
	app.find
		.bar
		.as_mut()
		.expect("mounted find bar")
		.set_count(&mut app.ui, &format!("{at_text}{of_text}"));
	app.ui.toggle_class(root, "none", !query_empty && n == 0);
	let hit = current.and_then(|i| app.find.hits.get(i).cloned());
	let Tern { ui, session, stage, find, .. } = app;
	let (Some(term), Some(handle), Some(views)) = (
		session.pane_mut(id).and_then(|p| p.term.as_mut()),
		stage.grid_handle(id),
		stage.surfaces_only_mut(id),
	) else {
		return;
	};
	find.pending = false;
	match hit {
		Some(Hit::Cells(row, col, cols)) => {
			views.set_hit(ui, None);
			handle.with_grid(ui, |grid, ui| {
				grid.set_hit(ui, term, Some((row, col, cols)));
				grid.reveal(ui, term, Target::Row(row), Align::Third);
			});
		},
		Some(Hit::Node(n)) => {
			handle.with_grid(ui, |grid, ui| grid.set_hit(ui, term, None));
			let hit = surface_find::Hit {
				id:         n.id.clone(),
				occurrence: n
					.nth
					.zip(find.query.clone())
					.map(|(nth, query)| (query, nth)),
			};
			views.set_hit(ui, Some((n.key, &hit)));
			// Drawn, the view measures the match in its next fit and
			// `follow` scrolls to it; virtualized away, its node's
			// estimated place brings it near first.
			if views.rect(ui, n.key, &n.id).is_none() {
				let target = match views.offset(ui, term, n.key, &n.id) {
					Some((top, h)) => Target::Block { key: n.key, top, h },
					None => Target::Row(n.row),
				};
				handle.with_grid(ui, |grid, ui| grid.reveal(ui, term, target, Align::Third));
			}
			find.pending = true;
		},
		None => {
			views.set_hit(ui, None);
			handle.with_grid(ui, |grid, ui| grid.set_hit(ui, term, None));
		},
	}
	follow(app);
}

/// The whole bar's keys: Tab / ⇧Tab cycle its field and buttons (never into
/// a grid), Esc closes from any of them.
fn bar_keydown(doc: &mut Document, ev: &mut Event) {
	if ev.key == Some(Key::Escape) {
		ev.prevent();
		ev.stop();
		crate::view::defer(doc, close);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	/// The query, selected (anchor, caret) in the bar's field.
	fn selection(app: &Tern) -> (usize, usize) {
		let input = app.ui.node(app.find.bar().nodes().query).input();
		(input.anchor(), input.caret())
	}

	/// Find pressed again while the bar has the keyboard (⌘F ⌘F) puts the
	/// bar away and searches the project for its query.
	#[test]
	fn find_again_widens_to_the_project() {
		use crate::view::{commands::Command, search};

		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		Command::Find.run(&mut app);
		set_query(&mut app, "needle");
		assert!(has_focus(&app));
		Command::Find.run(&mut app);
		app.drain_deferred();
		assert!(!is_open(&app));
		assert!(search::has_focus(&app));
		assert_eq!(search::state(&app).expect("open")["query"], "needle");
	}

	/// Opening an open bar again selects the query kept from the last
	/// search, so typing replaces it.
	#[test]
	fn opening_again_selects_the_query() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		open(&mut app);
		set_query(&mut app, "needle");
		assert_eq!(selection(&app), (6, 6));
		open(&mut app);
		assert!(is_open(&app));
		assert_eq!(app.ui.input_value(app.find.bar().nodes().query), "needle");
		assert_eq!(selection(&app), (0, 6));
		close(&mut app);
		open(&mut app);
		assert_eq!(selection(&app), (0, 6));
	}

	/// Run the window's layout rounds: a lens measures its match after the
	/// layout effects for its newly mounted rows have run.
	fn frame(app: &mut Tern) {
		app.render();
		stencil_window::update(app, 0.0);
	}

	/// A far end that takes nothing.
	struct Quiet;

	impl stencil_term::Link for Quiet {
		fn write(&mut self, _: &[u8]) {}

		fn resize(&mut self, _: u16, _: u16, _: u16, _: u16) {}

		fn paste(&mut self, _: &str, _: Vec<(String, Vec<u8>)>) {}

		fn exit_status(&mut self) -> Option<i32> {
			None
		}

		fn clear(&mut self) {}
	}

	/// A lens block's native view is searched: each match in it counts, and
	/// the current one is marked where the view draws it rather than the
	/// block ringed whole.
	#[test]
	fn matches_in_a_lens_blocks_native_view_are_counted_and_marked() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let id = app.session.focus_id().expect("a pane");
		let lenses = std::sync::Arc::new(stencil_lens::Registry::default());
		let config = crate::profile::config(stencil_term::Theme::default(), 1000, lenses);
		let mut screen = stencil_term::Screen::with_config(80, 24, config);
		screen.set_surface_env(stencil_term::SurfaceEnv {
			enabled: true,
			lenses: true,
			..stencil_term::SurfaceEnv::default()
		});
		let inbox = stencil_term::Inbox::new();
		app.session.pane_mut(id).expect("the pane").term =
			Some(stencil_term::Terminal::remote(screen, Quiet, &inbox));
		inbox.push(
			b"\x1b]133;A\x07$ \x1b]133;C;cmdline=env\x07OTHER=straw\r\nFOUND=needle\r\nTWICE=a needle, a needle\r\n\x1b]133;D;0\x07",
		);
		app.session.poll();
		frame(&mut app);
		open(&mut app);
		set_query(&mut app, "needle");
		frame(&mut app);
		frame(&mut app);
		assert_eq!(state(&app).map(|(_, n, at, _)| (n, at)), Some((3, Some(3))));
		let Some(Hit::Node(hit)) = app.find.hits.last() else {
			panic!("the newest match is in the block: {:?}", app.find.hits);
		};
		assert!(hit.id.starts_with("native"), "a node of the native view: {hit:?}");
		assert_eq!(hit.nth, Some(2));
		let marks = app.ui.query_all(".sf-find-mark").expect("a selector");
		assert_eq!(marks.len(), 1, "the current match is marked in the view");
	}
}
