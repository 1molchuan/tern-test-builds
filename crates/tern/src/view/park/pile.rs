//! The resting pile: the parked panes' cards on the stage's bottom edge.
//!
//! A half-disc pocket (`.pk-pocket`, shown while the pointer is on the pile
//! or a pane is dragged) sits on the edge, and the cards fan out of it from
//! a pivot below the edge ([`fan`]), so only their tops show: each card's
//! index, its program's symbol (or a card-form title's icon) and its name
//! (that title's code, else the title). Stack 1 fans to the left, stack 2
//! (needs you) to the right, apart and standing taller ([`LIFT`]). A card's
//! paper says its state (`park.css`): idle cards dim,
//! working ones in the accent's hue, those that need you red; the pile
//! shows no state dot.
//! A card arrives from below; one that comes to need you hops across to the
//! end of stack 2 (its face is taken again). The pointer on a card lifts it
//! out of the fan, upright and larger, and turns it over to its back, its
//! index over its full title ([`super::turn`]); a click deals it. Only the
//! risen picture moves (`.pk-rise`, which the pointer passes through): the
//! card's slot stays where the fan put it, reaching up over the risen card
//! while the pointer is on it, so the card under the pointer stays the one
//! lifted however it moves ([`stand`]). The hand rises from the
//! pile's cards and goes back into them ([`spot`]).
//!
//! **Many cards.** The pile shows at most [`SHOWN`] cards ([`front`]):
//! stack 2's newest, keeping a place for stack 1's newest (the pane just
//! parked); a count by the fan's left end (`.pk-more`) says how many older
//! ones it leaves out, and a click on it raises the hand, which holds every
//! card (they rise into it from under the stage's edge). Cards left out are
//! not mounted, so they neither paint nor have their faces taken
//! ([`super::face`]).
//!
//! **Size.** Drawn at its own size on stages up to [`BASE`], the pile
//! grows with a larger stage ([`zoom`], inline `zoom`) up to [`MAX_ZOOM`].
//! A card pressed with the secondary button (⌃-click on macOS) and dragged
//! up grows it, down shrinks it, [`DOUBLE`] px to double or halve it
//! ([`size`]), and the size it is let go at stays
//! ([`crate::settings::Settings::park_pile_size`], on top of the stage's).
//!
//! **Place.** The pile rests in the middle of the bottom edge; a card
//! pressed and moved sideways slides it along the edge, kept [`MARGIN`] px
//! inside the stage ([`left`]), and the place it is let go at stays
//! ([`crate::settings::Settings::park_pile`], a share of the stage's width).
//!
//! **Out of the caret's way.** While the line being typed reaches under its
//! cards, the pile turns see-through ([`dodge`], `.dodge`), as a `PiP`
//! does over the caret (omp's composer's too); the pointer over it brings it
//! back, so the mouse reaches it any time.
//!
//! **Drag.** A card pressed and moved up past the pane drag's threshold
//! leaves as a dragged pane does ([`panedrag`]): it lands on a pane, a tab
//! or a session the same way, and its slot in the fan dims (`.lifted`)
//! until the drag ends.
//!
//! **Drop.** While a pane is dragged (`html.tn-dragging`) the pocket shows,
//! even with nothing parked; a drag over it opens it wide and dropping
//! parks the pane. A card dragged out of the pile is refused there.

use stencil_i18n::tr;
use stencil_math::{Size, Vec2};
use stencil_ui::{
	DropOp, Event, EventKind, NodeId, PointerButton, Ui,
	css::{Property as P, TransformFn},
	gfx, ui,
};

use super::{
	Look, Suit, Tern,
	face::{Face, stale, want},
	turn::{self, Turn},
};
use crate::{
	settings::PARK_PILE_SIZE_RANGE,
	view::{commands::Command, deck, panedrag},
};

