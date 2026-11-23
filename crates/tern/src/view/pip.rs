//! Pictures in picture: blocks floating over their tab, bound to an owner
//! block and snapped to one of its corners (the model is `layout::pip` and
//! `session::pip`).
//!
//! **No remount.** A `PiP` is its block's own `.tn-pane`, kept in `.tn-stage`
//! and restyled by classes: `.pip` with `.pip-glance` (passive: the whole
//! card is a handle, its content ignores the pointer but the wheel,
//! `pointer-events: -stencil-wheel` in pip.css, so it scrolls), `.pip-focus`
//! (the focused block: keys and pointer go to its content, the head strip is
//! the handle) or `.pip-expanded` (focused and filling its frame), plus
//! `.pip-moving` while it travels. Grids keep their scrollback, pages their
//! history, file views their caret.
//!
//! **Placement.** Each `PiP` sits in its owner's *frame* (the owner's content
//! box, or the whole stage when the owner is too small), in a column along
//! the frame's vertical edge per corner, newest in the corner slot; a
//! column that doesn't fit collapses into a deck (front card, up to three
//! peeks, a `+N` chip; a click fans it). Positions are written as
//! `calc(<owner edge>% + <px>)`, so window resizes and divider drags move
//! `PiPs` through CSS alone.
//!
//! **Guests.** An agent's page (a browser `PiP` scripts opened) floating in
//! a tab not shown also shows in the tab shown while the agent is at work
//! on it, stacked behind its own `PiPs` in its corner of the stage: a
//! passive card that never takes focus, input or the page's wheel, whose
//! click goes to the agent ([`guests`]).
//!
//! **Motion.** A drag moves the card 1:1 on `transform` alone (one style
//! write per pointer event, no layout, no render); releasing projects the
//! velocity (`UIScrollView`'s deceleration) to the nearest corner, a side
//! stash, a dock or another block, commits that once to the session, and
//! lands on an interruptible spring (response .42 s, ζ .82) sampled into
//! keyframes the engine plays. Neighbors make room on the tab strip's
//! spring. Size changes (focus growth, expand, pop out, dock) reveal the
//! box at its larger size, so a terminal reflows once, and start their
//! motion only once the frame paying for that reflow is drawn
//! ([`stencil_ui::Document::anim_defer_start`]): a long frame delays the
//! motion instead of showing as a jump in it.
//!
//! **Tilt.** A glance `PiP` turns a few degrees to face its owner's center
//! like a wraparound side monitor (perspective `rotateY`/`rotateX` about its
//! outer edges: those stay put and the inner ones recede), read off its
//! position in the frame, so the
//! same spring that carries it carries its tilt and it never snaps. It stays
//! live while dragged, and flattens when focused or expanded (interactive
//! content is crisp) and during pop-out and dock morphs.
//!
//! **Lean.** On top of that tilt, a resting glance card leans toward the
//! pointer over it (the usual hover tilt: the edge under the pointer comes
//! toward the viewer, up to `--pip-lean` at the card's edges), on a spring
//! per axis stepped each frame, and eases back when the pointer leaves or
//! presses. Any motion that carries the card drops its lean first.

use std::{borrow::Cow, fmt::Write as _, num::NonZero, str::FromStr};

use stencil_hash::HashMap;
use stencil_kit::{
	MenuItem,
	motion::{
		Frame, Pin, SAMPLE_HZ as HZ, Spring,
		fling::{self, SpringParams, VelocityTracker},
		frames, reveal_geometry, timing,
	},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, NodeId, PointerButton, ScrollPhase, Ui,
	anim::{AnimId, Fill},
	css::{Calc, Length, Position, Property, TimingFunction, TransformFn, Value},
	gfx, ui,
};
use stencil_window::grammar::{Arg, Grammar};

use super::{Tern, commands::Command, menus};
use crate::{
	layout::{Corner, Dir, FOCUS_GROWTH, MIN_SIZE, Rect, Side},
	settings::Layout,
};

/// Pointer travel (px) before a press lifts the card (as `panedrag`).
const THRESHOLD: f32 = 4.0;
/// Space between cards of a column (px).
const GAP: f32 = 10.0;
/// How far each deck peek shows past the card before it (px).
const PEEK: f32 = 8.0;
/// Deck peeks' scales, nearest first.
const PEEK_SCALES: [f32; 3] = [0.96, 0.92, 0.88];
/// A stash tab's size (px).
const TAB: (f32, f32) = (14.0, 56.0);
/// Space between stash tabs on one edge (px).
const TAB_GAP: f32 = 6.0;
/// A fanned deck folds back this long after the pointer leaves it (ms).
const FAN_LINGER_MS: f64 = 600.0;
/// How long the pointer rests in a dock band to arm it (ms).
const DWELL_MS: f64 = 180.0;
/// Slower than this (px/s) counts as resting in a dock band.
const DWELL_SPEED: f64 = 200.0;
/// Faster than this at release (px/s) is a throw, even when armed.
const THROW_SPEED: f64 = 800.0;
/// Depth of a dock band along an edge (px).
const BAND: f32 = 40.0;
/// The largest share of the frame a focused `PiP` takes on each axis.
const MAX_SHARE: f32 = 0.7;
/// The largest share a glancing one takes: focusing it still grows it by
/// [`FOCUS_GROWTH`] within [`MAX_SHARE`].
const GLANCE_SHARE: f32 = MAX_SHARE / FOCUS_GROWTH;
/// Smallest card that keeps its content's aspect (px): half the minimum,
/// still wide enough for the strip's icon, a few letters and a button.
const MIN_ASPECT: (f32, f32) = (MIN_SIZE.0 / 2.0, MIN_SIZE.1 / 2.0);
/// A corner guide's side (px, `.tn-pip-g` in pip.css).
const BRACKET: f32 = 14.0;
/// Keyboard resize step (px).
const KEY_STEP: f32 = 32.0;
/// How long a see-through or dodged card waits after the last keystroke
/// (ms).
const DODGE_MS: f64 = 1500.0;
/// `will-change` lingers this long after a landing (ms).
const LIFT_LINGER_MS: f64 = 150.0;
/// A card appearing or hiding fades this long (ms).
const FADE_MS: f64 = 120.0;
/// Glance tilt at the frame's side (deg, `rotateY`) when the layout sets no
/// `--pip-tilt-y`.
pub const TILT_Y: f32 = 9.0;
/// Glance tilt at the frame's top or bottom (deg, `rotateX`) when the
/// layout sets no `--pip-tilt-x`.
pub const TILT_X: f32 = 3.5;
/// How far a glance card leans toward the pointer at its edges (deg, per
/// axis) when the layout sets no `--pip-lean`.
const LEAN: f32 = 6.0;
/// The tilt's perspective depth (px).
const PERSPECTIVE: f32 = 1800.0;
/// The head strip's height (the sheet's px: times the font size's zoom in
/// window px, `super::zoom`).
const STRIP: f32 = 24.0;
/// The tab strip's spring (critically damped): neighbors making room.
const STACK: SpringParams = SpringParams { k: 529.0, c: 46.0 };
/// A browser `PiP`'s page size when it was born floating (CSS px).
const NATURAL: (f32, f32) = (1280.0, 800.0);
/// The kit browser toolbar's height (`.kit-web-bar`, kit `browser.css`; the
/// sheet's px, zoomed as [`STRIP`]), shown above the page while a `PiP` is
/// focused.
const KIT_BAR: f32 = 34.0;
/// The hairline (px) a browser `PiP`'s page keeps from the card's sides and
/// bottom, so the card's rim frames the page (`.kit-web-page` margin).
const EDGE: f32 = 1.0;

/// The landing spring: response .42 s, ζ .82 (iOS `PiP`).
fn landing() -> SpringParams {
	SpringParams::from_response(0.42, 0.82)
}

/// The lean's spring: response .3 s, ζ .72 (a whisper of overshoot).
fn lean_spring() -> SpringParams {
	SpringParams::from_response(0.3, 0.72)
}

/// How a `PiP` is used in this window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	/// Passive: the card is a handle.
	Glance,
	/// The focused block: interactive, grown to its focus size.
	Focus,
	/// Focused and filling its frame.
	Expanded,
}

impl Mode {
	/// Its name in `state`.
	#[cfg(not(target_arch = "wasm32"))]
	const fn name(self) -> &'static str {
		match self {
			Self::Glance => "glance",
			Self::Focus => "focus",
			Self::Expanded => "expanded",
		}
	}
}

/// Where a `PiP` of a column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deck {
	/// Whole, in its column (or a deck's front card).
	Whole,
	/// Behind a deck's front, `n` (1–3) deep.
	Peek(u8),
	/// Behind a deck, not drawn.
	Hidden,
}

/// A `PiP`'s frame: its owner's content box (stage px), or the stage.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Framing {
	/// The box (stage px).
	px:    gfx::Rect,
	/// Its left and right edges as fractions of the stage (CSS anchors).
	fx:    (f32, f32),
	/// Its top and bottom edges as fractions of the stage.
	fy:    (f32, f32),
	/// The stage stands in for a too-small owner.
	stage: bool,
	/// The glance tilt at its sides and top/bottom (deg, the layout's
	/// `--pip-tilt-*`).
	tilt:  (f32, f32),
	/// The pointer lean at a card's edges (deg, `--pip-lean`).
	lean:  f32,
	/// The card's corner radius (px, `--pip-r`).
	r:     f32,
}

/// Where one `PiP` is laid out.
#[derive(Clone, Debug, PartialEq)]
struct Placed {
	/// The `PiP`'s pane.
	pane:   u64,
	/// Its owner (for a guest, the leaf it shows over in this tab).
	owner:  u64,
	/// A guest's own owner: the block it floats over in a tab not shown
	/// ([`guests`]); `None` for the tab's own `PiPs`.
	guest:  Option<u64>,
	/// Its corner.
	corner: Corner,
	/// How it is used.
	mode:   Mode,
	/// Its frame.
	frame:  Framing,
	/// Its box at rest (stage px).
	bx:     gfx::Rect,
	/// Its place in its column (0: the corner slot).
	slot:   usize,
	/// Whole, peeking or hidden behind a deck.
	deck:   Deck,
	/// `z-index`.
	z:      i32,
}

/// A stashed (or crowded-out) `PiP`'s edge tab.
#[derive(Clone, Debug, PartialEq)]
struct Stashed {
	/// The `PiP`.
	pane:  u64,
	/// The edge.
	side:  Side,
	/// The tab's box (stage px).
	bx:    gfx::Rect,
	/// Anchors of its frame.
	frame: Framing,
}

/// A card traveling on a spring (or an eased curve), interruptible.
#[derive(Clone, Copy, Debug)]
struct Flight {
	/// The `PiP`.
	pane:   u64,
	/// The animation.
	anim:   AnimId,
	/// When it started (document ms).
	t0:     f64,
	/// Start offset from the box (px).
	x0:     [f64; 2],
	/// Start velocity (px/s).
	v0:     [f64; 2],
	/// The spring (`None`: an eased stage motion of `ms`).
	spring: Option<SpringParams>,
	/// Its length (ms).
	ms:     f64,
	/// Where it ends relative to the box (px; nonzero only for exits).
	end:    [f64; 2],
}

/// A card lifted by the pointer.
#[derive(Clone, Debug)]
struct Drag {
	/// The `PiP`.
	pane:      u64,
	/// Its `.tn-pane`.
	root:      NodeId,
	/// Where the press started (viewport px).
	start:     (f32, f32),
	/// The stage's viewport origin.
	origin:    (f32, f32),
	/// The card's box at rest (stage px).
	base:      gfx::Rect,
	/// The offset it was grabbed at (a flight caught mid-air).
	grabbed:   (f64, f64),
	/// Its offset now (after the rubber band).
	offset:    (f64, f64),
	/// Past the threshold.
	lifted:    bool,
	/// Pointer samples.
	tracker:   VelocityTracker,
	/// The frame the guides show and the owner it belongs to.
	under:     Option<(u64, Framing)>,
	/// A dock band the pointer rests in: pane, side, since (ms).
	band:      Option<(u64, Dir, f64)>,
	/// The armed dock: target, side, share.
	armed:     Option<(u64, Dir, f32)>,
	/// Its mode at press.
	mode:      Mode,
	/// Its tilt from its place now (deg), under the lean.
	tilt:      (f32, f32),
	/// The transform it shows now.
	transform: Vec<TransformFn>,
}

/// A glance card leaning toward the pointer over it, one spring per axis
/// in -1..1 (the pointer's place over the card from its center).
#[derive(Clone, Copy, Debug)]
struct Lean {
	/// The `PiP`.
	pane: u64,
	/// Where it leans to (0, 0 once the pointer left or pressed).
	to:   (f32, f32),
	/// Where it leans now, across.
	x:    Spring,
	/// Where it leans now, down.
	y:    Spring,
	/// Its degrees at the card's edges (the frame's `lean`).
	deg:  f32,
	/// Document time of the last step (ms).
	last: f64,
}

/// A size change being shown: the box held at `hold` until it lands.
#[derive(Clone, Copy, Debug)]
struct Morph {
	/// The `PiP`.
	pane: u64,
	/// Where the box stays laid out meanwhile (stage px; `None`: its new
	/// place).
	hold: Option<gfx::Rect>,
	/// Its animation (its finish ends the morph).
	anim: AnimId,
}

/// A card on its way out of sight (stashing, its owner hiding): shown at
/// its last box until its motion ends.
#[derive(Clone, Copy, Debug)]
struct Exit {
	/// The `PiP`.
	pane: u64,
	/// Its motion.
	anim: AnimId,
}

/// A resize from a grip or a pinch.
#[derive(Clone, Copy, Debug)]
struct Sizing {
	/// The `PiP`.
	pane:  u64,
	/// Size at the start.
	from:  (f32, f32),
	/// Where the grip press started (viewport px).
	start: (f32, f32),
	/// Which axes the grip moves (x, y).
	axes:  (bool, bool),
	/// The size now.
	now:   (f32, f32),
}

/// A release's decision.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
	/// Land in `corner` of `owner`'s frame.
	Corner(u64, Corner),
	/// Stash against `side`.
	Stash(Side),
	/// Dock beside `pane` on side `dir`, taking `share` of it.
	Dock(u64, Dir, f32),
}

/// What a fling landed on, for the next sync's flight.
#[derive(Clone, Copy, Debug)]
struct Landing {
	/// The `PiP`.
	pane: u64,
	/// Where it showed at release (stage px).
	from: gfx::Rect,
	/// Release velocity (px/s).
	v:    (f64, f64),
}

/// The `PiP` view state of this window (never published).
#[derive(Default)]
pub struct Pips {
	/// `.tn-pip-guides`.
	guides:        NodeId,
	/// The accent bracket over the corner a throw would pick.
	hot:           NodeId,
	/// The corner `hot` marks (its `data-c`).
	hot_corner:    Option<Corner>,
	/// `.tn-pip-tabs`, the stash tabs' host.
	tabs:          NodeId,
	/// Pooled stash tabs and the `PiP` each shows.
	tab_pool:      Vec<(NodeId, Option<u64>)>,
	/// Pooled deck chips.
	chip_pool:     Vec<NodeId>,
	/// The placement being applied this sync.
	next:          Vec<Placed>,
	/// Stash tabs being applied this sync.
	next_tabs:     Vec<Stashed>,
	/// The placement applied last.
	laid:          Vec<Placed>,
	/// The stash tabs shown last.
	tabs_laid:     Vec<Stashed>,
	/// The stage size being laid out against.
	stage:         [f32; 2],
	/// The stage size the last applied layout was written against.
	stage_seen:    [f32; 2],
	/// What each `PiP`'s style says (the key it was written from) and the
	/// resting transform it shows (`None`: unknown, the next one is written).
	styles:        Vec<(u64, InlineStyle, Option<Vec<TransformFn>>)>,
	/// Cards in flight.
	flights:       Vec<Flight>,
	/// A card being dragged.
	drag:          Option<Drag>,
	/// A fling's landing, for the next sync.
	landing:       Option<Landing>,
	/// A `PiP` coming back from its stash tab.
	unstash:       Option<u64>,
	/// Size changes on show.
	morphs:        Vec<Morph>,
	/// Cards leaving.
	exits:         Vec<Exit>,
	/// The focused `PiP` fills its frame.
	expanded:      Option<u64>,
	/// The fanned deck: owner, corner, and the pointer left it at (ms).
	fan:           Option<(u64, Corner, Option<f64>)>,
	/// `PiPs` out of room this window (shown as tabs, never saved).
	crowded:       Vec<u64>,
	/// The `PiP` under the pointer.
	hover:         Option<u64>,
	/// The pane wearing the owner ring (`.pip-owner`).
	ring:          Option<u64>,
	/// ⌥ held over this glance `PiP`: see-through.
	see:           Option<u64>,
	/// Typing under this glance `PiP`: it fades aside, until (ms).
	dodge:         Option<(u64, f64)>,
	/// A grip or pinch resize.
	sizing:        Option<Sizing>,
	/// Tree panes that just popped out: their old rect (fractions).
	popped:        Vec<(u64, Rect)>,
	/// The layout's float strip is hidden while typing.
	typing:        bool,
	/// Landings committed (one session change and publish per gesture).
	commits:       u64,
	/// Nothing laid out yet (boot): `PiPs` show without arriving.
	booted:        bool,
	/// Cards leaning toward the pointer, or easing back.
	leans:         Vec<Lean>,
	/// ⌃⌥⌘P hid the guests ([`guests`]) with the tab's own `PiPs`.
	guests_hidden: bool,
}

impl Pips {
	/// Whether `PiP` pane `id` shows this sync (placed, leaving or morphing).
	pub fn shows(&self, id: u64) -> bool {
		self
			.next
			.iter()
			.any(|p| p.pane == id && p.deck != Deck::Hidden)
			|| self.exits.iter().any(|e| e.pane == id)
	}

	/// Landings committed so far (one session change per gesture).
	pub const fn commits(&self) -> u64 {
		self.commits
	}

	/// Whether `PiP` `id` fills its frame in this window.
	pub fn expanded_is(&self, id: u64) -> bool {
		self.expanded == Some(id)
	}

	/// Whether pane `id` is laid out as a `PiP` now.
	pub fn floats(&self, id: u64) -> bool {
		self.next.iter().chain(&self.laid).any(|p| p.pane == id)
			|| self.exits.iter().any(|e| e.pane == id)
	}

	/// Whether `PiP` `id` was on screen at the last layout: placed and not
	/// behind a deck (over its owner, or as a guest of the tab shown).
	pub fn on_screen(&self, id: u64) -> bool {
		self
			.laid
			.iter()
			.any(|p| p.pane == id && p.deck != Deck::Hidden)
	}

	/// Whether `PiP` `id` shows as a guest of the tab shown ([`guests`]).
	fn guest(&self, id: u64) -> Option<u64> {
		self
			.laid
			.iter()
			.find(|p| p.pane == id)
			.and_then(|p| p.guest)
	}
}

