//! The resting pile: the parked panes' cards on the stage's bottom edge.
//!
//! A half-disc pocket (`.pk-pocket`, shown while the pointer is on the pile
//! or a pane is dragged) sits on the edge, and the cards fan out of it from
//! a pivot below the edge ([`fan`]), so only their tops show: each card's
//! index (its program's Deck tile, or a card-form title's icon and code) and
//! its state dot, the suit. Stack 1 fans to the left, stack 2 (needs you) to
//! the right, apart and standing taller ([`LIFT`]); its dots are the pile's
//! only color.
//! A card arrives from below; one that comes to need you hops across to the
//! end of stack 2 (its face is taken again). The pointer on a card lifts it
//! upright out of the fan and turns it over to its back, its index over its
//! full title ([`super::turn`]), which an upright card draws sharp; a click
//! deals it.
//!
//! **Size.** Drawn at its own size on stages up to [`BASE`], the pile
//! grows with a larger stage ([`zoom`], inline `zoom`) up to [`MAX_ZOOM`].
//!
//! **Out of the caret's way.** The pile rests at the bottom right. When the
//! focused grid's caret comes within [`FLEE`] px of the pocket, the pile
//! wraps to the other corner the way it was going, as Mario Bros wraps the
//! screen: out through the near edge, in through the far one ([`wrap`]);
//! the caret coming after it sends it back. It sinks to a sliver, its tops
//! and dots, while the user types (until the pointer moves) and while the
//! caret's row runs through the band its cards would cover, so it never
//! hides the line being typed; the pointer over it raises it, so the mouse
//! reaches it any time.
//!
//! **Drag.** A card pressed and moved past the pane drag's threshold leaves
//! as a dragged pane does ([`panedrag`]): it lands on a pane, a tab or a
//! session the same way, and its slot in the fan dims (`.lifted`) until the
//! drag ends.
//!
//! **Drop.** While a pane is dragged (`html.tn-dragging`) the pocket shows,
//! even with nothing parked; a drag over it opens it wide and dropping
//! parks the pane. A card dragged out of the pile is refused there.

use stencil_ui::{
	DropOp, Event, EventKind, NodeId, PointerButton, TimerId, Ui,
	css::{Property as P, TransformFn},
	gfx, ui,
};

use super::{
	Look, Parts, Tern,
	face::want,
	fill, mount_parts, paint,
	turn::{self, Turn},
};
use crate::view::panedrag;

/// Turn between neighboring cards (degrees).
const STEP: f32 = 13.0;
/// The widest the fan opens (degrees).
const MAX_SPAN: f32 = 64.0;
/// Extra turn between the two stacks, in steps.
const GROUP_GAP: f32 = 0.9;
/// How much taller stack 2's cards stand (px).
const LIFT: f32 = 8.0;
/// The pile's inset from the stage's side edges (px, `park.css`).
const MARGIN: f32 = 10.0;
/// The pile's width (px, `park.css`).
const WIDTH: f32 = 260.0;
/// The pocket's radius (px, `park.css`).
const POCKET: f32 = 100.0;
/// How near the caret may come to the pocket before the pile wraps (px).
const FLEE: f32 = 28.0;
/// How far up from the stage's bottom the risen cards reach (px,
/// `park.css`): a caret row there sinks the pile under the text.
const BAND: f32 = 64.0;
/// The way out through the near edge (ms, `pkOut*`).
const EXIT_MS: f64 = 180.0;
/// The way in through the far edge (ms, `pkIn*`).
const ENTER_MS: f64 = 360.0;
/// A new card rising into the pile (ms, `pkArrive`).
const ARRIVE_MS: f64 = 420.0;
/// A card hopping over to stack 2 (ms, `pkHop`).
const HOP_MS: f64 = 600.0;
/// The largest stage (px) the pile is drawn at its own size on.
const BASE: [f32; 2] = [1280.0, 800.0];
/// The most a large stage scales the pile up.
const MAX_ZOOM: f32 = 2.0;

/// A bottom corner of the stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
	/// Bottom right, where the pile starts.
	#[default]
	Right,
	/// Bottom left.
	Left,
}

