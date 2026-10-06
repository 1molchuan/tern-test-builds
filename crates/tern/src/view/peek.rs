//! Tab peek and Mission Control: live thumbnails of the tabs.
//!
//! Three levels ([`Level`]) on one continuous position: closed (0), peek
//! (1: a strip of the current session's tabs across the top of the panel,
//! the terminal pushed down by the strip's height) and Mission Control (2:
//! every tab of every session in a grid, grouped by session, the current
//! one first, the terminal pushed out of the panel). The terminal surface
//! (`.tn-stage`) only ever moves by `transform`, and grids fit their
//! pre-transform layout box, so nothing reflows while it is away.
//!
//! Getting there: three fingers moving down anywhere over the window
//! (`EventKind::Swipe` from `InputEvent::FingerSwipe`; the tab bar is where
//! people start it) follow the fingers through the levels ([`position`]:
//! one level per [`LEVEL_PROGRESS`] of swipe progress) and settle on
//! release ([`settle`]); moving up goes back. ⌃⌥↓ toggles the peek, ⌃⌥↑
//! Mission Control (palette: “Peek at tabs”, “Mission Control”). Held
//! gestures follow a spring; keyboard arrivals ease on `--out`; reduced
//! motion jumps. Arrows move the selection ([`step`]), ⏎ or a click zooms
//! the card into the full surface (FLIP: the stage starts at the card's
//! rect and eases to its own), Esc closes. With
//! [`crate::settings::CrossSessionClick::Stay`] a click on another
//! session's card only selects it: ⏎ or a double click opens it.
//! Right-click or ⇧F10 opens the selected card's rename, move-to-session
//! and guarded close actions without activating its tab. Color labels
//! match the tab list, with a dot and a tinted thumbnail rim.
//!
//! Thumbnails are live and cheap: each pane in a thumbnail is a
//! `stencil_termview` mirror (`Grid::mirror`) of the pane's own grid, a
//! second paint of the rows the grid already parsed and shaped (no copy of
//! the screen, no second terminal, no offscreen render), laid out at the
//! stage's real size and scaled down with one `transform` per card. A
//! program's surfaces show in it as copies of their views: inline ones in
//! the mirror's copies of their blocks, a screen-mode one (an app covering
//! the pane) in its copy of the cover. Grids of tabs out of sight are
//! redrawn from their terminals at most every [`THUMB_MS`] while a level is
//! open; the active tab's grids draw as always. A native block (git, file,
//! browser, …) has no grid to mirror: its thumbnails draw a still of its
//! body, one local GPU capture (`Still`) per pane at the thumbnails'
//! scale, taken as its card mounts (a tab out of sight lays the pane out
//! transparently for that one frame) and released when the overlay closes.
//! A browser block's page is a native view, which no capture sees: the
//! overlay freezes the view (its page area, on the stage too, draws a still
//! of the page in its place) and asks it for a fresh still, and the capture
//! waits for that still ([`PAGE_STILL_MS`] at most; a host that takes none,
//! the web's or a headless one, shows the page's card). The live page comes
//! back as the overlay closes.
//! Splits are drawn as the tab lays them out, with the tab's Deck icon,
//! title and alert or busy state under each thumbnail.

use std::rc::Rc;

use stencil_kit::motion::Spring;
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, PaintCx, Painter, PointerButton, ScrollPhase,
	SwipeDirection,
	css::{Length, Position, Property as P, TimingFunction, TransformFn, Value},
	gfx,
	snapshot::{Snapshot, SnapshotStatus},
	ui,
};

use super::{Tern, deck, menus, stage, tabbar};
use crate::{
	layout::Rect,
	session::{Alert, Session, TabColor},
};

/// Swipe progress that moves one level.
pub const LEVEL_PROGRESS: f32 = 0.5;
/// Fraction of a level a released gesture must have traveled to commit
/// it.
pub const COMMIT_LEVEL: f32 = 0.35;
/// Spring stiffness of a released gesture settling.
const STIFFNESS: f64 = 320.0;
/// Spring damping (a hair under critical: a whisper of overshoot).
const DAMPING: f64 = 33.0;
/// Keyboard arrivals and the zoom into a card (ms), on `--out`.
const ARRIVE_MS: f64 = 420.0;
/// `--out`.
const OUT: TimingFunction = TimingFunction::CubicBezier(0.16, 1.0, 0.3, 1.0);
/// Most often the grids of tabs out of sight redraw for their thumbnails
/// (ms).
pub const THUMB_MS: f64 = 100.0;
/// Inset of the strip and the grid from the panel's edges (px).
const PAD: f32 = 16.0;
/// Gap between cards (px).
const GAP: f32 = 12.0;
/// Label row under a thumbnail (px at the default font size: the row
/// follows the font size, `peek.css`).
const LABEL: f32 = 30.0;
/// How long a browser block's thumbnails wait for a still of its page
/// before its pane is captured anyway, with the page's card (ms).
///
/// Hosts
/// answer within a few frames (Windows' PNG round trip within a few more);
/// one that does not (a page before its first frame, a failed capture, a
/// headless host) costs this.
pub const PAGE_STILL_MS: f64 = 300.0;
/// Whether the host takes stills of web pages
/// ([`stencil_ui::Document::web_snapshot`]): every native one; the web's
/// never answers, so its browser thumbnails show the page's card at once.
const PAGE_STILLS: bool = !cfg!(target_arch = "wasm32");
/// Narrowest and widest strip thumbnails (px).
const STRIP_W: (f32, f32) = (150.0, 232.0);
/// Mission Control thumbnails: the narrowest a column gets and the widest
/// a card grows (px).
const GRID_W: (f32, f32) = (230.0, 340.0);

/// How deep the view is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
	/// The terminal as usual.
	#[default]
	Closed,
	/// The strip of the current session's tabs.
	Peek,
	/// Every tab of every session.
	Mission,
}

impl Level {
	/// The level's position on the gesture's axis.
	pub const fn at(self) -> f32 {
		match self {
			Self::Closed => 0.0,
			Self::Peek => 1.0,
			Self::Mission => 2.0,
		}
	}

	/// The level `n` steps deeper (negative: back), clamped.
	const fn stepped(self, n: i32) -> Self {
		let at = match self {
			Self::Closed => 0,
			Self::Peek => 1,
			Self::Mission => 2,
		};
		match at + n {
			i32::MIN..=0 => Self::Closed,
			1 => Self::Peek,
			_ => Self::Mission,
		}
	}

	/// Its name in `state`.
	const fn name(self) -> &'static str {
		match self {
			Self::Closed => "closed",
			Self::Peek => "peek",
			Self::Mission => "mission",
		}
	}
}

/// Which way a gesture moves through the levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
	/// Fingers down: towards Mission Control.
	Deeper,
	/// Fingers up: back to the terminal.
	Back,
}

impl Way {
	/// The way fingers moving `direction` go, if vertical.
	const fn of(direction: SwipeDirection) -> Option<Self> {
		match direction {
			SwipeDirection::Down => Some(Self::Deeper),
			SwipeDirection::Up => Some(Self::Back),
			SwipeDirection::Left | SwipeDirection::Right => None,
		}
	}