// ------------------------------------------------------------ geometry

/// CSS lengths the layout sets: inset from the frame edge, and the height
/// of a pane header when the owner shows one.
#[derive(Clone, Copy, Debug)]
struct Looks {
	/// `--pip-inset`.
	inset: f32,
	/// `--pip-head-top` at the font size's zoom, at least `--pip-head-min`
	/// (window px).
	head:  f32,
	/// `--pip-tilt-y`, `--pip-tilt-x`: the glance tilt at the frame's side
	/// and top/bottom (deg).
	tilt:  (f32, f32),
	/// `--pip-lean`: the pointer lean at a card's edges (deg).
	lean:  f32,
	/// `--pip-r`.
	r:     f32,
}

/// A degree custom property of `node`'s computed style (`8deg` or `8`).
fn var_deg(ui: &Ui<Tern>, node: NodeId, name: &str) -> Option<f32> {
	let text = ui.node(node).style().computed.var(name)?.trim().to_owned();
	text
		.strip_suffix("deg")
		.unwrap_or(&text)
		.trim()
		.parse()
		.ok()
}

/// A px custom property of `node`'s computed style.
fn var_px(ui: &Ui<Tern>, node: NodeId, name: &str) -> Option<f32> {
	let text = ui.node(node).style().computed.var(name)?.trim().to_owned();
	text.strip_suffix("px").unwrap_or(&text).trim().parse().ok()
}

/// The stage's `PiP` lengths.
fn looks(app: &Tern) -> Looks {
	let stage = app.stage.root();
	// The owners' headers follow the font size (stage.css).
	let head = var_px(&app.ui, stage, "--pip-head-top").unwrap_or(0.0) * super::zoom::factor(app);
	Looks {
		inset: var_px(&app.ui, stage, "--pip-inset").unwrap_or(12.0),
		head:  head.max(var_px(&app.ui, stage, "--pip-head-min").unwrap_or(0.0)),
		r:     var_px(&app.ui, stage, "--pip-r").unwrap_or(12.0),
		tilt:  (
			var_deg(&app.ui, stage, "--pip-tilt-y").unwrap_or(TILT_Y),
			var_deg(&app.ui, stage, "--pip-tilt-x").unwrap_or(TILT_X),
		),
		lean:  var_deg(&app.ui, stage, "--pip-lean").unwrap_or(LEAN),
	}
}

/// Owner rectangle `o`'s frame on a stage of `size` px (below its header
/// when `head`), or the stage when that leaves no room for a `PiP`.
fn framing(o: Rect, size: [f32; 2], l: Looks, head: bool) -> Framing {
	let [sw, sh] = size;
	let top = if head { l.head } else { 0.0 };
	let px = gfx::Rect::new(o.x * sw, o.y * sh + top, o.w * sw, (o.h * sh - top).max(0.0));
	if px.w < MIN_SIZE.0 + 2.0 * l.inset || px.h < MIN_SIZE.1 + 2.0 * l.inset {
		return Framing {
			px:    gfx::Rect::new(0.0, 0.0, sw, sh),
			fx:    (0.0, 1.0),
			fy:    (0.0, 1.0),
			stage: true,
			tilt:  l.tilt,
			lean:  l.lean,
			r:     l.r,
		};
	}
	Framing {
		px,
		fx: (o.x, o.x + o.w),
		fy: (o.y, o.y + o.h),
		stage: false,
		tilt: l.tilt,
		lean: l.lean,
		r: l.r,
	}
}

/// Whether the frame leaves room for a `PiP` at all.
fn roomy(f: &Framing, l: Looks) -> bool {
	f.px.w >= MIN_SIZE.0 + 2.0 * l.inset && f.px.h >= MIN_SIZE.1 + 2.0 * l.inset
}

/// A card whose content keeps its aspect: the content's width over its
/// height, and the card's own px around it (width, height) that the
/// aspect leaves out.
#[derive(Clone, Copy, Debug)]
struct Aspect {
	ratio: f32,
	pad:   (f32, f32),
}

impl Aspect {
	/// The card height that fits the content to card width `w`.
	fn height(self, w: f32) -> f32 {
		(w - self.pad.0) / self.ratio + self.pad.1
	}

	/// The card width that fits the content to card height `h`.
	fn width(self, h: f32) -> f32 {
		(h - self.pad.1) * self.ratio + self.pad.0
	}

	/// A card for content taller than card `want` holds at its width: the
	/// same content area at this aspect. Sized by width alone, a tall page
	/// would take a card far bigger than `want`; fit inside it, a sliver
	/// too small to read. `None` when `want`'s width already fits it.
	fn by_area(self, (w, h): (f32, f32)) -> Option<(f32, f32)> {
		let (cw, ch) = (w - self.pad.0, h - self.pad.1);
		if cw <= 0.0 || ch <= 0.0 || self.ratio >= cw / ch {
			return None;
		}
		let cw = (cw * ch * self.ratio).sqrt();
		Some(((cw + self.pad.0).round(), (cw / self.ratio + self.pad.1).ceil()))
	}
}

/// `size` clamped to a `PiP`'s minimum and to its share of frame `f` in
/// `mode`, keeping an intrinsic aspect when given. Its height then rounds
/// up, so the content is bound by the card's whole-px width.
///
/// The aspect wins over the minimum, down to [`MIN_ASPECT`]: a tall page
/// in a short frame makes a narrow card rather than one with dead space
/// beside its page.
fn clamp_size((w, h): (f32, f32), f: &Framing, mode: Mode, aspect: Option<Aspect>) -> (f32, f32) {
	let share = if mode == Mode::Glance {
		GLANCE_SHARE
	} else {
		MAX_SHARE
	};
	let max = ((f.px.w * share).max(MIN_SIZE.0), (f.px.h * share).max(MIN_SIZE.1));
	let w = w.clamp(MIN_SIZE.0, max.0);
	let h = h.clamp(MIN_SIZE.1, max.1);
	let Some(a) = aspect.filter(|a| a.ratio > 0.0) else {
		return (w.round(), h.round());
	};
	let h = a.height(w).clamp(MIN_ASPECT.1, max.1);
	let w = a.width(h).clamp(MIN_ASPECT.0, max.0).round();
	(w, a.height(w).clamp(MIN_ASPECT.1, max.1).ceil())
}

/// The box of a `w`×`h` card `off` px along its column in `corner` of `f`.
fn corner_box(f: &Framing, corner: Corner, (w, h): (f32, f32), off: f32, inset: f32) -> gfx::Rect {
	let x = if corner.right() {
		f.px.x + f.px.w - inset - w
	} else {
		f.px.x + inset
	};
	let y = if corner.bottom() {
		f.px.y + f.px.h - inset - h - off
	} else {
		f.px.y + inset + off
	};
	gfx::Rect::new(x, y, w, h)
}

/// The glance tilt of box `b` in frame `f`: (`rotateY`, `rotateX`) degrees,
/// facing the frame's center, from the card's place in it.
fn tilt(b: gfx::Rect, f: &Framing) -> (f32, f32) {
	let side = |c: f32, f0: f32, fw: f32, w: f32| {
		let half = ((fw - w) / 2.0).max(1.0);
		((c - (f0 + fw / 2.0)) / half).clamp(-1.0, 1.0)
	};
	let sx = side(b.x + b.w / 2.0, f.px.x, f.px.w, b.w);
	let sy = side(b.y + b.h / 2.0, f.px.y, f.px.h, b.h);
	// It faces the owner's center like a wraparound side monitor: the outer
	// edges come toward the viewer and the inner ones recede. A right-side
	// card turns its right edge forward (rotateY < 0 in the engine, y
	// down), a bottom card its bottom edge (rotateX > 0).
	(-f.tilt.0 * sx, f.tilt.1 * sy)
}

/// The tilt a card in `mode` rests at.
fn rest_tilt(p: &Placed) -> (f32, f32) {
	if p.mode == Mode::Glance {
		tilt(p.bx, &p.frame)
	} else {
		(0.0, 0.0)
	}
}

/// Tilt `t` plus `PiP` `pane`'s lean toward the pointer (deg). The edge under
/// the pointer comes forward, as the glance tilt turns an outer edge: a
/// pointer right of center gives `rotateY < 0`, below it `rotateX > 0`.
fn leaned(app: &Tern, pane: u64, (yaw, pitch): (f32, f32)) -> (f32, f32) {
	app.pip
		.leans
		.iter()
		.find(|l| l.pane == pane)
		.map_or((yaw, pitch), |l| {
			#[expect(clippy::cast_possible_truncation, reason = "a lean in -1..1")]
			let (x, y) = (l.x.x as f32, l.y.x as f32);
			(yaw - l.deg * x, pitch + l.deg * y)
		})
}

/// A deck peek's lift and scale.
fn peek_of(deck: Deck, bottom: bool) -> Option<(f32, f32)> {
	match deck {
		Deck::Peek(n) => {
			let i = usize::from(n).clamp(1, 3);
			let dy = PEEK * f32::from(n) * if bottom { -1.0 } else { 1.0 };
			Some((dy, PEEK_SCALES[i - 1]))
		},
		Deck::Whole | Deck::Hidden => None,
	}
}

/// Writes a card's transform into `out`: offset (px), deck peek, tilt
/// (empty is `none`).
fn write_transform(
	out: &mut Vec<TransformFn>,
	(dx, dy): (f64, f64),
	(yaw, pitch): (f32, f32),
	peek: Option<(f32, f32)>,
) {
	out.clear();
	let flat = yaw.abs() < 0.01 && pitch.abs() < 0.01;
	if dx.abs() < 0.005 && dy.abs() < 0.005 && flat && peek.is_none() {
		return;
	}
	out.push(TransformFn::translate(dx, dy));
	if let Some((lift, scale)) = peek {
		out.push(TransformFn::translate_y(lift));
		out.push(TransformFn::scale(scale));
	}
	if !flat {
		// Turned about its outer edges, which stay where the flat card has
		// them (its inset from the frame kept, nothing spilling past the
		// owner), while the inner edges recede. Percentages are of the card's
		// own box, from its transform origin: the center, or the edge a deck
		// peek scales from (the inner one).
		let reach = if peek.is_some() { 100.0 } else { 50.0 };
		let side = |a: f32| if a.abs() < 0.01 { 0.0 } else { a.signum() };
		let (px, py) = (-side(yaw) * 50.0, side(pitch) * reach);
		out.extend([
			TransformFn::Perspective(Some(Length::Px(PERSPECTIVE))),
			TransformFn::translate(Length::Percent(px), Length::Percent(py)),
			TransformFn::Rotate { x: 0.0, y: 1.0, z: 0.0, angle: yaw },
			TransformFn::Rotate { x: 1.0, y: 0.0, z: 0.0, angle: pitch },
			TransformFn::translate(Length::Percent(-px), Length::Percent(-py)),
		]);
	}
}

/// A transform's keyframe text (allocating: keyframes take CSS text).
fn transform_of(offset: (f64, f64), t: (f32, f32), peek: Option<(f32, f32)>) -> String {
	let mut fns = Vec::new();
	write_transform(&mut fns, offset, t, peek);
	if fns.is_empty() {
		return String::from("none");
	}
	let mut s = String::new();
	for f in &fns {
		let sep = if s.is_empty() { "" } else { " " };
		let _ = match f {
			TransformFn::Translate(x, y, z) => write!(s, "{sep}translate3d({x},{y},{z})"),
			TransformFn::Scale(x, y, z) => write!(s, "{sep}scale3d({x},{y},{z})"),
			TransformFn::Rotate { x, y, z, angle } => {
				write!(s, "{sep}rotate3d({x},{y},{z},{angle}deg)")
			},
			TransformFn::Perspective(Some(d)) => write!(s, "{sep}perspective({d})"),
			_ => unreachable!("write_transform writes translate, scale, rotate, perspective"),
		};
	}
	s
}

/// `calc(<frac>% ± <px>px)`: stage-relative anchoring.
fn anchor(frac: f32, px: f32) -> Length {
	Length::Calc(Box::new(Calc::Sum(
		Box::new(Calc::Leaf(Length::Percent(frac * 100.0))),
		Box::new(Calc::Leaf(Length::Px(px))),
	)))
}

/// Box `b` anchored to its frame's `corner` edges on a stage of `size`, as
/// `left/top/width/height`.
fn box_style(b: gfx::Rect, f: &Framing, corner: Corner, size: [f32; 2]) -> InlineStyle {
	let fx = if corner.right() { f.fx.1 } else { f.fx.0 };
	let fy = if corner.bottom() { f.fy.1 } else { f.fy.0 };
	InlineStyle::new()
		.with(Property::Left, anchor(fx, b.x - fx * size[0]))
		.with(Property::Top, anchor(fy, b.y - fy * size[1]))
		.with(Property::Width, b.w.round())
		.with(Property::Height, b.h.round())
}

/// Linear interpolation between rects.
fn lerp_rect(a: gfx::Rect, b: gfx::Rect, x: f64) -> gfx::Rect {
	#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
	let l = |p: f32, q: f32| (f64::from(p) + (f64::from(q) - f64::from(p)) * x) as f32;
	gfx::Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w), l(a.h, b.h))
}

// ------------------------------------------------------------ planning

/// The tree panes shown in the active tab, as stage fractions.
pub(super) fn laid_rects(tab: &crate::session::Tab) -> Vec<(u64, Rect)> {
	if tab.zoomed {
		vec![(tab.focused_leaf(), Rect::FULL)]
	} else {
		tab.root.layout(Rect::FULL).0
	}
}

/// Whether owners show a header the frame starts below (Preferences ›
/// Panes).
const fn heads(app: &Tern, multi: bool) -> bool {
	app.session.settings.pane_headers.shows(multi)
}

/// `PiP` `pane`'s content aspect in `mode`, when its content has one: a
/// browser's page (inside the hairline, under the strip and, focused, the
/// toolbar) or a file's intrinsic size (under the strip).
fn aspect(app: &Tern, pane: u64, mode: Mode) -> Option<Aspect> {
	let z = super::zoom::factor(app);
	if let Some((w, h)) = natural(app, pane) {
		let bar = if mode == Mode::Glance { 0.0 } else { KIT_BAR };
		return Some(Aspect { ratio: w / h, pad: (2.0 * EDGE, (STRIP + bar).mul_add(z, EDGE)) });
	}
	let (w, h) = app.stage.file(pane)?.intrinsic()?;
	(h > 0.0).then(|| Aspect { ratio: w / h, pad: (0.0, STRIP * z) })
}

/// A browser `PiP`'s page layout size (CSS px) while it glances or is
/// focused: kept from its split size (or [`NATURAL`] when born floating, or
/// what scripts set); the page is scaled to the card. Expanded, the page
/// fills its card instead ([`page_vars`]).
fn natural(app: &Tern, pane: u64) -> Option<(f32, f32)> {
	app.stage.web(pane)?;
	Some(
		app.session
			.pip(pane)
			.and_then(|p| p.natural)
			.unwrap_or(NATURAL),
	)
}

/// How `PiP` `pane` is used in this window.
fn mode_of(app: &Tern, pane: u64) -> Mode {
	if app.session.focus_id() != Some(pane) {
		Mode::Glance
	} else if app.pip.expanded == Some(pane) {
		Mode::Expanded
	} else {
		Mode::Focus
	}
}

/// Lays out the active tab's `PiPs` against the stage's current size: every
/// shown `PiP`'s box, deck state and z-order, and the stash tabs. Stored for
/// [`sync`]; the stage asks [`Pips::shows`] meanwhile.
pub fn plan(app: &mut Tern) {
	let _span = tracing::trace_span!("pip_layout").entered();
	let size = app.ui.box_size(app.stage.root());
	let size = [size.w, size.h];
	app.pip.stage = size;
	let (placed, tabs) = compute(app, size);
	app.pip.next = placed;
	app.pip.next_tabs = tabs;
}