impl Side {
	/// The other corner.
	const fn other(self) -> Self {
		match self {
			Self::Right => Self::Left,
			Self::Left => Self::Right,
		}
	}

	/// Its name in `state`.
	const fn name(self) -> &'static str {
		match self {
			Self::Right => "right",
			Self::Left => "left",
		}
	}
}

/// A card in the pile.
struct Card {
	/// The pane.
	pane:    u64,
	/// `.pk-card`, turned about the pivot.
	node:    NodeId,
	/// Its parts.
	parts:   Parts,
	/// What it shows.
	look:    Option<Look>,
	/// It stands in stack 2.
	calling: bool,
	/// Its place in the fan (degrees).
	angle:   f32,
	/// Its turn: the card under the pointer turns over.
	turn:    Turn,
}

/// The pile's mounted views and state.
#[derive(Default)]
pub struct Pile {
	/// `.pk-pile`.
	root:     NodeId,
	/// `.pk-fan`, the cards' pivot.
	fan:      NodeId,
	/// The cards, in deck order.
	cards:    Vec<Card>,
	/// The corner it rests in (or is on its way to).
	side:     Side,
	/// The wrap's timers.
	timers:   Vec<TimerId>,
	/// The user types (the pointer moving ends it).
	typing:   bool,
	/// The caret's row runs through the risen cards' band.
	low:      bool,
	/// Panes just parked: their cards rise in.
	arriving: Vec<u64>,
	/// The zoom it wears ([`zoom`]; 0 before the first [`fit`]).
	zoom:     f32,
}

/// Mounts the pile into the stage, its drop target and the pointer
/// listener that raises it.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<div class="pk-pile at-r" role="group" aria-label="Parked panes">
			<div class="pk-pocket" aria-hidden="true"/>
			<div ref=fan class="pk-fan"/>
			<span class="pk-drop-l" aria-hidden="true">"Park"</span>
		</div>
	);
	let root = r.root;
	for kind in [EventKind::DragEnter, EventKind::DragOver] {
		ui.on(root, kind, over);
	}
	ui.on(root, EventKind::DragLeave, |app: &mut Tern, _: &mut Event| {
		let root = app.park.pile.root;
		app.ui.remove_class(root, "drop");
	});
	ui.on(root, EventKind::Drop, dropped);
	let body = ui.body();
	ui.on(body, EventKind::PointerMove, |app: &mut Tern, _: &mut Event| sink(app, false));
	app.park.pile.root = root;
	app.park.pile.fan = r.fan;
}

/// Turns of `quiet` cards of stack 1 then `calling` of stack 2 (degrees),
/// centered on upright.
fn fan(quiet: usize, calling: usize) -> Vec<f32> {
	let n = quiet + calling;
	if n == 0 {
		return Vec::new();
	}
	let gap = if quiet > 0 && calling > 0 {
		GROUP_GAP
	} else {
		0.0
	};
	#[expect(clippy::cast_precision_loss, reason = "a handful of cards")]
	let steps = (n - 1) as f32 + gap;
	let step = if steps > 0.0 {
		STEP.min(MAX_SPAN / steps)
	} else {
		0.0
	};
	let mut turn = -step * steps / 2.0;
	let mut out = Vec::with_capacity(n);
	for i in 0..n {
		out.push(turn);
		turn += step;
		if i + 1 == quiet {
			turn += step * gap;
		}
	}
	out
}