/// Turn between neighboring cards (degrees).
const STEP: f32 = 13.0;
/// The widest the fan opens (degrees).
const MAX_SPAN: f32 = 64.0;
/// The most cards the pile shows: as many as fan out about [`STEP`] apart
/// within [`MAX_SPAN`], so each one's index stays readable.
const SHOWN: usize = 6;
/// Extra turn between the two stacks, in steps.
const GROUP_GAP: f32 = 0.9;
/// How much taller stack 2's cards stand (px).
const LIFT: f32 = 8.0;
/// The least room between the pile and the stage's side edges (px).
const MARGIN: f32 = 10.0;
/// The pile's width (px, `park.css`).
const WIDTH: f32 = 260.0;
/// A card's width in the pile (px, `park.css`).
const CARD_W: f32 = 70.0;
/// How far the card under the pointer rises out of its slot (px).
const RAISE: f32 = 48.0;
/// How much larger the card under the pointer stands.
const GROW: f32 = 1.15;
/// How far under the edge the cards turn about (px, `park.css`).
const PIVOT: f32 = 90.0;
/// How far a card's box reaches under its face, toward the pivot (px,
/// `park.css`).
const STEM: f32 = 40.0;
/// Room around the caret its cards must keep clear of before the pile
/// turns see-through (px, as a `PiP`'s).
const CARET_PAD: f32 = 8.0;
/// A new card rising into the pile (ms, `pkArrive`).
const ARRIVE_MS: f64 = 420.0;
/// A card hopping over to stack 2 (ms, `pkHop`).
const HOP_MS: f64 = 600.0;
/// The largest stage (px) the pile is drawn at its own size on.
const BASE: Size = Size::new(1280.0, 800.0);
/// The most a large stage scales the pile up.
const MAX_ZOOM: f32 = 2.0;
/// How far (px) a card pressed with the secondary button is dragged up to
/// double the pile's size, or down to halve it.
const DOUBLE: f32 = 120.0;

/// A card's parts.
#[derive(Clone, Copy, Debug)]
pub(super) struct Parts {
	/// `.pk-c`, the card itself, which turns over ([`turn`]).
	pub card: NodeId,
	/// The index's symbol host.
	icon:     NodeId,
	/// The index's name: a card-form title's code, else the title.
	name:     NodeId,
	/// The face (the pane's image painter).
	face:     NodeId,
	/// The tile shown while there is no image.
	tile:     NodeId,
	/// The back's index's symbol host.
	bicon:    NodeId,
	/// The back's index's name: a card-form title's code (the title is set
	/// large under it).
	bname:    NodeId,
	/// The back's title.
	title:    NodeId,
	/// The back's state line.
	note:     NodeId,
}

/// Mounts a card's parts into `host`: its face (`.pk-fr`) and its back
/// (`.pk-bk`), each headed by the same index, so the icon and code stay in
/// place as the card turns over.
fn mount_parts(ui: &mut Ui<Tern>, host: NodeId) -> Parts {
	let r = ui!(ui, host =>
		<div class="pk-c">
			<div class="pk-fr">
				<div class="pk-ix">
					<span ref=icon class="pk-ic"/>
					<span ref=name class="pk-n"/>
				</div>
				<div ref=face class="pk-face"><span ref=tile class="pk-tile"/></div>
			</div>
			<div class="pk-bk" aria-hidden="true">
				<div class="pk-ix">
					<span ref=bicon class="pk-ic"/>
					<span ref=bname class="pk-n"/>
				</div>
				<div class="pk-bb">
					<div ref=title class="pk-bt"/>
					<div ref=note class="pk-bs"/>
				</div>
			</div>
		</div>
	);
	Parts {
		card:  r.root,
		icon:  r.icon,
		name:  r.name,
		face:  r.face,
		tile:  r.tile,
		bicon: r.bicon,
		bname: r.bname,
		title: r.title,
		note:  r.note,
	}
}

/// Shows `look` on `parts`; `before` is what they showed. Both sides' index
/// wears the pane's symbol, a card-form title's icon in place of its
/// program's ([`deck::face`]); a card-form title puts its code in both
/// sides' names (`.marked`) and the title on the back.
fn fill(ui: &mut Ui<Tern>, parts: Parts, look: &Look, before: Option<&Look>) {
	if before.is_none_or(|b| (&b.icon, &b.code) != (&look.icon, &look.code)) {
		for host in [parts.icon, parts.bicon, parts.tile] {
			ui.clear_children(host);
		}
		for host in [parts.icon, parts.bicon] {
			deck::face(ui, host, &look.icon);
		}
		let tile = deck::Deck { cards: vec![look.icon], ..deck::Deck::default() };
		deck::mount(ui, parts.tile, &tile, None);
		ui.toggle_class(parts.card, "marked", look.code.is_some());
	}
	let name = look.code.as_deref().unwrap_or(&look.title);
	ui.set_text(parts.name, name);
	ui.set_text(parts.bname, look.code.as_deref().unwrap_or_default());
	ui.set_text(parts.title, &look.title);
	ui.set_text(parts.note, &look.status);
	for suit in Suit::ALL {
		ui.toggle_class(parts.card, suit.class(), suit == look.suit);
	}
}