/// [`plan`]'s layout on a stage of `size` px.
fn compute(app: &mut Tern, size: [f32; 2]) -> (Vec<Placed>, Vec<Stashed>) {
	let Some(tab) = app.session.tab() else {
		return (Vec::new(), Vec::new());
	};
	// Not laid out yet (the first frame): nothing to place against.
	if size[0] <= 0.0 || size[1] <= 0.0 {
		return (Vec::new(), Vec::new());
	}
	let rects = laid_rects(tab);
	let guests = guests(app, tab, &rects);
	if tab.pips.is_empty() && guests.is_empty() {
		return (Vec::new(), Vec::new());
	}
	// The tab's own `PiPs`, then the guests bound to the leaves they show over.
	let pips: Cow<'_, [crate::layout::Pip]> = if guests.is_empty() {
		Cow::Borrowed(&tab.pips)
	} else {
		Cow::Owned(
			tab.pips
				.iter()
				.cloned()
				.chain(guests.iter().map(|(pip, _)| pip.clone()))
				.collect(),
		)
	};
	let guest_of = |pane: u64| guests.iter().find(|(p, _)| p.pane == pane).map(|&(_, o)| o);
	let l = looks(app);
	let head = heads(app, rects.len() > 1);
	let focus = tab.focus;
	let dragged = app.pip.drag.as_ref().filter(|d| d.lifted).map(|d| d.pane);
	let mut placed = Vec::new();
	let mut tabs: Vec<Stashed> = Vec::new();
	let mut crowded = Vec::new();
	for &(owner, o) in &rects {
		let f = framing(o, size, l, head);
		let room = roomy(&f, l);
		let size_of = |app: &Tern, pip: &crate::layout::Pip, mode: Mode| -> (f32, f32) {
			if mode == Mode::Expanded {
				return (f.px.w, f.px.h);
			}
			let live = app.pip.sizing.filter(|s| s.pane == pip.pane).map(|s| s.now);
			let want = live.unwrap_or_else(|| {
				if mode == Mode::Glance {
					pip.size
				} else {
					pip.focused_size()
				}
			});
			clamp_size(want, &f, mode, aspect(app, pip.pane, mode))
		};
		let corner_idx = |c: Corner| usize::from(c.bottom()) * 2 + usize::from(c.right());
		let mut recencies = [0u64; 4];
		for p in pips
			.iter()
			.filter(|p| p.owner == owner && p.stashed.is_none())
		{
			let slot = &mut recencies[corner_idx(p.corner)];
			*slot = (*slot).max(p.raised);
		}
		let recency = |c: Corner| recencies[corner_idx(c)];
		let first = placed.len();
		let mut corner_ranges = [(0usize, 0usize); 4];
		for side_right in [false, true] {
			let top = Corner::of(side_right, false);
			let bottom = Corner::of(side_right, true);
			// Each column: its cards (newest first) with their sizes.
			let column = |c: Corner| -> Vec<(u64, Mode, (f32, f32))> {
				crate::layout::stack(&pips, owner, c)
					.into_iter()
					.map(|pane| {
						let pip = pips
							.iter()
							.find(|p| p.pane == pane)
							.expect("stacked PiPs exist");
						let mode = mode_of(app, pane);
						(pane, mode, size_of(app, pip, mode))
					})
					.collect()
			};
			let cols = [(top, column(top)), (bottom, column(bottom))];
			if !room {
				crowded.extend(cols.iter().flat_map(|(_, c)| c.iter().map(|x| x.0)));
				continue;
			}
			let avail = f.px.h - 2.0 * l.inset;
			let height = |c: &[(u64, Mode, (f32, f32))], decked: bool| -> f32 {
				if c.is_empty() {
					return 0.0;
				}
				#[expect(clippy::cast_precision_loss, reason = "a handful of cards")]
				let (peeks, gaps) = ((c.len() - 1).min(3) as f32, (c.len() - 1) as f32);
				if decked {
					return c[0].2.1 + PEEK * peeks;
				}
				c.iter().map(|x| x.2.1).sum::<f32>() + GAP * gaps
			};
			let mut decked = [false, false];
			let total = |d: [bool; 2]| {
				let (a, b) = (height(&cols[0].1, d[0]), height(&cols[1].1, d[1]));
				a + b + if a > 0.0 && b > 0.0 { GAP } else { 0.0 }
			};
			// The column that changed last collapses first.
			let order = if recency(top) >= recency(bottom) {
				[0, 1]
			} else {
				[1, 0]
			};
			for i in order {
				if total(decked) > avail && cols[i].1.len() > 1 {
					decked[i] = true;
				}
			}
			for (i, (corner, col)) in cols.iter().enumerate() {
				let start = placed.len();
				let other = height(&cols[1 - i].1, decked[1 - i]);
				let fanned = decked[i]
					&& app
						.pip
						.fan
						.is_some_and(|(o, c, _)| o == owner && c == *corner);
				let room_here = avail - if other > 0.0 { other + GAP } else { 0.0 };
				let step = if fanned && col.len() > 1 {
					#[expect(clippy::cast_precision_loss, reason = "few cards")]
					let fit =
						(room_here - col.last().map_or_default(|x| x.2.1)) / (col.len() - 1) as f32;
					let natural = col
						.iter()
						.map(|x| x.2.1 + GAP)
						.fold(f32::INFINITY, f32::min);
					Some(fit.min(natural).max(PEEK * 2.0))
				} else {
					None
				};
				let mut off = 0.0;
				for (slot, &(pane, mode, sz)) in col.iter().enumerate() {
					let deck = match (decked[i] && step.is_none(), slot) {
						(false, _) | (true, 0) => Deck::Whole,
						(true, 1..=3) => Deck::Peek(u8::try_from(slot).unwrap_or(3)),
						(true, _) => Deck::Hidden,
					};
					let at = match step {
						#[expect(clippy::cast_precision_loss, reason = "few cards")]
						Some(s) => s * slot as f32,
						None if decked[i] => 0.0,
						None => off,
					};
					let bx = if mode == Mode::Expanded {
						f.px
					} else {
						corner_box(&f, *corner, sz, at, l.inset)
					};
					off += sz.1 + GAP;
					let z = if Some(pane) == dragged {
						27
					} else if mode != Mode::Glance || pane == focus {
						26
					} else {
						match deck {
							Deck::Whole if decked[i] => 25,
							Deck::Whole => 24,
							Deck::Peek(n) => 24 - i32::from(n),
							Deck::Hidden => 21,
						}
					};
					placed.push(Placed {
						pane,
						owner,
						guest: guest_of(pane),
						corner: *corner,
						mode,
						frame: f,
						bx,
						slot,
						deck,
						z,
					});
				}
				corner_ranges[corner_idx(*corner)] = (start, placed.len());
			}
		}
		// Columns share no edge across the frame, so a narrow owner can put
		// a left card over a right one (bottom left under bottom right after
		// a dock): the older corner's cards go to stash tabs on their side.
		// Focused and dragged cards may cover others for a while.
		let resting =
			|p: &Placed| p.mode == Mode::Glance && p.deck != Deck::Hidden && Some(p.pane) != dragged;
		let mut bounds: [Option<(f32, f32, f32, f32)>; 4] = [None; 4];
		for p in placed[first..].iter().filter(|p| resting(p)) {
			let i = corner_idx(p.corner);
			let b = &mut bounds[i];
			*b = Some(match *b {
				Some((x0, y0, x1, y1)) => {
					(x0.min(p.bx.x), y0.min(p.bx.y), x1.max(p.bx.x + p.bx.w), y1.max(p.bx.y + p.bx.h))
				},
				None => (p.bx.x, p.bx.y, p.bx.x + p.bx.w, p.bx.y + p.bx.h),
			});
		}
		let mut eliminated = [false; 4];
		for left in [Corner::TopLeft, Corner::BottomLeft] {
			for right in [Corner::TopRight, Corner::BottomRight] {
				let (li, ri) = (corner_idx(left), corner_idx(right));
				if eliminated[li] || eliminated[ri] {
					continue;
				}
				let (Some(lb), Some(rb)) = (bounds[li], bounds[ri]) else {
					continue;
				};
				if lb.2 + GAP <= rb.0 || lb.3 <= rb.1 || rb.3 <= lb.1 {
					continue;
				}
				let ((ls, le), (rs, re)) = (corner_ranges[li], corner_ranges[ri]);
				let overlap = placed[ls..le].iter().filter(|p| resting(p)).any(|a| {
					placed[rs..re].iter().filter(|p| resting(p)).any(|b| {
						a.bx.x + a.bx.w + GAP > b.bx.x
							&& a.bx.y < b.bx.y + b.bx.h
							&& b.bx.y < a.bx.y + a.bx.h
					})
				});
				if overlap {
					let older = if recency(left) >= recency(right) {
						right
					} else {
						left
					};
					eliminated[corner_idx(older)] = true;
				}
			}
		}
		if eliminated.iter().any(|&e| e) {
			let mut write = first;
			for read in first..placed.len() {
				let p = &placed[read];
				if eliminated[corner_idx(p.corner)] {
					crowded.push(p.pane);
				} else {
					placed.swap(write, read);
					write += 1;
				}
			}
			placed.truncate(write);
		}
		// Stash tabs down each edge, from where the corner slot would be.
		for p in tab.pips.iter().filter(|p| p.owner == owner) {
			let side = match p.stashed {
				Some(side) => side,
				None if crowded.contains(&p.pane) => p.corner.side(),
				None => continue,
			};
			let sz = clamp_size(p.size, &f, Mode::Glance, None);
			let slot = corner_box(&f, p.corner, sz, 0.0, l.inset);
			let x = if side == Side::Right {
				f.px.x + f.px.w - TAB.0
			} else {
				f.px.x
			};
			let lo = f.px.y + 4.0;
			let hi = (f.px.y + f.px.h - TAB.1 - 4.0).max(lo);
			let mut y = (slot.y + slot.h / 2.0 - TAB.1 / 2.0).clamp(lo, hi);
			while tabs
				.iter()
				.any(|t| t.side == side && t.frame.px == f.px && (t.bx.y - y).abs() < TAB.1 + TAB_GAP)
			{
				y += TAB.1 + TAB_GAP;
			}
			tabs.push(Stashed {
				pane: p.pane,
				side,
				bx: gfx::Rect::new(x, y.min(hi + TAB.1), TAB.0, TAB.1),
				frame: f,
			});
		}
	}
	// A guest out of room just doesn't show here: its stash tab would be its
	// own tab's.
	crowded.retain(|&pane| guest_of(pane).is_none());
	app.pip.crowded = crowded;
	(placed, tabs)
}

/// The guests of `tab` (laid out as `rects`): browser `PiPs` scripts opened
/// (an agent's page) floating in another tab or session, shown here too
/// while scripts are at work on them
/// ([`busy`](super::automation::Automation::busy)) so the user sees what
/// the agent does wherever they look. The user's own pages scripts took
/// over stay in their tab. Each is bound to the leaf at its corner of the
/// stage and stacked behind the tab's own `PiPs`; it stays a passive card
/// ([`press`] takes the user to its owner). Returned with the block each
/// floats over in its own tab; none while ⌃⌥⌘P hides them.
fn guests(
	app: &Tern,
	tab: &crate::session::Tab,
	rects: &[(u64, Rect)],
) -> Vec<(crate::layout::Pip, u64)> {
	if app.pip.guests_hidden {
		return Vec::new();
	}
	app.session
		.tabs
		.iter()
		.filter(|t| t.id != tab.id)
		.flat_map(|t| &t.pips)
		.filter(|p| {
			p.stashed.is_none()
				&& app.stage.web(p.pane).is_some()
				&& app.automation.busy(p.pane, app.ui.now)
				&& !app.automation.adopted(p.pane)
		})
		.filter_map(|p| {
			let host = leaf_at(rects, p.corner)?;
			Some((crate::layout::Pip { owner: host, raised: 0, ..p.clone() }, p.owner))
		})
		.collect()
}

/// The leaf of `rects` (stage fractions) at the stage's `corner`.
fn leaf_at(rects: &[(u64, Rect)], corner: Corner) -> Option<u64> {
	let x = if corner.right() { 0.999 } else { 0.001 };
	let y = if corner.bottom() { 0.999 } else { 0.001 };
	rects
		.iter()
		.find(|(_, r)| (r.x..=r.x + r.w).contains(&x) && (r.y..=r.y + r.h).contains(&y))
		.or_else(|| rects.first())
		.map(|&(id, _)| id)
}

// ------------------------------------------------------------ applying

/// Mounts the drag guides and the stash tabs' host into the stage, and the
/// document-level listeners.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let g = ui!(ui, stage =>
		<div class="tn-pip-guides" aria-hidden="true">
			<i class="tn-pip-g tl"/><i class="tn-pip-g tr"/>
			<i class="tn-pip-g bl"/><i class="tn-pip-g br"/>
			<i ref=hot class="tn-pip-g hot"/>
		</div>
	);
	app.pip.guides = g.root;
	app.pip.hot = g.hot;
	app.pip.tabs = ui!(ui, stage => <div class="tn-pip-tabs"/>).root;
	let body = app.ui.body();
	app.ui.on(body, EventKind::PointerMove, body_move);
}

/// Wires pane `id`'s view (`root`): pressing, dragging, double-clicking,
/// hovering and pinching it act on it while it floats (and do nothing
/// while it is a split pane), plus its resize grips.
pub fn attach(ui: &mut Ui<Tern>, root: NodeId, id: u64) {
	super::card::pane(ui, root, super::card::PaneActions {
		beside: |app| super::glimpse::keep(app, super::file::Where::Beside),
		tab:    |app| super::glimpse::keep(app, super::file::Where::Tab),
	});
	wire(ui, root, id);
}

fn wire(ui: &mut Ui<Tern>, root: NodeId, id: u64) {
	super::card::interactions(ui, root, id, super::card::Interactions {
		press: |app, id, ev| press(app, id, ev, false),
		drag: drag_move,
		release,
		cancel,
		double_click: dblclick,
		enter: |app, id| hover(app, Some(id)),
		leave: |app, id| {
			unaim(app, id);
			if app.pip.hover == Some(id) {
				hover(app, None);
			}
		},
		magnify: pinch,
	});
	for (axis, axes, label) in [
		("c", (true, true), "Resize picture in picture"),
		("x", (true, false), "Resize picture in picture width"),
		("y", (false, true), "Resize picture in picture height"),
	] {
		let grip = ui!(ui, root => <div class="tn-pip-grip" aria-label={label}/>).root;
		ui.add_class(grip, axis);
		ui.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			grip_press(app, id, axes, ev);
		});
		ui.on(grip, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
			grip_move(app, id, ev);
		});
		ui.on(grip, EventKind::PointerUp, move |app: &mut Tern, _: &mut Event| grip_release(app, id));
		ui.on(grip, EventKind::LostPointerCapture, move |app: &mut Tern, _: &mut Event| {
			grip_release(app, id);
		});
	}
}

/// Tree panes that became `PiPs` since `before` (the stage's last rects):
/// they pop out from there.
pub fn note_popped(app: &mut Tern, before: &[(u64, Rect)]) {
	let Some(tab) = app.session.tab() else {
		return;
	};
	app.pip.popped = before
		.iter()
		.filter(|(id, _)| tab.pip(*id).is_some() && !app.pip.laid.iter().any(|p| p.pane == *id))
		.copied()
		.collect();
	// A popped browser block's page keeps the size it had in the split.
	let gfx::Size { w: sw, h: sh } = app.ui.box_size(app.stage.root());
	for (id, r) in app.pip.popped.clone() {
		let page = app
			.stage
			.web(id)
			.map(stencil_kit::browser::BrowserView::page);
		if let Some(page) = page {
			let gfx::Size { w: pw, h: ph } = app.ui.box_size(page);
			let size = if pw > 0.0 && ph > 0.0 {
				(pw, ph)
			} else {
				(r.w * sw, r.h * sh)
			};
			app.session.set_pip_natural(id, size);
			// A tall page lands as a portrait card of the usual footprint.
			let want = app.session.pip(id).map(|p| p.size);
			if let Some(card) = aspect(app, id, Mode::Glance)
				.zip(want)
				.and_then(|(a, want)| a.by_area(want))
			{
				app.session.resize_pip(id, card, false);
			}
		}
	}
}

/// `PiPs` laid out last that are tree panes of the active tab now (docked):
/// the stage leaves their entrance to [`sync`], which reveals them from
/// where they floated.
pub fn docked(app: &Tern) -> Vec<u64> {
	let Some(tab) = app.session.tab() else {
		return Vec::new();
	};
	app.pip
		.laid
		.iter()
		.filter(|p| tab.root.contains(p.pane))
		.map(|p| p.pane)
		.collect()
}

/// Applies [`plan`]'s layout after the stage laid out its panes.
///
/// Styles and classes, then the motion from where each card showed to where it
/// rests (`motion`: the stage's own rearrangement runs this many ms, which
/// `PiPs` follow), the stash tabs and the deck chips.
pub fn sync(app: &mut Tern, motion: Option<f64>) {
	let _span = tracing::trace_span!("pip_sync").entered();
	let placed = std::mem::take(&mut app.pip.next);
	let tabs = std::mem::take(&mut app.pip.next_tabs);
	let prev = std::mem::take(&mut app.pip.laid);
	let size = app.pip.stage;
	let resized = app.pip.booted && size != app.pip.stage_seen;
	let live = app.stage.dividing() || resized || !app.pip.booted;
	let now = app.ui.now;
	app.pip.flights.retain(|f| now < f.t0 + f.ms);
	// Docked: revealed from where they floated into their split rect.
	let docked = docked_now(app, &prev);
	for p in &placed {
		let Some(root) = app.stage.pane_root(p.pane) else {
			continue;
		};
		write_style(app, root, p);
		classes(app, root, p);
		if app.pip.drag.as_ref().is_some_and(|d| d.pane == p.pane) {
			continue;
		}
		let before = prev.iter().find(|b| b.pane == p.pane);
		let caught = app.pip.landing.filter(|l| l.pane == p.pane);
		if let Some(l) = caught {
			app.pip.landing = None;
			fly(app, root, p, l.from, [l.v.0, l.v.1], landing());
			continue;
		}
		match before {
			Some(b) if b.mode != p.mode && !live => morph_size(app, root, b, p),
			Some(b) if b.bx != p.bx && !live => {
				let from = visual(app, b);
				match motion {
					Some(ms) => ease(app, root, p, from, ms),
					None if b.corner != p.corner || b.owner != p.owner => {
						fly(app, root, p, from, [0.0, 0.0], landing());
					},
					None => fly(app, root, p, from, [0.0, 0.0], STACK),
				}
			},
			Some(_) => rest(app, root, p),
			None if !app.pip.booted || live => rest(app, root, p),
			None => arrive(app, root, p),
		}
	}
	for b in &prev {
		if placed.iter().any(|p| p.pane == b.pane) || app.pip.exits.iter().any(|e| e.pane == b.pane) {
			continue;
		}
		if docked.contains(&b.pane) {
			dock_reveal(app, b);
		} else if app.session.is_pip(b.pane) {
			leave(app, b, &tabs);
		}
	}
	hover(app, app.pip.hover);
	sync_tabs(app, &tabs, &prev);
	sync_chips(app, &placed);
	app.pip.laid = placed;
	app.pip.tabs_laid = tabs;
	app.pip.stage_seen = size;
	app.pip.booted = true;
	app.pip.popped.clear();
	app.pip.unstash = None;
	let dragging = app.pip.drag.as_ref().is_some_and(|d| d.lifted);
	app.ui.toggle_class(app.pip.guides, "on", dragging);
}

/// The `PiPs` of `prev` docked since (tree panes of the active tab now).
fn docked_now(app: &Tern, prev: &[Placed]) -> Vec<u64> {
	let Some(tab) = app.session.tab() else {
		return Vec::new();
	};
	prev
		.iter()
		.filter(|p| tab.root.contains(p.pane))
		.map(|p| p.pane)
		.collect()
}

/// Writes `PiP` `p`'s box and z-order when they changed.
fn write_style(app: &mut Tern, root: NodeId, p: &Placed) {
	let hold = app
		.pip
		.morphs
		.iter()
		.find(|m| m.pane == p.pane)
		.and_then(|m| m.hold);
	let bx = hold.unwrap_or(p.bx);
	let s = box_style(bx, &p.frame, p.corner, app.pip.stage).with(Property::ZIndex, p.z);
	let s = page_vars(app, s, bx, p);
	let styles = &mut app.pip.styles;
	let changed = match styles.iter_mut().find(|(id, ..)| *id == p.pane) {
		Some((_, key, _)) if *key == s => false,
		Some((_, key, _)) => {
			key.clone_from(&s);
			true
		},
		None => {
			styles.push((p.pane, s.clone(), None));
			true
		},
	};
	if changed {
		app.ui.set_style(root, s);
		// The inline transform went with the old declarations.
		if let Some(entry) = app.pip.styles.iter_mut().find(|(id, ..)| *id == p.pane) {
			entry.2 = None;
		}
		// A held card keeps following the pointer.
		if let Some(d) = app
			.pip
			.drag
			.as_ref()
			.filter(|d| d.pane == p.pane && d.lifted)
		{
			let t = d.transform.clone();
			app.ui.style(root).set(Property::Transform, t);
		}
	}
}

/// The room (CSS px) a browser `PiP` card at `bx` leaves its page in `mode`:
/// inside the hairline (`EDGE` on its sides and bottom), under the strip and,
/// unless glancing, the toolbar.
fn page_room(app: &Tern, bx: gfx::Rect, mode: Mode) -> (f32, f32) {
	let bar = if mode == Mode::Glance { 0.0 } else { KIT_BAR };
	let top = (STRIP + bar) * super::zoom::factor(app);
	((bx.w - 2.0 * EDGE).max(1.0), (bx.h - top - EDGE).max(1.0))
}