	/// `+1` deeper, `-1` back.
	const fn sign(self) -> i32 {
		match self {
			Self::Deeper => 1,
			Self::Back => -1,
		}
	}
}

/// Where a gesture from `from` going `way` is at `progress`: the level
/// position (0 closed … 2 Mission Control), one level per
/// [`LEVEL_PROGRESS`].
pub fn position(from: Level, way: Way, progress: f32) -> f32 {
	#[expect(clippy::cast_precision_loss, reason = "±1")]
	let sign = way.sign() as f32;
	(from.at() + sign * progress / LEVEL_PROGRESS).clamp(0.0, 2.0)
}

/// Where a gesture from `from` going `way` settles when the fingers lift at
/// `progress`: every level it traveled at least [`COMMIT_LEVEL`] of is taken.
///
/// `committed` is the engine's verdict (past half the swipe or flicked on): a
/// commit takes at least one level; a gesture it canceled past half the swipe
/// was flicked back and returns to `from`.
pub fn settle(from: Level, way: Way, progress: f32, committed: bool) -> Level {
	if !committed && progress >= stencil_ui::input::SWIPE_COMMIT {
		return from;
	}
	let levels = progress / LEVEL_PROGRESS;
	#[expect(clippy::cast_possible_truncation, reason = "0..=3 levels")]
	let mut steps = (levels + (1.0 - COMMIT_LEVEL)).floor() as i32;
	if committed {
		steps = steps.max(1);
	}
	from.stepped(way.sign() * steps)
}

/// An arrow key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrow {
	/// ←.
	Left,
	/// →.
	Right,
	/// ↑.
	Up,
	/// ↓.
	Down,
}

/// The card an arrow selects from card `at`, in cards laid out as `groups`
/// (each group's card count, in order) of `cols` columns.
///
/// ← → move through every card in order; ↑ ↓ keep the column across rows and
/// groups (clamped to a shorter row). Stays put at the edges.
pub fn step(groups: &[usize], cols: usize, at: usize, arrow: Arrow) -> usize {
	let total: usize = groups.iter().sum();
	if total == 0 {
		return 0;
	}
	let cols = cols.max(1);
	let at = at.min(total - 1);
	match arrow {
		Arrow::Left => return at.saturating_sub(1),
		Arrow::Right => return (at + 1).min(total - 1),
		Arrow::Up | Arrow::Down => {},
	}
	// Rows: (first card, length) across groups.
	let mut rows = Vec::new();
	let mut start = 0;
	for &n in groups {
		let mut i = 0;
		while i < n {
			rows.push((start + i, (n - i).min(cols)));
			i += cols;
		}
		start += n;
	}
	let Some(row) = rows
		.iter()
		.position(|&(first, len)| at >= first && at < first + len)
	else {
		return at;
	};
	let col = at - rows[row].0;
	let to = match arrow {
		Arrow::Up if row > 0 => row - 1,
		Arrow::Down if row + 1 < rows.len() => row + 1,
		_ => return at,
	};
	let (first, len) = rows[to];
	first + col.min(len - 1)
}

/// How the position moves.
#[derive(Clone, Copy, Debug, Default)]
enum Motion {
	/// At rest on [`Peek::level`].
	#[default]
	Still,
	/// Following the fingers.
	Held,
	/// Springing to the level's position.
	Spring {
		/// Position and velocity.
		spring: Spring,
		/// Document time of the last step (ms).
		last:   f64,
	},
	/// Easing on `--out` from `from` to the level's position.
	Ease {
		/// Where it started.
		from:  f32,
		/// Document time it started (ms).
		start: f64,
	},
	/// The stage zooming from a card's rect (relative to the panel: x, y,
	/// w, h) to its own, the overlay fading.
	Zoom {
		/// The card's thumbnail.
		from:  [f32; 4],
		/// Document time it started (ms).
		start: f64,
	},
}

/// What a card shows.
#[derive(Clone, Debug, PartialEq)]
struct CardKey {
	/// Title.
	title:  String,
	/// Its color label.
	color:  Option<TabColor>,
	/// The pane ids and their rects (fractions of the stage).
	panes:  Vec<(u64, Rect)>,
	/// The focused pane.
	focus:  u64,
	/// An unseen alert.
	alert:  Option<Alert>,
	/// A command runs.
	busy:   bool,
	/// The active tab.
	active: bool,
	/// Its Deck icon.
	deck:   deck::Deck,
}

/// One mounted card.
struct Card {
	/// The tab's index into [`Session::tabs`].
	index:   usize,
	/// The tab's id.
	tab:     u64,
	/// `.tp-card`.
	node:    NodeId,
	/// `.tp-thumb`.
	thumb:   NodeId,
	/// `.tp-scene`, the stage-sized box scaled into the thumbnail.
	scene:   NodeId,
	/// `.tp-t`.
	title:   NodeId,
	/// `.tp-dk`, the Deck icon's host.
	deck:    NodeId,
	/// `.tp-meta`.
	meta:    NodeId,
	/// Mirrors in the scene: (pane id, mirror).
	mirrors: Vec<(u64, NodeId)>,
	/// Native panes' bodies in the scene, drawing their stills: (pane id,
	/// `.tp-body`).
	natives: Vec<(u64, NodeId)>,
	/// What it shows.
	key:     Option<CardKey>,
}

/// A still of a native pane's body ([`stage::Stage::native_body`]) that
/// its thumbnails draw.
struct Still {
	/// The pane.
	pane: u64,
	/// Its place in its tab when captured (fractions of the stage).
	rect: Rect,
	/// The capture, shared by every thumbnail of the pane; `None` while
	/// the pane waits for its page's still ([`Peek::waiting`]).
	shot: Option<Snapshot>,
}

/// Geometry of the open levels, from the panel's size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The stage's size (px).
	stage: [f32; 2],
	/// Strip thumbnail width (px).
	strip: f32,
	/// Strip height: how far the peek pushes the terminal (px).
	push:  f32,
	/// Mission Control columns.
	cols:  usize,
	/// Mission Control thumbnail width (px).
	grid:  f32,
}

/// The mounted views and their state.
#[derive(Default)]
pub struct Peek {
	/// `.tp`, over the stage in the panel.
	root:     NodeId,
	/// `.tp-strip`.
	strip:    NodeId,
	/// `.tp-mc`.
	mc:       NodeId,
	/// The level shown or settling on.
	level:    Level,
	/// The position shown (0 closed … 2 Mission Control).
	pos:      f32,
	/// How the position moves.
	motion:   Motion,
	/// The held gesture: where it started and which way it goes.
	gesture:  Option<(Level, Way)>,
	/// The selected card (index into the open level's cards).
	selected: usize,
	/// Strip cards: the current session's tabs.
	cards:    Vec<Card>,
	/// Mission Control cards, group by group.
	grid:     Vec<Card>,
	/// Mission Control groups: (space id, `.tp-group`, card count).
	groups:   Vec<(u64, NodeId, usize)>,
	/// The geometry last applied.
	geometry: Geometry,
	/// Document time the hidden tabs' grids last drew (ms).
	drawn:    f64,
	/// A catch-up redraw of the thumbnails is scheduled.
	pending:  bool,
	/// Stills of the native panes the thumbnails show.
	stills:   Vec<Still>,
	/// Browser blocks whose web views the overlay froze for their
	/// thumbnails (`page`), thawed as it closes.
	frozen:   Vec<u64>,
	/// Browser blocks whose thumbnails wait for a still of the page, with
	/// the document time it was asked for (ms).
	waiting:  Vec<(u64, f64)>,
}