/// Installs pane `pane`'s face on `parts` (its tile while it has none).
pub(super) fn paint(app: &mut Tern, parts: Parts, pane: u64) {
	let painter = app.park.face(pane).and_then(Face::painter);
	app.ui.toggle_class(parts.tile, "off", painter.is_some());
	match painter {
		Some(painter) => app.ui.set_painted(parts.face, painter),
		None => app.ui.clear_painted(parts.face),
	}
}

/// A card in the pile.
struct Card {
	/// The pane.
	pane:    u64,
	/// `.pk-card`, turned about the pivot: its slot, which the pointer hits.
	node:    NodeId,
	/// `.pk-rise`, what the card shows, risen out of the slot under the
	/// pointer.
	rise:    NodeId,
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

/// A press on a card, until it is let go or leaves as a pane drag.
#[derive(Clone, Copy, Debug)]
struct Press {
	/// The card's pane.
	pane:    u64,
	/// Where the press started (viewport px).
	at:      Vec2,
	/// What moving it does.
	gesture: Gesture,
}

/// What moving a pressed card does.
#[derive(Clone, Copy, Debug)]
enum Gesture {
	/// A primary press not yet moved past the pane drag's threshold.
	Pending,
	/// Slides the pile: its center on the stage when the slide began (px).
	Slide(f32),
	/// Sizes the pile (a secondary press): its size when the press began.
	Size(f32),
}

/// The pile's mounted views and state.
#[derive(Default)]
pub struct Pile {
	/// `.pk-pile`.
	root:     NodeId,
	/// `.pk-fan`, the cards' pivot.
	fan:      NodeId,
	/// `.pk-more`, the count of cards left out.
	more:     NodeId,
	/// The cards it shows, in deck order.
	cards:    Vec<Card>,
	/// How many parked panes it leaves out ([`front`]).
	left_out: usize,
	/// The stage's width, the zoom and the place the pile was last put at
	/// for ([`place`]).
	placed:   Option<[f32; 3]>,
	/// The stage's size as last laid out ([`staged`]); `None` before the
	/// first layout.
	stage:    Option<Size>,
	/// A card pressed.
	press:    Option<Press>,
	/// The caret is under the cards: the pile is see-through.
	dodging:  bool,
	/// The caret or the pile may have moved since the pile last looked: the
	/// next [`fit`] checks again ([`dodge`]).
	recheck:  bool,
	/// Panes just parked: their cards rise in.
	arriving: Vec<u64>,
	/// The zoom it wears ([`zoom`] times its size; 0 before the stage first
	/// laid out).
	zoom:     f32,
}

impl Pile {
	/// The zoom it wears, 1 before the stage first laid out.
	fn worn(&self) -> f32 {
		if self.zoom > 0.0 { self.zoom } else { 1.0 }
	}
}

/// Mounts the pile into the stage and its drop target.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stage =>
		<div class="pk-pile" role="group" aria-label={tr!("blocks.park.parked_panes")}>
			<div class="pk-pocket" aria-hidden="true"/>
			<div ref=fan class="pk-fan"/>
			<button ref=more class="pk-more off"
				on:click={|app: &mut Tern, ev: &mut Event| {
					if ev.button == PointerButton::Primary {
						ev.stop();
						super::raise(app);
					}
				}}/>
			<span class="pk-drop-l" aria-hidden="true">{tr!("blocks.park.park")}</span>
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
	app.park.pile.root = root;
	app.park.pile.fan = r.fan;
	app.park.pile.more = r.more;
}