/// The size (CSS px) expanded browser `PiP` `pane`'s page lays out at: its
/// card's room ([`page_vars`]). `None` while it is no expanded browser `PiP`;
/// automation's `state` reports it as the page's size.
pub(super) fn expanded_page(app: &Tern, pane: u64) -> Option<(f32, f32)> {
	app.stage.web(pane)?;
	let p = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == pane && p.mode == Mode::Expanded)?;
	let (w, h) = page_room(app, p.bx, p.mode);
	Some((w.round(), h.round()))
}

/// A browser `PiP`'s page variables for its card at `bx`. Glancing or
/// focused, the page keeps its layout size ([`natural`]: no reflow as the
/// card grows, shrinks or moves) and is scaled to fit inside the card's
/// room ([`page_room`]); the scale is snapped so the page spans whole device
/// px (its edges sit on pixels) and written exactly (shortest round trip).
/// Expanded, the page lays out at the room itself, as a docked block fills
/// its split. Its bottom corners round like the card's (`--pip-pr`, in the
/// page's own px). A held box (a morph) keeps them too, or the page slot
/// would collapse and relayout the page.
fn page_vars(app: &Tern, s: InlineStyle, bx: gfx::Rect, p: &Placed) -> InlineStyle {
	let Some(natural) = natural(app, p.pane) else {
		return s;
	};
	let room = page_room(app, bx, p.mode);
	let ((nw, nh), scale) = if p.mode == Mode::Expanded {
		(room, 1.0)
	} else {
		let (nw, nh) = natural;
		let fit = (room.0 / nw).min(room.1 / nh);
		let px = nw * app.ui.scale.max(1.0);
		(natural, ((fit * px + 1e-3).floor() / px).max(0.05))
	};
	let pr = (p.frame.r - EDGE).max(0.0) / scale;
	s.with_var("--pip-nw", Length::Px(nw.round()))
		.with_var("--pip-nh", Length::Px(nh.round()))
		.with_var("--pip-s", scale)
		.with_var("--pip-pr", Length::Px(pr))
		.with_var("--pip-edge", Length::Px(EDGE))
}

/// Sets `PiP` `pane`'s resting transform unless it already shows it.
fn set_transform(app: &mut Tern, root: NodeId, pane: u64, value: &[TransformFn]) {
	let entry = app.pip.styles.iter_mut().find(|(id, ..)| *id == pane);
	match entry {
		Some((_, _, Some(t))) if t.as_slice() == value => {},
		Some((_, _, t)) => {
			*t = Some(value.to_vec());
			app.ui.style(root).set(Property::Transform, value.to_vec());
		},
		None => {
			app.ui.style(root).set(Property::Transform, value.to_vec());
		},
	}
}

/// Toggles `PiP` `p`'s classes and names it for assistive technology.
fn classes(app: &mut Tern, root: NodeId, p: &Placed) {
	let ui = &mut app.ui;
	ui.toggle_class(root, "pip", true);
	ui.toggle_class(root, "pip-glance", p.mode == Mode::Glance);
	ui.toggle_class(root, "pip-focus", p.mode != Mode::Glance);
	ui.toggle_class(root, "pip-expanded", p.mode == Mode::Expanded);
	ui.toggle_class(root, "pip-r", p.corner.right());
	ui.toggle_class(root, "pip-b", p.corner.bottom());
	ui.toggle_class(root, "pip-peek", matches!(p.deck, Deck::Peek(_)));
	ui.toggle_class(root, "pip-hidden", p.deck == Deck::Hidden);
	ui.toggle_class(root, "pip-stage", p.frame.stage);
	ui.toggle_class(root, "pip-guest", p.guest.is_some());
	let see = app.pip.see == Some(p.pane);
	let dodge = app.pip.dodge.is_some_and(|(d, _)| d == p.pane);
	ui.toggle_class(root, "pip-see", see);
	ui.toggle_class(root, "pip-dodge", dodge);
	ui.toggle_class(root, "pip-typing", app.pip.typing);
	// A PiP over a page cuts its way through it: a native page draws above
	// the document, so a terminal or file card would not show, nor a page
	// card's strip, toolbar and edge (its own page paints after the card and
	// is not cut). Faded to see through (⌥ or typing), it leaves the page
	// under it whole.
	app.ui.set_native_hole(root, !see && !dodge);
	let name = app.session.pane(p.pane).map_or_default(|x| x.label());
	let owner = app
		.session
		.pane(p.guest.unwrap_or(p.owner))
		.map_or_default(|x| x.label());
	let place = if p.guest.is_some() { "from" } else { "over" };
	let away = if p.guest.is_some() {
		" in another tab"
	} else {
		""
	};
	let label = format!("{name}, {}, {place} {owner}{away}", p.corner.label());
	let ui = &mut app.ui;
	ui.set_attr(root, "role", "group");
	ui.set_attr(root, "aria-roledescription", "picture in picture");
	ui.set_attr(root, "aria-label", label);
}

/// Takes pane `root` (floating no longer, or never) back to a split pane's
/// look: no `PiP` classes, no transform, no z-order.
pub fn unfloat(app: &mut Tern, root: NodeId, id: u64) {
	app.pip.styles.retain(|(pane, ..)| *pane != id);
	app.pip.leans.retain(|l| l.pane != id);
	let ui = &mut app.ui;
	for class in [
		"pip",
		"pip-glance",
		"pip-focus",
		"pip-expanded",
		"pip-r",
		"pip-b",
		"pip-peek",
		"pip-hidden",
		"pip-stage",
		"pip-see",
		"pip-dodge",
		"pip-typing",
		"pip-moving",
		"pip-lift",
		"pip-armed",
		"pip-dragging",
	] {
		ui.remove_class(root, class);
	}
	ui.remove_attr(root, "role");
	ui.remove_attr(root, "aria-roledescription");
	ui.set_native_hole(root, false);
}

/// Where card `b` shows now: its box plus whatever flight moves it.
fn visual(app: &Tern, b: &Placed) -> gfx::Rect {
	let (dx, dy) = offset_now(app, b.pane);
	#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
	gfx::Rect::new(b.bx.x + dx as f32, b.bx.y + dy as f32, b.bx.w, b.bx.h)
}

/// Pane `pane`'s flight offset (and velocity) at `now`.
fn flight_state(f: &Flight, now: f64) -> ([f64; 2], [f64; 2]) {
	let t = ((now - f.t0) / 1000.0).max(0.0);
	if let Some(p) = f.spring {
		let (x, vx) = p.eval(f.x0[0] - f.end[0], f.v0[0], t);
		let (y, vy) = p.eval(f.x0[1] - f.end[1], f.v0[1], t);
		([x + f.end[0], y + f.end[1]], [vx, vy])
	} else {
		// `--out` is close to a cubic ease-out.
		let q = (t * 1000.0 / f.ms).clamp(0.0, 1.0);
		let left = (1.0 - q).powi(3);
		([f.x0[0] * left, f.x0[1] * left], [0.0, 0.0])
	}
}

/// Pane `pane`'s current flight offset (0 at rest).
fn offset_now(app: &Tern, pane: u64) -> (f64, f64) {
	app.pip
		.flights
		.iter()
		.rfind(|f| f.pane == pane)
		.map_or_default(|f| {
			let ([x, y], _) = flight_state(f, app.ui.now);
			(x, y)
		})
}

/// Cancels pane `pane`'s flights and drops its lean (the motion that
/// follows owns its transform); returns where the latest flight had it
/// (offset and velocity).
fn catch(app: &mut Tern, pane: u64) -> Option<([f64; 2], [f64; 2])> {
	app.pip.leans.retain(|l| l.pane != pane);
	let now = app.ui.now;
	let mut caught = None;
	let flights = std::mem::take(&mut app.pip.flights);
	for f in flights {
		if f.pane == pane {
			caught = Some(flight_state(&f, now));
			app.ui.anim_cancel(f.anim);
		} else {
			app.pip.flights.push(f);
		}
	}
	caught
}

/// Shows card `p` at rest with tilt `tilt`.
fn rest_with(app: &mut Tern, root: NodeId, p: &Placed, tilt: (f32, f32)) {
	let mut s = Vec::new();
	write_transform(&mut s, (0.0, 0.0), tilt, peek_of(p.deck, p.corner.bottom()));
	set_transform(app, root, p.pane, &s);
}

/// Shows card `p` at rest (leaning toward the pointer, when it does).
fn rest(app: &mut Tern, root: NodeId, p: &Placed) {
	rest_with(app, root, p, leaned(app, p.pane, rest_tilt(p)));
}

/// Whether card `p` rests in its box, free to lean: a whole glance card no
/// flight, morph or exit carries.
fn calm(app: &Tern, p: &Placed) -> bool {
	let now = app.ui.now;
	p.mode == Mode::Glance
		&& p.deck == Deck::Whole
		&& !app
			.pip
			.flights
			.iter()
			.any(|f| f.pane == p.pane && now < f.t0 + f.ms)
		&& !app.pip.morphs.iter().any(|m| m.pane == p.pane)
		&& !app.pip.exits.iter().any(|e| e.pane == p.pane)
}

/// The pointer at viewport (`x`, `y`) moves over `PiP` `id` (not held): a calm
/// glance card leans toward it.
fn aim(app: &mut Tern, id: u64, x: f32, y: f32) {
	if app.ui.reduced_motion {
		return;
	}
	let Some(p) = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id)
		.filter(|p| calm(app, p))
	else {
		return;
	};
	let o = app.ui.rect(app.stage.root());
	let b = p.bx;
	let along =
		|at: f32, lo: f32, len: f32| ((at - lo - len / 2.0) / (len / 2.0).max(1.0)).clamp(-1.0, 1.0);
	let to = (along(x - o.x, b.x, b.w), along(y - o.y, b.y, b.h));
	let (deg, now) = (p.frame.lean, app.ui.now);
	match app.pip.leans.iter_mut().find(|l| l.pane == id) {
		Some(l) => {
			l.to = to;
			l.deg = deg;
		},
		None => app.pip.leans.push(Lean {
			pane: id,
			to,
			x: Spring::default(),
			y: Spring::default(),
			deg,
			last: now,
		}),
	}
}

/// The pointer left (or pressed) `PiP` `id`: its lean eases back.
fn unaim(app: &mut Tern, id: u64) {
	if let Some(l) = app.pip.leans.iter_mut().find(|l| l.pane == id) {
		l.to = (0.0, 0.0);
	}
}

/// Steps the leans one frame and shows them, on the card's resting
/// transform or, while it is dragged, on the drag's. Drops those back at
/// rest and those of cards no longer laid out. True while one still moves.
fn step_leans(app: &mut Tern) -> bool {
	if app.pip.leans.is_empty() {
		return false;
	}
	let now = app.ui.now;
	let spring = lean_spring();
	let mut moving = false;
	let mut i = 0;
	let calm_laid: HashMap<u64, usize> = app
		.pip
		.laid
		.iter()
		.enumerate()
		.filter(|(_, p)| calm(app, p))
		.map(|(i, p)| (p.pane, i))
		.collect();
	while let Some(l) = app.pip.leans.get_mut(i) {
		let dt = ((now - l.last) / 1000.0).clamp(0.0, 0.05);
		l.last = now;
		let (tx, ty) = (f64::from(l.to.0), f64::from(l.to.1));
		l.x.step(tx, spring.k, spring.c, dt);
		l.y.step(ty, spring.k, spring.c, dt);
		let near = |s: Spring, t: f64| (s.x - t).abs() < 1e-3 && s.v.abs() < 1e-2;
		let settled = near(l.x, tx) && near(l.y, ty);
		if settled {
			(l.x, l.y) = (Spring::at(tx), Spring::at(ty));
		}
		let (pane, home) = (l.pane, l.to == (0.0, 0.0));
		#[expect(clippy::cast_possible_truncation, reason = "a lean in -1..1")]
		let (lx, ly) = if settled && home {
			(0.0_f32, 0.0_f32)
		} else {
			(l.x.x as f32, l.y.x as f32)
		};
		let deg = l.deg;
		moving |= !settled;
		let drag = app
			.pip
			.drag
			.as_ref()
			.filter(|d| d.pane == pane && d.lifted)
			.map(|d| (d.root, d.offset, d.tilt));
		let placed = calm_laid.get(&pane).map(|&idx| app.pip.laid[idx].clone());
		if (settled && home) || (drag.is_none() && placed.is_none()) {
			app.pip.leans.swap_remove(i);
		} else {
			i += 1;
		}
		if let Some((root, offset, mut tilt)) = drag {
			tilt.0 -= deg * lx;
			tilt.1 += deg * ly;
			if let Some(d) = app.pip.drag.as_mut() {
				write_transform(&mut d.transform, offset, tilt, None);
				let t = d.transform.clone();
				app.ui.style(root).set(Property::Transform, t);
			}
		} else if let Some(p) = placed
			&& let Some(root) = app.stage.pane_root(pane)
		{
			let mut tilt = rest_tilt(&p);
			tilt.0 -= deg * lx;
			tilt.1 += deg * ly;
			rest_with(app, root, &p, tilt);
		}
	}
	moving
}

/// Carries card `p` from where it showed (`from`, stage px) into its box on
/// `spring` with initial velocity `v` (px/s), tilting as it goes.
fn fly(
	app: &mut Tern,
	root: NodeId,
	p: &Placed,
	from: gfx::Rect,
	v: [f64; 2],
	spring: SpringParams,
) {
	catch(app, p.pane);
	rest(app, root, p);
	let x0 = [f64::from(from.x - p.bx.x), f64::from(from.y - p.bx.y)];
	// Nothing to travel, or no motion wanted: it rests now (and settles).
	if x0[0].abs() < 0.5 && x0[1].abs() < 0.5 && v[0].abs() < 1.0 && v[1].abs() < 1.0 {
		lift(app, root, p.pane, 0.0);
		return;
	}
	if app.ui.reduced_motion {
		cross_fade(app, root);
		lift(app, root, p.pane, FADE_MS);
		return;
	}
	let (bx, frame, mode, peek) = (p.bx, p.frame, p.mode, peek_of(p.deck, p.corner.bottom()));
	let (keys, ms) = fling::spring_frames_from(spring, x0, v, HZ, |[x, y]| {
		#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
		let at = gfx::Rect::new(bx.x + x as f32, bx.y + y as f32, bx.w, bx.h);
		let t = if mode == Mode::Glance {
			tilt(at, &frame)
		} else {
			(0.0, 0.0)
		};
		Frame::new().set(Property::Transform, transform_of((x, y), t, peek))
	});
	let anim = app
		.ui
		.animate(root, keys, timing(ms, TimingFunction::Linear, Fill::Backwards));
	lift(app, root, p.pane, ms);
	app.pip.flights.push(Flight {
		pane: p.pane,
		anim,
		t0: app.ui.now,
		x0,
		v0: v,
		spring: Some(spring),
		ms,
		end: [0.0, 0.0],
	});
}

/// Carries card `p` from `from` into its box on the stage motion's own
/// timing (`ms` on `--out`), as its owner moves.
fn ease(app: &mut Tern, root: NodeId, p: &Placed, from: gfx::Rect, ms: f64) {
	catch(app, p.pane);
	rest(app, root, p);
	let x0 = [f64::from(from.x - p.bx.x), f64::from(from.y - p.bx.y)];
	if app.ui.reduced_motion || (x0[0].abs() < 0.5 && x0[1].abs() < 0.5) {
		return;
	}
	let t0 = if p.mode == Mode::Glance {
		tilt(from, &p.frame)
	} else {
		(0.0, 0.0)
	};
	let peek = peek_of(p.deck, p.corner.bottom());
	let keys = frames([
		Frame::new().set(Property::Transform, transform_of((x0[0], x0[1]), t0, peek)),
		Frame::new().set(Property::Transform, transform_of((0.0, 0.0), rest_tilt(p), peek)),
	]);
	let anim = app
		.ui
		.animate(root, keys, timing(ms, stencil_kit::motion::OUT, Fill::Backwards));
	lift(app, root, p.pane, ms);
	app.pip.flights.push(Flight {
		pane: p.pane,
		anim,
		t0: app.ui.now,
		x0,
		v0: [0.0, 0.0],
		spring: None,
		ms,
		end: [0.0, 0.0],
	});
}

/// Marks `root` moving and layered (its raster cached while it travels) for
/// `ms`, then settles it.
fn lift(app: &mut Tern, root: NodeId, pane: u64, ms: f64) {
	app.ui.add_class(root, "pip-lift");
	app.ui.add_class(root, "pip-moving");
	app.ui
		.after(ms, move |app: &mut Tern| settle(app, root, pane));
}

/// [`lift`] until morph `anim` finishes (its start waits for the frame that
/// lays the card out, so its end is not known up front).
fn lift_until(app: &mut Tern, root: NodeId, pane: u64, anim: AnimId) {
	app.ui.add_class(root, "pip-lift");
	app.ui.add_class(root, "pip-moving");
	app.ui
		.on_finish(anim, move |app: &mut Tern| settle(app, root, pane));
}

/// A lifted card's motion ended: unless another flight or the pointer
/// carries it, it stops moving, and stays layered a moment longer.
fn settle(app: &mut Tern, root: NodeId, pane: u64) {
	let flying = app
		.pip
		.flights
		.iter()
		.any(|f| f.pane == pane && app.ui.now < f.t0 + f.ms - 1.0);
	let held = app.pip.drag.as_ref().is_some_and(|d| d.pane == pane);
	if !app.ui.contains(root) || flying || held {
		return;
	}
	app.ui.remove_class(root, "pip-moving");
	app.ui.after(LIFT_LINGER_MS, move |app: &mut Tern| {
		let busy = app.ui.has_class(root, "pip-moving");
		if app.ui.contains(root) && !busy {
			app.ui.remove_class(root, "pip-lift");
		}
	});
}

/// Reduced motion: the card is at its place at once, cross-faded in.
fn cross_fade(app: &mut Tern, root: NodeId) {
	let keys = frames([
		Frame::new().set(Property::Opacity, "0.35"),
		Frame::new().set(Property::Opacity, "1"),
	]);
	app.ui
		.animate(root, keys, timing(FADE_MS, TimingFunction::Linear, Fill::Backwards));
}

/// A card coming into sight: from its stash tab, out of a split (pop out),
/// or faded in (new, or its owner shown again).
fn arrive(app: &mut Tern, root: NodeId, p: &Placed) {
	if app.pip.unstash == Some(p.pane) {
		let off = off_edge(p, p.corner.side());
		fly(app, root, p, off, [0.0, 0.0], landing());
		return;
	}
	if let Some(&(_, r)) = app.pip.popped.iter().find(|(id, _)| *id == p.pane) {
		pop_out(app, root, p, r);
		return;
	}
	rest(app, root, p);
	if app.ui.reduced_motion {
		return;
	}
	let keys = frames([
		Frame::new()
			.set(Property::Opacity, "0")
			.set(Property::Scale, "0.96"),
		Frame::new()
			.set(Property::Opacity, "1")
			.set(Property::Scale, "1"),
	]);
	// Its first frame lays out the new card: the fade starts after it.
	let anim =
		app.ui
			.animate(root, keys, timing(FADE_MS * 2.0, stencil_kit::motion::OUT, Fill::Backwards));
	app.ui.anim_defer_start(anim);
}