impl Peek {
	/// `.tp`, which wears the grid face (`--tv-font`) for its thumbnails.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Cards in the level that currently owns the selection.
	fn cards(&self) -> &[Card] {
		if self.level == Level::Mission {
			&self.grid
		} else {
			&self.cards
		}
	}
}

/// Whether the peek or Mission Control is open (or closing).
pub fn is_open(app: &Tern) -> bool {
	app.peek.level != Level::Closed || app.peek.pos > 0.0
}

/// Whether a card zooms into the stage now.
pub const fn zooming(app: &Tern) -> bool {
	matches!(app.peek.motion, Motion::Zoom { .. })
}

/// Mounts the overlay into the panel (after the stage) and the gesture
/// listener.
pub fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="tp" tabindex="-1" aria-label="Tab overview" on:keydown={keydown}>
			<div ref=strip class="tp-strip" role="listbox" aria-label="Tabs in this session"/>
			<div class="tp-back" title="Back to the terminal  Esc"
				on:click={|app: &mut Tern, _| go(app, Level::Closed, false)}/>
			<div ref=mc class="tp-mc" role="listbox" aria-label="Every tab by session"/>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	app.peek.root = r.root;
	app.peek.strip = r.strip;
	app.peek.mc = r.mc;
	let body = app.ui.body();
	app.ui.on(body, EventKind::Swipe, swipe);
}

// ---------------------------------------------------------------- gesture

/// Three fingers moving up or down: claims the gesture when it has
/// somewhere to go, follows it and settles it.
fn swipe(app: &mut Tern, ev: &mut Event) {
	let Some(way) = ev.swipe.and_then(Way::of) else {
		return;
	};
	let level = app.peek.level;
	match ev.phase {
		ScrollPhase::Began => {
			let room = match way {
				Way::Deeper => level != Level::Mission,
				Way::Back => level != Level::Closed,
			};
			if !room || (app.session.tab().is_none() && level == Level::Closed) {
				return;
			}
			ev.prevent();
			app.peek.gesture = Some((level, way));
			if level == Level::Closed {
				open_views(app);
			}
			if !app.ui.reduced_motion {
				app.peek.motion = Motion::Held;
			}
		},
		ScrollPhase::Changed => {
			let Some((from, way)) = app.peek.gesture else {
				return;
			};
			// Reduced motion: no follow, the release decides.
			if app.ui.reduced_motion {
				return;
			}
			let pos = position(from, way, ev.progress);
			app.peek.pos = pos;
			app.peek.motion = Motion::Held;
			if pos > 1.0 && app.peek.grid.is_empty() {
				sync_views(app);
			} else {
				apply(app);
			}
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			let committed = ev.phase == ScrollPhase::Ended;
			let to = match app.peek.gesture.take() {
				Some((from, way)) => settle(from, way, ev.progress, committed),
				// A discrete three-finger swipe: one level.
				None if committed => {
					if way == Way::Deeper && app.session.tab().is_none() && level == Level::Closed {
						return;
					}
					if level == Level::Closed {
						open_views(app);
					}
					level.stepped(way.sign())
				},
				None => return,
			};
			go(app, to, true);
		},
		_ => {},
	}
}

// ------------------------------------------------------------ transitions

/// Opens `to` (or back to it) from wherever the view is; `spring`: settle
/// on the spring (a released gesture) instead of the `--out` ease.
pub fn go(app: &mut Tern, to: Level, spring: bool) {
	let from = app.peek.level;
	if from == Level::Closed && to != Level::Closed {
		open_views(app);
	}
	app.peek.level = to;
	if to != Level::Closed {
		// The selection starts on the active tab.
		if from != to || app.peek.pos == 0.0 {
			select_active(app);
		}
		sync_views(app);
		app.ui.focus(app.peek.root);
	}
	let now = app.ui.now;
	app.peek.motion = if app.ui.reduced_motion {
		app.peek.pos = to.at();
		Motion::Still
	} else if spring {
		let v = match app.peek.motion {
			Motion::Spring { spring, .. } => spring.v,
			_ => 0.0,
		};
		Motion::Spring { spring: Spring { x: f64::from(app.peek.pos), v }, last: now }
	} else {
		Motion::Ease { from: app.peek.pos, start: now }
	};
	apply(app);
	if to == Level::Closed && app.peek.pos == 0.0 {
		closed(app);
	}
}

/// ⌃⌥↓: the peek, or back to the terminal from it; from Mission Control,
/// back to the peek.
pub fn toggle_peek(app: &mut Tern) {
	let to = if app.peek.level == Level::Peek {
		Level::Closed
	} else {
		Level::Peek
	};
	if to == Level::Peek && app.session.tab().is_none() {
		return;
	}
	go(app, to, false);
}

/// ⌃⌥↑: Mission Control, or back to the terminal from it.
pub fn toggle_mission(app: &mut Tern) {
	let to = if app.peek.level == Level::Mission {
		Level::Closed
	} else {
		Level::Mission
	};
	go(app, to, false);
}

/// Opens `level` at rest, without motion (scenarios).
pub fn show(app: &mut Tern, level: Level) {
	go(app, level, false);
	app.peek.pos = level.at();
	app.peek.motion = Motion::Still;
	apply(app);
	if level == Level::Closed {
		closed(app);
	}
}

/// Activates tab `index` from its card `thumb`: the stage zooms from the
/// thumbnail into its own rect while the overlay fades.
fn activate(app: &mut Tern, index: usize, thumb: NodeId) {
	let card = app.ui.rect(thumb);
	let panel = app.ui.rect(app.regions.panel);
	app.session.select_tab(index);
	app.peek.level = Level::Closed;
	app.render();
	if app.ui.reduced_motion || panel.w <= 0.0 {
		app.peek.pos = 0.0;
		app.peek.motion = Motion::Still;
		apply(app);
		closed(app);
		return;
	}
	let from = [card.x - panel.x, card.y - panel.y, card.w / panel.w, card.h / panel.h];
	app.peek.motion = Motion::Zoom { from, start: app.ui.now };
	apply(app);
}

/// Makes the overlay's views current before it shows; a tab swipe under
/// way gives the stage up first.
fn open_views(app: &mut Tern) {
	super::tabswipe::settle(app);
	app.peek.drawn = f64::NEG_INFINITY;
	sync_views(app);
}

/// Back at the terminal: drops the thumbnails and gives the grid focus.
fn closed(app: &mut Tern) {
	app.peek.motion = Motion::Still;
	app.peek.pos = 0.0;
	clear_cards(app);
	apply(app);
	stage::focus_grid(app);
}

