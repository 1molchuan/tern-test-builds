//! Tab peek and Mission Control: retained thumbnails of the tabs and their
//! blocks.
//!
//! Three levels ([`Level`]) on one continuous position: closed (0), peek
//! (1: a strip of the current session's tabs across the top of the panel,
//! the terminal pushed down by the strip's height) and Mission Control (2:
//! every block of every tab of every session, grouped by session, the
//! current one first, the terminal pushed out of the panel). Each tab shows
//! as its split layout pulled apart ([`explode`]): every block its own card
//! with a title row, the tab's title and color under them. The terminal surface
//! (`.tn-stage`) only ever moves by `transform`, and grids fit their
//! pre-transform layout box, so nothing reflows while it is away.
//!
//! Getting there: three fingers moving down anywhere over the window
//! (`EventKind::Swipe` from `InputEvent::FingerSwipe`; the tab bar is where
//! people start it) follow the fingers through the levels ([`position`]:
//! one level per [`LEVEL_PROGRESS`] of swipe progress) and settle on
//! release ([`settle`]); moving up goes back. ⌃⌥↓ toggles the peek, ⌃⌥↑
//! Mission Control (palette: “Peek at tabs”, “Mission Control”). Released
//! gestures settle on a spring from the fingers' speed; keyboard arrivals
//! ride a smooth one ([`ARRIVE`], going back on the quicker [`LEAVE`]),
//! retargeted from where the view stands and how fast it moves, so a key
//! pressed mid-way turns it around without a jump; every motion runs on
//! the document clock and stops ticking once it rests. Reduced motion lands
//! at once under a short fade. Arrows move the selection to the nearest card
//! that way ([`nearest`]). ⏎ or a click opens it: a strip card its tab, a
//! Mission Control block its session and tab with that block focused. The stage
//! zooms from the card into place (FLIP: it starts with the card's tab or
//! block on the card's rect and eases to its own). Esc closes. With
//! [`crate::settings::CrossSessionClick::Stay`] a click on another
//! session's card only selects it: ⏎ or a double click opens it.
//! Right-click or ⇧F10 opens the rename, move-to-session and guarded close
//! actions of the selected card's tab without activating it. Color labels
//! match the tab list, with a dot and a tinted thumbnail rim.
//!
//! Cards draw one retained frame per tab (recorded fragments the renderer
//! rasterizes at the card's scale), shared by the strip and Mission
//! Control, whose blocks each draw their own place in it.
//! [`super::thumbs`] owns the bounded cache: a tab's frame is the stage's
//! still of it as it last showed (taken as it left the stage, or as the
//! overlay opened over it), else one darkroom refresh job draws it: dirty
//! tabs rotate at 100 ms intervals while the overlay is still. Copies
//! and mirrors exist only while that tab settles and records; warm reopen
//! shows the previous frames immediately. Native bodies and frozen browser
//! pages use the same recording path. Closing drops the work scene and thaws
//! pages, but keeps the last successful images until replacement or eviction.
//! Strip cards draw splits as the tab lays them out, with the tab's Deck
//! icon, title and alert or busy state under each thumbnail; Mission
//! Control blocks carry their own tile, title and state. A zoomed tab shows
//! all its blocks; those its image lacks show their tile until drawn.

use stencil_kit::{
	ListboxQuery, Selection, list_jump,
	motion::{Spring, fling::SpringParams},
};
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, PointerButton, ScrollPhase, SwipeDirection,
	css::{Length, Position, Property as P, TimingFunction, TransformFn, Value},
	ui,
};
use stencil_window::grammar::Grammar;