/// Syncs the cards with the current session's deck: new ones rise in, gone
/// ones go, each turns to its place; a card that came to need you hops to
/// stack 2, and a card whose state changed has its face taken again.
pub fn sync(app: &mut Tern) {
	let park = app.session.park();
	let quiet = park.quiet.len();
	let order: Vec<(u64, bool)> = park
		.quiet
		.iter()
		.map(|&p| (p, false))
		.chain(park.calling.iter().map(|&p| (p, true)))
		.collect();
	let calling = order.len() - quiet;
	let root = app.park.pile.root;
	app.ui.toggle_class(root, "has", !order.is_empty());
	let old = std::mem::take(&mut app.park.pile.cards);
	let (mut kept, gone): (Vec<Card>, Vec<Card>) = old
		.into_iter()
		.partition(|c| order.iter().any(|&(p, _)| p == c.pane));
	for card in gone {
		app.ui.remove(card.node);
	}
	let turns = fan(quiet, calling);
	let n = order.len();
	let mut cards = Vec::with_capacity(n);
	for (i, (&(pane, calling), &angle)) in order.iter().zip(&turns).enumerate() {
		let mut card = match kept.iter().position(|c| c.pane == pane) {
			Some(at) => kept.swap_remove(at),
			None => mount_card(app, pane, calling),
		};
		let Some(look) = app.session.pane(pane).map(Look::of) else {
			cards.push(card);
			continue;
		};
		let hop = calling && !card.calling;
		card.calling = calling;
		card.angle = angle;
		let ui = &mut app.ui;
		stand(ui, &card);
		ui.style(card.node).set(P::ZIndex, z(i, n, card.turn));
		ui.toggle_class(card.node, "calling", calling);
		if hop {
			hop_card(app, card.node);
		}
		let changed = card.look.as_ref().is_some_and(|b| b.suit != look.suit);
		if card.look.as_ref() != Some(&look) {
			// No tooltip: the card under the pointer turns over to its title.
			let label = format!("{} · {}", look.label, look.status);
			let ui = &mut app.ui;
			ui.set_attr(card.node, "aria-label", label);
			fill(ui, card.parts, &look, card.look.as_ref());
			card.look = Some(look);
		}
		// A card parked before this window opened has no face yet.
		let faceless = app.park.face(pane).is_none() && !app.park.tried.contains(&pane);
		if faceless {
			app.park.tried.push(pane);
		}
		if hop || changed || faceless {
			want(app, pane);
		}
		paint(app, card.parts, pane);
		cards.push(card);
	}
	app.park.pile.cards = cards;
	dodge(app);
}

/// Mounts pane `pane`'s card into the fan; a pane just parked rises in.
fn mount_card(app: &mut Tern, pane: u64, calling: bool) -> Card {
	let fan = app.park.pile.fan;
	let ui = &mut app.ui;
	let node = ui!(ui, fan =>
		<button class="pk-card"
			on:pointerdown={move |app: &mut Tern, ev| panedrag::arm(app, pane, ev)}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Primary {
					ev.stop();
					super::deal(app, pane);
				}
			}}
			on:pointerenter={move |app: &mut Tern, _| hover(app, pane, true)}
			on:pointerleave={move |app: &mut Tern, _| hover(app, pane, false)}/>
	)
	.root;
	let parts = mount_parts(ui, node);
	if let Some(at) = app.park.pile.arriving.iter().position(|&p| p == pane) {
		app.park.pile.arriving.swap_remove(at);
		app.ui.add_class(node, "arrive");
		app.ui.after(ARRIVE_MS, move |app: &mut Tern| {
			if app.ui.contains(node) {
				app.ui.remove_class(node, "arrive");
			}
		});
	}
	Card { pane, node, parts, look: None, calling, angle: 0.0, turn: Turn::default() }
}

/// Stands `card` in its place in the fan, stack 2's taller; turned over
/// under the pointer, it stands upright.
fn stand(ui: &mut Ui<Tern>, card: &Card) {
	let angle = if card.turn.over() { 0.0 } else { card.angle };
	let lift = if card.calling { -LIFT } else { 0.0 };
	ui.style(card.node)
		.set(P::Transform, vec![TransformFn::rotate(angle), TransformFn::translate_y(lift)]);
}

/// Card `i` of `n`'s stacking order: in deck order, the one turned over
/// (under the pointer) on top.
fn z(i: usize, n: usize, turn: Turn) -> i32 {
	let at = if turn.over() { n } else { i };
	i32::try_from(at).unwrap_or(i32::MAX)
}