/// Selects the active tab's card in the open level.
fn select_active(app: &mut Tern) {
	let active = app.session.active;
	let order = order(&app.session, app.peek.level);
	app.peek.selected = order.iter().position(|&i| i == active).unwrap_or(0);
}

// ------------------------------------------------------------------ keys

/// Keys while the overlay has focus: arrows select, Home/End the first or
/// last card, ⏎ (Space) opens, Esc closes; Tab stays in the overlay; ⌃⌥
/// chords and ⌘ chords go on to the app's shortcuts.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.meta || ev.mods.ctrl {
		return;
	}
	let arrow = match key {
		Key::Left => Some(Arrow::Left),
		Key::Right => Some(Arrow::Right),
		Key::Up => Some(Arrow::Up),
		Key::Down => Some(Arrow::Down),
		_ => None,
	};
	let handled = if let Some(arrow) = arrow {
		move_selection(app, arrow);
		true
	} else {
		match key {
			// Every host reports F10 as kVK_F10.
			Key::Other(0x6d) if ev.mods.shift => {
				let cards = app.peek.cards();
				if let Some(card) = cards.get(app.peek.selected) {
					let r = app.ui.rect(card.node);
					card_menu(app, r.x, r.y + r.h);
				}
				true
			},
			Key::Enter | Key::Space => {
				open_selected(app);
				true
			},
			Key::Home | Key::End => {
				let n = if app.peek.level == Level::Mission {
					app.peek.grid.len()
				} else {
					app.peek.cards.len()
				};
				app.peek.selected = if key == Key::Home {
					0
				} else {
					n.saturating_sub(1)
				};
				mark_selected(app);
				reveal_selected(app);
				true
			},
			Key::Escape => {
				go(app, Level::Closed, false);
				true
			},
			_ => false,
		}
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Moves the selection by `arrow`.
pub fn move_selection(app: &mut Tern, arrow: Arrow) {
	let p = &app.peek;
	let (groups, cols) = match p.level {
		Level::Mission => (p.groups.iter().map(|g| g.2).collect(), p.geometry.cols),
		_ => (vec![p.cards.len()], p.cards.len().max(1)),
	};
	app.peek.selected = step(&groups, cols, p.selected, arrow);
	mark_selected(app);
	reveal_selected(app);
}

/// Scrolls the selected card of the open level into view.
fn reveal_selected(app: &mut Tern) {
	let cards = app.peek.cards();
	if let Some(node) = cards.get(app.peek.selected).map(|c| c.node) {
		stencil_kit::focus::reveal(&mut app.ui, node);
	}
}

/// Opens the selected card's tab.
pub fn open_selected(app: &mut Tern) {
	let cards = app.peek.cards();
	if let Some(card) = cards.get(app.peek.selected) {
		let (index, thumb) = (card.index, card.thumb);
		activate(app, index, thumb);
	}
}

// ------------------------------------------------------------------ sync

/// The tab indices of `level`'s cards in order: the current session's
/// (peek), or every session's with the current one first.
fn order(s: &Session, level: Level) -> Vec<usize> {
	if level == Level::Mission {
		spaces(s)
			.into_iter()
			.flat_map(|id| s.space_tabs(id))
			.collect()
	} else {
		s.space_tabs(s.space)
	}
}

/// Space ids in Mission Control order: the current one, then the others
/// as the switcher lists them; empty ones left out.
fn spaces(s: &Session) -> Vec<u64> {
	let mut ids = vec![s.space];
	ids.extend(s.spaces.iter().map(|sp| sp.id).filter(|&id| id != s.space));
	ids.retain(|&id| !s.space_tabs(id).is_empty());
	ids
}

/// Syncs while open: cards, thumbnails and geometry.
pub fn sync(app: &mut Tern) {
	if is_open(app) && !zooming(app) {
		sync_views(app);
	}
}

/// Rebuilds what changed: the strip always, Mission Control once the
/// position reaches it; then redraws the thumbnails' grids.
fn sync_views(app: &mut Tern) {
	let _span = tracing::trace_span!("peek_views").entered();
	sync_geometry(app);
	sync_strip(app);
	if app.peek.level == Level::Mission || app.peek.pos > 1.0 {
		sync_grid(app);
	}
	app.peek.selected = app.peek.selected.min(
		if app.peek.level == Level::Mission {
			app.peek.grid.len()
		} else {
			app.peek.cards.len()
		}
		.saturating_sub(1),
	);
	mark_selected(app);
	draw_thumbnails(app);
	apply(app);
}

/// Measures the stage and lays out the strip and the grid's columns.
fn sync_geometry(app: &mut Tern) {
	app.ui.flush();
	let [w, h] = app.ui.box_size(app.stage.root());
	let n = app.session.space_tabs(app.session.space).len().max(1);
	#[expect(clippy::cast_precision_loss, reason = "a handful of tabs")]
	let nf = n as f32;
	let strip = ((w - 2.0 * PAD - GAP * (nf - 1.0)) / nf).clamp(STRIP_W.0, STRIP_W.1);
	let aspect = if w > 0.0 { h / w } else { 0.625 };
	let push = PAD + strip * aspect + LABEL * super::zoom::factor(app) + PAD * 0.5;
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a small positive count"
	)]
	let cols = (((w - 2.0 * PAD + GAP) / (GRID_W.0 + GAP)).floor().max(1.0) as usize).min(6);
	#[expect(clippy::cast_precision_loss, reason = "≤ 6 columns")]
	let colsf = cols as f32;
	let grid = ((w - 2.0 * PAD - GAP * (colsf - 1.0)) / colsf).min(GRID_W.1);
	let geometry = Geometry { stage: [w, h], strip, push, cols, grid };
	if app.peek.geometry == geometry {
		return;
	}
	app.peek.geometry = geometry;
	let root = app.peek.root;
	let ui = &mut app.ui;
	ui.style(root)
		.var("--tp-push", Length::Px(push))
		.var("--tp-strip-w", Length::Px(strip))
		.var("--tp-grid-w", Length::Px(grid))
		.var("--tp-grid-max", Length::Px(grid * colsf + GAP * (colsf - 1.0)));
	// Every scene re-scales, and the native panes are taken again at the
	// stage's new size.
	for card in app.peek.cards.iter_mut().chain(app.peek.grid.iter_mut()) {
		card.key = None;
	}
	drop_stills(app);
}

/// Rebuilds the strip's cards when the current session's tabs changed and
/// syncs each.
fn sync_strip(app: &mut Tern) {
	let indices = order(&app.session, Level::Peek);
	let ids: Vec<u64> = indices.iter().map(|&i| app.session.tabs[i].id).collect();
	let shown: Vec<u64> = app.peek.cards.iter().map(|c| c.tab).collect();
	if shown != ids {
		for card in std::mem::take(&mut app.peek.cards) {
			drop_card(app, card);
		}
		let strip = app.peek.strip;
		for (n, &index) in indices.iter().enumerate() {
			let card = mount_card(app, strip, index, n);
			app.peek.cards.push(card);
		}
	}
	let width = app.peek.geometry.strip;
	let mut cards = std::mem::take(&mut app.peek.cards);
	for (card, &index) in cards.iter_mut().zip(&indices) {
		card.index = index;
		sync_card(app, card, width);
	}
	app.peek.cards = cards;
}