/// How many of `quiet` cards of stack 1 and `calling` of stack 2 the pile
/// shows, each stack's newest: stack 2's first, leaving stack 1's newest a
/// place, up to [`SHOWN`] in all.
fn front(quiet: usize, calling: usize) -> (usize, usize) {
	let calling = calling.min(SHOWN - usize::from(quiet > 0));
	(quiet.min(SHOWN - calling), calling)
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

/// Syncs the cards with the front of the current session's deck
/// ([`front`]): new ones rise in, gone ones go, each turns to its place; a
/// card that came to need you hops to stack 2, and a card whose state
/// changed, or that comes into the pile showing an older look of its pane,
/// has its face taken again.
pub fn sync(app: &mut Tern) {
	// The settings it rests at and is sized by may have changed.
	wear(app);
	let park = app.session.park();
	let (quiet, calling) = front(park.quiet.len(), park.calling.len());
	let order: Vec<(u64, bool)> = park.quiet[park.quiet.len() - quiet..]
		.iter()
		.map(|&p| (p, false))
		.chain(
			park.calling[park.calling.len() - calling..]
				.iter()
				.map(|&p| (p, true)),
		)
		.collect();
	let left_out = park.len() - order.len();
	let root = app.park.pile.root;
	app.ui.toggle_class(root, "has", !order.is_empty());
	show_left_out(app, left_out);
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
	let mut wanted = Vec::new();
	for (i, (&(pane, calling), &angle)) in order.iter().zip(&turns).enumerate() {
		let (mut card, new) = match kept.iter().position(|c| c.pane == pane) {
			Some(at) => (kept.swap_remove(at), false),
			None => (mount_card(app, pane, calling), true),
		};
		let s = &app.session;
		let Some(look) = s.pane(pane).map(|p| Look::of(s, p)) else {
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
		// A card parked before this window opened has no face yet (taken
		// once its pane's screen came: `face::sitting`); one coming back
		// from the cards left out may show an older look.
		if hop || changed || (new && stale(app, pane)) {
			wanted.push(pane);
		}
		paint(app, card.parts, pane);
		cards.push(card);
	}
	app.park.pile.cards = cards;
	// Asked for once the cards are in place: only shown cards are taken.
	for pane in wanted {
		want(app, pane);
	}
	dodge(app);
}

/// Shows how many parked panes the pile leaves out (`.pk-more`), hidden
/// while it shows them all.
fn show_left_out(app: &mut Tern, left_out: usize) {
	if app.park.pile.left_out == left_out {
		return;
	}
	app.park.pile.left_out = left_out;
	let node = app.park.pile.more;
	let ui = &mut app.ui;
	ui.toggle_class(node, "off", left_out == 0);
	if left_out > 0 {
		ui.set_text(node, &tr!("blocks.park.left_out", left_out = left_out));
		ui.set_attr(
			node,
			"aria-label",
			tr!("blocks.park.left_out_more_parked_panes", left_out = left_out),
		);
		ui.set_attr(node, "title", Command::ParkedPanes.title());
	}
}

/// Mounts pane `pane`'s card into the fan; a pane just parked rises in.
fn mount_card(app: &mut Tern, pane: u64, calling: bool) -> Card {
	let fan = app.park.pile.fan;
	let ui = &mut app.ui;
	let r = ui!(ui, fan =>
		<button class="pk-card"
			on:pointerdown={move |app: &mut Tern, ev| press(app, pane, ev)}
			on:pointermove={drag}
			on:pointerup={|app: &mut Tern, _| release(app)}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Primary {
					ev.stop();
					super::deal(app, pane);
				}
			}}
			on:pointerenter={move |app: &mut Tern, _| hover(app, pane, true)}
			on:pointerleave={move |app: &mut Tern, _| hover(app, pane, false)}>
			<div ref=rise class="pk-rise"/>
		</button>
	);
	let (node, rise) = (r.root, r.rise);
	let parts = mount_parts(ui, rise);
	if let Some(at) = app.park.pile.arriving.iter().position(|&p| p == pane) {
		app.park.pile.arriving.swap_remove(at);
		app.ui.add_class(node, "arrive");
		app.ui.after(ARRIVE_MS, move |app: &mut Tern| {
			if app.ui.contains(node) {
				app.ui.remove_class(node, "arrive");
			}
		});
	}
	Card { pane, node, parts, rise, look: None, calling, angle: 0.0, turn: Turn::default() }
}