/// The rect card `p` slides to when stashed against `side`: just past its
/// frame's edge.
fn off_edge(p: &Placed, side: Side) -> gfx::Rect {
	let x = match side {
		Side::Left => p.frame.px.x - p.bx.w - 8.0,
		Side::Right => p.frame.px.x + p.frame.px.w + 8.0,
	};
	gfx::Rect::new(x, p.bx.y, p.bx.w, p.bx.h)
}

/// A card leaving sight: stashed (slides past its frame's edge), or its
/// owner hidden (fades); it stays drawn at its box until the motion ends.
fn leave(app: &mut Tern, b: &Placed, tabs: &[Stashed]) {
	let Some(root) = app.stage.pane_root(b.pane) else {
		return;
	};
	let stashed = tabs.iter().find(|t| t.pane == b.pane).map(|t| t.side);
	let from = app
		.pip
		.landing
		.filter(|l| l.pane == b.pane)
		.map_or_else(|| visual(app, b), |l| l.from);
	let v = app
		.pip
		.landing
		.filter(|l| l.pane == b.pane)
		.map_or_default(|l| [l.v.0, l.v.1]);
	app.pip.landing = None;
	catch(app, b.pane);
	if app.ui.reduced_motion {
		return;
	}
	let (anim, ms) = if let Some(side) = stashed {
		let to = off_edge(b, side);
		let end = [f64::from(to.x - b.bx.x), f64::from(to.y - b.bx.y)];
		let x0 = [f64::from(from.x - b.bx.x), f64::from(from.y - b.bx.y)];
		let spring = landing();
		let rel = [x0[0] - end[0], x0[1] - end[1]];
		let (bx, frame) = (b.bx, b.frame);
		let (keys, ms) = fling::spring_frames_from(spring, rel, v, HZ, |[x, y]| {
			let (x, y) = (x + end[0], y + end[1]);
			#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
			let at = gfx::Rect::new(bx.x + x as f32, bx.y + y as f32, bx.w, bx.h);
			Frame::new().set(Property::Transform, transform_of((x, y), tilt(at, &frame), None))
		});
		(
			app.ui
				.animate(root, keys, timing(ms, TimingFunction::Linear, Fill::Forwards)),
			ms,
		)
	} else {
		let keys = frames([
			Frame::new().set(Property::Opacity, "1"),
			Frame::new().set(Property::Opacity, "0"),
		]);
		(
			app.ui
				.animate(root, keys, timing(FADE_MS, TimingFunction::Linear, Fill::Forwards)),
			FADE_MS,
		)
	};
	let pane = b.pane;
	app.ui.after(ms, move |app: &mut Tern| {
		if let Some(at) = app.pip.exits.iter().position(|e| e.pane == pane) {
			let exit = app.pip.exits.remove(at);
			app.ui.anim_cancel(exit.anim);
		}
		app.render();
	});
	app.pip.exits.push(Exit { pane: b.pane, anim });
}

/// A glance ↔ focus ↔ expanded change: the box is laid out at the larger
/// size and shown as a rectangle growing from (or shrinking to) the
/// anchored corner, the tilt easing with it. A terminal reflows once, in
/// the frame before the motion starts (a deferred start: the time that
/// frame takes never shows as a jump).
fn morph_size(app: &mut Tern, root: NodeId, b: &Placed, p: &Placed) {
	catch(app, p.pane);
	if let Some(at) = app.pip.morphs.iter().position(|m| m.pane == p.pane) {
		let m = app.pip.morphs.remove(at);
		app.ui.anim_cancel(m.anim);
	}
	rest(app, root, p);
	if app.ui.reduced_motion {
		return;
	}
	let grows = p.bx.w >= b.bx.w && p.bx.h >= b.bx.h;
	let layout = if grows { p.bx } else { b.bx };
	let pin = (
		if p.corner.right() {
			Pin::End
		} else {
			Pin::Start
		},
		if p.corner.bottom() {
			Pin::End
		} else {
			Pin::Start
		},
	);
	let (t_from, t_to) = (rest_tilt(b), rest_tilt(p));
	let radius = var_px(&app.ui, app.stage.root(), "--pip-r").unwrap_or(12.0);
	let (from, to) = (b.bx, p.bx);
	let spring = STACK;
	let (keys, ms) = stencil_kit::motion::spring_frames(spring.k, spring.c, |x, _, _| {
		let v = lerp_rect(from, to, x);
		let ((dx, dy), [top, right, bottom, left]) = reveal_geometry(layout, v, pin);
		#[expect(clippy::cast_possible_truncation, reason = "degrees")]
		let t =
			(t_from.0 + (t_to.0 - t_from.0) * x as f32, t_from.1 + (t_to.1 - t_from.1) * x as f32);
		Frame::new()
			.set(Property::Transform, transform_of((dx, dy), t, None))
			.set(
				Property::ClipPath,
				format!("inset({top:.2}px {right:.2}px {bottom:.2}px {left:.2}px round {radius}px)"),
			)
	});
	let anim = app
		.ui
		.animate(root, keys, timing(ms, TimingFunction::Linear, Fill::Backwards));
	app.ui.anim_defer_start(anim);
	if !grows {
		// Held at its old size until it lands, then laid out once smaller.
		write_held(app, root, p, layout);
	}
	freeze(app, p.pane, true);
	let pane = p.pane;
	app.ui.on_finish(anim, move |app: &mut Tern| {
		app.pip.morphs.retain(|m| m.pane != pane);
		freeze(app, pane, false);
		// A shrink lays the card out at its new size now.
		if !grows {
			app.render();
		}
	});
	lift_until(app, root, pane, anim);
	app.pip
		.morphs
		.push(Morph { pane, hold: (!grows).then_some(layout), anim });
}

/// Writes card `p`'s box held at `hold` (a shrink showing).
fn write_held(app: &mut Tern, root: NodeId, p: &Placed, hold: gfx::Rect) {
	let s = box_style(hold, &p.frame, p.corner, app.pip.stage).with(Property::ZIndex, p.z);
	let s = page_vars(app, s, hold, p);
	app.ui.set_style(root, s.clone());
	if let Some(entry) = app.pip.styles.iter_mut().find(|(id, ..)| *id == p.pane) {
		entry.1 = s;
		entry.2 = None;
	}
	rest(app, root, p);
}

/// Pop out: the pane keeps its split box and scales down into its corner,
/// cropped to the `PiP`'s aspect, then lays out once at `PiP` size.
fn pop_out(app: &mut Tern, root: NodeId, p: &Placed, r: Rect) {
	let [sw, sh] = app.pip.stage;
	let from = gfx::Rect::new(r.x * sw, r.y * sh, r.w * sw, r.h * sh);
	if app.ui.reduced_motion || from.w <= 0.0 || from.h <= 0.0 {
		rest(app, root, p);
		return;
	}
	let to = p.bx;
	let s = (to.w / from.w).min(to.h / from.h);
	let (cw, ch) = (to.w / s, to.h / s);
	let radius = var_px(&app.ui, app.stage.root(), "--pip-r").unwrap_or(12.0);
	write_held(app, root, p, from);
	app.ui.style(root).set(
		Property::TransformOrigin,
		Value::Position(Position { x: Length::ZERO, y: Length::ZERO }),
	);
	let spring = STACK;
	let (keys, ms) = stencil_kit::motion::spring_frames(spring.k, spring.c, |x, _, _| {
		let q = x as f32;
		let scale = 1.0 + (s - 1.0) * q;
		let (dx, dy) = ((to.x - from.x) * q, (to.y - from.y) * q);
		let (right, bottom) = ((from.w - cw) * q, (from.h - ch) * q);
		Frame::new()
			.set(Property::Transform, format!("translate({dx:.2}px,{dy:.2}px) scale({scale:.4})"))
			.set(
				Property::ClipPath,
				format!(
					"inset(0 {right:.2}px {bottom:.2}px 0 round {:.2}px)",
					radius * q / scale.max(0.01)
				),
			)
	});
	let anim = app
		.ui
		.animate(root, keys, timing(ms, TimingFunction::Linear, Fill::Forwards));
	app.ui.anim_defer_start(anim);
	freeze(app, p.pane, true);
	let pane = p.pane;
	app.ui.on_finish(anim, move |app: &mut Tern| {
		if let Some(at) = app.pip.morphs.iter().position(|m| m.pane == pane) {
			let m = app.pip.morphs.remove(at);
			app.ui.anim_cancel(m.anim);
		}
		if let Some(root) = app.stage.pane_root(pane) {
			app.ui
				.style(root)
				.set(Property::TransformOrigin, Value::Position(Position::center()));
			// Laid out at PiP size now: the tilt comes in from flat.
			if let Some(p) = app.pip.laid.iter().find(|p| p.pane == pane).cloned() {
				tilt_in(app, root, &p);
			}
		}
		freeze(app, pane, false);
		app.render();
	});
	lift_until(app, root, pane, anim);
	app.pip.morphs.push(Morph { pane, hold: Some(from), anim });
}

/// Eases card `p`'s tilt in from flat (after a morph that showed it flat).
fn tilt_in(app: &mut Tern, root: NodeId, p: &Placed) {
	rest(app, root, p);
	if app.ui.reduced_motion || p.mode != Mode::Glance {
		return;
	}
	let keys = frames([
		Frame::new().set(Property::Transform, "none"),
		Frame::new().set(Property::Transform, transform_of((0.0, 0.0), rest_tilt(p), None)),
	]);
	// It comes with the relayout at the card's new size.
	let anim = app
		.ui
		.animate(root, keys, timing(220.0, stencil_kit::motion::OUT, Fill::Backwards));
	app.ui.anim_defer_start(anim);
}

/// Dock: the pane, now a split pane, is shown growing from where it
/// floated into its split rectangle (laid out there at once), flattening
/// as it goes.
fn dock_reveal(app: &mut Tern, b: &Placed) {
	let Some(root) = app.stage.pane_root(b.pane) else {
		return;
	};
	let from = visual(app, b);
	catch(app, b.pane);
	unfloat(app, root, b.pane);
	let Some(tab) = app.session.tab() else {
		return;
	};
	let [sw, sh] = app.pip.stage;
	let Some(&(_, r)) = laid_rects(tab).iter().find(|(id, _)| *id == b.pane) else {
		return;
	};
	if app.ui.reduced_motion {
		return;
	}
	let to = gfx::Rect::new(r.x * sw, r.y * sh, r.w * sw, r.h * sh);
	let pin = (
		if b.corner.right() {
			Pin::End
		} else {
			Pin::Start
		},
		if b.corner.bottom() {
			Pin::End
		} else {
			Pin::Start
		},
	);
	let t0 = rest_tilt(b);
	let (keys, ms) = stencil_kit::motion::spring_frames(STACK.k, STACK.c, |x, _, _| {
		let v = lerp_rect(from, to, x);
		let ((dx, dy), [top, right, bottom, left]) = reveal_geometry(to, v, pin);
		#[expect(clippy::cast_possible_truncation, reason = "degrees")]
		let k = (1.0 - x) as f32;
		Frame::new()
			.set(Property::Transform, transform_of((dx, dy), (t0.0 * k, t0.1 * k), None))
			.set(
				Property::ClipPath,
				format!("inset({top:.2}px {right:.2}px {bottom:.2}px {left:.2}px)"),
			)
	});
	let anim = app
		.ui
		.animate(root, keys, timing(ms, TimingFunction::Linear, Fill::Backwards));
	app.ui.anim_defer_start(anim);
	freeze(app, b.pane, true);
	let pane = b.pane;
	app.ui.on_finish(anim, move |app: &mut Tern| {
		freeze(app, pane, false);
		app.render();
	});
}

/// Shows (`on`) a still of `PiP` `pane`'s page in place of its native web
/// view while a morph scales or crops it; back to the live page after.
fn freeze(app: &mut Tern, pane: u64, on: bool) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.web_mut(pane) {
		if on {
			view.freeze(ui);
		} else {
			view.thaw(ui);
		}
	}
}

/// Positions the stash tabs (pooled buttons).
fn sync_tabs(app: &mut Tern, tabs: &[Stashed], prev: &[Placed]) {
	while app.pip.tab_pool.len() < tabs.len() {
		let host = app.pip.tabs;
		let ui = &mut app.ui;
		let node = ui!(ui, host => <button class="tn-pip-tab"/>).root;
		// Over a page, or the page would hide it.
		ui.set_native_hole(node, true);
		let index = app.pip.tab_pool.len();
		app.ui
			.on(node, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				if let Some(Some(pane)) = app.pip.tab_pool.get(index).map(|t| t.1) {
					unstash(app, pane);
				}
			});
		app.ui
			.on(node, EventKind::PointerDown, |_: &mut Tern, ev: &mut Event| ev.stop());
		app.pip.tab_pool.push((node, None));
	}
	let size = app.pip.stage;
	for (i, (node, shown)) in app.pip.tab_pool.clone().into_iter().enumerate() {
		let Some(t) = tabs.get(i) else {
			app.ui.toggle_class(node, "on", false);
			app.pip.tab_pool[i].1 = None;
			continue;
		};
		let corner = Corner::of(t.side == Side::Right, false);
		app.ui
			.set_style(node, box_style(t.bx, &t.frame, corner, size));
		app.ui.toggle_class(node, "on", true);
		app.ui.toggle_class(node, "r", t.side == Side::Right);
		let fresh = !app.pip.tabs_laid.iter().any(|x| x.pane == t.pane)
			&& prev.iter().any(|p| p.pane == t.pane);
		app.ui.toggle_class(node, "arrive", fresh);
		if shown != Some(t.pane) {
			app.pip.tab_pool[i].1 = Some(t.pane);
			let pane = app.session.pane(t.pane);
			let name = pane.map_or_default(|p| p.label());
			let glyph = pane.map_or(Icon::Terminal, crate::session::Pane::icon);
			let alert = pane.is_some_and(|p| p.signals.alert.is_some());
			let ui = &mut app.ui;
			ui.clear_children(node);
			let chev = if t.side == Side::Right {
				Icon::Back
			} else {
				Icon::ChevR
			};
			Component::<Tern>::mount(chev, ui, node);
			Component::<Tern>::mount(glyph, ui, node);
			if alert {
				ui!(ui, node => <span class="tn-pip-dot"/>);
			}
			let title = format!("Show {name}  {}", Command::PipStashAll.shortcut());
			ui.set_attr(node, "title", title);
			ui.set_attr(node, "aria-label", format!("Show {name}"));
		}
	}
}

/// Puts a `+N` chip on each deck's front card (pooled).
fn sync_chips(app: &mut Tern, placed: &[Placed]) {
	let fronts: Vec<(&Placed, usize)> = placed
		.iter()
		.filter(|p| p.deck == Deck::Whole)
		.filter_map(|p| {
			let behind = placed
				.iter()
				.filter(|q| q.owner == p.owner && q.corner == p.corner && q.deck != Deck::Whole)
				.count();
			(behind > 0).then_some((p, behind))
		})
		.collect();
	while app.pip.chip_pool.len() < fronts.len() {
		let stage = app.stage.root();
		let ui = &mut app.ui;
		let node =
			ui!(ui, stage => <button class="tn-pip-chip" title="Show all" aria-label="Show all"/>)
				.root;
		let index = app.pip.chip_pool.len();
		app.ui
			.on(node, EventKind::PointerDown, |_: &mut Tern, ev: &mut Event| ev.stop());
		app.ui
			.on(node, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				let front =
					app.pip
						.laid
						.iter()
						.filter(|p| p.deck == Deck::Whole)
						.filter(|p| {
							app.pip.laid.iter().any(|q| {
								q.owner == p.owner && q.corner == p.corner && q.deck != Deck::Whole
							})
						})
						.nth(index)
						.map(|p| (p.owner, p.corner));
				if let Some((owner, corner)) = front {
					fan(app, owner, corner);
				}
			});
		app.pip.chip_pool.push(node);
	}
	let size = app.pip.stage;
	for (i, &node) in app.pip.chip_pool.clone().iter().enumerate() {
		let Some(&(p, behind)) = fronts.get(i) else {
			app.ui.toggle_class(node, "on", false);
			continue;
		};
		// On the front card's inner top (or bottom) corner.
		let (cw, ch) = (30.0, 20.0);
		let x = if p.corner.right() {
			p.bx.x - cw / 2.0
		} else {
			p.bx.x + p.bx.w - cw / 2.0
		};
		let y = if p.corner.bottom() {
			p.bx.y - ch / 2.0
		} else {
			p.bx.y + p.bx.h - ch / 2.0
		};
		let s = box_style(gfx::Rect::new(x, y, cw, ch), &p.frame, p.corner, size)
			.with(Property::ZIndex, p.z + 1);
		app.ui.set_style(node, s);
		app.ui.toggle_class(node, "on", true);
		app.ui.set_text(node, &format!("+{behind}"));
		let label = format!("{} pictures in picture, {}", behind + 1, p.corner.label());
		app.ui
			.set_attr(node, "aria-label", format!("Show all · {label}"));
	}
}

/// Fans the deck in `owner`'s `corner` into an overlapping column.
fn fan(app: &mut Tern, owner: u64, corner: Corner) {
	app.pip.fan = Some((owner, corner, None));
	app.render();
}

/// Brings stashed `PiP` `pane` back to its corner.
pub fn unstash(app: &mut Tern, pane: u64) {
	app.pip.unstash = Some(pane);
	app.session.stash_pip(pane, None);
	app.render();
}

// ------------------------------------------------------------ pointer