/// The pointer comes onto (`on`) or leaves pane `pane`'s card: it rises
/// over its neighbors and turns over to its back, or back to its face.
fn hover(app: &mut Tern, pane: u64, on: bool) {
	let (now, jump) = (app.ui.now, app.ui.reduced_motion);
	let Tern { ui, park, .. } = app;
	let n = park.pile.cards.len();
	let Some((i, card)) = park
		.pile
		.cards
		.iter_mut()
		.enumerate()
		.find(|(_, c)| c.pane == pane)
	else {
		return;
	};
	park.turning |= card.turn.set(on, now, jump);
	stand(ui, card);
	ui.style(card.node).set(P::ZIndex, z(i, n, card.turn));
}

/// Draws the pile's cards where their turns have them at `now`; returns
/// whether any still turns.
pub(super) fn show_turns(ui: &mut Ui<Tern>, pile: &Pile, now: f64) -> bool {
	let mut turning = false;
	for card in &pile.cards {
		turning |= turn::show(ui, card.parts.card, card.turn, now);
	}
	turning
}

/// Pane `pane`'s card leaves the fan on a drag (`on`), or comes back to it:
/// its slot dims and it turns back to its face.
pub fn lift(app: &mut Tern, pane: u64, on: bool) {
	let Some(node) = app
		.park
		.pile
		.cards
		.iter()
		.find(|c| c.pane == pane)
		.map(|c| c.node)
	else {
		return;
	};
	app.ui.toggle_class(node, "lifted", on);
	if on {
		hover(app, pane, false);
	}
}

/// Card `node` hops over to stack 2.
fn hop_card(app: &mut Tern, node: NodeId) {
	app.ui.add_class(node, "hop");
	app.ui.after(HOP_MS, move |app: &mut Tern| {
		if app.ui.contains(node) {
			app.ui.remove_class(node, "hop");
		}
	});
}

/// Pane `pane` was just parked: its card rises into the pile.
pub fn arriving(app: &mut Tern, pane: u64) {
	app.park.pile.arriving.push(pane);
}

/// The parts of pane `pane`'s card in the pile.
pub(super) fn parts(app: &Tern, pane: u64) -> Option<Parts> {
	app.park
		.pile
		.cards
		.iter()
		.find(|c| c.pane == pane)
		.map(|c| c.parts)
}

/// The hand is open (`on`): the pile steps aside.
pub(super) fn away(app: &mut Tern, on: bool) {
	let root = app.park.pile.root;
	app.ui.toggle_class(root, "away", on);
}

/// How much a `stage` px stage scales the pile: by the stage's lesser
/// proportion past [`BASE`], up to [`MAX_ZOOM`], in twentieths so a live
/// resize lays it out again only now and then.
fn zoom(stage: [f32; 2]) -> f32 {
	let z = (stage[0] / BASE[0]).min(stage[1] / BASE[1]);
	(z.clamp(1.0, MAX_ZOOM) * 20.0).round() / 20.0
}

/// Post-layout pass: zooms the pile for the stage's size (on an ordinary
/// stage, none).
pub(super) fn fit(app: &mut Tern) {
	let z = zoom(app.ui.box_size(app.stage.root()));
	if app.park.pile.zoom != z {
		app.park.pile.zoom = z;
		let root = app.park.pile.root;
		let mut style = app.ui.style(root);
		if z > 1.0 {
			style.set(P::Zoom, z);
		} else {
			style.clear(P::Zoom);
		}
	}
}

// ------------------------------------------------------------ the caret

/// The user typed into a grid: the pile sinks out of the way, and wraps
/// when the caret came near it.
pub fn typed(app: &mut Tern) {
	sink(app, true);
	dodge(app);
}

/// Sinks the pile while the user types (`on`), or no longer for that.
fn sink(app: &mut Tern, on: bool) {
	if app.park.pile.typing != on {
		app.park.pile.typing = on;
		show_sunk(app);
	}
}

/// Sinks the pile to a sliver (its tops, the dots) while the user types or
/// the caret's row runs where the cards would cover it; a pointer over it
/// raises it (`park.css`).
fn show_sunk(app: &mut Tern) {
	let Pile { root, typing, low, .. } = app.park.pile;
	app.ui.toggle_class(root, "sunk", typing || low);
}