/// Rebuilds Mission Control's groups and cards when the sessions or their
/// tabs changed; syncs every card.
fn sync_grid(app: &mut Tern) {
	let s = &app.session;
	let wanted: Vec<(u64, Vec<usize>)> = spaces(s)
		.into_iter()
		.map(|id| (id, s.space_tabs(id)))
		.collect();
	let ids: Vec<(u64, Vec<u64>)> = wanted
		.iter()
		.map(|(space, tabs)| (*space, tabs.iter().map(|&i| s.tabs[i].id).collect()))
		.collect();
	let mut at = 0;
	let shown: Vec<(u64, Vec<u64>)> = app
		.peek
		.groups
		.iter()
		.map(|&(space, _, n)| {
			let tabs = app.peek.grid[at..at + n].iter().map(|c| c.tab).collect();
			at += n;
			(space, tabs)
		})
		.collect();
	if shown != ids {
		clear_grid(app);
		let mc = app.peek.mc;
		for (space, tabs) in &wanted {
			let name = app
				.session
				.space_of(*space)
				.map(|sp| sp.name.clone())
				.unwrap_or_default();
			let current = *space == app.session.space;
			let count = tabs.len();
			let ui = &mut app.ui;
			let r = ui!(ui, mc =>
				<section class="tp-group" aria-label={format!("Session {name}")}>
					<h3 class="tp-gh">
						<span class="tp-gn">{name}</span>
						<span ref=cur class="tp-gc">"current"</span>
						<span class="tp-gk">{format!("{count} {}", if count == 1 { "tab" } else { "tabs" })}</span>
					</h3>
					<div ref=cards class="tp-cards"/>
				</section>
			);
			if !current {
				app.ui.remove(r.cur);
			}
			for (n, &index) in tabs.iter().enumerate() {
				let card = mount_card(app, r.cards, index, n);
				app.peek.grid.push(card);
			}
			app.peek.groups.push((*space, r.root, count));
		}
	}
	let width = app.peek.geometry.grid;
	let order: Vec<usize> = wanted.into_iter().flat_map(|(_, tabs)| tabs).collect();
	let mut cards = std::mem::take(&mut app.peek.grid);
	for (card, &index) in cards.iter_mut().zip(&order) {
		card.index = index;
		sync_card(app, card, width);
	}
	app.peek.grid = cards;
}

/// Mounts the card of tab `index` into `host` (`n`: its place, for the
/// arrival stagger).
fn mount_card(app: &mut Tern, host: NodeId, index: usize, n: usize) -> Card {
	let tab = app.session.tabs[index].id;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tp-card" role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev| card_press(app, tab, ev)}
			on:click={move |app: &mut Tern, ev: &mut Event| card_click(app, tab, ev)}>
			<div ref=thumb class="tp-thumb">
				<div ref=scene class="tp-scene"/>
			</div>
			<div class="tp-label">
				<span ref=deck class="tp-dk"/>
				<span class="tn-tc" aria-hidden="true"/>
				<span ref=title class="tp-t"/>
				<span ref=meta class="tp-meta"/>
			</div>
		</div>
	);
	ui.style(r.root).var("--i", n);
	Card {
		index,
		tab,
		node: r.root,
		thumb: r.thumb,
		scene: r.scene,
		title: r.title,
		deck: r.deck,
		meta: r.meta,
		mirrors: Vec::new(),
		natives: Vec::new(),
		key: None,
	}
}

/// A secondary press selects the card and opens its menu, never its tab.
fn card_press(app: &mut Tern, tab: u64, ev: &mut Event) {
	if ev.button != PointerButton::Secondary && !(cfg!(target_os = "macos") && ev.mods.ctrl) {
		return;
	}
	ev.prevent();
	ev.stop();
	let cards = app.peek.cards();
	if let Some(at) = cards.iter().position(|c| c.tab == tab) {
		app.peek.selected = at;
		mark_selected(app);
		card_menu(app, ev.x, ev.y);
	}
}

/// Opens the selected card's context menu, returning keyboard focus to
/// the overview even if the action removes that card.
fn card_menu(app: &mut Tern, x: f32, y: f32) {
	let cards = app.peek.cards();
	if let Some(card) = cards.get(app.peek.selected) {
		let (id, anchor) = (card.tab, card.node);
		app.ui.focus(app.peek.root);
		menus::overview_tab(app, id, anchor, x, y);
	}
}

/// A click on tab `tab`'s card: opens it. A single click that
/// [`Session::holds_press`] (another session's card, set to stay) only
/// selects it; ⏎ or a double click opens it.
fn card_click(app: &mut Tern, tab: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
		return;
	}
	let cards = app.peek.cards();
	let Some(at) = cards.iter().position(|c| c.tab == tab) else {
		return;
	};
	let (index, thumb) = (cards[at].index, cards[at].thumb);
	ev.stop();
	if ev.clicks < 2 && app.session.holds_press(index) {
		app.peek.selected = at;
		mark_selected(app);
		return;
	}
	activate(app, index, thumb);
}