/// A press on `PiP` `id` (`head`: on its head strip): a glance card lifts
/// from anywhere, a focused one only by its strip; the secondary button
/// opens its menu.
pub fn press(app: &mut Tern, id: u64, ev: &mut Event, head: bool) {
	if !app.session.is_pip(id) {
		return;
	}
	// A guest is an agent's page shown away from its tab: a click goes there.
	if let Some(owner) = app.pip.guest(id) {
		ev.stop();
		if ev.button == PointerButton::Primary {
			app.session.focus(owner);
			app.render();
		}
		return;
	}
	let mode = mode_of(app, id);
	if mode != Mode::Glance && !head {
		return;
	}
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	ev.stop();
	if secondary {
		ev.prevent();
		pip_menu(app, id, None, ev.x, ev.y);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(root) = app.stage.pane_root(id) else {
		return;
	};
	let Some(placed) = app.pip.laid.iter().find(|p| p.pane == id).cloned() else {
		return;
	};
	// A card peeking out of a deck fans the deck instead.
	if matches!(placed.deck, Deck::Peek(_)) {
		fan(app, placed.owner, placed.corner);
		return;
	}
	let base = placed.bx;
	// The hand carries the card's lean into the drag, where it eases back.
	let lean = app
		.pip
		.leans
		.iter()
		.position(|l| l.pane == id)
		.map(|i| app.pip.leans.swap_remove(i));
	let caught = catch(app, id);
	if let Some(l) = lean {
		app.pip.leans.push(Lean { to: (0.0, 0.0), ..l });
	}
	let (grabbed, v) = caught.map_or_default(|(x, v)| ((x[0], x[1]), v));
	let mut tracker = VelocityTracker::default();
	tracker.seed((v[0], v[1]));
	tracker.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	let o = app.ui.rect(app.stage.root());
	app.pip.drag = Some(Drag {
		pane: id,
		root,
		start: (ev.x, ev.y),
		origin: (o.x, o.y),
		base,
		grabbed,
		offset: grabbed,
		lifted: caught.is_some(),
		tracker,
		under: None,
		band: None,
		armed: None,
		mode,
		tilt: (0.0, 0.0),
		transform: Vec::new(),
	});
	// Layered before it moves, so the first move composites a cached raster.
	app.ui.add_class(root, "pip-lift");
	app.ui.set_pointer_capture(root);
	if caught.is_some() {
		lifted(app, root);
		follow(app, ev.x, ev.y, ev.mods.shift);
	}
}

/// The card leaves its place: moving, deeper shadow, grabbing cursor, top
/// of the z-order.
fn lifted(app: &mut Tern, root: NodeId) {
	app.ui.add_class(root, "pip-moving");
	app.ui.add_class(root, "pip-dragging");
	app.ui.style(root).set(Property::ZIndex, 27);
	// The drag writes its own z-index and transform: the landing rewrites
	// both, even when it rests where it was.
	let pane = app.pip.drag.as_ref().map(|d| d.pane);
	if let Some(entry) = app.pip.styles.iter_mut().find(|(id, ..)| Some(*id) == pane) {
		entry.1 = InlineStyle::new();
		entry.2 = None;
	}
	app.pip.fan = None;
	app.ui.toggle_class(app.pip.guides, "on", true);
}

/// The pointer moves over `PiP` `id` (captured while dragging).
fn drag_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let _span = tracing::trace_span!("pip_drag", id).entered();
	let Some(d) = app.pip.drag.as_mut().filter(|d| d.pane == id) else {
		aim(app, id, ev.x, ev.y);
		return;
	};
	d.tracker.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	if !d.lifted {
		if (ev.x - d.start.0).hypot(ev.y - d.start.1) < THRESHOLD {
			return;
		}
		d.lifted = true;
		let root = d.root;
		lifted(app, root);
	}
	ev.stop();
	follow(app, ev.x, ev.y, ev.mods.shift);
}

/// Moves the dragged card to the pointer at (`x`, `y`): 1:1, rubber-banded
/// past the stage, its tilt read off its place; updates the guides and the
/// dock band.
fn follow(app: &mut Tern, x: f32, y: f32, shift: bool) {
	let size = app.pip.stage;
	let now = app.ui.now;
	let Some(d) = app.pip.drag.as_ref() else {
		return;
	};
	let (pane, root, base, mode) = (d.pane, d.root, d.base, d.mode);
	let raw = (d.grabbed.0 + f64::from(x - d.start.0), d.grabbed.1 + f64::from(y - d.start.1));
	// Rubber band past the stage's edges.
	let band = |pos: f64, len: f64, lo: f64, hi: f64| -> f64 {
		if pos < lo {
			lo - fling::rubber_band(lo - pos, len)
		} else if pos + len > hi {
			hi - len + fling::rubber_band(pos + len - hi, len)
		} else {
			pos
		}
	};
	let (bx, by) = (f64::from(base.x), f64::from(base.y));
	let (bw, bh) = (f64::from(base.w), f64::from(base.h));
	let nx = band(bx + raw.0, bw, 0.0, f64::from(size[0]));
	let ny = band(by + raw.1, bh, 0.0, f64::from(size[1]));
	let offset = (nx - bx, ny - by);
	#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
	let at = gfx::Rect::new(nx as f32, ny as f32, base.w, base.h);
	let local = (x - d.origin.0, y - d.origin.1);
	let under = frame_under(app, pane, local);
	let t = match (mode, under) {
		(Mode::Glance, Some((_, f))) => tilt(at, &f),
		_ => (0.0, 0.0),
	};
	let shown = leaned(app, pane, t);
	let Some(d) = app.pip.drag.as_mut() else {
		return;
	};
	d.tilt = t;
	write_transform(&mut d.transform, offset, shown, None);
	let t = d.transform.clone();
	app.ui.style(root).set(Property::Transform, t);
	// The card's cached rest transform no longer shows: the landing writes it.
	if let Some(entry) = app.pip.styles.iter_mut().find(|(id, ..)| *id == pane) {
		entry.2 = None;
	}
	let v = d.tracker.velocity(now);
	// The corner the throw would take, previewed by the guides.
	let target = under.map(|(_, f)| thrown_corner(&f, at, v));
	let changed_frame = app
		.pip
		.drag
		.as_ref()
		.is_some_and(|d| d.under.map(|u| u.1) != under.map(|u| u.1));
	if let Some(d) = app.pip.drag.as_mut() {
		d.offset = offset;
		d.under = under;
	}
	let inset = looks(app).inset;
	let guide = under.map(|(_, f)| {
		gfx::Rect::new(f.px.x + inset, f.px.y + inset, f.px.w - 2.0 * inset, f.px.h - 2.0 * inset)
	});
	if changed_frame && let Some(r) = guide {
		app.ui.set_style(
			app.pip.guides,
			InlineStyle::new()
				.with(Property::Left, r.x)
				.with(Property::Top, r.y)
				.with(Property::Width, r.w)
				.with(Property::Height, r.h),
		);
	}
	// One accent bracket turns and slides between corners by transform:
	// one restyle and no layout when the target changes, nothing otherwise.
	if changed_frame || app.pip.hot_corner != target {
		app.pip.hot_corner = target;
		let style = match (target, guide) {
			(Some(c), Some(r)) => {
				let x = if c.right() { r.w - BRACKET } else { 0.0 };
				let y = if c.bottom() { r.h - BRACKET } else { 0.0 };
				let turn = match c {
					Corner::TopLeft => 0.0,
					Corner::TopRight => 90.0,
					Corner::BottomRight => 180.0,
					Corner::BottomLeft => 270.0,
				};
				InlineStyle::new()
					.with(Property::Opacity, 1.0)
					.with(Property::Transform, vec![
						TransformFn::translate(x, y),
						TransformFn::rotate(turn),
					])
			},
			_ => InlineStyle::new().with(Property::Opacity, 0.0),
		};
		app.ui.set_style(app.pip.hot, style);
	}
	dock_band(app, local, v, shift, now);
}

/// The frame a card dragged by the pointer at `local` (stage px) would land
/// in: the tree pane under it, else its owner's.
fn frame_under(app: &Tern, pane: u64, local: (f32, f32)) -> Option<(u64, Framing)> {
	let tab = app.session.tab()?;
	let rects = laid_rects(tab);
	let size = app.pip.stage;
	let l = looks(app);
	let head = heads(app, rects.len() > 1);
	let (lx, ly) = (local.0 / size[0].max(1.0), local.1 / size[1].max(1.0));
	let owner = tab.pip(pane)?.owner;
	let hit = rects
		.iter()
		.find(|(_, r)| lx >= r.x && lx < r.x + r.w && ly >= r.y && ly < r.y + r.h)
		.or_else(|| rects.iter().find(|(id, _)| *id == owner))?;
	Some((hit.0, framing(hit.1, size, l, head)))
}

/// The corner of frame `f` a card at `at` thrown at `v` (px/s) goes to:
/// the quadrant of `f` its center coasts into ([`fling::project`]). The
/// corner boxes are symmetric about the frame's center, so this is also
/// the nearest one, without depending on the card's size.
fn thrown_corner(f: &Framing, at: gfx::Rect, v: (f64, f64)) -> Corner {
	let px = fling::project(f64::from(at.x + at.w / 2.0), v.0);
	let py = fling::project(f64::from(at.y + at.h / 2.0), v.1);
	Corner::of(px > f64::from(f.px.x + f.px.w / 2.0), py > f64::from(f.px.y + f.px.h / 2.0))
}

/// Tracks the dock band under the pointer (`local`, stage px): resting in
/// the owner's band (with ⇧: any pane's, at once) arms docking there.
fn dock_band(app: &mut Tern, local: (f32, f32), v: (f64, f64), shift: bool, now: f64) {
	let Some(d) = app.pip.drag.as_ref() else {
		return;
	};
	let pane = d.pane;
	let Some(tab) = app.session.tab() else {
		return;
	};
	let Some(owner) = tab.pip(pane).map(|p| p.owner) else {
		return;
	};
	let size = app.pip.stage;
	let rects = laid_rects(tab);
	let hit = rects
		.iter()
		.filter(|(id, _)| shift || *id == owner)
		.find_map(|&(id, r)| {
			let px = gfx::Rect::new(r.x * size[0], r.y * size[1], r.w * size[0], r.h * size[1]);
			let (x, y) = local;
			let mid_y = y >= px.y + px.h * 0.2 && y <= px.y + px.h * 0.8;
			let mid_x = x >= px.x + px.w * 0.2 && x <= px.x + px.w * 0.8;
			let inside = x >= px.x && x <= px.x + px.w && y >= px.y && y <= px.y + px.h;
			if !inside {
				return None;
			}
			let dir = if mid_y && x - px.x < BAND {
				Dir::Left
			} else if mid_y && px.x + px.w - x < BAND {
				Dir::Right
			} else if mid_x && y - px.y < BAND {
				Dir::Up
			} else if mid_x && px.y + px.h - y < BAND {
				Dir::Down
			} else {
				return None;
			};
			Some((id, dir, px))
		});
	let speed = v.0.hypot(v.1);
	let (base_w, base_h) = (d.base.w, d.base.h);
	let band = d.band;
	let armed_now = if let Some((id, dir, px)) = hit {
		let since = match band {
			Some((b, bd, t)) if b == id && bd == dir => t,
			_ => now,
		};
		if let Some(d) = app.pip.drag.as_mut() {
			d.band = Some((id, dir, since));
		}
		let rested = speed < DWELL_SPEED && now - since >= DWELL_MS;
		(shift || rested).then(|| {
			let share = match dir {
				Dir::Left | Dir::Right => (base_w / px.w).clamp(0.25, 0.5),
				Dir::Up | Dir::Down => (base_h / px.h).clamp(0.25, 0.5),
			};
			(id, dir, share)
		})
	} else {
		if let Some(d) = app.pip.drag.as_mut() {
			d.band = None;
		}
		None
	};
	// Resting without moving still arms: look again once the dwell is up.
	if hit.is_some() && armed_now.is_none() && band.is_none() {
		let at = local;
		app.ui.after(DWELL_MS + 8.0, move |app: &mut Tern| {
			if app
				.pip
				.drag
				.as_ref()
				.is_some_and(|d| d.lifted && d.armed.is_none())
			{
				let now = app.ui.now;
				let v = app
					.pip
					.drag
					.as_ref()
					.map_or_default(|d| d.tracker.velocity(now));
				dock_band(app, at, v, false, now);
			}
		});
	}
	set_armed(app, armed_now);
}

/// Arms (or disarms) docking: the `.tn-drop` preview fills the part the
/// docked block takes, and the card shrinks toward it.
fn set_armed(app: &mut Tern, armed: Option<(u64, Dir, f32)>) {
	let Some(d) = app.pip.drag.as_mut() else {
		return;
	};
	if d.armed == armed {
		return;
	}
	d.armed = armed;
	let root = d.root;
	app.ui.toggle_class(root, "pip-armed", armed.is_some());
	let zone = armed.and_then(|(id, dir, share)| {
		let tab = app.session.tab()?;
		let r = laid_rects(tab).into_iter().find(|(p, _)| *p == id)?.1;
		let z = match dir {
			Dir::Left => Rect { w: r.w * share, ..r },
			Dir::Right => Rect { x: r.x + r.w * (1.0 - share), w: r.w * share, ..r },
			Dir::Up => Rect { h: r.h * share, ..r },
			Dir::Down => Rect { y: r.y + r.h * (1.0 - share), h: r.h * share, ..r },
		};
		let label = match dir {
			Dir::Left => "Dock left",
			Dir::Right => "Dock right",
			Dir::Up => "Dock top",
			Dir::Down => "Dock bottom",
		};
		Some((z, label))
	});
	super::panedrag::show_zone(app, zone);
}

/// The press on `PiP` `id` ends: a click, or a throw that lands somewhere.
fn release(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(d) = app.pip.drag.take_if(|d| d.pane == id) else {
		return;
	};
	ev.stop();
	app.ui.remove_class(d.root, "pip-dragging");
	app.ui.remove_class(d.root, "pip-armed");
	app.ui.toggle_class(app.pip.guides, "on", false);
	super::panedrag::show_zone(app, None);
	if !d.lifted {
		app.ui.remove_class(d.root, "pip-lift");
		return;
	}
	let mut tracker = d.tracker.clone();
	tracker.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	let v = tracker.velocity(ev.time);
	#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
	let at = gfx::Rect::new(
		d.base.x + d.offset.0 as f32,
		d.base.y + d.offset.1 as f32,
		d.base.w,
		d.base.h,
	);
	let local = (ev.x - d.origin.0, ev.y - d.origin.1);
	let target = decide(app, &d, at, v, local);
	commit(app, id, target, at, v);
}

/// Where a card released at `at` moving at `v` goes: an armed dock (unless
/// thrown), a side stash, the corner nearest its projection in the frame
/// under the pointer.
fn decide(app: &Tern, d: &Drag, at: gfx::Rect, v: (f64, f64), local: (f32, f32)) -> Target {
	if let Some((pane, dir, share)) = d.armed
		&& v.0.hypot(v.1) <= THROW_SPEED
	{
		return Target::Dock(pane, dir, share);
	}
	let Some((owner, f)) = frame_under(app, d.pane, local) else {
		let fallback = app
			.session
			.pip(d.pane)
			.map_or((0, Corner::BottomRight), |p| (p.owner, p.corner));
		return Target::Corner(fallback.0, fallback.1);
	};
	let cx = f64::from(at.x + at.w / 2.0);
	let px = fling::project(cx, v.0);
	// Mostly sideways (within ~27° of level): a diagonal throw means a corner.
	let horizontal = v.0.abs() > 2.0 * v.1.abs();
	let (left, right) = (f64::from(f.px.x), f64::from(f.px.x + f.px.w));
	let out_left = (f.px.x - at.x).max(0.0) > at.w / 2.0;
	let out_right = (at.x + at.w - (f.px.x + f.px.w)).max(0.0) > at.w / 2.0;
	if (horizontal && px < left) || out_left {
		return Target::Stash(Side::Left);
	}
	if (horizontal && px > right) || out_right {
		return Target::Stash(Side::Right);
	}
	Target::Corner(owner, thrown_corner(&f, at, v))
}

/// Commits a release to the session once (one render, one publish) and
/// leaves the flight from `at` to the next sync.
fn commit(app: &mut Tern, id: u64, target: Target, at: gfx::Rect, v: (f64, f64)) {
	app.pip.commits += 1;
	app.pip.landing = Some(Landing { pane: id, from: at, v });
	let docked = match target {
		Target::Corner(owner, corner) => {
			if !app.session.place_pip(id, owner, corner) {
				// Nothing changed (it lands where it was): still fly home.
				app.session.raise_pip(id);
			}
			None
		},
		Target::Stash(side) => {
			app.session.stash_pip(id, Some(side));
			None
		},
		Target::Dock(pane, dir, share) => {
			app.pip.landing = None;
			app.session
				.dock_pip(id, Some(pane), Some(dir), Some(share))
				.then_some((pane, dir))
		},
	};
	note_moved(app, id, docked);
	app.render();
}

/// Tells the plugins where `PiP` `id` went once a drag let it go
/// (`float_moved`): the corner it snapped to and the edge it stashed
/// against, or (`docked`: beside that block, on that side) into the tree.
fn note_moved(app: &mut Tern, id: u64, docked: Option<(u64, Dir)>) {
	use crate::plugins::Event;

	let Some(at) = app.session.tab_of(id) else {
		return;
	};
	let tab = app.session.tabs[at].id;
	let event = match (docked, app.session.tabs[at].pip(id)) {
		(Some((over, dir)), _) => {
			Event::FloatMoved { pane: id, tab, over, corner: None, stashed: None, docked: Some(dir) }
		},
		(None, Some(p)) => Event::FloatMoved {
			pane: id,
			tab,
			over: p.owner,
			corner: Some(p.corner),
			stashed: p.stashed,
			docked: None,
		},
		(None, None) => return,
	};
	app.session.plugin.events.push(event);
}

/// The press ended without a release (canceled, capture lost): the card
/// springs back to its place.
fn cancel(app: &mut Tern, id: u64) {
	let Some(d) = app.pip.drag.take_if(|d| d.pane == id) else {
		return;
	};
	app.ui.remove_class(d.root, "pip-dragging");
	app.ui.remove_class(d.root, "pip-armed");
	app.ui.toggle_class(app.pip.guides, "on", false);
	super::panedrag::show_zone(app, None);
	if d.lifted
		&& let Some(p) = app.pip.laid.iter().find(|p| p.pane == id).cloned()
	{
		#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
		let at = gfx::Rect::new(
			d.base.x + d.offset.0 as f32,
			d.base.y + d.offset.1 as f32,
			d.base.w,
			d.base.h,
		);
		write_style(app, d.root, &p);
		fly(app, d.root, &p, at, [0.0, 0.0], landing());
	}
}

/// A double-click: a glance card takes focus (interactive, grown); on a
/// focused card's strip it expands or restores.
fn dblclick(app: &mut Tern, id: u64, ev: &mut Event) {
	if !app.session.is_pip(id) || app.pip.guest(id).is_some() {
		return;
	}
	ev.stop();
	match mode_of(app, id) {
		Mode::Glance => {
			app.session.focus(id);
			app.render();
		},
		Mode::Focus | Mode::Expanded => {
			let on_strip = app.stage.pane_root(id).is_some_and(|root| {
				app.ui
					.ancestors(ev.target)
					.any(|a| app.ui.has_class(a, "tn-head"))
					&& app.ui.contains(root)
			});
			if on_strip {
				toggle_expand(app);
			}
		},
	}
}