/// Stands `card` in its place in the fan, stack 2's taller; turned over
/// under the pointer, what it shows rises out of the slot, upright and
/// larger. The slot itself never moves, so the pointer stays on it.
fn stand(ui: &mut Ui<Tern>, card: &Card) {
	let lift = if card.calling { -LIFT } else { 0.0 };
	ui.style(card.node)
		.set(P::Transform, vec![TransformFn::rotate(card.angle), TransformFn::translate_y(lift)]);
	let (raise, turn, grow) = if card.turn.over() {
		(-RAISE, -card.angle, GROW)
	} else {
		(0.0, 0.0, 1.0)
	};
	ui.style(card.rise).set(P::Transform, vec![
		TransformFn::translate_y(raise),
		TransformFn::rotate(turn),
		TransformFn::scale(grow),
	]);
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
	let now = app.ui.now;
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
	park.turning |= card.turn.set(on, now);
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

/// Where pane `pane`'s card shows in the pile: its face's bottom center
/// (viewport px), its turn (degrees) and its width (px). The hand's cards
/// rise from there and go back to it.
pub(super) fn spot(app: &mut Tern, pane: u64) -> Option<(Vec2, f32, f32)> {
	let card = app.park.pile.cards.iter().find(|c| c.pane == pane)?;
	let (angle, lift) = (card.angle, if card.calling { LIFT } else { 0.0 });
	let z = app.park.pile.worn();
	let fan = app.ui.rect(app.park.pile.fan);
	let (sin, cos) = angle.to_radians().sin_cos();
	let reach = (STEM + lift) * z;
	let pivot = Vec2::new(fan.x, fan.y + PIVOT * z);
	Some((pivot + Vec2::new(reach * sin, -reach * cos), angle, CARD_W * z))
}

/// The hand is open (`on`): the pile hides, its cards risen into the hand.
pub(super) fn away(app: &mut Tern, on: bool) {
	let root = app.park.pile.root;
	app.ui.toggle_class(root, "away", on);
}

/// How much a `stage` px stage scales the pile: by the stage's lesser
/// proportion past [`BASE`], up to [`MAX_ZOOM`], in twentieths so a live
/// resize lays it out again only now and then.
fn zoom(stage: Size) -> f32 {
	let z = (stage.w / BASE.w).min(stage.h / BASE.h);
	(z.clamp(1.0, MAX_ZOOM) * 20.0).round() / 20.0
}

/// The stage resized ([`super::stage_resized`], from the stage's size
/// observer): the pile zooms and moves for it ([`wear`]).
pub(super) fn staged(app: &mut Tern, stage: gfx::Size) {
	app.park.pile.stage = Some(stage);
	wear(app);
}

/// Post-layout pass, every frame: keeps the pile out of the caret's way
/// when that may have changed ([`check_dodge`], which reads the frame's
/// layout; the flag [`dodge`] sets says whether to look).
pub(super) fn fit(app: &mut Tern) {
	if std::mem::take(&mut app.park.pile.recheck) {
		check_dodge(app);
	}
}

/// Zooms the pile for the stage's size times the size it was given (at its
/// own size, none) and puts it in its place; nothing before the stage laid
/// out.
fn wear(app: &mut Tern) {
	let Some(stage) = app.park.pile.stage else {
		return;
	};
	let z = zoom(stage) * app.session.settings.park_pile_size;
	if app.park.pile.zoom != z {
		app.park.pile.zoom = z;
		let root = app.park.pile.root;
		let mut style = app.ui.style(root);
		if z == 1.0 {
			style.clear(P::Zoom);
		} else {
			style.set(P::Zoom, z);
		}
	}
	place(app);
}

// ------------------------------------------------------------ the place

/// The pile's left edge (px) on a `stage` px wide stage at zoom `z`, its
/// center at `share` of the width, kept [`MARGIN`] px inside both edges (a
/// stage too narrow for that centers it).
fn left(stage: f32, z: f32, share: f32) -> f32 {
	let w = WIDTH * z;
	let room = stage - w - 2.0 * MARGIN;
	if room <= 0.0 {
		return (stage - w) / 2.0;
	}
	(share * stage - w / 2.0).clamp(MARGIN, MARGIN + room)
}

/// The pile's center (px) where [`left`] puts it.
fn center(stage: f32, z: f32, share: f32) -> f32 {
	left(stage, z, share) + WIDTH * z / 2.0
}

/// Puts the pile where the settings rest it on the stage's bottom edge;
/// nothing before the stage laid out.
fn place(app: &mut Tern) {
	let Some(size) = app.park.pile.stage else {
		return;
	};
	let stage = size.w;
	let z = app.park.pile.worn();
	let share = app.session.settings.park_pile;
	if app.park.pile.placed == Some([stage, z, share]) {
		return;
	}
	app.park.pile.placed = Some([stage, z, share]);
	let root = app.park.pile.root;
	// The pile's own zoom scales the px written into its style.
	app.ui.style(root).set(P::Left, left(stage, z, share) / z);
}

/// A press on pane `pane`'s card: a primary one moved past the pane drag's
/// threshold slides the pile or leaves as a dragged pane; a secondary one
/// (⌃-click on macOS, which deals nothing) sizes the pile ([`drag`]).
fn press(app: &mut Tern, pane: u64, ev: &Event) {
	let ctrl_click = cfg!(target_os = "macos") && ev.mods.secondary;
	let gesture = match ev.button {
		PointerButton::Secondary => Gesture::Size(app.session.settings.park_pile_size),
		PointerButton::Primary if ctrl_click => {
			app.ui.deny_click();
			Gesture::Size(app.session.settings.park_pile_size)
		},
		PointerButton::Primary if !ev.mods.secondary => Gesture::Pending,
		_ => {
			app.park.pile.press = None;
			return;
		},
	};
	if matches!(gesture, Gesture::Size(_)) {
		let root = app.park.pile.root;
		app.ui.add_class(root, "sizing");
	}
	app.park.pile.press = Some(Press { pane, at: Vec2::new(ev.x, ev.y), gesture });
}

/// The pointer moves with a card pressed. Pressed with the secondary
/// button, the pile grows as it goes up and shrinks as it goes down
/// ([`DOUBLE`]); with the primary, moved sideways, the pile slides along the
/// edge after it, and any other way the card leaves as a dragged pane.
fn drag(app: &mut Tern, ev: &mut Event) {
	let Some(press) = app.park.pile.press else {
		return;
	};
	let d = Vec2::new(ev.x, ev.y) - press.at;
	let stage = app.ui.box_size(app.stage.root()).w;
	let from = match press.gesture {
		Gesture::Size(from) => {
			ev.stop();
			size(app, from * (-d.y / DOUBLE).exp2());
			return;
		},
		Gesture::Slide(from) => from,
		Gesture::Pending => {
			if d.length() < panedrag::THRESHOLD {
				return;
			}
			if d.y.abs() >= d.x.abs() || stage <= 0.0 {
				app.park.pile.press = None;
				panedrag::start(app, panedrag::Dragged::Pane(press.pane));
				return;
			}
			let z = app.park.pile.worn();
			let from = center(stage, z, app.session.settings.park_pile);
			app.park.pile.press = Some(Press { gesture: Gesture::Slide(from), ..press });
			app.ui.deny_click();
			let root = app.park.pile.root;
			app.ui.add_class(root, "sliding");
			from
		},
	};
	ev.stop();
	put(app, (from + d.x) / stage);
}

/// The press ends; a slide keeps the pile where it was let go, sizing at
/// the size it was let go at.
fn release(app: &mut Tern) {
	let Some(press) = app.park.pile.press.take() else {
		return;
	};
	let root = app.park.pile.root;
	match press.gesture {
		Gesture::Pending => {},
		Gesture::Slide(_) => {
			app.ui.remove_class(root, "sliding");
			app.session.save_settings();
		},
		Gesture::Size(from) => {
			app.ui.remove_class(root, "sizing");
			if from != app.session.settings.park_pile_size {
				app.session.save_settings();
			}
		},
	}
}

/// Sizes the pile at `to` times its own size (within
/// [`PARK_PILE_SIZE_RANGE`], in hundredths) on top of the stage's zoom, and
/// keeps that size (a secondary drag, scenarios).
pub(super) fn size(app: &mut Tern, to: f32) {
	let (least, most) = PARK_PILE_SIZE_RANGE;
	app.session.settings.park_pile_size = (to.clamp(least, most) * 100.0).round() / 100.0;
	wear(app);
	dodge(app);
}

/// Rests the pile with its center as near `share` of the stage's width as
/// keeps it inside, and keeps that place (a slide, scenarios).
pub(super) fn put(app: &mut Tern, share: f32) {
	let stage = app.ui.box_size(app.stage.root()).w;
	if stage <= 0.0 {
		return;
	}
	let z = app.park.pile.worn();
	app.session.settings.park_pile = center(stage, z, share) / stage;
	place(app);
	dodge(app);
}

// ------------------------------------------------------------ the caret

/// The focused pane's caret (viewport px), when it shows one
/// ([`crate::view::stage::Stage::caret`]).
fn caret(app: &mut Tern) -> Option<gfx::Rect> {
	let id = app.session.focus_id()?;
	let Tern { ui, session, stage, .. } = app;
	stage.caret(ui, id, session.pane(id)?.term.as_ref()?)
}

/// Whether `a` and `b` overlap.
fn meets(a: gfx::Rect, b: gfx::Rect) -> bool {
	a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// The caret or the pile moved: the next [`fit`] checks whether the pile
/// turns see-through ([`check_dodge`]).
///
/// The check reads that frame's layout, so renders and typing force no
/// style and layout pass of their own. Between frames (typing) it asks for
/// one.
pub fn dodge(app: &mut Tern) {
	if !std::mem::replace(&mut app.park.pile.recheck, true) {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

/// The pile turns see-through while the line being typed reaches under its
/// cards.
///
/// That is while the focused pane's caret, with [`CARET_PAD`] around it, is
/// under a card or past one on its row, so what was just typed stays
/// readable too.
fn check_dodge(app: &mut Tern) {
	let under = !app.park.pile.cards.is_empty()
		&& !app.park.is_open()
		&& caret(app).is_some_and(|c| {
			let p = CARET_PAD;
			let typed = gfx::Rect::new(0.0, c.y - p, c.right() + p, c.h + 2.0 * p);
			let Tern { ui, park, .. } = app;
			let more = (park.pile.left_out > 0).then_some(park.pile.more);
			park
				.pile
				.cards
				.iter()
				.map(|card| card.parts.card)
				.chain(more)
				.any(|node| meets(ui.rect(node), typed))
		});
	if app.park.pile.dodging != under {
		app.park.pile.dodging = under;
		let root = app.park.pile.root;
		app.ui.toggle_class(root, "dodge", under);
	}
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

/// The pile for `state`: where it rests (a share of the stage's width), its
/// size (times its own), whether it is see-through, how many cards it shows
/// and how many it leaves out.
pub fn state(app: &Tern) -> serde_json::Value {
	let pile = &app.park.pile;
	serde_json::json!({
		"at": (app.session.settings.park_pile * 100.0).round() / 100.0,
		"size": app.session.settings.park_pile_size,
		"dodge": pile.dodging,
		"cards": pile.cards.len(),
		"more": pile.left_out,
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
	fn a_big_pile_shows_each_stacks_newest_cards() {
		// Small piles show every card.
		assert_eq!(front(2, 1), (2, 1));
		assert_eq!(front(SHOWN, 0), (SHOWN, 0));
		// Stack 2 comes first but leaves stack 1's newest a place.
		assert_eq!(front(3, 4), (2, 4));
		assert_eq!(front(10, 10), (1, SHOWN - 1));
		assert_eq!(front(0, 10), (0, SHOWN));
		assert_eq!(front(40, 0), (SHOWN, 0));
	}

	#[test]
	fn a_larger_stage_grows_the_pile_up_to_its_cap() {
		assert_eq!(zoom(Size::new(800.0, 500.0)), 1.0, "small windows keep its own size");
		assert_eq!(zoom(BASE), 1.0);
		// The lesser proportion rules: a wide, short stage barely grows it.
		assert_eq!(zoom(Size::new(2560.0, 880.0)), 1.1);
		assert_eq!(zoom(Size::new(1920.0, 1200.0)), 1.5);
		assert_eq!(zoom(Size::new(6000.0, 4000.0)), MAX_ZOOM);
	}

	#[test]
	fn the_pile_rests_where_it_was_put_but_inside_the_stage() {
		assert_eq!(left(1280.0, 1.0, 0.5), 640.0 - WIDTH / 2.0, "the middle");
		assert_eq!(left(1280.0, 1.0, 0.0), MARGIN);
		assert_eq!(left(1280.0, 1.0, 1.0), 1280.0 - WIDTH - MARGIN);
		// A grown pile keeps the same margin.
		assert_eq!(left(2560.0, 2.0, 1.0), 2560.0 - 2.0 * WIDTH - MARGIN);
		// A stage too narrow for the pile and its margins centers it.
		assert_eq!(left(200.0, 1.0, 0.0), (200.0 - WIDTH) / 2.0);
	}
}