/// Syncs a card with its tab: label, Deck icon, state and the scene of
/// mirrored panes (`width`: the thumbnail's width in px).
fn sync_card(app: &mut Tern, card: &mut Card, width: f32) {
	let s = &app.session;
	let Some(tab) = s.tabs.get(card.index) else {
		return;
	};
	let mut panes = if tab.zoomed {
		vec![(tab.zoom_target(), Rect::FULL)]
	} else {
		tab.root.layout(Rect::FULL).0
	};
	// Pictures in picture float over their owners' corners, on top.
	let pips = super::pip::thumbs(tab, app.peek.geometry.stage);
	panes.extend(pips);
	let key = CardKey {
		title: s.tab_title(tab),
		color: tab.color,
		panes,
		focus: tab.focus,
		alert: s.tab_alert(tab),
		busy: s.tab_busy(tab),
		active: card.index == s.active,
		deck: deck::Deck::of(s, tab),
	};
	if card.key.as_ref() == Some(&key) {
		return;
	}
	let before = card.key.take();
	let [sw, sh] = app.peek.geometry.stage;
	let scale = if sw > 0.0 { width / sw } else { 0.0 };
	let ui = &mut app.ui;
	ui.set_text(card.title, &key.title);
	let alert = key.alert.map_or("", |a| match a {
		Alert::Bell => " · rang the bell",
		_ => " · needs attention",
	});
	let busy = if key.busy { " · running" } else { "" };
	ui.set_attr(card.node, "aria-label", format!("{}{busy}{alert}", key.title));
	ui.set_attr(card.node, "title", format!("{}  ↵ · Tab menu  ⇧F10", key.title));
	tabbar::color(ui, card.node, key.color);
	ui.toggle_class(card.node, "cur", key.active);
	ui.toggle_class(card.node, "alert", key.alert.is_some());
	ui.set_style(
		card.thumb,
		InlineStyle::new()
			.with(P::Width, width)
			.with(P::Height, width * sh / sw.max(1.0)),
	);
	ui.set_style(
		card.scene,
		InlineStyle::new()
			.with(P::Width, sw)
			.with(P::Height, sh)
			.with(P::Transform, TransformFn::scale(scale)),
	);
	if before.as_ref().is_none_or(|b| b.deck != key.deck) {
		ui.clear_children(card.deck);
		deck::mount(ui, card.deck, &key.deck, before.as_ref().map(|b| &b.deck));
	}
	if before
		.as_ref()
		.is_none_or(|b| (b.alert, b.busy) != (key.alert, key.busy))
	{
		tabbar::meta(ui, card.meta, key.alert, key.busy, "");
	}
	let multi = key
		.panes
		.iter()
		.filter(|(id, _)| tab.pip(*id).is_none())
		.count()
		> 1;
	let floating: Vec<u64> = tab.pips.iter().map(|p| p.pane).collect();
	if before
		.as_ref()
		.is_none_or(|b| b.panes != key.panes || b.focus != key.focus)
	{
		for (id, mirror) in card.mirrors.drain(..) {
			super::surface::unmirror(app, id, mirror);
			if let Some(grid) = app.stage.grid_mut(id) {
				grid.unmirror(&mut app.ui, mirror);
			}
		}
		card.natives.clear();
		app.ui.clear_children(card.scene);
		let zoom = still_zoom(&app.peek.geometry);
		let cell = app
			.session
			.focus_id()
			.and_then(|id| app.stage.grid(id))
			.and_then(|g| g.cell());
		for &(id, r) in &key.panes {
			let (x, y, w, h) = (r.x * 100.0, r.y * 100.0, r.w * 100.0, r.h * 100.0);
			let ui = &mut app.ui;
			let pane =
				ui!(ui, card.scene => <div class="tp-pane"><div ref=body class="tp-body"/></div>);
			ui.set_style(
				pane.root,
				InlineStyle::new()
					.with(P::Left, Length::Percent(x))
					.with(P::Top, Length::Percent(y))
					.with(P::Width, Length::Percent(w))
					.with(P::Height, Length::Percent(h)),
			);
			let pip = floating.contains(&id);
			ui.toggle_class(pane.root, "tp-pip", pip);
			ui.toggle_class(pane.root, "multi", multi && !pip);
			ui.toggle_class(pane.root, "on", multi && !pip && id == key.focus);
			if let Some(grid) = app.stage.grid_mut(id) {
				if let Some(cell) = cell {
					grid.adopt_cell(&mut app.ui, cell);
				}
				let mirror = grid.mirror(&mut app.ui, pane.body);
				card.mirrors.push((id, mirror));
				super::surface::mirror(app, id, mirror);
			} else if app.stage.native_body(id).is_some() {
				// Waiting for its page, it draws once taken (`page_still`).
				if let Some(shot) = still(app, id, r, zoom) {
					app.ui.set_painter(pane.body, Some(still_painter(shot)));
				}
				card.natives.push((id, pane.body));
			}
		}
	}
	card.key = Some(key);
}

/// Thumbnails' raster scale for stills, relative to the device scale: the
/// widest thumbnail's share of the stage's width.
fn still_zoom(g: &Geometry) -> f32 {
	if g.stage[0] > 0.0 {
		(g.strip.max(g.grid) / g.stage[0]).clamp(0.05, 1.0)
	} else {
		1.0
	}
}

/// The still of native pane `id` at `rect` (fractions of the stage), taken
/// on first use and shared by its thumbnails; `None` while a browser block
/// waits for a still of its page ([`page`]: its thumbnails draw the capture
/// once [`page_still`] takes it) or for a pane without a native body.
fn still(app: &mut Tern, id: u64, rect: Rect, zoom: f32) -> Option<Snapshot> {
	let live = |s: &Still| {
		s.pane == id
			&& s.rect == rect
			&& s.shot.as_ref().is_none_or(|shot| {
				matches!(shot.status(), SnapshotStatus::Pending | SnapshotStatus::Ready)
			})
	};
	if let Some(s) = app.peek.stills.iter().find(|s| live(s)) {
		return s.shot.clone();
	}
	// A still of the pane at another place (its tab rearranged) is stale.
	app.peek.stills.retain(|s| {
		let keep = s.pane != id;
		if !keep && let Some(shot) = &s.shot {
			shot.release();
		}
		keep
	});
	if page(app, id) {
		app.peek.stills.push(Still { pane: id, rect, shot: None });
		return None;
	}
	let shot = take(app, id, rect, zoom)?;
	app.peek
		.stills
		.push(Still { pane: id, rect, shot: Some(shot.clone()) });
	Some(shot)
}

/// Captures native pane `id`'s body at `rect` (fractions of the stage) at
/// `zoom` (its raster scale) on the next paint; `None` without a native
/// body. A pane of a tab out of sight is laid out for the capture,
/// transparent at its place in the stage (`.shot`, stage.css), until it is
/// taken; then it draws in its thumbnails until the overlay closes.
fn take(app: &mut Tern, id: u64, rect: Rect, zoom: f32) -> Option<Snapshot> {
	let (root, body) = app.stage.native_body(id)?;
	let ui = &mut app.ui;
	ui.remove_class(root, "shot");
	if ui.has_class(root, "off") {
		let (x, y, w, h) = (rect.x * 100.0, rect.y * 100.0, rect.w * 100.0, rect.h * 100.0);
		ui.set_style(
			root,
			InlineStyle::new()
				.with(P::Left, Length::Percent(x))
				.with(P::Top, Length::Percent(y))
				.with(P::Width, Length::Percent(w))
				.with(P::Height, Length::Percent(h)),
		);
		ui.add_class(root, "shot");
	}
	let shot = ui.capture_subtree_local_then(body, zoom, move |app: &mut Tern, shot| {
		if app.ui.contains(root) {
			app.ui.remove_class(root, "shot");
		}
		if shot.status() != SnapshotStatus::Ready {
			tracing::debug!(id, status = ?shot.status(), "pane still not taken");
		}
		let Tern { ui, peek, .. } = app;
		for card in peek.cards.iter().chain(&peek.grid) {
			for &(pane, node) in &card.natives {
				if pane == id && ui.contains(node) {
					ui.mark_paint(node);
				}
			}
		}
	});
	Some(shot)
}