/// The pointer enters (`Some`) or leaves a `PiP`, or [`sync`] rechecks the
/// one under it: the hovered `PiP`'s owner wears a ring, and the pane that
/// wore it last drops it. The ring's pane is tracked on its own, so a `PiP`
/// docked, closed or rebound under the pointer (no leave follows, or it
/// comes once the `PiP` is gone) never strands it.
fn hover(app: &mut Tern, id: Option<u64>) {
	app.pip.hover = id.filter(|&i| app.session.is_pip(i));
	let owner = app
		.pip
		.hover
		.and_then(|i| app.session.pip(i))
		.map(|p| p.owner);
	let old = std::mem::replace(&mut app.pip.ring, owner);
	if old == owner {
		return;
	}
	if let Some(root) = old.and_then(|o| app.stage.pane_root(o)) {
		app.ui.remove_class(root, "pip-owner");
	}
	if let Some(root) = owner.and_then(|o| app.stage.pane_root(o)) {
		app.ui.add_class(root, "pip-owner");
	}
}

/// The pointer moves anywhere: a see-through card stays so until the
/// pointer leaves its rectangle; the float layout's strips come back.
fn body_move(app: &mut Tern, ev: &mut Event) {
	if app.pip.typing {
		set_typing(app, false);
	}
	let Some(see) = app.pip.see else {
		return;
	};
	let inside = app.stage.pane_root(see).is_some_and(|root| {
		let r = app.ui.rect(root);
		ev.x >= r.x && ev.x < r.x + r.w && ev.y >= r.y && ev.y < r.y + r.h
	});
	if !inside || !ev.mods.alt {
		set_see(app, None);
	}
}

/// ⌥ went down (`down`) or up: a glance card under the pointer turns
/// see-through (22 %, click-through) while it is held.
pub fn option(app: &mut Tern, down: bool) {
	let want = if down {
		app.pip.hover.filter(|&id| mode_of(app, id) == Mode::Glance)
	} else {
		None
	};
	set_see(app, want);
}

/// Makes `PiP` `see` see-through (and the previous one solid again).
fn set_see(app: &mut Tern, see: Option<u64>) {
	if app.pip.see == see {
		return;
	}
	for id in [app.pip.see, see].into_iter().flatten() {
		if let Some(root) = app.stage.pane_root(id) {
			app.ui.toggle_class(root, "pip-see", Some(id) == see);
		}
	}
	app.pip.see = see;
}

/// Typing in block `id`: the float layout's `PiP` strips fade with its pill.
///
/// A glance `PiP` over the owner's caret ([`super::stage::Stage::caret`])
/// fades aside (28 %, click-through) until typing pauses or the caret leaves
/// it. It never moves on its own.
pub fn typed(app: &mut Tern, id: u64) {
	if super::shell::chrome(app) == Layout::Float {
		set_typing(app, true);
	}
	let now = app.ui.now;
	let caret = {
		let Tern { ui, session, stage, .. } = app;
		let term = session.pane(id).and_then(|p| p.term.as_ref());
		term.and_then(|t| stage.caret(ui, id, t))
	};
	let Some(c) = caret else {
		return;
	};
	let c = gfx::Rect::new(c.x - 8.0, c.y - 8.0, c.w + 16.0, c.h + 16.0);
	let over = app
		.pip
		.laid
		.iter()
		.filter(|p| p.owner == id && p.mode == Mode::Glance && p.deck != Deck::Hidden)
		.map(|p| p.pane)
		.find(|&pane| {
			app.stage.pane_root(pane).is_some_and(|root| {
				let r = app.ui.rect(root);
				r.x < c.x + c.w && c.x < r.x + r.w && r.y < c.y + c.h && c.y < r.y + r.h
			})
		});
	let old = app.pip.dodge.map(|(p, _)| p);
	match over {
		Some(pane) => {
			app.pip.dodge = Some((pane, now + DODGE_MS));
			app.ui.after(DODGE_MS + 16.0, |app: &mut Tern| {
				if app.pip.dodge.is_some_and(|(_, until)| app.ui.now >= until) {
					set_dodge(app, None);
				}
			});
		},
		None => app.pip.dodge = None,
	}
	if old != over {
		for id in [old, over].into_iter().flatten() {
			if let Some(root) = app.stage.pane_root(id) {
				app.ui.toggle_class(root, "pip-dodge", Some(id) == over);
			}
		}
	}
}

/// Ends (or moves) the typing dodge.
fn set_dodge(app: &mut Tern, dodge: Option<u64>) {
	let old = app.pip.dodge.map(|(p, _)| p);
	if old == dodge {
		return;
	}
	for id in [old, dodge].into_iter().flatten() {
		if let Some(root) = app.stage.pane_root(id) {
			app.ui.toggle_class(root, "pip-dodge", Some(id) == dodge);
		}
	}
	app.pip.dodge = dodge.map(|p| (p, app.ui.now + DODGE_MS));
}

/// Shows or hides the float layout's `PiP` strips (typing).
fn set_typing(app: &mut Tern, on: bool) {
	app.pip.typing = on;
	for p in app.pip.laid.clone() {
		if let Some(root) = app.stage.pane_root(p.pane) {
			app.ui.toggle_class(root, "pip-typing", on);
		}
	}
}

/// A pinch over `PiP` `id`: its size scales around its anchored corner (the
/// font zoom never sees it).
fn pinch(app: &mut Tern, id: u64, ev: &mut Event) {
	if !app.session.is_pip(id) || app.pip.guest(id).is_some() {
		return;
	}
	ev.prevent();
	ev.stop();
	let mode = mode_of(app, id);
	if mode == Mode::Expanded {
		return;
	}
	match ev.phase {
		ScrollPhase::Began => {
			let Some(p) = app.pip.laid.iter().find(|p| p.pane == id) else {
				return;
			};
			let from = (p.bx.w, p.bx.h);
			let now = (from.0 * ev.scale, from.1 * ev.scale);
			app.pip.sizing =
				Some(Sizing { pane: id, from, start: (ev.x, ev.y), axes: (true, true), now });
		},
		ScrollPhase::Changed => {
			if let Some(s) = app.pip.sizing.as_mut().filter(|s| s.pane == id) {
				s.now = (s.now.0 * ev.scale, s.now.1 * ev.scale);
			}
		},
		ScrollPhase::Ended | ScrollPhase::Canceled => {
			finish_sizing(app, id);
			return;
		},
		ScrollPhase::None => return,
	}
	relayout(app);
}

/// A press on one of `PiP` `id`'s resize grips.
fn grip_press(app: &mut Tern, id: u64, axes: (bool, bool), ev: &mut Event) {
	if !app.session.is_pip(id) || app.pip.guest(id).is_some() || ev.button != PointerButton::Primary
	{
		return;
	}
	ev.stop();
	ev.prevent();
	let Some(p) = app.pip.laid.iter().find(|p| p.pane == id) else {
		return;
	};
	let from = (p.bx.w, p.bx.h);
	app.pip.sizing = Some(Sizing { pane: id, from, start: (ev.x, ev.y), axes, now: from });
	app.ui.set_pointer_capture(ev.current);
}

/// A grip drag: the inner edges follow the pointer, the outer corner stays.
fn grip_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(corner) = app.session.pip(id).map(|p| p.corner) else {
		return;
	};
	let Some(s) = app.pip.sizing.as_mut().filter(|s| s.pane == id) else {
		return;
	};
	ev.stop();
	let (dx, dy) = (ev.x - s.start.0, ev.y - s.start.1);
	let grow_x = if corner.right() { -dx } else { dx };
	let grow_y = if corner.bottom() { -dy } else { dy };
	s.now = (
		if s.axes.0 {
			s.from.0 + grow_x
		} else {
			s.from.0
		},
		if s.axes.1 {
			s.from.1 + grow_y
		} else {
			s.from.1
		},
	);
	relayout(app);
}

/// A grip drag ends.
fn grip_release(app: &mut Tern, id: u64) {
	if app.pip.sizing.is_some_and(|s| s.pane == id) {
		finish_sizing(app, id);
	}
}

/// Saves a resize (the glance or focus size, by mode) and restacks.
fn finish_sizing(app: &mut Tern, id: u64) {
	let Some(s) = app.pip.sizing.take().filter(|s| s.pane == id) else {
		return;
	};
	let focused = mode_of(app, id) != Mode::Glance;
	let size = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id)
		.map_or(s.now, |p| (p.bx.w, p.bx.h));
	app.session.resize_pip(id, size, focused);
	app.render();
}

/// Re-lays the `PiPs` alone (a live resize): styles and grids, no render.
fn relayout(app: &mut Tern) {
	plan(app);
	let placed = app.pip.next.clone();
	for p in &placed {
		if let Some(root) = app.stage.pane_root(p.pane) {
			write_style(app, root, p);
			rest(app, root, p);
		}
	}
	app.pip.laid = placed;
	app.pip.next.clear();
}

// ------------------------------------------------------------ keyboard

/// ⌃⌘P: pops the focused split pane out, or docks the focused `PiP` back.
///
/// A pane pops out over the block taking its place, in the corner nearest it. A
/// `PiP` docks where it came from when that split is still there, else beside
/// its owner. The glimpse floats over its owner. A tab of one block has
/// nothing to float over: a toast says so.
pub fn toggle(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	if app.session.is_glimpse(id) {
		super::glimpse::keep(app, super::file::Where::Pip);
		return;
	}
	if app.session.is_pip(id) {
		dock_focused(app, None);
		return;
	}
	if !app.session.can_float(id) {
		stencil_kit::toast(
			&mut app.ui,
			"Picture in picture needs a second block",
			"Split first (⌘D), then ⌃⌘P floats a block over the other",
		);
		return;
	}
	app.session.float(id, None, None);
	tracing::debug!(id, "picture in picture floated");
	app.render();
}

/// Docks the focused `PiP` (`dir`: beside its owner that way; `None`: back
/// where it came from, else on the side its corner faces), taking about its
/// own size of the owner.
pub fn dock_focused(app: &mut Tern, dir: Option<Dir>) {
	let Some(id) = app.session.focus_id().filter(|&id| app.session.is_pip(id)) else {
		return;
	};
	let share = app.pip.laid.iter().find(|p| p.pane == id).map(|p| {
		let horizontal = dir.is_none_or(|d| matches!(d, Dir::Left | Dir::Right));
		if horizontal {
			p.bx.w / p.frame.px.w.max(1.0)
		} else {
			p.bx.h / p.frame.px.h.max(1.0)
		}
	});
	app.pip.expanded = None;
	if app.session.dock_pip(id, None, dir, share) {
		tracing::debug!(id, "picture in picture docked");
		app.render();
	}
}

/// ⇧⌘↵ on a focused `PiP`: fills its frame, or back.
pub fn toggle_expand(app: &mut Tern) {
	let Some(id) = app.session.focus_id().filter(|&id| app.session.is_pip(id)) else {
		return;
	};
	app.pip.expanded = if app.pip.expanded == Some(id) {
		None
	} else {
		Some(id)
	};
	tracing::debug!(id, expanded = app.pip.expanded.is_some(), "picture in picture resized");
	app.render();
}

/// ⌃⌘←↑→↓ on a focused `PiP`: grows or shrinks it by [`KEY_STEP`] away from
/// its anchored corner.
pub fn key_resize(app: &mut Tern, dir: Dir) {
	let Some(id) = app.session.focus_id().filter(|&id| app.session.is_pip(id)) else {
		return;
	};
	let Some(p) = app.pip.laid.iter().find(|p| p.pane == id).cloned() else {
		return;
	};
	let right = p.corner.right();
	let bottom = p.corner.bottom();
	let (mut w, mut h) = (p.bx.w, p.bx.h);
	match dir {
		Dir::Left => w += if right { KEY_STEP } else { -KEY_STEP },
		Dir::Right => w += if right { -KEY_STEP } else { KEY_STEP },
		Dir::Up => h += if bottom { KEY_STEP } else { -KEY_STEP },
		Dir::Down => h += if bottom { -KEY_STEP } else { KEY_STEP },
	}
	let aspect = aspect(app, id, p.mode);
	// A kept aspect follows the axis that changed.
	if let Some(a) = aspect.filter(|_| matches!(dir, Dir::Up | Dir::Down)) {
		w = a.width(h);
	}
	let (w, h) = clamp_size((w, h), &p.frame, p.mode, aspect);
	app.pip.expanded = None;
	app.session.resize_pip(id, (w, h), p.mode != Mode::Glance);
	app.render();
}

/// Where tab `tab`'s shown `PiPs` sit on a stage of `stage` px, as fractions
/// (tab peek's thumbnails): each owner's corner columns, as the stage lays
/// them out without decks.
pub fn thumbs(tab: &crate::session::Tab, stage: [f32; 2]) -> Vec<(u64, Rect)> {
	let [sw, sh] = stage;
	if sw <= 0.0 || sh <= 0.0 {
		return Vec::new();
	}
	let l = Looks { inset: 12.0, head: 0.0, tilt: (TILT_Y, TILT_X), lean: LEAN, r: 12.0 };
	let mut out = Vec::new();
	for (owner, o) in laid_rects(tab) {
		let f = framing(o, stage, l, false);
		for corner in Corner::ALL {
			let mut off = 0.0;
			for pane in crate::layout::stack(&tab.pips, owner, corner) {
				let Some(p) = tab.pip(pane) else {
					continue;
				};
				let sz = clamp_size(p.size, &f, Mode::Glance, None);
				if off + sz.1 > f.px.h - 2.0 * l.inset {
					break;
				}
				let b = corner_box(&f, corner, sz, off, l.inset);
				off += sz.1 + GAP;
				out.push((pane, Rect { x: b.x / sw, y: b.y / sh, w: b.w / sw, h: b.h / sh }));
			}
		}
	}
	out
}

/// `PiP` `id`'s box as fractions of the stage, while it shows (overlays that
/// sit on a block's corner, like the find bar, follow it).
pub fn rect_of(app: &Tern, id: u64) -> Option<Rect> {
	let p = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id && p.deck != Deck::Hidden)?;
	let [sw, sh] = app.pip.stage;
	(sw > 0.0 && sh > 0.0).then(|| Rect {
		x: p.bx.x / sw,
		y: p.bx.y / sh,
		w: p.bx.w / sw,
		h: p.bx.h / sh,
	})
}

/// A plugin's glance size for `PiP` `pane` (`cx.layout:float`'s `size`) in
/// outer CSS px.
///
/// Each axis up to 1 is that share of its owner's frame, above 1 about that
/// many terminal cells (columns wide; rows tall under the head strip). The
/// layout still clamps it ([`clamp_size`]). `Err` says why not:
/// it does not float, the window has not laid out yet (a share), or no
/// terminal has measured its cell yet (cells).
#[cfg(not(target_arch = "wasm32"))]
pub fn requested_size(app: &Tern, pane: u64, want: (f32, f32)) -> Result<(f32, f32), &'static str> {
	let tab = app
		.session
		.tab_of(pane)
		.map(|at| &app.session.tabs[at])
		.ok_or("size not applied: block is not floating")?;
	let owner = tab
		.pip(pane)
		.ok_or("size not applied: block is not floating")?
		.owner;
	let gfx::Size { w: sw, h: sh } = app.ui.box_size(app.stage.root());
	let frame = (sw > 0.0 && sh > 0.0).then(|| {
		let rects = laid_rects(tab);
		let o = rects
			.iter()
			.find(|(id, _)| *id == owner)
			.map_or(Rect::FULL, |&(_, r)| r);
		let f = framing(o, [sw, sh], looks(app), heads(app, rects.len() > 1));
		(f.px.w, f.px.h)
	});
	let strip = STRIP * super::zoom::factor(app);
	sized(want, frame, super::stage::cell(app), strip)
}

/// [`requested_size`] against an owner frame of `frame` px and a terminal
/// cell of `cell` px, under a head strip `strip` px tall.
#[cfg(not(target_arch = "wasm32"))]
fn sized(
	(w, h): (f32, f32),
	frame: Option<(f32, f32)>,
	cell: Option<(f32, f32)>,
	strip: f32,
) -> Result<(f32, f32), &'static str> {
	let axis = |v: f32, span: Option<f32>, unit: Option<f32>, pad: f32| {
		if v <= 1.0 {
			span
				.map(|f| (v * f).round())
				.ok_or("size not applied: the window has not laid out yet")
		} else {
			unit
				.map(|c| v.mul_add(c, pad).round())
				.ok_or("size not applied: no terminal has measured its cell yet")
		}
	};
	Ok((
		axis(w, frame.map(|f| f.0), cell.map(|c| c.0), 0.0)?,
		axis(h, frame.map(|f| f.1), cell.map(|c| c.1), strip)?,
	))
}

/// Whether the focused block floats (keys that act on `PiPs` apply).
pub fn focused(app: &Tern) -> bool {
	app.session
		.focus_id()
		.is_some_and(|id| app.session.is_pip(id))
}

/// ⌃⌥⌘P: hides every `PiP` of the tab against its side, and the agents'
/// pages shown from other tabs ([`guests`]), or brings them all back.
pub fn stash_all(app: &mut Tern) {
	let hide = !(app.session.pips_hidden() || app.pip.guests_hidden);
	app.session.stash_all(hide);
	app.pip.guests_hidden = hide;
	app.render();
}

/// ⌥⇧⌘B: a blank browser block born floating over the focused block
/// (bottom right), focused with its address field ready.
pub fn new_browser(app: &mut Tern, url: &str) {
	let _span = tracing::debug_span!("pip_browser_open").entered();
	super::browser::navigating(0, url);
	if app.session.new_browser_pip(url).is_none() {
		stencil_kit::toast(&mut app.ui, "No block to float over", "Open a tab first (⌘T)");
		return;
	}
	tracing::debug!("browser picture in picture opened");
	app.render();
	if url.is_empty() {
		super::browser::focus_field(app);
	}
}

/// Moves the focused `PiP` to `corner` of its owner.
pub fn to_corner(app: &mut Tern, corner: Corner) {
	let Some(p) = app
		.session
		.focused()
		.and_then(|p| app.session.pip(p.id))
		.cloned()
	else {
		return;
	};
	if app.session.place_pip(p.pane, p.owner, corner) {
		app.render();
	}
}

/// Leaves this window's per-PiP state consistent after a render: expand
/// ends with focus, a fan with its deck.
fn tidy(app: &mut Tern) {
	if app
		.pip
		.expanded
		.is_some_and(|id| app.session.focus_id() != Some(id))
	{
		app.pip.expanded = None;
	}
}

/// Per frame: folds a fanned deck back once the pointer left it, ends the
/// typing dodge, and re-lays `PiPs` when the stage changed size.
///
/// Their sizes and decks depend on it; positions follow in CSS. True while a
/// dwell or fold is pending.
pub fn tick(app: &mut Tern) -> bool {
	let _span = tracing::trace_span!("pip_tick").entered();
	tidy(app);
	let leaning = step_leans(app);
	if let Some((owner, corner, left)) = app.pip.fan {
		let over = app.pip.hover.is_some_and(|h| {
			app.pip
				.laid
				.iter()
				.any(|p| p.pane == h && p.owner == owner && p.corner == corner)
		});
		match (over, left) {
			(true, Some(_)) => app.pip.fan = Some((owner, corner, None)),
			(false, None) => app.pip.fan = Some((owner, corner, Some(app.ui.now))),
			(false, Some(t)) if app.ui.now - t >= FAN_LINGER_MS => {
				app.pip.fan = None;
				app.render();
			},
			_ => {},
		}
		return true;
	}
	leaning
}