/// The focused grid's caret cell (viewport px), when it shows one.
fn caret(app: &mut Tern) -> Option<gfx::Rect> {
	let id = app.session.focus_id()?;
	let Tern { ui, session, stage, .. } = app;
	let (row, col) = session.pane(id)?.term.as_ref()?.screen().cursor()?;
	stage.grid(id)?.cell_rect(ui, row, col, 1)
}

/// Where the caret sends the pile away from corner `side` of a `stage` box
/// (viewport px): the pocket, at the pile's [`zoom`], and [`FLEE`] px
/// around it.
fn zone(stage: gfx::Rect, side: Side) -> gfx::Rect {
	let z = zoom([stage.w, stage.h]);
	let cx = match side {
		Side::Right => stage.x + stage.w - (MARGIN + WIDTH / 2.0) * z,
		Side::Left => stage.x + (MARGIN + WIDTH / 2.0) * z,
	};
	let r = POCKET * z + FLEE;
	gfx::Rect::new(cx - r, stage.y + stage.h - r, 2.0 * r, r)
}

/// Whether `a` and `b` overlap.
fn meets(a: gfx::Rect, b: gfx::Rect) -> bool {
	a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// Whether a `caret` cell runs through the band the risen cards cover at
/// the bottom of a `stage` box (viewport px), at the pile's [`zoom`].
fn in_band(stage: gfx::Rect, caret: gfx::Rect) -> bool {
	caret.y + caret.h > stage.y + stage.h - BAND * zoom([stage.w, stage.h])
}

/// The caret moved (typing, output): the pile wraps to the other corner
/// when the caret comes near it there and not near the other one, and
/// sinks while the caret's row runs through its band.
pub fn dodge(app: &mut Tern) {
	if app.park.pile.cards.is_empty() || app.park.is_open() {
		return;
	}
	let caret = caret(app);
	let stage = app.ui.rect(app.stage.root());
	let was = app.park.pile.low;
	app.park.pile.low = caret.is_some_and(|c| in_band(stage, c));
	if app.park.pile.low != was {
		show_sunk(app);
	}
	let Some(caret) = caret else {
		return;
	};
	let here = app.park.pile.side;
	if meets(zone(stage, here), caret) && !meets(zone(stage, here.other()), caret) {
		wrap(app, here.other());
	}
}

/// Wraps the pile to corner `to`, on its way: out through the near edge,
/// in through the far one. Reduced motion switches corners at once.
fn wrap(app: &mut Tern, to: Side) {
	if app.park.pile.side == to {
		return;
	}
	stop(app);
	let from = app.park.pile.side;
	app.park.pile.side = to;
	if app.ui.reduced_motion {
		place(app);
		return;
	}
	let (out, into) = match from {
		Side::Right => ("out-r", "in-l"),
		Side::Left => ("out-l", "in-r"),
	};
	let root = app.park.pile.root;
	app.ui.add_class(root, out);
	let timer = app.ui.after(EXIT_MS, move |app: &mut Tern| {
		app.ui.remove_class(root, out);
		place(app);
		app.ui.add_class(root, into);
		let timer = app.ui.after(ENTER_MS, move |app: &mut Tern| {
			app.ui.remove_class(root, into);
		});
		app.park.pile.timers.push(timer);
	});
	app.park.pile.timers.push(timer);
}

/// Ends a wrap under way, the pile in its corner.
fn stop(app: &mut Tern) {
	for timer in std::mem::take(&mut app.park.pile.timers) {
		app.ui.cancel_timer(timer);
	}
	let root = app.park.pile.root;
	for class in ["out-r", "out-l", "in-r", "in-l"] {
		app.ui.remove_class(root, class);
	}
	place(app);
}

/// Shows the pile in its corner.
fn place(app: &mut Tern) {
	let root = app.park.pile.root;
	let left = app.park.pile.side == Side::Left;
	app.ui.toggle_class(root, "at-l", left);
	app.ui.toggle_class(root, "at-r", !left);
}

/// Puts the pile in corner `side` at once (scenarios).
pub fn put(app: &mut Tern, side: Side) {
	app.park.pile.side = side;
	stop(app);
}

// ------------------------------------------------------------ drop

/// A pane dragged over the pile: the pocket opens wide to take it. A card
/// dragged out of it is already parked: refused, it goes back when let go.
fn over(app: &mut Tern, ev: &mut Event) {
	let Some(pane) = panedrag::accepts(app, ev) else {
		return;
	};
	let takes = !app.session.parked(pane);
	ev.set_drop_operation(takes.then_some(DropOp::Move));
	ev.stop();
	panedrag::set_hover(app, None);
	let root = app.park.pile.root;
	app.ui.toggle_class(root, "drop", takes);
}

/// A pane dropped on the pile: parks it.
fn dropped(app: &mut Tern, ev: &mut Event) {
	let root = app.park.pile.root;
	app.ui.remove_class(root, "drop");
	let Some(pane) = panedrag::payload(ev) else {
		return;
	};
	ev.stop();
	panedrag::clear(app);
	super::park(app, pane);
}

/// The pile for `state`: its corner, whether it is sunk and its cards'
/// turns.
pub fn state(app: &Tern) -> serde_json::Value {
	let pile = &app.park.pile;
	serde_json::json!({
		"side": pile.side.name(),
		"sunk": pile.typing || pile.low,
		"cards": pile.cards.len(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_fan_opens_evenly_about_upright() {
		let turns = fan(3, 0);
		assert_eq!(turns, [-STEP, 0.0, STEP]);
		assert!(fan(0, 0).is_empty());
		assert_eq!(fan(1, 0), [0.0]);
	}

	#[test]
	fn the_stacks_stand_apart_and_a_big_pile_stays_within_its_span() {
		let turns = fan(2, 2);
		let inner = turns[1] - turns[0];
		assert!(turns[2] - turns[1] > inner, "the gap between the stacks is wider");
		assert!((turns[0] + turns[3]).abs() < 1e-4, "centered");
		let many = fan(20, 6);
		let span = many.last().expect("cards") - many.first().expect("cards");
		assert!(span <= MAX_SPAN + 1e-3);
	}

	#[test]
	fn the_caret_sends_the_pile_away_only_from_its_own_corner() {
		let stage = gfx::Rect::new(0.0, 0.0, 1200.0, 800.0);
		let bottom_right = gfx::Rect::new(1100.0, 780.0, 8.0, 16.0);
		let bottom_left = gfx::Rect::new(40.0, 780.0, 8.0, 16.0);
		let top = gfx::Rect::new(1100.0, 20.0, 8.0, 16.0);
		assert!(meets(zone(stage, Side::Right), bottom_right));
		assert!(!meets(zone(stage, Side::Left), bottom_right));
		assert!(meets(zone(stage, Side::Left), bottom_left));
		assert!(!meets(zone(stage, Side::Right), top));
	}

	#[test]
	fn a_larger_stage_grows_the_pile_up_to_its_cap() {
		assert_eq!(zoom([800.0, 500.0]), 1.0, "small windows keep its own size");
		assert_eq!(zoom(BASE), 1.0);
		// The lesser proportion rules: a wide, short stage barely grows it.
		assert_eq!(zoom([2560.0, 880.0]), 1.1);
		assert_eq!(zoom([1920.0, 1200.0]), 1.5);
		assert_eq!(zoom([6000.0, 4000.0]), MAX_ZOOM);
		// The caret flees a grown pile from farther away.
		let big = gfx::Rect::new(0.0, 0.0, 2560.0, 1600.0);
		let near = gfx::Rect::new(2560.0 - 300.0, 1580.0, 8.0, 16.0);
		assert!(meets(zone(big, Side::Right), near));
		let small = gfx::Rect::new(0.0, 0.0, 1280.0, 800.0);
		assert!(!meets(zone(small, Side::Right), gfx::Rect { x: 1280.0 - 300.0, y: 780.0, ..near }));
	}

	#[test]
	fn only_a_caret_on_the_bottom_rows_sinks_the_pile() {
		let stage = gfx::Rect::new(0.0, 0.0, 1200.0, 800.0);
		assert!(in_band(stage, gfx::Rect::new(40.0, 780.0, 8.0, 16.0)));
		assert!(!in_band(stage, gfx::Rect::new(40.0, 700.0, 8.0, 16.0)));
	}
}