/// Whether browser block `id`'s thumbnails wait for a still of its page
/// before its pane is captured. Its page is a native view no capture sees,
/// and its page area draws the page's still only while the view is frozen:
/// the first time the overlay shows the block, its view is frozen (until
/// the overlay closes, [`thaw_pages`]) and asked for a fresh still, and the
/// capture waits for it ([`page_still`]), or [`PAGE_STILL_MS`] when none
/// comes. A view frozen already (a `PiP` morphing) draws the still it has;
/// a blank page has none to take.
fn page(app: &mut Tern, id: u64) -> bool {
	if !PAGE_STILLS {
		return false;
	}
	if app.peek.waiting.iter().any(|&(pane, _)| pane == id) {
		return true;
	}
	if app.peek.frozen.contains(&id) {
		return false;
	}
	let Tern { ui, stage, peek, .. } = app;
	let Some(view) = stage.web_mut(id) else {
		return false;
	};
	if view.frozen() || ui.web_slot(view.page()).is_none_or(|s| s.url.is_empty()) {
		return false;
	}
	view.prepare(ui);
	view.freeze(ui);
	peek.frozen.push(id);
	let asked = ui.now;
	peek.waiting.push((id, asked));
	ui.after(PAGE_STILL_MS, move |app: &mut Tern| {
		if app.peek.waiting.contains(&(id, asked)) {
			tracing::debug!(id, "no still of the page came: its thumbnail shows the card");
			page_still(app, id);
		}
	});
	true
}

/// A still of browser block `id`'s page arrived
/// ([`stencil_kit::browser::BrowserHost::page_still`]), or none came in
/// [`PAGE_STILL_MS`].
///
/// Thumbnails waiting on it capture its pane now, its
/// page area drawing the still (the page's card without one).
pub fn page_still(app: &mut Tern, id: u64) {
	let waited = app.peek.waiting.len();
	app.peek.waiting.retain(|&(pane, _)| pane != id);
	if app.peek.waiting.len() == waited {
		return;
	}
	let Some(at) = app
		.peek
		.stills
		.iter()
		.position(|s| s.pane == id && s.shot.is_none())
	else {
		return;
	};
	let rect = app.peek.stills[at].rect;
	let zoom = still_zoom(&app.peek.geometry);
	let Some(shot) = take(app, id, rect, zoom) else {
		app.peek.stills.remove(at);
		return;
	};
	app.peek.stills[at].shot = Some(shot.clone());
	let Tern { ui, peek, .. } = app;
	for card in peek.cards.iter().chain(&peek.grid) {
		for &(pane, node) in &card.natives {
			if pane == id && ui.contains(node) {
				ui.set_painter(node, Some(still_painter(shot.clone())));
			}
		}
	}
}

/// Draws `shot` (a pane body's still) at the top left of the box, at the
/// size it was taken (the scene is the stage's size; the pane clips it).
fn still_painter(shot: Snapshot) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		if let Some(info) = shot.info() {
			let b = info.local_bounds;
			let rect = gfx::Rect::new(cx.origin[0] + b.x, cx.origin[1] + b.y, b.w, b.h);
			shot.draw(cx.scene, rect, 1.0);
		}
	})
}

/// Releases the stills (the overlay closed, or the stage resized).
fn drop_stills(app: &mut Tern) {
	for s in std::mem::take(&mut app.peek.stills) {
		if let Some(shot) = &s.shot {
			shot.release();
		}
		if let Some((root, _)) = app.stage.native_body(s.pane) {
			app.ui.remove_class(root, "shot");
		}
	}
}

/// Removes a card and its mirrors.
fn drop_card(app: &mut Tern, card: Card) {
	for (id, mirror) in card.mirrors {
		super::surface::unmirror(app, id, mirror);
		if let Some(grid) = app.stage.grid_mut(id) {
			grid.unmirror(&mut app.ui, mirror);
		}
	}
	app.ui.remove(card.node);
}

/// Removes Mission Control's groups and cards.
fn clear_grid(app: &mut Tern) {
	for card in std::mem::take(&mut app.peek.grid) {
		drop_card(app, card);
	}
	for (_, node, _) in std::mem::take(&mut app.peek.groups) {
		app.ui.remove(node);
	}
}

/// Removes every card (the overlay closed: nothing mirrors or redraws).
fn clear_cards(app: &mut Tern) {
	for card in std::mem::take(&mut app.peek.cards) {
		drop_card(app, card);
	}
	clear_grid(app);
	drop_stills(app);
	thaw_pages(app);
}

/// Shows the live pages of the browser blocks the overlay froze for their
/// thumbnails again ([`page`]); nothing waits for their stills any more.
fn thaw_pages(app: &mut Tern) {
	app.peek.waiting.clear();
	let Tern { ui, stage, peek, .. } = app;
	for id in peek.frozen.drain(..) {
		if let Some(view) = stage.web_mut(id) {
			view.thaw(ui);
		}
	}
}

/// Marks the selected card of the open level.
fn mark_selected(app: &mut Tern) {
	let selected = app.peek.selected;
	let mission = app.peek.level == Level::Mission;
	let Tern { ui, peek, .. } = app;
	for (list, on) in [(&peek.cards, !mission), (&peek.grid, mission)] {
		for (i, card) in list.iter().enumerate() {
			let sel = on && i == selected;
			ui.toggle_class(card.node, "sel", sel);
			ui.set_attr(card.node, "aria-selected", if sel { "true" } else { "false" });
		}
	}
}

/// Redraws the grids of the panes the thumbnails show but the stage does
/// not, at most every [`THUMB_MS`]; schedules a catch-up when output came
/// sooner.
fn draw_thumbnails(app: &mut Tern) {
	let _span = tracing::trace_span!("peek_thumbnails").entered();
	let now = app.ui.now;
	let wait = app.peek.drawn + THUMB_MS - now;
	if wait > 0.0 {
		if !app.peek.pending {
			app.peek.pending = true;
			app.ui.after(wait, |app: &mut Tern| {
				app.peek.pending = false;
				if is_open(app) && !zooming(app) {
					draw_thumbnails(app);
				}
			});
		}
		return;
	}
	app.peek.drawn = now;
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	let mut ids: Vec<u64> = app
		.peek
		.cards
		.iter()
		.chain(&app.peek.grid)
		.flat_map(|c| c.mirrors.iter().map(|m| m.0))
		.filter(|id| !visible.contains(id))
		.collect();
	ids.sort_unstable();
	ids.dedup();
	let cx = super::surface::Cx::of(app, false);
	// A thumbnail shows its tab as it is: the focused pane's composer open,
	// the others' folded.
	let focus: Vec<u64> = app.session.tabs.iter().map(|t| t.focus).collect();
	let mut asks = Vec::new();
	let Tern { ui, session, stage, .. } = app;
	for id in ids {
		if let (Some((grid, views)), Some(pane)) = (stage.surfaces_mut(id), session.pane_mut(id)) {
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id,
				focused: focus.contains(&id),
				caption: &caption,
				place: "",
			};
			if let Some(term) = pane.term.as_mut() {
				super::surface::sync(ui, grid, views, term, &me, &cx);
				super::surface::fit(ui, grid, views, term, &me, &cx, false, &mut asks);
			}
		}
	}
	super::surface::answer(app, asks);
}

// ---------------------------------------------------------------- motion