/// Re-fits floating cards when the stage's committed size changes.
pub fn fit(app: &mut Tern) {
	let floating = !app.pip.laid.is_empty() || app.session.tab().is_some_and(|t| !t.pips.is_empty());
	if floating && app.pip.drag.is_none() {
		let size = app.ui.box_size(app.stage.root());
		if [size.w, size.h] != app.pip.stage {
			app.render();
		}
	}
}

// ------------------------------------------------------------ menu

/// `PiP` `id`'s menu: focus, return to split, dock, corners, owner, the
/// block's own items, close; opened from toggle control `invoker` when
/// one opened it (its grip).
pub fn pip_menu(app: &mut Tern, id: u64, invoker: Option<NodeId>, x: f32, y: f32) {
	let Some(p) = app.session.pip(id).cloned() else {
		return;
	};
	let item = |label: &str, icon: Icon, keys: String, f: Box<dyn Fn(&mut Tern)>| {
		MenuItem::new(label)
			.lead(icon)
			.sub(menus::glyphs(&keys))
			.on_click(move |app: &mut Tern| f(app))
	};
	let mut items = vec![
		item(
			"Focus",
			Icon::Expand,
			Command::NextPane.shortcut(),
			Box::new(move |app| {
				app.session.focus(id);
				app.render();
			}),
		),
		item(
			"Return to split",
			Icon::PipExit,
			Command::Pip.shortcut(),
			Box::new(move |app| {
				app.session.focus(id);
				dock_focused(app, None);
			}),
		),
		MenuItem::separator(),
	];
	for dir in [Dir::Left, Dir::Right, Dir::Up, Dir::Down] {
		let command = Command::PipDock(dir);
		items.push(item(
			command.label(),
			command.icon(),
			String::new(),
			Box::new(move |app| {
				app.session.focus(id);
				dock_focused(app, Some(dir));
			}),
		));
	}
	items.push(MenuItem::separator());
	for corner in Corner::ALL.into_iter().filter(|&c| c != p.corner) {
		let command = Command::PipCorner(corner);
		items.push(item(
			command.label(),
			command.icon(),
			String::new(),
			Box::new(move |app| {
				app.session.focus(id);
				to_corner(app, corner);
			}),
		));
	}
	items.push(item(
		Command::PipOver.label(),
		Command::PipOver.icon(),
		String::new(),
		Box::new(move |app| {
			app.session.focus(id);
			super::picker::open_pip_over(app);
		}),
	));
	items.push(MenuItem::separator());
	let program = app.session.pane(id).is_some_and(|p| p.body.is_program());
	if program {
		for command in
			[Command::Copy, Command::Paste, Command::Find, Command::Clear, Command::Restart]
		{
			items.push(item(
				command.label(),
				command.icon(),
				command.shortcut(),
				Box::new(move |app| {
					app.session.focus(id);
					command.run(app);
				}),
			));
		}
		items.push(MenuItem::separator());
	}
	items.push(item(
		"Close block",
		Icon::X,
		Command::ClosePane.shortcut(),
		Box::new(move |app| {
			super::guard::close(app, super::guard::Target::Pane(id));
		}),
	));
	match invoker {
		Some(invoker) => {
			menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			menus::open_at(app, x, y, items);
		},
	}
}

// ------------------------------------------------------------ state

/// The `state` JSON of the active tab's `PiPs`.
#[cfg(not(target_arch = "wasm32"))]
pub fn state(app: &Tern) -> serde_json::Value {
	let Some(tab) = app.session.tab() else {
		return serde_json::Value::Array(Vec::new());
	};
	tab.pips
		.iter()
		.map(|pip| {
			let laid = app.pip.laid.iter().find(|p| p.pane == pip.pane);
			let tab_box = app.pip.tabs_laid.iter().find(|t| t.pane == pip.pane);
			let focus_size = pip.focused_size();
			serde_json::json!({
				"id": pip.pane,
				"owner": pip.owner,
				"corner": pip.corner.code(),
				"slot": laid.map(|p| p.slot),
				"rect": laid.map(|p| [p.bx.x, p.bx.y, p.bx.w, p.bx.h]),
				"mode": laid.map_or("hidden", |p| p.mode.name()),
				"deck": laid.map(|p| match p.deck {
					Deck::Whole => serde_json::json!("whole"),
					Deck::Peek(n) => serde_json::json!(format!("peek{n}")),
					Deck::Hidden => serde_json::json!("hidden"),
				}),
				"tilt": laid.map(|p| { let (y, x) = rest_tilt(p); [y, x] }),
				"stage_frame": laid.map(|p| p.frame.stage),
				"stashed": pip.stashed.map(|s| if s == Side::Left { "left" } else { "right" }),
				"crowded": app.pip.crowded.contains(&pip.pane),
				"tab": tab_box.map(|t| [t.bx.x, t.bx.y, t.bx.w, t.bx.h]),
				"size": [pip.size.0, pip.size.1],
				"focus_size": [focus_size.0, focus_size.1],
				"flying": app.pip.flights.iter().any(|f| f.pane == pip.pane && app.ui.now < f.t0 + f.ms),
			})
		})
		.collect()
}

// ------------------------------------------------------------ scripts

/// A `pip` world command (scenarios and automation). A command that takes
/// an optional [`Nth`] acts on that `PiP`; without one, on the focused
/// `PiP`, else the newest.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Pops the focused split pane out into a `PiP`, at the corner when one
	/// is given.
	#[op("pip float [{corner}]")]
	Float(Option<Corner>),
	/// Opens a browser `PiP` over the focused block, at the corner and on
	/// the address when given.
	#[op("pip new [{corner}] {address...}")]
	New(Option<Corner>, String),
	/// Moves a `PiP` to a corner of its owner.
	#[op("pip corner [{nth}] {corner}")]
	Corner(Option<Nth>, Corner),
	/// Flings a `PiP` from rest at a velocity (px/s).
	///
	/// It lifts as a press on its center would, then lets go at once.
	#[op("pip fling [{nth}] {vx} {vy}")]
	Fling(Option<Nth>, i32, i32),
	/// Lifts a `PiP` and drags it by an offset (px), still held.
	///
	/// The pointer moves in `steps` even steps (8 by default) a frame apart,
	/// so `pip release` has samples to read a velocity off.
	#[op("pip drag [{nth}] {dx} {dy} [steps {steps}]")]
	Drag(Option<Nth>, i32, i32, Option<NonZero<u32>>),
	/// Lets the held `PiP` go at the velocity its drag's samples say.
	#[op("pip release")]
	Release,
	/// Lets the held `PiP` go at a velocity (px/s).
	#[op("pip release {vx} {vy}")]
	ReleaseAt(i32, i32),
	/// Focuses a `PiP`, as a double-click on it does.
	#[op("pip focus [{nth}]")]
	Focus(Option<Nth>),
	/// Docks the focused `PiP` (else the newest) into the split tree, beside
	/// its owner in the direction when one is given.
	///
	/// Without one it goes back where it came from, else on the side its
	/// corner faces.
	#[op("pip dock [{dir}]")]
	Dock(Option<Dir>),
	/// Stashes a `PiP` against a side of its frame.
	#[op("pip stash [{nth}] {side}")]
	Stash(Option<Nth>, Side),
	/// Brings a stashed `PiP` back to its corner.
	#[op("pip unstash [{nth}]")]
	Unstash(Option<Nth>),
	/// Stashes every `PiP` of the active tab against its side, or brings
	/// them all back.
	#[op("pip stash-all")]
	StashAll,
	/// Toggles the focused `PiP` filling its frame.
	#[op("pip expand")]
	Expand,
	/// Resizes a `PiP` (px).
	#[op("pip resize [{nth}] {w} {h}")]
	Resize(Option<Nth>, u32, u32),
	/// Fans out the deck a `PiP` is in, as a click on the deck does.
	#[op("pip fan [{nth}]")]
	Fan(Option<Nth>),
	/// Shows a `PiP` see-through, as holding ⌥ over it does.
	#[op("pip see [{nth}]")]
	See(Option<Nth>),
	/// Opens a `PiP`'s context menu.
	#[op("pip menu [{nth}]")]
	Menu(Option<Nth>),
}

/// A `PiP` named by its 1-based place in the active tab's list: `#1` is the
/// oldest. Scripts quote it (`pip resize "#1" 300 180`), since a bare `#`
/// starts a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nth(pub NonZero<usize>);

impl FromStr for Nth {
	type Err = String;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		s.strip_prefix('#')
			.and_then(|n| n.parse().ok())
			.map(Self)
			.ok_or_else(|| String::from("a picture in picture is #1, #2, …"))
	}
}

impl std::fmt::Display for Nth {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "#{}", self.0)
	}
}

impl Arg for Nth {}

/// Settle time after a `pip` command (ms): the landing spring and a bit.
#[cfg(not(target_arch = "wasm32"))]
const SCRIPT_MS: f64 = 650.0;

impl Script {
	/// The `PiP` a command names: `#n` in the active tab's list, else the
	/// focused `PiP`, else the newest.
	#[cfg(not(target_arch = "wasm32"))]
	fn pick(app: &Tern, nth: Option<Nth>) -> Option<u64> {
		let tab = app.session.tab()?;
		match nth {
			Some(Nth(n)) => tab.pips.get(n.get() - 1).map(|p| p.pane),
			None => tab
				.pip(tab.focus)
				.or_else(|| tab.pips.iter().max_by_key(|p| p.raised))
				.map(|p| p.pane),
		}
	}

	/// Runs it.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(
		&self,
		app: &mut Tern,
	) -> Result<stencil_harness::Settle<Tern>, stencil_harness::CommandError> {
		use stencil_harness::{CommandError, Settle};
		let missing = || CommandError::Failed(String::from("no picture in picture to act on"));
		app.render();
		match self {
			Self::Float(corner) => {
				let id = app.session.focus_id().ok_or_else(missing)?;
				if !app.session.float(id, None, *corner) {
					return Err(CommandError::Failed(String::from(
						"the focused block cannot float (it needs a second block)",
					)));
				}
				app.render();
			},
			Self::New(corner, url) => {
				let url = super::browser::POLICY.target(url).unwrap_or_default();
				let id = app.session.new_browser_pip(&url).ok_or_else(missing)?;
				if let Some(c) = corner
					&& let Some(owner) = app.session.pip(id).map(|p| p.owner)
				{
					app.session.place_pip(id, owner, *c);
					app.session.focus(id);
				}
				app.render();
			},
			Self::Corner(nth, corner) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let owner = app.session.pip(id).map(|p| p.owner).ok_or_else(missing)?;
				app.session.place_pip(id, owner, *corner);
				app.render();
			},
			Self::Fling(nth, vx, vy) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				grab(app, id)?;
				let (vx, vy) = (f64::from(*vx), f64::from(*vy));
				let d = app.pip.drag.take().ok_or_else(missing)?;
				let at = d.base;
				let local = (at.x + at.w / 2.0, at.y + at.h / 2.0);
				let target = decide(app, &d, at, (vx, vy), local);
				app.ui.remove_class(d.root, "pip-dragging");
				app.ui.toggle_class(app.pip.guides, "on", false);
				commit(app, id, target, at, (vx, vy));
			},
			Self::Drag(nth, dx, dy, steps) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				grab(app, id)?;
				let (sx, sy) = app.pip.drag.as_ref().map(|d| d.start).ok_or_else(missing)?;
				let step_ms = 1000.0 / HZ;
				let steps = steps.map_or(8, NonZero::get);
				for i in 1..=steps {
					#[expect(clippy::cast_precision_loss, reason = "few steps")]
					let f = i as f32 / steps as f32;
					#[expect(clippy::cast_precision_loss, reason = "px")]
					let (x, y) = (sx + *dx as f32 * f, sy + *dy as f32 * f);
					let t = app.ui.now + f64::from(i) * step_ms;
					if let Some(d) = app.pip.drag.as_mut() {
						d.tracker.add(t, f64::from(x), f64::from(y));
					}
					follow(app, x, y, false);
				}
				return Ok(Settle::After(50.0));
			},
			Self::Release | Self::ReleaseAt(..) => {
				let d = app.pip.drag.take().ok_or_else(|| {
					CommandError::Failed(String::from("no picture in picture is held"))
				})?;
				let id = d.pane;
				let v = match *self {
					Self::ReleaseAt(x, y) => (f64::from(x), f64::from(y)),
					_ => d.tracker.velocity(app.ui.now),
				};
				#[expect(clippy::cast_possible_truncation, reason = "CSS px")]
				let at = gfx::Rect::new(
					d.base.x + d.offset.0 as f32,
					d.base.y + d.offset.1 as f32,
					d.base.w,
					d.base.h,
				);
				let local = (at.x + at.w / 2.0, at.y + at.h / 2.0);
				let target = decide(app, &d, at, v, local);
				app.ui.remove_class(d.root, "pip-dragging");
				app.ui.remove_class(d.root, "pip-armed");
				app.ui.toggle_class(app.pip.guides, "on", false);
				super::panedrag::show_zone(app, None);
				commit(app, id, target, at, v);
			},
			Self::Focus(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.session.focus(id);
				app.render();
			},
			Self::Dock(dir) => {
				if !focused(app) {
					let id = Self::pick(app, None).ok_or_else(missing)?;
					app.session.focus(id);
				}
				dock_focused(app, *dir);
			},
			Self::Stash(nth, side) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.session.stash_pip(id, Some(*side));
				app.render();
			},
			Self::Unstash(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				unstash(app, id);
			},
			Self::StashAll => stash_all(app),
			Self::Expand => toggle_expand(app),
			Self::Resize(nth, w, h) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let focused = mode_of(app, id) != Mode::Glance;
				#[expect(clippy::cast_precision_loss, reason = "px")]
				app.session.resize_pip(id, (*w as f32, *h as f32), focused);
				app.render();
			},
			Self::Fan(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let p = app.session.pip(id).cloned().ok_or_else(missing)?;
				// As a click on the deck: the pointer is over it, so it stays
				// fanned.
				hover(app, Some(id));
				fan(app, p.owner, p.corner);
			},
			Self::See(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				app.pip.hover = Some(id);
				option(app, true);
			},
			Self::Menu(nth) => {
				let id = Self::pick(app, *nth).ok_or_else(missing)?;
				let r = app
					.stage
					.pane_root(id)
					.map(|n| app.ui.rect(n))
					.ok_or_else(missing)?;
				pip_menu(app, id, None, r.x + r.w / 2.0, r.y + 12.0);
			},
		}
		Ok(Settle::After(SCRIPT_MS))
	}
}

/// Lifts `PiP` `id` as a press on its center would (scripts).
#[cfg(not(target_arch = "wasm32"))]
fn grab(app: &mut Tern, id: u64) -> Result<(), stencil_harness::CommandError> {
	let fail = || {
		stencil_harness::CommandError::Failed(String::from("that picture in picture is not shown"))
	};
	let root = app.stage.pane_root(id).ok_or_else(fail)?;
	let base = app
		.pip
		.laid
		.iter()
		.find(|p| p.pane == id)
		.map(|p| p.bx)
		.ok_or_else(fail)?;
	let caught = catch(app, id);
	let grabbed = caught.map_or_default(|(x, _)| (x[0], x[1]));
	let o = app.ui.rect(app.stage.root());
	let start = (o.x + base.x + base.w / 2.0, o.y + base.y + base.h / 2.0);
	let mut tracker = VelocityTracker::default();
	tracker.add(app.ui.now, f64::from(start.0), f64::from(start.1));
	app.pip.drag = Some(Drag {
		pane: id,
		root,
		start,
		origin: (o.x, o.y),
		base,
		grabbed,
		offset: grabbed,
		lifted: true,
		tracker,
		under: None,
		band: None,
		armed: None,
		mode: mode_of(app, id),
		tilt: (0.0, 0.0),
		transform: Vec::new(),
	});
	app.ui.add_class(root, "pip-lift");
	lifted(app, root);
	Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
	use super::*;
	use crate::plugins::Event;

	#[test]
	fn a_plugin_size_is_a_share_of_the_frame_or_terminal_cells() {
		let (frame, cell) = (Some((1000.0, 600.0)), Some((8.0, 16.0)));
		assert_eq!(sized((0.5, 0.25), frame, cell, 24.0), Ok((500.0, 150.0)));
		// Cells are columns wide and rows tall under the strip; axes mix.
		assert_eq!(sized((80.0, 0.5), frame, cell, 24.0), Ok((640.0, 300.0)));
		assert_eq!(sized((0.5, 10.0), frame, cell, 24.0), Ok((500.0, 184.0)));
		// 1 is the whole frame, not one cell.
		assert_eq!(sized((1.0, 1.0), frame, cell, 24.0), Ok((1000.0, 600.0)));
		assert_eq!(sized((0.5, 0.5), frame, None, 24.0), Ok((500.0, 300.0)), "shares need no cell");
		assert!(sized((0.5, 0.5), None, cell, 24.0).is_err(), "no layout yet");
		assert!(sized((80.0, 24.0), frame, None, 24.0).is_err(), "no measured cell");
	}

	/// A dragged float let go tells the plugins where it snapped; a keyboard
	/// move is no drag.
	#[test]
	fn letting_a_dragged_float_go_tells_plugins_its_corner() {
		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let session = crate::session::Session::new(settings, std::env::temp_dir(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		Command::SplitRight.run(&mut app);
		app.render();
		let leaves = app.session.tab().expect("a tab").root.leaves();
		let [left, right] = leaves[..] else {
			panic!("two leaves: {leaves:?}");
		};
		assert!(app.session.float(right, None, Some(Corner::BottomLeft)));
		app.render();
		app.ui.update(1000.0);
		let tab = app.session.tab().expect("a tab").id;
		let moved = |app: &mut Tern| -> Vec<Event> {
			app.session
				.plugin
				.events
				.drain(..)
				.filter(|e| matches!(e, Event::FloatMoved { .. }))
				.collect()
		};
		moved(&mut app);

		// Let go at rest: it snaps back into its own corner.
		assert!(Script::Fling(None, 0, 0).run(&mut app).is_ok(), "thrown");
		assert_eq!(moved(&mut app), [Event::FloatMoved {
			pane: right,
			tab,
			over: left,
			corner: Some(Corner::BottomLeft),
			stashed: None,
			docked: None,
		}]);

		assert!(Script::Corner(None, Corner::TopRight).run(&mut app).is_ok(), "moved");
		assert_eq!(app.session.pip(right).map(|p| p.corner), Some(Corner::TopRight));
		assert!(moved(&mut app).is_empty(), "a keyboard move is no drag");
	}
}