use super::{Tern, deck, menus, stage, tabbar, thumbs};
use crate::{
	layout::Rect,
	session::{Session, Tab, TabColor, hosts::host_of},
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
/// The zoom into a card (ms), on `--out`.
const ARRIVE_MS: f64 = 420.0;
/// Keyboard arrivals (deeper): a heavy surface's smooth spring, response
/// .4 s, no bounce.
const ARRIVE: (f64, f64) = (0.4, 0.0);
/// Going back toward the terminal: about half the arrival.
const LEAVE: (f64, f64) = (0.24, 0.0);
/// Reduced motion: the overlay (or the terminal it gives back) fades in
/// over this long (ms) instead of traveling.
const REDUCED_FADE_MS: f64 = 150.0;
/// `--out`.
const OUT: TimingFunction = TimingFunction::CubicBezier(0.16, 1.0, 0.3, 1.0);
/// Inset of the strip and the grid from the panel's edges (px).
const PAD: f32 = 16.0;
/// Gap between cards (px).
const GAP: f32 = 12.0;
/// Label row under a thumbnail (px at the default font size: the row
/// follows the font size, `peek.css`).
const LABEL: f32 = 30.0;
/// Narrowest and widest strip thumbnails (px).
const STRIP_W: (f32, f32) = (150.0, 232.0);
/// Mission Control tabs: the narrowest a column gets and the widest a tab
/// grows (px). The grid has as many columns as fit at the narrowest, capped
/// at the busiest session's tab count.
const GRID_W: (f32, f32) = (230.0, 340.0);
/// Gap between a Mission Control tab's blocks (px).
const BLOCK_GAP: f32 = 6.0;
/// A Mission Control block's title row (px at the default font size: the
/// row follows the font size, `peek.css`).
const BLOCK_HEAD: f32 = 22.0;

/// How deep the view is (`peek close|strip|mission`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Grammar)]
pub enum Level {
	/// The terminal as usual.
	#[default]
	#[op("close")]
	Closed,
	/// The strip of the current session's tabs.
	#[op("strip")]
	Peek,
	/// Every tab of every session.
	#[op("mission")]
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
/// `committed` is the engine's verdict (past `commit`, the document's
/// [`SwipeTuning::commit`](stencil_ui::SwipeTuning::commit), or flicked on): a
/// commit takes at least one level; a gesture it canceled past `commit` was
/// flicked back and returns to `from`.
pub fn settle(from: Level, way: Way, progress: f32, committed: bool, commit: f32) -> Level {
	if !committed && progress >= commit {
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

/// The card an arrow selects from card `at` among cards laid out at
/// `rects` (x, y, w, h).
///
/// The nearest card wholly that way wins, then the one least off `at`'s
/// line: for ← → among the cards level with it, for ↑ ↓ with the distance
/// across counting double. With none, ← → step to the previous or next
/// card in order (a row continues into the next) and ↑ ↓ stay put.
pub fn nearest(rects: &[Rect], at: usize, arrow: Arrow) -> usize {
	let Some(&Rect { x, y, w, h }) = rects.get(at) else {
		return at.min(rects.len().saturating_sub(1));
	};
	// How far apart spans `a0..a1` and `b0..b1` are (0: they overlap).
	let apart = |a0: f32, a1: f32, b0: f32, b1: f32| (b0 - a1).max(a0 - b1).max(0.0);
	let best = rects
		.iter()
		.enumerate()
		.filter(|&(i, _)| i != at)
		.filter_map(|(i, &Rect { x: cx, y: cy, w: cw, h: ch })| {
			let across_x = apart(x, x + w, cx, cx + cw);
			let across_y = apart(y, y + h, cy, cy + ch);
			let off_x = (cx + cw / 2.0 - x - w / 2.0).abs();
			let off_y = (cy + ch / 2.0 - y - h / 2.0).abs();
			let (along, across, off) = match arrow {
				Arrow::Right if across_y <= 0.0 => (cx - x - w, 0.0, off_y),
				Arrow::Left if across_y <= 0.0 => (x - cx - cw, 0.0, off_y),
				Arrow::Down => (cy - y - h, across_x, off_x),
				Arrow::Up => (y - cy - ch, across_x, off_x),
				Arrow::Left | Arrow::Right => return None,
			};
			// The slack lets touching cards count.
			(along >= -1.0).then_some((i, along.max(0.0) + 2.0 * across, off))
		})
		.min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
		.map(|(i, ..)| i);
	match (best, arrow) {
		(Some(i), _) => i,
		(None, Arrow::Left) => at.saturating_sub(1),
		(None, Arrow::Right) => (at + 1).min(rects.len() - 1),
		(None, Arrow::Up | Arrow::Down) => at,
	}
}

/// Where a tab's blocks sit in its Mission Control card, `width` px wide:
/// its split layout pulled apart, `gap` px between blocks and a `head` px
/// title row over each.
///
/// `tiles` are the split tree's panes as fractions of a stage `aspect`
/// times as high as wide; `pips` are pictures in picture (pane, owner,
/// place) over them. Tiles keep one scale: the rows of titles and gaps
/// push the tiles under them down and the gaps push the tiles beside them
/// over, so a tab grows taller instead of squeezing a block; a tile
/// spanning several rows keeps the extra height under its content. A
/// picture in picture keeps its place over its owner's content. Returns
/// the card's height and each block's box (x, y, w, h px): tiles, then
/// pictures in picture.
pub fn explode(
	tiles: &[(u64, Rect)],
	pips: &[(u64, u64, Rect)],
	width: f32,
	aspect: f32,
	head: f32,
	gap: f32,
) -> (f32, Vec<(u64, Rect)>) {
	const EPS: f32 = 1e-4;
	let edges = |of: fn(&Rect) -> f32| {
		let mut v: Vec<f32> = tiles.iter().map(|(_, r)| of(r)).collect();
		v.sort_by(f32::total_cmp);
		v.dedup_by(|a, b| (*a - *b).abs() < EPS);
		v
	};
	let (xs, ys) = (edges(|r| r.x), edges(|r| r.y));
	// Tiles' leading edges before fraction `f`: the gaps (and title rows)
	// ahead of it.
	#[expect(clippy::cast_precision_loss, reason = "a handful of edges")]
	let ahead = |v: &[f32], f: f32| v.iter().filter(|&&e| e < f - EPS).count() as f32;
	#[expect(clippy::cast_precision_loss, reason = "a handful of edges")]
	let sw = (width - gap * xs.len().saturating_sub(1) as f32).max(0.0);
	let sh = sw * aspect;
	let x = |f: f32| f * sw + ahead(&xs, f) * gap;
	let y = |f: f32| f * sh + ahead(&ys, f) * (head + gap);
	let mut out: Vec<(u64, Rect)> = tiles
		.iter()
		.map(|&(id, r)| {
			let (x0, y0) = (x(r.x), y(r.y));
			(id, Rect { x: x0, y: y0, w: x(r.x + r.w) - gap - x0, h: y(r.y + r.h) - gap - y0 })
		})
		.collect();
	for &(id, owner, r) in pips {
		let Some(o) = tiles.iter().find(|t| t.0 == owner).map(|t| t.1) else {
			continue;
		};
		let (ox, oy) = (x(o.x), y(o.y) + head);
		out.push((id, Rect {
			x: ox + (r.x - o.x) * sw,
			y: oy + (r.y - o.y) * sh,
			w: r.w * sw,
			h: r.h * sh,
		}));
	}
	((y(1.0) - gap).max(0.0), out)
}

/// How the position moves.
#[derive(Clone, Copy, Debug, Default)]
enum Motion {
	/// At rest on [`Peek::level`].
	#[default]
	Still,
	/// Following the fingers.
	Held,
	/// Springing to the level's position: a released gesture's spring, or
	/// a key's ([`ARRIVE`], [`LEAVE`]).
	Spring {
		/// Position and velocity.
		spring: Spring,
		/// Document time of the last step (ms).
		last:   f64,
		/// Its stiffness and damping.
		params: SpringParams,
	},
	/// The stage zooming from a card's rect (relative to the panel: x, y,
	/// w, h) to its own, the overlay fading.
	Zoom {
		/// The card's thumbnail.
		from:  Rect,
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
	/// An unseen alert (the card's attention ring).
	alert:  bool,
	/// The active tab.
	active: bool,
	/// Its Deck icon, its tiles wearing their panes' states.
	deck:   deck::Deck,
}

/// One mounted card.
struct Card {
	/// The tab's index into [`Session::tabs`].
	index:       usize,
	/// The tab's id.
	tab:         u64,
	/// `.tp-card`.
	node:        NodeId,
	/// `.tp-thumb`.
	thumb:       NodeId,
	/// Placeholder Deck glyph, hidden when a retained image is available.
	placeholder: NodeId,
	/// `.tp-t`.
	title:       NodeId,
	/// `.tp-dk`, the Deck icon's host.
	deck:        NodeId,
	/// What it shows.
	key:         Option<CardKey>,
}

/// What a Mission Control block shows.
#[derive(Clone, Debug, PartialEq)]
struct BlockKey {
	/// The pane's label.
	title: String,
	/// Its tab's title (for its accessible name).
	tab:   String,
	/// Its box in its tab ([`explode`]: x, y, w, h px).
	rect:  Rect,
	/// An unseen alert (the block's attention ring).
	alert: bool,
	/// The active tab's focused block.
	cur:   bool,
	/// Its tile, wearing the pane's state.
	deck:  deck::Deck,
}

/// One mounted Mission Control block: a pane where its tab lays it out.
struct Block {
	/// Its tab's id.
	tab:         u64,
	/// The pane's id.
	pane:        u64,
	/// `.tp-blk`.
	node:        NodeId,
	/// `.tp-bt`, the image under the title row.
	thumb:       NodeId,
	/// Placeholder tile, hidden when the tab's image shows the pane.
	placeholder: NodeId,
	/// `.tp-t`.
	title:       NodeId,
	/// `.tp-dk`, the tile's host.
	deck:        NodeId,
	/// What it shows.
	key:         Option<BlockKey>,
}

/// One mounted Mission Control group: a session's head and its tabs.
struct Group {
	/// The session's id.
	space:   u64,
	/// `.tp-group`.
	node:    NodeId,
	/// How many tabs it holds (the next ones in [`Peek::clusters`]).
	tabs:    usize,
	/// `.tp-gm`, the host the session runs on: hidden while the views
	/// don't name hosts ([`Session::named`]).
	machine: NodeId,
	/// The host's connection dot.
	dot:     NodeId,
	/// The host's name.
	name:    NodeId,
}

/// What a Mission Control tab shows around its blocks.
#[derive(Clone, Debug, PartialEq)]
struct ClusterKey {
	/// Title.
	title:  String,
	/// Its color label.
	color:  Option<TabColor>,
	/// How many blocks it shows.
	blocks: usize,
	/// Its blocks' box (px).
	size:   stencil_math::Size,
	/// The active tab.
	active: bool,
}

/// One mounted Mission Control tab: its blocks pulled apart, captioned.
struct Cluster {
	/// The tab's index into [`Session::tabs`].
	index:  usize,
	/// The tab's id.
	tab:    u64,
	/// `.tp-tab`.
	node:   NodeId,
	/// `.tp-tv`, the blocks' host.
	view:   NodeId,
	/// The caption's `.tp-t`.
	title:  NodeId,
	/// The caption's block count.
	count:  NodeId,
	/// How many blocks it holds (the next ones in [`Peek::blocks`]).
	blocks: usize,
	/// What it shows.
	key:    Option<ClusterKey>,
}

/// Geometry of the open levels, from the panel's size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The stage's size (px).
	stage: stencil_math::Size,
	/// Strip thumbnail width (px).
	strip: f32,
	/// Strip height: how far the peek pushes the terminal (px).
	push:  f32,
	/// Mission Control columns.
	cols:  usize,
	/// Mission Control tab width (px).
	grid:  f32,
	/// Mission Control block title row (px).
	head:  f32,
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
	/// The selected card (index into the strip's cards or Mission
	/// Control's blocks).
	selected: Selection<usize>,
	/// Strip cards: the current session's tabs.
	cards:    Vec<Card>,
	/// Mission Control tabs, group by group.
	clusters: Vec<Cluster>,
	/// Mission Control blocks, tab by tab.
	blocks:   Vec<Block>,
	/// Mission Control groups, session by session.
	groups:   Vec<Group>,
	/// The geometry last applied.
	geometry: Geometry,
}

impl Peek {
	/// `.tp`, which wears the grid face (`--tv-font`) for its thumbnails.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// How many cards the open level selects among (Mission Control's
	/// blocks).
	const fn count(&self) -> usize {
		if matches!(self.level, Level::Mission) {
			self.blocks.len()
		} else {
			self.cards.len()
		}
	}

	/// The selected index, defaulting to the first card.
	fn selected(&self) -> usize {
		self.selected.cursor().copied().unwrap_or(0)
	}

	/// Selects one card by its position in the current level.
	fn select(&mut self, at: usize) {
		self.selected.select_only(at);
	}

	/// The selected card's (or block's) node and tab.
	fn selection(&self) -> Option<(NodeId, u64)> {
		if self.level == Level::Mission {
			self.blocks.get(self.selected()).map(|b| (b.node, b.tab))
		} else {
			self.cards.get(self.selected()).map(|c| (c.node, c.tab))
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
			<div ref=mc class="tp-mc" role="listbox" aria-label="Every block by session and tab"/>
			<div ref=room class="tp-room" aria-hidden="true"/>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	app.peek.root = r.root;
	app.peek.strip = r.strip;
	app.peek.mc = r.mc;
	thumbs::mount(app, r.room);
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
			if pos > 1.0 && app.peek.blocks.is_empty() {
				sync_views(app);
			} else {
				apply(app);
			}
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			let committed = ev.phase == ScrollPhase::Ended;
			let to = match app.peek.gesture.take() {
				Some((from, way)) => {
					let commit = app.ui.host_config().tuning.swipe.commit;
					settle(from, way, ev.progress, committed, commit)
				},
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
/// on the released gesture's spring instead of a key's ([`ARRIVE`],
/// [`LEAVE`]). Under reduced motion the window's last frame dissolves into
/// the new level ([`dissolve`]).
pub fn go(app: &mut Tern, to: Level, spring: bool) {
	if app.ui.reduced_motion && app.peek.level != to {
		dissolve(app, move |app| shift(app, to, spring));
	} else {
		shift(app, to, spring);
	}
}

/// Fewer and gentler: the window as it shows now cross-fades into what
/// `change` makes of it ([`stencil_effects::screen::play_then`] over
/// [`REDUCED_FADE_MS`]), so nothing travels and nothing fades through blank.
fn dissolve(app: &mut Tern, change: impl FnOnce(&mut Tern) + 'static) {
	stencil_effects::screen::play_then(
		&mut app.ui,
		stencil_effects::screen::ScreenTransition::Fade(REDUCED_FADE_MS),
		change,
	);
}

/// [`go`] in this frame.
fn shift(app: &mut Tern, to: Level, spring: bool) {
	let from = app.peek.level;
	if from == Level::Closed && to != Level::Closed {
		open_views(app);
	}
	app.peek.level = to;
	if to != Level::Closed {
		sync_views(app);
		// The selection starts on the active tab (its focused block).
		if from != to || app.peek.pos == 0.0 {
			select_active(app);
		}
		app.ui.focus(app.peek.root);
	}
	let now = app.ui.now;
	let reduced = app.ui.reduced_motion;
	app.peek.motion = if reduced {
		app.peek.pos = to.at();
		Motion::Still
	} else {
		// From where the view stands, at the speed it moves: a key pressed
		// during a motion turns it around without a jump.
		let v = match app.peek.motion {
			Motion::Spring { spring, .. } => spring.v,
			_ => 0.0,
		};
		let params = if spring {
			SpringParams { k: STIFFNESS, c: DAMPING }
		} else {
			let (d, bounce) = if to.at() < app.peek.pos {
				LEAVE
			} else {
				ARRIVE
			};
			SpringParams::from_duration(d, bounce)
		};
		Motion::Spring { spring: Spring { x: f64::from(app.peek.pos), v }, last: now, params }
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
	shift(app, level, false);
	app.peek.pos = level.at();
	app.peek.motion = Motion::Still;
	apply(app);
	if level == Level::Closed {
		closed(app);
	}
}

/// Activates tab `index` from its strip card's `thumb`: the stage zooms
/// from the thumbnail into its own rect while the overlay fades.
fn activate(app: &mut Tern, index: usize, thumb: NodeId) {
	if app.ui.reduced_motion {
		dissolve(app, move |app| {
			app.session.select_tab(index);
			zoom_in(app, Rect::default(), crate::layout::FULL);
		});
		return;
	}
	let card = app.ui.rect(thumb);
	app.session.select_tab(index);
	zoom_in(app, card, crate::layout::FULL);
}

/// Opens Mission Control's block `at`: its session and tab, with it
/// focused. The stage zooms from the block's image into place while the
/// overlay fades.
fn open_block(app: &mut Tern, at: usize) {
	let Some((pane, thumb)) = app.peek.blocks.get(at).map(|b| (b.pane, b.thumb)) else {
		return;
	};
	if app.ui.reduced_motion {
		dissolve(app, move |app| {
			app.session.focus(pane);
			zoom_in(app, Rect::default(), crate::layout::FULL);
		});
		return;
	}
	let card = app.ui.rect(thumb);
	app.session.focus(pane);
	let stage = app.peek.geometry.stage;
	let place = app
		.session
		.tab()
		.and_then(|tab| place_of(tab, pane, stage))
		.unwrap_or(crate::layout::FULL);
	zoom_in(app, card, place);
}

/// Where pane `pane` shows on a `stage` px stage while tab `tab` is shown
/// (fractions).
fn place_of(tab: &Tab, pane: u64, stage: stencil_math::Size) -> Option<Rect> {
	if tab.zoomed && tab.focused_leaf() == pane {
		return Some(crate::layout::FULL);
	}
	let mut panes = tab.root.layout(crate::layout::FULL).0;
	panes.extend(super::pip::thumbs(tab, stage));
	panes.into_iter().find(|p| p.0 == pane).map(|p| p.1)
}

/// Closes onto the stage as it zooms in from an image at `card` (x, y,
/// width in window px) that shows the stage's `place` (fractions) at
/// its width; the overlay fades.
fn zoom_in(app: &mut Tern, card: Rect, place: Rect) {
	let panel = app.ui.rect(app.regions.panel);
	app.peek.level = Level::Closed;
	app.render();
	if app.ui.reduced_motion || panel.w <= 0.0 || place.w <= 0.0 {
		app.peek.pos = 0.0;
		app.peek.motion = Motion::Still;
		apply(app);
		closed(app);
		return;
	}
	let k = card.w / (place.w * panel.w);
	let from = Rect {
		x: card.x - panel.x - place.x * panel.w * k,
		y: card.y - panel.y - place.y * panel.h * k,
		w: k,
		h: k,
	};
	app.peek.motion = Motion::Zoom { from, start: app.ui.now };
	apply(app);
}

/// Makes the overlay's views current before it shows; a tab swipe under
/// way or the parked panes' hand gives the stage up first.
fn open_views(app: &mut Tern) {
	super::tabswipe::settle(app);
	super::park::close_now(app);
	app.ui.flush();
	sync_geometry(app);
	thumbs::sync(app);
	thumbs::open(app);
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

/// Selects the active tab's card, or in Mission Control its focused block.
fn select_active(app: &mut Tern) {
	let s = &app.session;
	let p = &app.peek;
	let at = if p.level == Level::Mission {
		let (tab, focus) = s.tab().map_or_default(|t| (t.id, t.focus));
		p.blocks
			.iter()
			.position(|b| b.tab == tab && b.pane == focus)
			.or_else(|| p.blocks.iter().position(|b| b.tab == tab))
	} else {
		p.cards.iter().position(|c| c.index == s.nav.active)
	};
	app.peek.select(at.unwrap_or(0));
	mark_selected(app);
}

// ------------------------------------------------------------------ keys

/// Keys while the overlay has focus: arrows (or h/j/k/l) select, Home/End the
/// first or last card, ⏎ (Space) opens, Esc closes; Tab stays in the overlay;
/// ⌃⌥ chords and ⌘ chords go on to the app's shortcuts.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	let handled = if let Some(arrow) = arrow_of(&key, ev.mods) {
		move_selection(app, arrow);
		true
	} else {
		match key {
			Key::F(10) if ev.mods.shift => {
				if let Some((node, _)) = app.peek.selection() {
					let r = app.ui.rect(node);
					card_menu(app, r.x, r.y + r.h);
				}
				true
			},
			Key::Enter | Key::Space => {
				open_selected(app);
				true
			},
			Key::Home | Key::End => {
				// Home and End have always worked with Shift or Option here.
				let mut nav = ev.clone();
				nav.mods.shift = false;
				nav.mods.alt = false;
				let at = list_jump(&nav, app.peek.selected(), app.peek.count(), ListboxQuery::Empty)
					.unwrap_or(0);
				app.peek.select(at);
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

/// The direction `key` moves the selection: the arrows, or vi's h/j/k/l
/// without ⌥ or ⇧ (the overlay has no text field for letters to type into).
const fn arrow_of(key: &Key, mods: stencil_ui::Modifiers) -> Option<Arrow> {
	let letter = !mods.alt && !mods.shift;
	match key {
		Key::Left => Some(Arrow::Left),
		Key::Right => Some(Arrow::Right),
		Key::Up => Some(Arrow::Up),
		Key::Down => Some(Arrow::Down),
		Key::Char('h') if letter => Some(Arrow::Left),
		Key::Char('j') if letter => Some(Arrow::Down),
		Key::Char('k') if letter => Some(Arrow::Up),
		Key::Char('l') if letter => Some(Arrow::Right),
		_ => None,
	}
}

/// Moves the selection to the card (or block) `arrow` points at
/// ([`nearest`]).
pub fn move_selection(app: &mut Tern, arrow: Arrow) {
	let Tern { ui, peek, .. } = app;
	let mut rect = |node: NodeId| ui.rect(node);
	let rects: Vec<Rect> = if peek.level == Level::Mission {
		peek.blocks.iter().map(|b| rect(b.node)).collect()
	} else {
		peek.cards.iter().map(|c| rect(c.node)).collect()
	};
	peek.select(nearest(&rects, peek.selected(), arrow));
	mark_selected(app);
	reveal_selected(app);
}

/// Scrolls the selected card of the open level into view.
fn reveal_selected(app: &mut Tern) {
	if let Some((node, _)) = app.peek.selection() {
		stencil_kit::focus::reveal(&mut app.ui, node);
	}
}

/// Opens the selected card's tab, or the selected block.
pub fn open_selected(app: &mut Tern) {
	if app.peek.level == Level::Mission {
		open_block(app, app.peek.selected());
	} else if let Some((index, thumb)) = app
		.peek
		.cards
		.get(app.peek.selected())
		.map(|c| (c.index, c.thumb))
	{
		activate(app, index, thumb);
	}
}

// ------------------------------------------------------------------ sync

/// Space ids in Mission Control order: the current one, then the others
/// as the switcher lists them; empty ones left out.
fn spaces(s: &Session) -> Vec<u64> {
	let mut ids = vec![s.space];
	ids.extend(s.spaces.iter().map(|sp| sp.id).filter(|&id| id != s.space));
	ids.retain(|&id| !s.space_tabs(id).is_empty());
	ids
}

/// Structural render: prune even while closed, update chrome and cache keys.
pub fn sync(app: &mut Tern) {
	thumbs::sync(app);
	if is_open(app) && !zooming(app) {
		sync_geometry(app);
		sync_views(app);
	}
}

/// Output-only render: no geometry flush, titles or card reconstruction.
pub fn screens_changed(app: &mut Tern) {
	thumbs::schedule(app);
}

/// Whether a refresh can run: gestures and every arrival/zoom freeze work.
pub fn resting(app: &Tern) -> bool {
	app.peek.level != Level::Closed && matches!(app.peek.motion, Motion::Still)
}

/// The stage resized ([`super::stage`]'s size observer): an open overview
/// lays its strip and grid out again for the new size.
pub fn stage_resized(app: &mut Tern, stage: stencil_ui::gfx::Size) {
	if is_open(app) && stage != app.peek.geometry.stage {
		sync_geometry(app);
		sync_views(app);
	}
}

/// Paid post-layout pass while the overview is open, every frame: advances
/// only the current darkroom job ([`thumbs::fit`], which needs the frame's
/// layout). A clean overlay schedules no periodic wake.
pub fn fit(app: &mut Tern) {
	if is_open(app) {
		thumbs::fit(app);
	}
}

/// The open level's tabs and the nodes holding their images: strip
/// cards' thumbnails, or Mission Control tabs' blocks.
fn images(p: &Peek) -> (NodeId, Vec<(u64, NodeId)>) {
	if p.level == Level::Mission {
		(p.mc, p.clusters.iter().map(|c| (c.tab, c.view)).collect())
	} else {
		(p.strip, p.cards.iter().map(|c| (c.tab, c.thumb)).collect())
	}
}

/// Visible tab ids and the selection, without forcing layout.
pub fn candidates(app: &Tern) -> (Option<u64>, Vec<(u64, bool)>) {
	let selected = app.peek.selection().map(|(_, tab)| tab);
	let (host, shown) = images(&app.peek);
	let viewport = app.ui.rect_now(host);
	let tabs = shown
		.into_iter()
		.map(|(tab, node)| {
			let r = app.ui.rect_now(node);
			let visible = r.w > 0.0
				&& r.h > 0.0
				&& r.x < viewport.x + viewport.w
				&& r.x + r.w > viewport.x
				&& r.y < viewport.y + viewport.h
				&& r.y + r.h > viewport.y;
			(tab, visible)
		})
		.collect();
	(selected, tabs)
}

/// The stage's size as the levels last measured it: the size the
/// darkroom draws a tab at.
pub const fn stage_size(app: &Tern) -> stencil_math::Size {
	app.peek.geometry.stage
}

/// Installs tab `tab`'s retained image on its strip card and its blocks
/// (each its place in it).
pub fn paint_tab(app: &mut Tern, tab: u64) {
	let Tern { ui, peek, thumbs, .. } = app;
	let painter = thumbs.painter(tab);
	for card in peek.cards.iter().filter(|c| c.tab == tab) {
		ui.toggle_class(card.placeholder, "off", painter.is_some());
		show_thumb(ui, card.thumb, painter.clone());
	}
	for block in peek.blocks.iter().filter(|b| b.tab == tab) {
		paint_block(ui, thumbs, block);
	}
}

/// Installs block `block`'s place in its tab's image, or shows its tile.
fn paint_block(ui: &mut stencil_ui::Ui<Tern>, thumbs: &thumbs::Thumbs, block: &Block) {
	let painter = thumbs.pane_painter(block.tab, block.pane);
	ui.toggle_class(block.placeholder, "off", painter.is_some());
	show_thumb(ui, block.thumb, painter);
}

/// Installs `thumb` on `node`, or clears it.
fn show_thumb(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, thumb: Option<thumbs::Thumb>) {
	match thumb {
		Some(thumb) => ui.set_painted(node, thumb),
		None => ui.clear_painted(node),
	}
}

/// Scenario readiness: current-geometry images for visible cards only.
/// Content arriving during capture does not make readiness wait forever.
pub fn ready(app: &Tern) -> bool {
	if !is_open(app) {
		return true;
	}
	if !resting(app) {
		return false;
	}
	// World evaluates readiness immediately after mounting, before the
	// first layout. Zero rectangles then mean "not measured", not "all
	// cards are offscreen": otherwise the empty visible set succeeds and
	// a cold overlay is photographed while its bounded queue still runs.
	let (host, shown) = images(&app.peek);
	if !shown.is_empty()
		&& (!app.ui.node(host).layout().has_box
			|| shown.iter().any(|&(_, node)| {
				!app.ui.node(node).layout().has_box || app.ui.box_size(node).is_empty()
			})) {
		return false;
	}
	let (selected, mut cards) = candidates(app);
	cards.retain(|(_, visible)| *visible);
	cards.sort_by_key(|(id, _)| Some(*id) != selected);
	cards
		.into_iter()
		.take(thumbs::MAX_FRAMES)
		.all(|(id, _)| thumbs::ready(app, id))
}

/// Rebuilds changed card chrome; images and work scenes are independent.
fn sync_views(app: &mut Tern) {
	let _span = tracing::trace_span!("peek_views").entered();
	sync_strip(app);
	if app.peek.level == Level::Mission || app.peek.pos > 1.0 {
		sync_grid(app);
	}
	let selected = app.peek.selected().min(app.peek.count().saturating_sub(1));
	app.peek.select(selected);
	mark_selected(app);
	thumbs::schedule(app);
	apply(app);
}

/// Measures the stage and lays out the strip and the grid's columns.
fn sync_geometry(app: &mut Tern) {
	let stencil_ui::gfx::Size { w, h } = app.ui.box_size(app.stage.root());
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
	let fit = (((w - 2.0 * PAD + GAP) / (GRID_W.0 + GAP)).floor().max(1.0) as usize).min(6);
	// No more columns than the busiest session fills (two at least): a few
	// tabs share the row instead of keeping the width many would get.
	let busiest = spaces(&app.session)
		.into_iter()
		.map(|space| app.session.space_tabs(space).len())
		.max()
		.unwrap_or(0);
	let cols = fit.min(busiest.max(2));
	#[expect(clippy::cast_precision_loss, reason = "≤ 6 columns")]
	let colsf = cols as f32;
	let grid = ((w - 2.0 * PAD - GAP * (colsf - 1.0)) / colsf).min(GRID_W.1);
	let head = BLOCK_HEAD * super::zoom::factor(app);
	let geometry = Geometry { stage: stencil_math::Size { w, h }, strip, push, cols, grid, head };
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
	// Keep ready images visible while a replacement at the new size settles.
	for card in &mut app.peek.cards {
		card.key = None;
	}
	for cluster in &mut app.peek.clusters {
		cluster.key = None;
	}
	for block in &mut app.peek.blocks {
		block.key = None;
	}
	thumbs::geometry_changed(app);
	thumbs::sync(app);
}

/// Rebuilds the strip's cards when the current session's tabs changed and
/// syncs each.
fn sync_strip(app: &mut Tern) {
	let indices = app.session.space_tabs(app.session.space);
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

/// One Mission Control tab as [`lay_out`] places it: its index into
/// [`Session::tabs`], its blocks' height and each block's box.
type Laid = (usize, f32, Vec<(u64, Rect)>);

/// Rebuilds Mission Control's groups, tabs and blocks when the sessions,
/// their tabs or the tabs' blocks changed; syncs every tab and block.
fn sync_grid(app: &mut Tern) {
	let g = app.peek.geometry;
	let s = &app.session;
	let wanted: Vec<(u64, Vec<Laid>)> = spaces(s)
		.into_iter()
		.map(|space| {
			let tabs = s
				.space_tabs(space)
				.into_iter()
				.map(|i| {
					let (height, boxes) = lay_out(&s.tabs[i], g);
					(i, height, boxes)
				})
				.collect();
			(space, tabs)
		})
		.collect();
	// Every block as (session, tab, pane): every tab has one at least.
	let ids: Vec<(u64, u64, u64)> = wanted
		.iter()
		.flat_map(|(space, tabs)| {
			tabs.iter().flat_map(move |(i, _, boxes)| {
				let tab = s.tabs[*i].id;
				boxes.iter().map(move |&(pane, _)| (*space, tab, pane))
			})
		})
		.collect();
	let mut shown = Vec::with_capacity(app.peek.blocks.len());
	let (mut tabs, mut panes) = (app.peek.clusters.iter(), app.peek.blocks.iter());
	for group in &app.peek.groups {
		let space = group.space;
		for cluster in tabs.by_ref().take(group.tabs) {
			shown.extend(
				panes
					.by_ref()
					.take(cluster.blocks)
					.map(|b| (space, b.tab, b.pane)),
			);
		}
	}
	if shown != ids {
		clear_grid(app);
		let mc = app.peek.mc;
		for (space, tabs) in &wanted {
			let name = app
				.session
				.space_of(*space)
				.map_or_default(|sp| sp.name.clone());
			let current = *space == app.session.space;
			let count = tabs.len();
			let blocks: usize = tabs.iter().map(|t| t.2.len()).sum();
			let counts = format!(
				"{count} {} · {blocks} {}",
				if count == 1 { "tab" } else { "tabs" },
				if blocks == 1 { "block" } else { "blocks" }
			);
			let ui = &mut app.ui;
			let super::tabrow::Group::Overview {
				root,
				tabs: tab_host,
				current: cur,
				machine,
				dot,
				host,
			} = super::tabrow::group(ui, mc, super::tabrow::GroupLayout::Overview {
				name:   &name,
				counts: &counts,
			})
			else {
				unreachable!()
			};
			if !current {
				app.ui.remove(cur);
			}
			for (index, _, boxes) in tabs {
				let cluster = mount_cluster(app, tab_host, *index, boxes.len());
				for &(pane, _) in boxes {
					let block = mount_block(app, cluster.view, cluster.tab, pane);
					app.peek.blocks.push(block);
				}
				app.peek.clusters.push(cluster);
			}
			app.peek.groups.push(Group {
				space: *space,
				node: root,
				tabs: count,
				machine,
				dot,
				name: host,
			});
		}
	}
	sync_machines(app);
	let mut clusters = std::mem::take(&mut app.peek.clusters);
	let mut blocks = std::mem::take(&mut app.peek.blocks);
	let mut next = blocks.iter_mut();
	for (cluster, (index, height, boxes)) in clusters
		.iter_mut()
		.zip(wanted.iter().flat_map(|(_, tabs)| tabs))
	{
		cluster.index = *index;
		sync_cluster(app, cluster, stencil_math::Size::new(g.grid, *height));
		for (block, &(_, rect)) in next.by_ref().take(boxes.len()).zip(boxes) {
			sync_block(app, block, rect);
		}
	}
	app.peek.clusters = clusters;
	app.peek.blocks = blocks;
}

/// Names each Mission Control group's host, with its connection dot, while
/// the views name hosts ([`Session::named`]): which machine a session's
/// blocks run on.
fn sync_machines(app: &mut Tern) {
	let Tern { ui, session, peek, .. } = app;
	for group in &peek.groups {
		let host = session
			.host(host_of(group.space))
			.filter(|h| session.named(h));
		ui.toggle_class(group.machine, "off", host.is_none());
		if let Some(host) = host {
			ui.set_text(group.name, &host.name);
			super::hosts::set_dot(ui, group.dot, &host.link.state);
		}
	}
}

/// Tab `tab`'s blocks in its Mission Control card ([`explode`]): its
/// whole split layout, zoomed or not, and the pictures in picture it
/// shows, in reading order ([`Tab::blocks`]); and the blocks' height.
fn lay_out(tab: &Tab, g: Geometry) -> (f32, Vec<(u64, Rect)>) {
	let tiles = tab.root.layout(crate::layout::FULL).0;
	// A zoomed tab's pictures in picture float where they would unzoomed.
	let floats = if tab.zoomed {
		let mut whole = tab.clone();
		whole.zoomed = false;
		super::pip::thumbs(&whole, g.stage)
	} else {
		super::pip::thumbs(tab, g.stage)
	};
	let pips: Vec<(u64, u64, Rect)> = floats
		.into_iter()
		.filter_map(|(id, r)| tab.pip(id).map(|p| (id, p.owner, r)))
		.collect();
	let (sw, sh) = (g.stage.w, g.stage.h);
	let aspect = if sw > 0.0 { sh / sw } else { 0.625 };
	let (height, boxes) = explode(&tiles, &pips, g.grid, aspect, g.head, BLOCK_GAP);
	let order = tab
		.blocks()
		.into_iter()
		.filter_map(|id| boxes.iter().find(|b| b.0 == id).copied())
		.collect();
	(height, order)
}

/// Mounts the Mission Control tab of tab `index`, which shows `blocks`
/// blocks, into `host`.
fn mount_cluster(app: &mut Tern, host: NodeId, index: usize, blocks: usize) -> Cluster {
	let tab = app.session.tabs[index].id;
	let ui = &mut app.ui;
	let super::tabrow::Row::Overview { root, view, title, meta } =
		super::tabrow::mount(ui, host, super::tabrow::Layout::Overview)
	else {
		unreachable!()
	};
	Cluster { index, tab, node: root, view, title, count: meta, blocks, key: None }
}

/// Mounts the block of pane `pane` of tab `tab` into its tab's `host`.
fn mount_block(app: &mut Tern, host: NodeId, tab: u64, pane: u64) -> Block {
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tp-blk" role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev| {
				let at = app.peek.blocks.iter().position(|b| b.pane == pane);
				menu_press(app, at, ev);
			}}
			on:click={move |app: &mut Tern, ev: &mut Event| block_click(app, pane, ev)}>
			<div class="tp-bh">
				<span ref=deck class="tp-dk"/>
				<span ref=title class="tp-t"/>
			</div>
			<div ref=thumb class="tp-bt" aria-hidden="true">
				<span ref=placeholder class="tp-placeholder"/>
			</div>
		</div>
	);
	Block {
		tab,
		pane,
		node: r.root,
		thumb: r.thumb,
		placeholder: r.placeholder,
		title: r.title,
		deck: r.deck,
		key: None,
	}
}

/// Mounts the card of tab `index` into `host` (`n`: its place, for the
/// arrival stagger).
fn mount_card(app: &mut Tern, host: NodeId, index: usize, n: usize) -> Card {
	let tab = app.session.tabs[index].id;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tp-card" role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev| {
				let at = app.peek.cards.iter().position(|c| c.tab == tab);
				menu_press(app, at, ev);
			}}
			on:click={move |app: &mut Tern, ev: &mut Event| card_click(app, tab, ev)}>
			<div ref=thumb class="tp-thumb" aria-hidden="true">
				<span ref=placeholder class="tp-placeholder"/>
			</div>
			<div class="tp-label">
				<span ref=deck class="tp-dk"/>
				<span ref=title class="tp-t"/>
				<span class="tn-tc" aria-hidden="true"/>
			</div>
		</div>
	);
	ui.style(r.root).var("--i", n);
	Card {
		index,
		tab,
		node: r.root,
		thumb: r.thumb,
		placeholder: r.placeholder,
		title: r.title,
		deck: r.deck,
		key: None,
	}
}

/// A secondary press on card `at` of the open level (a strip card or a
/// block) selects it and opens its tab's menu, never the card.
fn menu_press(app: &mut Tern, at: Option<usize>, ev: &mut Event) {
	if ev.button != PointerButton::Secondary && !(cfg!(target_os = "macos") && ev.mods.secondary) {
		return;
	}
	ev.prevent();
	ev.stop();
	if let Some(at) = at {
		app.peek.select(at);
		mark_selected(app);
		card_menu(app, ev.x, ev.y);
	}
}

/// Opens the context menu of the selected card's tab, returning keyboard
/// focus to the overview even if the action removes that card.
fn card_menu(app: &mut Tern, x: f32, y: f32) {
	if let Some((anchor, id)) = app.peek.selection() {
		app.ui.focus(app.peek.root);
		menus::overview_tab(app, id, anchor, x, y);
	}
}

/// Whether click `ev` on card `at` of the open level, of tab `index`,
/// opens it: a primary click does, but a single one that
/// [`Session::holds_press`] (another session's card, set to stay) only
/// selects it; ⏎ or a double click opens it.
fn opens(app: &mut Tern, at: usize, index: usize, ev: &mut Event) -> bool {
	if ev.button != PointerButton::Primary || (cfg!(target_os = "macos") && ev.mods.secondary) {
		return false;
	}
	ev.stop();
	if ev.clicks < 2 && app.session.holds_press(index) {
		app.peek.select(at);
		mark_selected(app);
		return false;
	}
	true
}

/// A click on tab `tab`'s strip card: opens the tab ([`opens`]).
fn card_click(app: &mut Tern, tab: u64, ev: &mut Event) {
	let Some(at) = app.peek.cards.iter().position(|c| c.tab == tab) else {
		return;
	};
	let (index, thumb) = (app.peek.cards[at].index, app.peek.cards[at].thumb);
	if opens(app, at, index, ev) {
		activate(app, index, thumb);
	}
}

/// A click on pane `pane`'s block: opens it ([`opens`]).
fn block_click(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(at) = app.peek.blocks.iter().position(|b| b.pane == pane) else {
		return;
	};
	let tab = app.peek.blocks[at].tab;
	let Some(index) = app.session.tab_index(tab) else {
		return;
	};
	if opens(app, at, index, ev) {
		open_block(app, at);
	}
}

/// Shows `deck` in a card's icon `host` and its `placeholder`: mounted
/// again (moving on from `before`), or, when only its marks changed, in
/// place ([`deck::remark`]).
fn sync_deck(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	placeholder: NodeId,
	deck: &deck::Deck,
	before: Option<&deck::Deck>,
) {
	if before.is_some_and(|b| b.same_icons(deck)) {
		for parent in [host, placeholder] {
			if let Some(&root) = ui.children(parent).first() {
				deck::remark(ui, root, &deck.cards);
			}
		}
		return;
	}
	ui.clear_children(host);
	deck::mount(ui, host, deck, before);
	ui.clear_children(placeholder);
	deck::mount(ui, placeholder, deck, None);
}

/// Syncs a Mission Control tab's caption, color and its blocks' box
/// (`size`, px).
fn sync_cluster(app: &mut Tern, cluster: &mut Cluster, size: stencil_math::Size) {
	let s = &app.session;
	let Some(tab) = s.tabs.get(cluster.index) else {
		return;
	};
	let key = ClusterKey {
		title: s.tab_title(tab),
		color: tab.color,
		blocks: cluster.blocks,
		size,
		active: cluster.index == s.nav.active,
	};
	if cluster.key.as_ref() == Some(&key) {
		return;
	}
	let ui = &mut app.ui;
	// A title that is a path keeps its leaf when it is cut (peek.css).
	super::place::path(ui, cluster.title, &key.title);
	let count = if key.blocks > 1 {
		format!("{} blocks", key.blocks)
	} else {
		String::new()
	};
	ui.set_text(cluster.count, &count);
	ui.set_attr(cluster.node, "aria-label", key.title.clone());
	tabbar::color(ui, cluster.node, key.color);
	ui.toggle_class(cluster.node, "cur", key.active);
	ui.set_style(
		cluster.view,
		InlineStyle::new()
			.with(P::Width, size.w)
			.with(P::Height, size.h),
	);
	cluster.key = Some(key);
}

/// Syncs a block's place in its tab (`rect`, px), title, tile, state and
/// image.
fn sync_block(app: &mut Tern, block: &mut Block, rect: Rect) {
	let s = &app.session;
	let (Some(pane), Some(tab)) = (s.pane(block.pane), s.tab_by_id(block.tab)) else {
		return;
	};
	let deck = deck::Deck::pane(s, pane);
	let key = BlockKey {
		title: deck.beside(pane.label()),
		tab: s.tab_title(tab),
		rect,
		alert: pane.signals.alert.is_some(),
		cur: s.tab().is_some_and(|t| t.id == tab.id) && tab.focus == block.pane,
		deck,
	};
	if block.key.as_ref() == Some(&key) {
		return;
	}
	let before = block.key.take();
	let ui = &mut app.ui;
	super::place::path(ui, block.title, &key.title);
	let state = deck::spoken(&key.deck.cards);
	ui.set_attr(block.node, "aria-label", format!("{} in {}{state}", key.title, key.tab));
	ui.set_attr(block.node, "title", format!("{}  ↵ · Tab menu  ⇧F10", key.title));
	ui.toggle_class(block.node, "cur", key.cur);
	ui.toggle_class(block.node, "alert", key.alert);
	let Rect { x, y, w, h } = key.rect;
	ui.set_style(
		block.node,
		InlineStyle::new()
			.with(P::Left, x)
			.with(P::Top, y)
			.with(P::Width, w)
			.with(P::Height, h),
	);
	if before.as_ref().is_none_or(|b| b.deck != key.deck) {
		let was = before.as_ref().map(|b| &b.deck);
		sync_deck(ui, block.deck, block.placeholder, &key.deck, was);
	}
	paint_block(&mut app.ui, &app.thumbs, block);
	block.key = Some(key);
}

/// Syncs a card's label, Deck icon, state and retained image dimensions.
fn sync_card(app: &mut Tern, card: &mut Card, width: f32) {
	let s = &app.session;
	let Some(tab) = s.tabs.get(card.index) else {
		return;
	};
	let mut panes = if tab.zoomed {
		vec![(tab.focused_leaf(), crate::layout::FULL)]
	} else {
		tab.root.layout(crate::layout::FULL).0
	};
	// Pictures in picture float over their owners' corners, on top.
	let pips = super::pip::thumbs(tab, app.peek.geometry.stage);
	panes.extend(pips);
	let deck = deck::Deck::of(s, tab);
	let key = CardKey {
		title: deck.beside(s.tab_title(tab)),
		color: tab.color,
		panes,
		focus: tab.focus,
		alert: s.tab_alert(tab).is_some(),
		active: card.index == s.nav.active,
		deck,
	};
	if card.key.as_ref() == Some(&key) {
		return;
	}
	let before = card.key.take();
	let (sw, sh) = (app.peek.geometry.stage.w, app.peek.geometry.stage.h);
	let ui = &mut app.ui;
	super::place::path(ui, card.title, &key.title);
	let state = deck::spoken(&key.deck.cards);
	ui.set_attr(card.node, "aria-label", format!("{}{state}", key.title));
	ui.set_attr(card.node, "title", format!("{}  ↵ · Tab menu  ⇧F10", key.title));
	tabbar::color(ui, card.node, key.color);
	ui.toggle_class(card.node, "cur", key.active);
	ui.toggle_class(card.node, "alert", key.alert);
	ui.set_style(
		card.thumb,
		InlineStyle::new()
			.with(P::Width, width)
			.with(P::Height, width * sh / sw.max(1.0)),
	);
	if before.as_ref().is_none_or(|b| b.deck != key.deck) {
		let was = before.as_ref().map(|b| &b.deck);
		sync_deck(ui, card.deck, card.placeholder, &key.deck, was);
	}
	let painter = app.thumbs.painter(card.tab);
	app.ui
		.toggle_class(card.placeholder, "off", painter.is_some());
	show_thumb(&mut app.ui, card.thumb, painter);
	card.key = Some(key);
}

/// Removes a chrome-only card; images remain in the shared cache.
fn drop_card(app: &mut Tern, card: Card) {
	app.ui.remove(card.node);
}

/// Removes Mission Control's groups with their tabs and blocks; images
/// remain in the shared cache.
fn clear_grid(app: &mut Tern) {
	app.peek.clusters.clear();
	app.peek.blocks.clear();
	for group in std::mem::take(&mut app.peek.groups) {
		app.ui.remove(group.node);
	}
}

/// Removes every card (the overlay closed: nothing mirrors or redraws).
fn clear_cards(app: &mut Tern) {
	for card in std::mem::take(&mut app.peek.cards) {
		drop_card(app, card);
	}
	clear_grid(app);
	thumbs::close(app);
}

/// Marks the selected card of the open level.
fn mark_selected(app: &mut Tern) {
	let selected = app.peek.selected();
	let mission = app.peek.level == Level::Mission;
	let Tern { ui, peek, .. } = app;
	let mut mark = |i: usize, node: NodeId, on: bool| {
		let sel = on && i == selected;
		ui.toggle_class(node, "sel", sel);
		ui.set_attr(node, "aria-selected", if sel { "true" } else { "false" });
	};
	for (i, card) in peek.cards.iter().enumerate() {
		mark(i, card.node, !mission);
	}
	for (i, block) in peek.blocks.iter().enumerate() {
		mark(i, block.node, mission);
	}
}

// ---------------------------------------------------------------- motion

/// Advances the motion; returns whether frames are needed.
pub fn tick(app: &mut Tern) -> bool {
	let _span = tracing::trace_span!("peek_tick").entered();
	// Document time, which every motion here started on: the app clock
	// runs apart from it once the timeline was frozen or slowed.
	let now = app.ui.now;
	let target = app.peek.level.at();
	match app.peek.motion {
		Motion::Still => {
			thumbs::schedule(app);
			return false;
		},
		Motion::Held => return false,
		Motion::Spring { mut spring, last, params } => {
			spring.step(
				f64::from(target),
				params.k,
				params.c,
				((now - last) / 1000.0).clamp(0.0, 0.05),
			);
			#[expect(clippy::cast_possible_truncation, reason = "a position in 0..=2")]
			let x = spring.x as f32;
			// At rest once the stage is within a pixel of its place and all
			// but still (a level is the strip's height up to the peek, the
			// stage's beyond): the spring's last pixel lands in one frame
			// rather than ticking a dozen more for what no eye follows.
			let g = app.peek.geometry;
			let px = f64::from(if spring.x > 1.0 || target > 1.0 {
				g.stage.h
			} else {
				g.push
			})
			.max(1.0);
			let rest = (spring.x - f64::from(target)).abs() * px < 1.0 && spring.v.abs() * px < 30.0;
			app.peek.pos = if rest { target } else { x.clamp(-0.1, 2.1) };
			app.peek.motion = if rest {
				Motion::Still
			} else {
				Motion::Spring { spring, last: now, params }
			};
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
			// Back at the strip: Mission Control's chrome unmounts.
			Level::Peek => clear_grid(app),
			Level::Mission => {},
		}
		thumbs::schedule(app);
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
	if let Motion::Zoom { from: Rect { x, y, w: sx, h: sy }, start } = app.peek.motion {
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
	let h = g.stage.h;
	let y = peek * g.push + deep * (h - g.push + PAD);
	ui.style(stage)
		.set(P::Transform, TransformFn::translate_y(y))
		.set(P::Opacity, 1.0 - deep * 0.5);
	let strip_y = (peek - 1.0) * g.push - deep * 24.0;
	// The strip comes in a beat after the stage sets off (its first sixth
	// of the way, ~40 ms of an arrival), so the cards resolve over room
	// already made rather than with it.
	let shown = ((peek - 1.0 / 6.0) * 1.2).clamp(0.0, 1.0);
	// Strip and grid hand over rather than share the moment: the strip is
	// gone by a third of the way to Mission Control, the grid comes in from
	// there, rising 12 px into place as it resolves.
	ui.style(strip)
		.set(P::Transform, TransformFn::translate_y(strip_y))
		.set(P::Opacity, (shown - deep / 0.35).clamp(0.0, 1.0));
	let grid = ((deep - 0.3) / 0.5).clamp(0.0, 1.0);
	let scale = 0.97 + 0.03 * grid;
	ui.style(mc)
		.set(P::Transform, vec![
			TransformFn::translate_y((1.0 - grid) * 12.0),
			TransformFn::scale(scale),
		])
		.set(P::Opacity, grid);
}

/// The overlay's state for `state`.
///
/// Covers the level, position, and selection (into `strip`, or into
/// `blocks` in Mission Control), the strip's tab titles, each session's tab
/// count and named host (`null` while unnamed), and Mission Control's tab
/// titles and blocks.
pub fn state(app: &Tern) -> serde_json::Value {
	let p = &app.peek;
	let s = &app.session;
	let title = |index: usize| s.tabs.get(index).map(|t| s.tab_title(t));
	let blocks: Vec<serde_json::Value> = p
		.blocks
		.iter()
		.map(|b| {
			let tab = s.tab_by_id(b.tab).map(|t| s.tab_title(t));
			let title = s.pane(b.pane).map(crate::session::Pane::label);
			serde_json::json!({ "tab": tab, "title": title })
		})
		.collect();
	serde_json::json!({
		"level": p.level.name(),
		"pos": (p.pos * 100.0).round() / 100.0,
		"selected": p.selected(),
		"strip": p.cards.iter().filter_map(|c| title(c.index)).collect::<Vec<_>>(),
		"groups": p.groups.iter().map(|g| g.tabs).collect::<Vec<_>>(),
		"hosts": p
			.groups
			.iter()
			.map(|g| {
				s.host(host_of(g.space))
					.filter(|h| s.named(h))
					.map(|h| h.name.clone())
			})
			.collect::<Vec<_>>(),
		"tabs": p.clusters.iter().filter_map(|c| title(c.index)).collect::<Vec<_>>(),
		"blocks": blocks,
		"thumbnails": thumbs::state(app),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn h_j_k_l_move_like_the_arrows_but_not_with_option_or_shift() {
		let none = stencil_ui::Modifiers::default();
		assert_eq!(arrow_of(&Key::Char('h'), none), Some(Arrow::Left));
		assert_eq!(arrow_of(&Key::Char('j'), none), Some(Arrow::Down));
		assert_eq!(arrow_of(&Key::Char('k'), none), Some(Arrow::Up));
		assert_eq!(arrow_of(&Key::Char('l'), none), Some(Arrow::Right));
		assert_eq!(arrow_of(&Key::Left, none), Some(Arrow::Left));
		let alt = stencil_ui::Modifiers { alt: true, ..none };
		let shift = stencil_ui::Modifiers { shift: true, ..none };
		assert_eq!(arrow_of(&Key::Char('l'), alt), None);
		assert_eq!(arrow_of(&Key::Char('L'), shift), None);
		assert_eq!(arrow_of(&Key::Char('x'), none), None);
	}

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
		let commit = stencil_ui::SwipeTuning::default().commit;
		// Under the threshold: back where it started.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.15, false, commit), Level::Closed);
		// Past a third of a level: that level.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.2, false, commit), Level::Peek);
		// A flick (the engine commits) takes at least one level.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.05, true, commit), Level::Peek);
		// Far enough for two.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.7, true, commit), Level::Mission);
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.6, true, commit), Level::Peek);
		// Canceled past half the swipe: flicked back.
		assert_eq!(settle(Level::Closed, Way::Deeper, 0.8, false, commit), Level::Closed);
		// Back up.
		assert_eq!(settle(Level::Mission, Way::Back, 0.3, true, commit), Level::Peek);
		assert_eq!(settle(Level::Mission, Way::Back, 1.0, true, commit), Level::Closed);
		assert_eq!(settle(Level::Peek, Way::Back, 0.1, false, commit), Level::Peek);
	}

	#[test]
	fn three_fingers_open_the_peek_unless_turned_off_or_two_fingers_scroll() {
		use ScrollPhase::{Began, Changed, Ended};
		use stencil_ui::{InputEvent, Modifiers, Ui};

		let app_with = |three_finger_swipes| {
			let settings = crate::settings::Settings {
				shell: String::from("/bin/sh"),
				three_finger_swipes,
				..Default::default()
			};
			let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
			app.session.set_wake(stencil_thread::Wake::Noop);
			app.ui.set_viewport(1280.0, 800.0, 1.0);
			app.render();
			app.ui.update(1000.0);
			app
		};
		let (x, y) = (640.0, 20.0);
		let fingers = |dy, phase| InputEvent::FingerSwipe { x, y, dx: 0.0, dy, phase };
		let pad = |dy, phase| InputEvent::Wheel {
			x,
			y,
			dx: 0.0,
			dy,
			precise: true,
			phase,
			momentum: ScrollPhase::None,
			mods: Modifiers::default(),
		};
		let play = |app: &mut Tern, events: &[InputEvent]| {
			for ev in events {
				Ui::handle_input(app, ev.clone());
			}
		};
		let swipe =
			[fingers(0.0, Began), fingers(80.0, Changed), fingers(80.0, Changed), fingers(0.0, Ended)];

		let mut app = app_with(true);
		play(&mut app, &swipe);
		assert_eq!(app.peek.level, Level::Peek, "three fingers down open the peek");

		// A palm beside two fingers scrolling: the touches' centroid travels
		// far, yet nothing opens or moves.
		let mut app = app_with(true);
		play(&mut app, &[
			pad(6.0, Began),
			fingers(0.0, Began),
			pad(30.0, Changed),
			fingers(30.0, Changed),
			pad(60.0, Changed),
			fingers(60.0, Changed),
			pad(0.0, Ended),
			fingers(60.0, Changed),
			fingers(0.0, Ended),
		]);
		assert_eq!(app.peek.level, Level::Closed);
		assert_eq!(app.peek.pos, 0.0, "the stage never followed");

		// Settings › Terminal › Scrolling › Three-finger swipes off: neither
		// following fingers nor a discrete swipe opens it.
		let mut app = app_with(false);
		play(&mut app, &swipe);
		play(&mut app, &[InputEvent::Swipe { x, y, direction: SwipeDirection::Down }]);
		assert_eq!(app.peek.level, Level::Closed);
		assert_eq!(app.peek.pos, 0.0);
	}

	#[test]
	fn arrows_go_to_the_nearest_block_that_way_and_flow_across_rows() {
		// Row one: a tab split left (0) | stacked right (1 over 2), then a
		// lone block (3). Row two: a lone block (4) under the split tab.
		let rects = [
			Rect { x: 0.0, y: 0.0, w: 100.0, h: 146.0 },
			Rect { x: 106.0, y: 0.0, w: 100.0, h: 70.0 },
			Rect { x: 106.0, y: 76.0, w: 100.0, h: 70.0 },
			Rect { x: 230.0, y: 0.0, w: 200.0, h: 120.0 },
			Rect { x: 0.0, y: 200.0, w: 200.0, h: 120.0 },
		];
		assert_eq!(nearest(&rects, 0, Arrow::Right), 1, "level, then the upper one");
		assert_eq!(nearest(&rects, 2, Arrow::Left), 0);
		assert_eq!(nearest(&rects, 1, Arrow::Down), 2, "inside the tab before the next row");
		assert_eq!(nearest(&rects, 2, Arrow::Down), 4);
		assert_eq!(nearest(&rects, 2, Arrow::Right), 3, "across to the next tab");
		assert_eq!(nearest(&rects, 4, Arrow::Up), 0, "the block over its middle");
		// Nothing that way: ← → flow through the order, ↑ ↓ stay.
		assert_eq!(nearest(&rects, 3, Arrow::Right), 4, "the row continues into the next");
		assert_eq!(nearest(&rects, 4, Arrow::Right), 4, "never up into the row above");
		assert_eq!(nearest(&rects, 4, Arrow::Left), 3);
		assert_eq!(nearest(&rects, 4, Arrow::Down), 4);
		assert_eq!(nearest(&rects, 0, Arrow::Left), 0);
		assert_eq!(nearest(&rects, 4, Arrow::Right), 4);
		assert_eq!(nearest(&[], 0, Arrow::Right), 0);
	}

	#[test]
	fn exploded_tabs_keep_one_scale_and_grow_by_title_rows() {
		let r = |x, y, w, h| Rect { x, y, w, h };
		// Left full height | right stacked; 206 px wide: 200 px of stage
		// (100 px high) plus one gap.
		let tiles =
			[(1, r(0.0, 0.0, 0.5, 1.0)), (2, r(0.5, 0.0, 0.5, 0.5)), (3, r(0.5, 0.5, 0.5, 0.5))];
		let pip = [(9, 3, r(0.75, 0.625, 0.125, 0.25))];
		let (height, boxes) = explode(&tiles, &pip, 206.0, 0.5, 20.0, 6.0);
		// Two rows of titles and one gap between them.
		assert_eq!(height, 146.0);
		assert_eq!(boxes, vec![
			// Taller than its content by the right column's extra title row.
			(1, r(0.0, 0.0, 100.0, 146.0)),
			// Content 100 × 50: a title row more than the tile.
			(2, r(106.0, 0.0, 100.0, 70.0)),
			(3, r(106.0, 76.0, 100.0, 70.0)),
			// Over its owner's content (106, 96), at the same offset.
			(9, r(156.0, 108.5, 25.0, 25.0)),
		]);
		// One block: the whole width, a title row over the stage's height.
		let (height, boxes) = explode(&[(1, crate::layout::FULL)], &[], 160.0, 0.625, 22.0, 6.0);
		assert_eq!((height, boxes), (122.0, vec![(1, r(0.0, 0.0, 160.0, 122.0))]));
		// A picture in picture over no tile has no place.
		let (_, boxes) = explode(
			&[(1, crate::layout::FULL)],
			&[(9, 7, r(0.1, 0.1, 0.2, 0.2))],
			160.0,
			0.625,
			22.0,
			6.0,
		);
		assert_eq!(boxes.len(), 1);
	}
}