/// Advances the motion; returns whether frames are needed.
pub fn tick(app: &mut Tern, now: f64) -> bool {
	let _span = tracing::trace_span!("peek_tick").entered();
	let target = app.peek.level.at();
	match app.peek.motion {
		Motion::Still | Motion::Held => return false,
		Motion::Spring { mut spring, last } => {
			spring.step(
				f64::from(target),
				STIFFNESS,
				DAMPING,
				((now - last) / 1000.0).clamp(0.0, 0.05),
			);
			#[expect(clippy::cast_possible_truncation, reason = "a position in 0..=2")]
			let x = spring.x as f32;
			let rest = (spring.x - f64::from(target)).abs() < 0.002 && spring.v.abs() < 0.02;
			app.peek.pos = if rest { target } else { x.clamp(-0.1, 2.1) };
			app.peek.motion = if rest {
				Motion::Still
			} else {
				Motion::Spring { spring, last: now }
			};
		},
		Motion::Ease { from, start } => {
			#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
			let t = ((now - start) / ARRIVE_MS).clamp(0.0, 1.0) as f32;
			app.peek.pos = from + (target - from) * OUT.evaluate(t);
			if t >= 1.0 {
				app.peek.motion = Motion::Still;
			}
		},
		Motion::Zoom { start, .. } => {
			if now - start >= ARRIVE_MS {
				closed(app);
				return false;
			}
		},
	}
	apply(app);
	if matches!(app.peek.motion, Motion::Still) {
		match app.peek.level {
			Level::Closed => closed(app),
			// Back at the strip: Mission Control's mirrors stop painting.
			Level::Peek => clear_grid(app),
			Level::Mission => {},
		}
		return false;
	}
	true
}

/// Places the stage, the strip and the grid for the current position (or
/// the zoom).
fn apply(app: &mut Tern) {
	let p = app.peek.pos.max(0.0);
	let g = app.peek.geometry;
	let stage = app.stage.root();
	let Peek { root, strip, mc, level, .. } = app.peek;
	let ui = &mut app.ui;
	if let Motion::Zoom { from: [x, y, sx, sy], start } = app.peek.motion {
		#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
		let t = OUT.evaluate(((ui.now - start) / ARRIVE_MS).clamp(0.0, 1.0) as f32);
		let (tx, ty) = (x * (1.0 - t), y * (1.0 - t));
		let (kx, ky) = (sx + (1.0 - sx) * t, sy + (1.0 - sy) * t);
		ui.style(stage)
			.set(P::Transform, vec![TransformFn::translate(tx, ty), TransformFn::Scale(kx, ky, 1.0)])
			.set(P::TransformOrigin, Value::Position(Position { x: Length::ZERO, y: Length::ZERO }))
			.set(P::Opacity, 1.0)
			.set(P::ZIndex, 31);
		ui.style(root).set(P::Opacity, 1.0 - t);
		ui.add_class(root, "zoom");
		return;
	}
	ui.remove_class(root, "zoom");
	ui.style(root).clear(P::Opacity);
	ui.style(stage).clear(P::TransformOrigin).clear(P::ZIndex);
	let open = p > 0.001;
	ui.toggle_class(root, "open", open);
	ui.toggle_class(root, "at-mission", level == Level::Mission);
	ui.toggle_class(root, "at-peek", level == Level::Peek);
	if !open {
		ui.style(stage).clear(P::Transform).clear(P::Opacity);
		return;
	}
	let peek = p.min(1.0);
	let deep = (p - 1.0).clamp(0.0, 1.0);
	let h = g.stage[1];
	let y = peek * g.push + deep * (h - g.push + PAD);
	ui.style(stage)
		.set(P::Transform, TransformFn::translate_y(y))
		.set(P::Opacity, 1.0 - deep * 0.5);
	let strip_y = (peek - 1.0) * g.push - deep * 24.0;
	ui.style(strip)
		.set(P::Transform, TransformFn::translate_y(strip_y))
		.set(P::Opacity, (peek - deep * 1.6).clamp(0.0, 1.0));
	let scale = 0.94 + 0.06 * deep;
	ui.style(mc)
		.set(P::Transform, vec![
			TransformFn::translate_y((1.0 - deep) * -28.0),
			TransformFn::scale(scale),
		])
		.set(P::Opacity, (deep * 1.4 - 0.2).clamp(0.0, 1.0));
}

/// The overlay's state for `state`: level, position, selection and cards.
pub fn state(app: &Tern) -> serde_json::Value {
	let p = &app.peek;
	let titles = |cards: &[Card]| -> Vec<String> {
		cards
			.iter()
			.filter_map(|c| {
				app.session
					.tabs
					.get(c.index)
					.map(|t| app.session.tab_title(t))
			})
			.collect()
	};
	serde_json::json!({
		"level": p.level.name(),
		"pos": (p.pos * 100.0).round() / 100.0,
		"selected": p.selected,
		"strip": titles(&p.cards),
		"groups": p.groups.iter().map(|g| g.2).collect::<Vec<_>>(),
		"grid": titles(&p.grid),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_held_swipe_moves_one_level_per_half_swipe_and_clamps() {
		assert_eq!(position(Level::Closed, Way::Deeper, 0.25), 0.5);
		assert_eq!(position(Level::Closed, Way::Deeper, 1.0), 2.0);
		assert_eq!(position(Level::Peek, Way::Deeper, 1.0), 2.0);
		assert_eq!(position(Level::Mission, Way::Back, 0.25), 1.5);
		assert_eq!(position(Level::Peek, Way::Back, 1.0), 0.0);
	}

	#[test]
	fn releases_take_every_level_traveled_past_the_threshold() {
		// Under the threshold: back where it started.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.15, false), Level::Closed);
		// Past a third of a level: that level.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.2, false), Level::Peek);
		// A flick (the engine commits) takes at least one level.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.05, true), Level::Peek);
		// Far enough for two.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.7, true), Level::Mission);
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.6, true), Level::Peek);
		// Canceled past half the swipe: flicked back.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.8, false), Level::Closed);
		// Back up.
		assert_eq!(settle(Level::Mission, Way::Back, 0.3, true), Level::Peek);
		assert_eq!(settle(Level::Mission, Way::Back, 1.0, true), Level::Closed);
		assert_eq!(settle(Level::Peek, Way::Back, 0.1, false), Level::Peek);
	}

	#[test]
	fn arrows_walk_rows_and_keep_the_column_across_groups() {
		// Two groups: 5 cards in 3 columns (rows of 3 and 2), then 2 cards.
		let groups = [5, 2];
		assert_eq!(step(&groups, 3, 0, Arrow::Left), 0);
		assert_eq!(step(&groups, 3, 4, Arrow::Right), 5);
		assert_eq!(step(&groups, 3, 6, Arrow::Right), 6);
		assert_eq!(step(&groups, 3, 2, Arrow::Down), 4, "clamped to the shorter row");
		assert_eq!(step(&groups, 3, 1, Arrow::Down), 4);
		assert_eq!(step(&groups, 3, 4, Arrow::Down), 6, "into the next group's first row");
		assert_eq!(step(&groups, 3, 6, Arrow::Up), 4);
		assert_eq!(step(&groups, 3, 5, Arrow::Up), 3);
		assert_eq!(step(&groups, 3, 0, Arrow::Up), 0);
		assert_eq!(step(&groups, 3, 6, Arrow::Down), 6);
		// The strip is one row.
		assert_eq!(step(&[4], 4, 3, Arrow::Down), 3);
		assert_eq!(step(&[], 3, 0, Arrow::Right), 0);
	}
}
