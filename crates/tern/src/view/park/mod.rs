//! Parked panes: the session's deck ([`crate::session::park`]) at the bottom
//! of the stage.
//!
//! **Parking.** ⌃⇧↓ (Park pane in the palette) takes the focused pane out of
//! its tab, as does dropping a dragged pane on the pile; its program runs on
//! at its last size. A tab left empty goes: the deck is the temporary tab
//! parked panes are drawn from. The card joins the end of stack 1; a parked
//! pane that comes to need you moves to the end of stack 2 and stays there.
//!
//! **At rest** the cards wait in a pile on the stage's bottom edge
//! ([`pile`]): only their tops show, like a hand of cards held low. The
//! pile rests in the middle and slides sideways after a card dragged that
//! way; one dragged up lands where a dragged pane would
//! ([`super::panedrag`]), a swap parking the pane it lands on. A card
//! dragged up or down with the secondary button grows or shrinks the pile.
//!
//! **The hand.** ⌃⇧↑ (Parked panes) raises the pile's cards into a large fan
//! over the stage, which stays put under a dimmed, blurred scrim: each
//! card flies from its place in the pile to its place on an arc centered
//! on the stage, turning and growing on the way ([`Flight`]), stack 1 then
//! stack 2 (standing taller), the first card lifted; putting the hand away
//! flies them back. Cards take a share of the stage's height, up to
//! [`MAX_CARD_W`] wide ([`card_size`]). ←→ pick a card; ↑, ⏎ or ⌃⇧↑ again
//! deals it into the current tab beside its focused block (so does a click
//! on a card, here or on the pile); ⌫ closes its pane (guarded); Esc, ↓ or
//! ⌃⇧↓ goes back. Arrivals ease
//! on `--out`, exits take half as long; reduced motion jumps.
//!
//! **Rearranging.** A card pressed in the hand at rest and moved past the
//! pane drag's threshold lifts (`.held`) and follows the pointer, while the
//! cards of its stack between its place and the pointer's slide into the
//! places they make for it; the release drops it there and the deck takes
//! the new order ([`Session::move_parked`]). A card moves along its own
//! stack only, never dealt by the press that moved it; Esc puts it back
//! ([`Hold`]).
//!
//! **Faces.** A card shows its pane as it last looked ([`face`]): captured
//! as it is parked, then again as the hand opens and every [`REFRESH_MS`]
//! while it is open when its screen changed, and whenever the pane's state
//! changes; only cards that show (the pile's front, the open hand) are.
//!
//! **Turning over.** A card's face shows its index (its program's symbol, or
//! a card-form title's icon ([`crate::session::mark`]), set on the paint
//! like a badge, and that title's code, else the title), its pane as it last
//! looked and its state; its back, the same index over its full title, set
//! large, a word too long for the card shrinking to fit (`text-fit`). The
//! hand's selected card turns over, as does the pile's card under the
//! pointer ([`turn`]).

mod face;
mod pile;
mod turn;

use std::ops::Range;

use stencil_kit::motion::OUT;
use stencil_ui::{
	Event, Key, NodeId, PointerButton, TimerId, Ui,
	css::{Length, Property as P, TransformFn},
	gfx, ui,
};
use stencil_window::grammar::Grammar;

pub use self::pile::{dodge, lift};
use self::{
	face::{Face, Taking, want_changed},
	turn::Turn,
};
use super::{Tern, deck, guard, panedrag, peek, stage};
use crate::{
	layout::Place,
	session::{Alert, Pane, Session},
	settings::PARK_PILE_SIZE_RANGE,
};

/// The hand's arrival (ms), on `--out`.
const ARRIVE_MS: f64 = 420.0;
/// The hand's exit (ms): half the arrival.
const LEAVE_MS: f64 = 210.0;
/// How often an open hand refreshes faces whose panes changed (ms).
const REFRESH_MS: f64 = 1000.0;
/// The share of the stage's height a card of the hand stands.
const CARD_H: f32 = 0.36;
/// The hand's narrowest card (px).
const MIN_CARD_W: f32 = 112.0;
/// The hand's widest card (px): a tall stage keeps it at this size.
const MAX_CARD_W: f32 = 240.0;
/// A card's height over its width (a playing card's 7:5).
const ASPECT: f32 = 1.4;
/// Least room between the hand's outer cards and the stage's sides (px).
const PAD: f32 = 14.0;
/// Room under the hand's middle card, above the stage's bottom (px).
const BOTTOM: f32 = 28.0;
/// How much taller stack 2's cards stand (px).
const CALL_LIFT: f32 = 14.0;
/// The arc's radius: how far below the hand its cards turn about, in card
/// widths.
const RADIUS: f32 = 9.5;
/// Space between neighboring cards, in card widths.
const SPACING: f32 = 0.78;
/// Extra space between the two stacks, in card widths.
const GROUP_GAP: f32 = 0.4;

/// The hand's measurements, from the stage's box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The hand's top left in the viewport (px): the panel's.
	origin: [f32; 2],
	/// The stage, in the hand's px.
	stage:  gfx::Rect,
	/// A card (px).
	card:   [f32; 2],
}

/// A hand's card at rest: its box's top left (the hand's px) and its turn
/// about its bottom center (degrees).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rest {
	left: f32,
	top:  f32,
	turn: f32,
}

impl Rest {
	/// Shows card `node` here.
	fn show(self, ui: &mut Ui<Tern>, node: NodeId) {
		ui.style(node)
			.set(P::Left, self.left)
			.set(P::Top, self.top)
			.set(P::Transform, vec![TransformFn::rotate(self.turn)]);
	}
}

/// The size of the hand's cards on a `stage` px stage: [`CARD_H`] of its
/// height, narrow enough that three fit across, and from [`MIN_CARD_W`] to
/// [`MAX_CARD_W`] wide.
fn card_size(stage: [f32; 2]) -> [f32; 2] {
	let w = (stage[1] * CARD_H / ASPECT)
		.min(stage[0] / 3.0)
		.clamp(MIN_CARD_W, MAX_CARD_W);
	[w, w * ASPECT]
}

/// Where a hand's card flies from when the hand opens, and back to when it
/// closes: its card in the pile, as a move, turn and scale of the card at
/// rest about its bottom center (the pile card's face's).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
	/// From its place at rest to the pile card's (px).
	by:    [f32; 2],
	/// The pile card's turn (degrees).
	turn:  f32,
	/// The pile card's width over its own.
	scale: f32,
}

impl Flight {
	/// The transform of a card resting at `turn` degrees, `p` of the way
	/// from the pile (0) to its place in the hand (1).
	fn at(self, turn: f32, p: f32) -> Vec<TransformFn> {
		if p >= 1.0 {
			return vec![TransformFn::rotate(turn)];
		}
		let k = 1.0 - p;
		vec![
			TransformFn::translate(self.by[0] * k, self.by[1] * k),
			TransformFn::rotate(self.turn * k + turn * p),
			TransformFn::scale(self.scale * k + p),
		]
	}
}

/// How the hand moves.
#[derive(Clone, Copy, Debug, Default)]
enum Motion {
	/// At rest.
	#[default]
	Still,
	/// Easing from `from` toward the open (1) or closed (0) end since `start`.
	Ease {
		/// Where it set off.
		from:  f32,
		/// When (ms).
		start: f64,
	},
}

/// What a card's state dot says: its suit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Suit {
	/// Nothing runs and nothing happened.
	Idle,
	/// Its program works ([`Pane::busy`]).
	Working,
	/// It needs you: a calling alert.
	Calling,
	/// Its command or program failed.
	Failed,
}

impl Suit {
	/// Every suit, for toggling their classes.
	const ALL: [Self; 4] = [Self::Idle, Self::Working, Self::Calling, Self::Failed];

	/// Pane `p`'s suit.
	fn of(p: &Pane) -> Self {
		match p.alert {
			Some(Alert::Exited(_) | Alert::Failed) => Self::Failed,
			Some(Alert::Done(status)) if status != 0 => Self::Failed,
			Some(Alert::Done(_) | Alert::Waiting | Alert::Finished) => Self::Calling,
			Some(Alert::Bell) | None if p.busy() => Self::Working,
			Some(Alert::Bell) | None => Self::Idle,
		}
	}

	/// Its class on a card (`park.css`).
	const fn class(self) -> &'static str {
		match self {
			Self::Idle => "idle",
			Self::Working => "working",
			Self::Calling => "calling",
			Self::Failed => "failed",
		}
	}
}

/// What a card shows of its pane.
#[derive(Clone, Debug, PartialEq)]
struct Look {
	/// The pane's label (tooltips, names for assistive tech).
	label:  String,
	/// The title the card's back shows: the label without its card form's
	/// icon and code ([`Pane::mark`]).
	title:  String,
	/// The card form's code: it names the card in place of the title on
	/// both sides (the hand's cards repeat it upside down in the far corner).
	code:   Option<String>,
	/// Its state dot.
	suit:   Suit,
	/// Its state in words (the hand's footer, tooltips).
	status: String,
	/// Its program and session icon: the index's symbol, and the tile shown
	/// while there is no picture.
	icon:   deck::Card,
}

impl Look {
	/// Pane `p`'s look in session `s`.
	fn of(s: &Session, p: &Pane) -> Self {
		let label = p.label();
		let (code, title) = match p.mark() {
			Some(mark) => (Some(mark.code.to_owned()), mark.title.to_owned()),
			None => (None, label.clone()),
		};
		Self {
			label,
			title,
			code,
			suit: Suit::of(p),
			status: status(p),
			// The suit carries the state: the icon wears no mark of its own.
			icon: deck::Card { mark: None, ..deck::Card::of(s, p) },
		}
	}
}

/// Pane `p`'s state in words.
fn status(p: &Pane) -> String {
	match p.alert {
		Some(Alert::Waiting) => String::from("waiting for you"),
		Some(Alert::Finished) => String::from("finished"),
		Some(Alert::Failed) => String::from("failed"),
		Some(Alert::Done(0)) => String::from("done"),
		Some(Alert::Done(status)) => format!("failed · {status}"),
		Some(Alert::Exited(status)) => format!("exited {status}"),
		Some(Alert::Bell) | None if p.busy() => p
			.running
			.as_ref()
			.map(|r| r.line.clone())
			.filter(|l| !l.is_empty())
			.unwrap_or_else(|| String::from("running")),
		Some(Alert::Bell) => String::from("rang the bell"),
		None => String::from("idle"),
	}
}

/// A card's parts, the same in the pile and the hand.
#[derive(Clone, Copy, Debug)]
struct Parts {
	/// `.pk-c`, the card itself, which turns over ([`turn`]).
	card:   NodeId,
	/// The index's symbol host.
	icon:   NodeId,
	/// The index's name: a card-form title's code, else the title.
	name:   NodeId,
	/// The face (the pane's image painter).
	face:   NodeId,
	/// The tile shown while there is no image.
	tile:   NodeId,
	/// The state line.
	state:  NodeId,
	/// The upside-down index in the far corner.
	corner: NodeId,
	/// The back's index's symbol host.
	bicon:  NodeId,
	/// The back's index's name: a card-form title's code (the title is set
	/// large under it).
	bname:  NodeId,
	/// The back's title.
	title:  NodeId,
	/// The back's state line.
	note:   NodeId,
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
					<span class="pk-suit"/>
				</div>
				<div ref=face class="pk-face"><span ref=tile class="pk-tile"/></div>
				<div ref=state class="pk-st"/>
				<span ref=corner class="pk-corner" aria-hidden="true"/>
			</div>
			<div class="pk-bk" aria-hidden="true">
				<div class="pk-ix">
					<span ref=bicon class="pk-ic"/>
					<span ref=bname class="pk-n"/>
					<span class="pk-suit"/>
				</div>
				<div class="pk-bb">
					<div ref=title class="pk-bt"/>
					<div ref=note class="pk-bs"/>
				</div>
			</div>
		</div>
	);
	Parts {
		card:   r.root,
		icon:   r.icon,
		name:   r.name,
		face:   r.face,
		tile:   r.tile,
		state:  r.state,
		corner: r.corner,
		bicon:  r.bicon,
		bname:  r.bname,
		title:  r.title,
		note:   r.note,
	}
}

/// Shows `look` on `parts`; `before` is what they showed. Both sides' index
/// wears the pane's symbol, a card-form title's icon in place of its
/// program's ([`deck::face`]); a card-form title puts its code in both
/// sides' names and the corner (`.marked`) and the title on the back.
fn fill(ui: &mut Ui<Tern>, parts: Parts, look: &Look, before: Option<&Look>) {
	if before.is_none_or(|b| (&b.icon, &b.code) != (&look.icon, &look.code)) {
		for host in [parts.icon, parts.bicon, parts.tile, parts.corner] {
			ui.clear_children(host);
		}
		for host in [parts.icon, parts.bicon] {
			deck::face(ui, host, &look.icon);
		}
		let tile = deck::Deck { cards: vec![look.icon], ..deck::Deck::default() };
		deck::mount(ui, parts.tile, &tile, None);
		if let Some(code) = &look.code {
			ui!(ui, parts.corner => <span class="pk-bc">{code.as_str()}</span>);
		} else {
			deck::face(ui, parts.corner, &look.icon);
		}
		ui.toggle_class(parts.card, "marked", look.code.is_some());
	}
	let name = look.code.as_deref().unwrap_or(&look.title);
	ui.set_text(parts.name, name);
	ui.set_text(parts.bname, look.code.as_deref().unwrap_or_default());
	ui.set_text(parts.title, &look.title);
	ui.set_text(parts.state, &look.status);
	ui.set_text(parts.note, &look.status);
	for suit in Suit::ALL {
		ui.toggle_class(parts.card, suit.class(), suit == look.suit);
	}
}

/// Installs pane `pane`'s face on `parts` (its tile while it has none).
fn paint(app: &mut Tern, parts: Parts, pane: u64) {
	let painter = app.park.face(pane).and_then(Face::painter);
	app.ui.toggle_class(parts.tile, "off", painter.is_some());
	match painter {
		Some(painter) => app.ui.set_painted(parts.face, painter),
		None => app.ui.clear_painted(parts.face),
	}
}

/// A card in the hand.
struct Card {
	/// The pane.
	pane:    u64,
	/// `.pk-hc`.
	node:    NodeId,
	/// Its parts.
	parts:   Parts,
	/// What it shows.
	look:    Option<Look>,
	/// Its turn: the selected card turns over.
	turn:    Turn,
	/// Its place on the arc.
	rest:    Rest,
	/// It stands in stack 2.
	calling: bool,
	/// Its way from the pile.
	from:    Flight,
}

/// A press on a card of the hand, and once it lifted, the card held: it
/// follows the pointer to another place in its stack.
#[derive(Clone, Debug)]
struct Hold {
	/// The card's pane.
	pane:   u64,
	/// Where the press started (viewport px).
	start:  [f32; 2],
	/// Where the pointer is (viewport px).
	at:     [f32; 2],
	/// Past the threshold: the card follows the pointer.
	lifted: bool,
	/// Its place in the hand.
	from:   usize,
	/// The place it would drop into.
	to:     usize,
	/// The places of its stack in the hand.
	stack:  Range<usize>,
}

/// The pile, the hand and the faces.
#[derive(Default)]
pub struct View {
	/// The resting pile.
	pile:     pile::Pile,
	/// `.pk-hand`.
	root:     NodeId,
	/// `.pk-away`, the scrim over the stage.
	away:     NodeId,
	/// `.pk-hand-row`, the cards' layer.
	row:      NodeId,
	/// The hand is open (or opening).
	open:     bool,
	/// 0 closed … 1 open.
	pos:      f32,
	/// How `pos` moves.
	motion:   Motion,
	/// The selected card's pane.
	selected: Option<u64>,
	/// The hand's cards, in deck order.
	cards:    Vec<Card>,
	/// A card of the hand pressed or held.
	hold:     Option<Hold>,
	/// The hand's measurements.
	geometry: Geometry,
	/// Each parked pane's face.
	faces:    Vec<Face>,
	/// Captures under way.
	taking:   Vec<Taking>,
	/// Panes whose faces wait for a capture, in order.
	due:      Vec<u64>,
	/// The last capture's token.
	token:    u64,
	/// The open hand's next look for changed faces.
	refresh:  Option<TimerId>,
	/// A card of the hand or the pile is turning ([`turn::show`]).
	turning:  bool,
}

impl View {
	/// Pane `pane`'s face.
	fn face(&self, pane: u64) -> Option<&Face> {
		self.faces.iter().find(|f| f.pane == pane)
	}

	/// Whether the hand is moving (captures wait for a still frame).
	const fn moving(&self) -> bool {
		matches!(self.motion, Motion::Ease { .. })
	}

	/// `.pk-hand`, which wears the grid's font variables (`stage`) for the
	/// cards' Nerd Fonts glyphs.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether the hand is open or on its way.
	pub fn is_open(&self) -> bool {
		self.open || self.pos > 0.0
	}
}

/// Mounts the pile into the stage and the hand into the panel (after the
/// stage).
pub fn mount(app: &mut Tern) {
	pile::mount(app);
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="pk-hand" tabindex="-1" aria-label="Parked panes" on:keydown={keydown}>
			<div ref=away class="pk-away" title="Back to the terminal  Esc"
				on:click={|app: &mut Tern, _| close(app)}/>
			<div ref=row class="pk-hand-row" role="listbox" aria-label="Parked panes"/>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	app.park.root = r.root;
	app.park.away = r.away;
	app.park.row = r.row;
}

// ------------------------------------------------------------ parking

/// ⌃⇧↓: parks the focused pane; with the hand open, puts it away instead.
pub fn park_focused(app: &mut Tern) {
	if app.park.open {
		close(app);
		return;
	}
	if let Some(id) = app.session.focus_id() {
		park(app, id);
	}
}

/// Parks pane `pane`: its face is taken from the stage as it shows now,
/// then its card joins the pile.
pub fn park(app: &mut Tern, pane: u64) {
	if app.session.parked(pane) {
		return;
	}
	face::take(app, pane);
	if !app.session.park_pane(pane) {
		return;
	}
	pile::arriving(app, pane);
	app.render();
}

/// Deals parked pane `pane` into the current tab; the hand goes.
pub fn deal(app: &mut Tern, pane: u64) {
	if !app.session.deal(pane) {
		return;
	}
	if app.park.open {
		close(app);
	}
	app.render();
	stage::focus_grid(app);
}

/// Deals parked pane `pane` to `place` on pane `target`, where its card
/// was dropped ([`super::panedrag`]): a swap parks `target`, its face taken
/// as it leaves the stage. False when the session refuses.
pub fn deal_onto(app: &mut Tern, pane: u64, target: u64, place: Place) -> bool {
	let swap = place == Place::Swap;
	if swap {
		face::take(app, target);
	}
	if !app.session.move_pane(pane, target, place) {
		return false;
	}
	if swap {
		pile::arriving(app, target);
	}
	true
}

/// ⌃⇧↑: opens the hand on the deck's first card; open, deals the selected
/// card.
pub fn raise(app: &mut Tern) {
	if app.park.open {
		if let Some(pane) = app.park.selected {
			deal(app, pane);
		}
		return;
	}
	if app.session.park().is_empty() {
		return;
	}
	open(app);
}

// ------------------------------------------------------------ the hand

/// Opens the hand with the first card selected.
fn open(app: &mut Tern) {
	if peek::is_open(app) {
		peek::show(app, peek::Level::Closed);
	}
	app.park.open = true;
	app.park.selected = app.session.park().first();
	sync_geometry(app);
	sync_cards(app);
	want_changed(app);
	refresh_later(app);
	app.ui.focus(app.park.root);
	ease(app);
}

/// Looks for changed faces again in [`REFRESH_MS`], while the hand stays
/// open.
fn refresh_later(app: &mut Tern) {
	if let Some(timer) = app.park.refresh.take() {
		app.ui.cancel_timer(timer);
	}
	let timer = app.ui.after(REFRESH_MS, |app: &mut Tern| {
		app.park.refresh = None;
		if app.park.open {
			want_changed(app);
			refresh_later(app);
		}
	});
	app.park.refresh = Some(timer);
}

/// Whether the hand is up (not on its way down): it keeps the keys, so the
/// focused pane's grid or composer doesn't take them back
/// ([`stage::focus_grid`]).
pub const fn raised(app: &Tern) -> bool {
	app.park.open
}

/// Closes the hand; keyboard focus goes back to the focused pane at once.
pub fn close(app: &mut Tern) {
	if !app.park.open {
		return;
	}
	put_back(app);
	app.park.open = false;
	ease(app);
	if app.park.pos == 0.0 {
		closed(app);
	}
	stage::focus_grid(app);
}

/// Closes the hand without motion (another overview opens over it).
pub fn close_now(app: &mut Tern) {
	if app.park.is_open() {
		app.park.open = false;
		closed(app);
	}
}

/// Opens (`open`) or closes the hand at rest, without motion (scenarios).
fn show(app: &mut Tern, open: bool) {
	if open {
		self::open(app);
		app.park.pos = 1.0;
		let now = app.ui.now;
		for card in &mut app.park.cards {
			let over = card.turn.over();
			app.park.turning |= card.turn.set(over, now, true);
		}
	} else {
		app.park.open = false;
		app.park.pos = 0.0;
	}
	app.park.motion = Motion::Still;
	apply(app);
	if !open {
		closed(app);
	}
}

/// Sets the hand off toward where it is going.
fn ease(app: &mut Tern) {
	app.park.motion = if app.ui.reduced_motion {
		app.park.pos = if app.park.open { 1.0 } else { 0.0 };
		Motion::Still
	} else {
		Motion::Ease { from: app.park.pos, start: app.ui.now }
	};
	apply(app);
}

/// Back at rest: drops the hand's cards.
fn closed(app: &mut Tern) {
	put_back(app);
	app.park.motion = Motion::Still;
	app.park.pos = 0.0;
	for card in std::mem::take(&mut app.park.cards) {
		app.ui.remove(card.node);
	}
	apply(app);
}

/// Shows the scrim, the cards on their way and the pile for the current
/// position.
fn apply(app: &mut Tern) {
	let p = app.park.pos.clamp(0.0, 1.0);
	let shown = p > 0.001;
	pile::away(app, shown);
	let Tern { ui, park, .. } = app;
	ui.toggle_class(park.root, "open", shown);
	ui.toggle_class(park.root, "at-rest", park.open && p >= 1.0);
	if !shown {
		return;
	}
	ui.style(park.away).set(P::Opacity, p);
	for card in &park.cards {
		ui.style(card.node)
			.set(P::Transform, card.from.at(card.rest.turn, p));
	}
}

/// Advances the hand's motion; returns whether frames are needed.
pub fn tick(app: &mut Tern, now: f64) -> bool {
	let _span = tracing::trace_span!("park_tick").entered();
	let turning = app.park.turning && turn_cards(app, now);
	let Motion::Ease { from, start } = app.park.motion else {
		return turning;
	};
	let (to, ms) = if app.park.open {
		(1.0, ARRIVE_MS)
	} else {
		(0.0, LEAVE_MS)
	};
	#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
	let t = ((now - start) / ms).clamp(0.0, 1.0) as f32;
	app.park.pos = from + (to - from) * OUT.evaluate(t);
	if t >= 1.0 {
		app.park.pos = to;
		app.park.motion = Motion::Still;
	}
	apply(app);
	if t >= 1.0 {
		if !app.park.open {
			closed(app);
		}
		return turning;
	}
	true
}

/// Draws the hand's and the pile's cards where their turns have them at
/// `now`; returns whether any still turns.
fn turn_cards(app: &mut Tern, now: f64) -> bool {
	let Tern { ui, park, .. } = app;
	let mut turning = pile::show_turns(ui, &park.pile, now);
	for card in &park.cards {
		turning |= turn::show(ui, card.parts.card, card.turn, now);
	}
	park.turning = turning;
	turning
}

/// Measures the stage and sizes the hand's cards.
fn sync_geometry(app: &mut Tern) {
	let panel = app.ui.rect(app.regions.panel);
	let s = app.ui.rect(app.stage.root());
	let card = card_size([s.w, s.h]);
	let geometry = Geometry {
		origin: [panel.x, panel.y],
		stage: gfx::Rect::new(s.x - panel.x, s.y - panel.y, s.w, s.h),
		card,
	};
	if app.park.geometry == geometry {
		return;
	}
	app.park.geometry = geometry;
	app.ui
		.style(app.park.root)
		.var("--pk-card-w", Length::Px(card[0]))
		.var("--pk-card-h", Length::Px(card[1]));
}

/// Where the hand's cards go: each one's center (px from the row's left),
/// how far it sits below the arc's top (px) and its turn (degrees), for
/// `quiet` cards of stack 1 then `calling` of stack 2 across a `width` px
/// stage.
fn arc(width: f32, card: f32, quiet: usize, calling: usize) -> Vec<(f32, f32, f32)> {
	let n = quiet + calling;
	if n == 0 {
		return Vec::new();
	}
	let gap = if quiet > 0 && calling > 0 {
		GROUP_GAP * card
	} else {
		0.0
	};
	#[expect(clippy::cast_precision_loss, reason = "a handful of cards")]
	let steps = (n - 1) as f32;
	let room = (width - 2.0 * PAD - card - gap).max(0.0);
	let step = if steps > 0.0 {
		(SPACING * card).min(room / steps)
	} else {
		0.0
	};
	let radius = RADIUS * card;
	let mut d = -(step * steps + gap) / 2.0;
	let mut out = Vec::with_capacity(n);
	for i in 0..n {
		let phi = d / radius;
		out.push((width / 2.0 + radius * phi.sin(), radius * (1.0 - phi.cos()), phi.to_degrees()));
		d += step;
		if i + 1 == quiet {
			d += gap;
		}
	}
	out
}

/// Syncs the hand's cards with the deck: mounts new ones, drops gone ones,
/// places each on the arc, stack 2 standing taller, and sets its way from
/// the pile.
fn sync_cards(app: &mut Tern) {
	let park = app.session.park();
	let (quiet, calling) = (park.quiet.len(), park.calling.len());
	let order: Vec<u64> = park.cards().collect();
	let gone: Vec<Card> = app
		.park
		.cards
		.extract_if(.., |c| !order.contains(&c.pane))
		.collect();
	for card in gone {
		app.ui.remove(card.node);
	}
	let mut cards = Vec::with_capacity(order.len());
	for &pane in &order {
		let card = match app.park.cards.iter().position(|c| c.pane == pane) {
			Some(at) => app.park.cards.swap_remove(at),
			None => mount_card(app, pane),
		};
		cards.push(card);
	}
	let g = app.park.geometry;
	let [cw, ch] = g.card;
	let places = arc(g.stage.w, cw, quiet, calling);
	let p = app.park.pos.clamp(0.0, 1.0);
	for (i, (card, &(x, drop, turn))) in cards.iter_mut().zip(&places).enumerate() {
		let s = &app.session;
		let Some(look) = s.pane(card.pane).map(|p| Look::of(s, p)) else {
			continue;
		};
		card.calling = i >= quiet;
		let lift = if card.calling { CALL_LIFT } else { 0.0 };
		let rest = Rest {
			left: g.stage.x + x - cw / 2.0,
			top: g.stage.y + g.stage.h - BOTTOM - ch + drop - lift,
			turn,
		};
		// The card's bottom center at rest, which it turns and scales about.
		let base = [g.origin[0] + rest.left + cw / 2.0, g.origin[1] + rest.top + ch];
		card.rest = rest;
		card.from = pile::spot(app, card.pane).map_or(
			Flight { by: [0.0, ch + BOTTOM], turn, scale: 1.0 },
			|(at, angle, width)| Flight {
				by:    [at[0] - base[0], at[1] - base[1]],
				turn:  angle,
				scale: width / cw,
			},
		);
		let ui = &mut app.ui;
		ui.style(card.node)
			.set(P::Left, rest.left)
			.set(P::Top, rest.top)
			.set(P::Transform, card.from.at(turn, p))
			.set(P::ZIndex, stacking(i));
		ui.toggle_class(card.node, "calling", card.calling);
		if card.look.as_ref() != Some(&look) {
			fill(ui, card.parts, &look, card.look.as_ref());
			let label = format!("{} · {}", look.label, look.status);
			ui.set_attr(card.node, "aria-label", label.clone());
			ui.set_attr(card.node, "title", format!("{label}  ↵"));
			card.look = Some(look);
		}
		paint(app, card.parts, card.pane);
	}
	app.park.cards = cards;
	if app.park.selected.is_none_or(|p| !order.contains(&p)) {
		app.park.selected = order.first().copied();
	}
	keep_hold(app);
	mark_selected(app);
	show_held(app);
}

/// Mounts pane `pane`'s card into the hand.
fn mount_card(app: &mut Tern, pane: u64) -> Card {
	let row = app.park.row;
	let ui = &mut app.ui;
	let node = ui!(ui, row =>
		<div class="pk-hc" role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev| press(app, pane, ev)}
			on:pointermove={follow}
			on:pointerup={|app: &mut Tern, _| drop_held(app)}
			on:pointercancel={|app: &mut Tern, _| {
				put_back(app);
			}}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Primary {
					ev.stop();
					deal(app, pane);
				}
			}}/>
	)
	.root;
	let parts = mount_parts(ui, node);
	let from = Flight { by: [0.0; 2], turn: 0.0, scale: 1.0 };
	Card {
		pane,
		node,
		parts,
		look: None,
		turn: Turn::default(),
		rest: Rest::default(),
		calling: false,
		from,
	}
}

/// The stacking order of a card `at` deep in the hand.
fn stacking(at: usize) -> i32 {
	i32::try_from(at).unwrap_or(i32::MAX)
}

/// Marks the selected card, which turns over to its back; the others turn
/// back to their faces.
fn mark_selected(app: &mut Tern) {
	let selected = app.park.selected;
	let n = app.park.cards.len();
	let (now, jump) = (app.ui.now, app.ui.reduced_motion);
	let Tern { ui, park, .. } = app;
	for (i, card) in park.cards.iter_mut().enumerate() {
		let sel = Some(card.pane) == selected;
		park.turning |= card.turn.set(sel, now, jump);
		ui.toggle_class(card.node, "sel", sel);
		ui.set_attr(card.node, "aria-selected", if sel { "true" } else { "false" });
		ui.style(card.node)
			.set(P::ZIndex, stacking(if sel { n } else { i }));
	}
}

// ------------------------------------------------------------ rearranging

/// A primary press on pane `pane`'s card in the open hand at rest arms a
/// drag along its stack ([`follow`]); one that never moves stays a click,
/// which deals the card.
fn press(app: &mut Tern, pane: u64, ev: &Event) {
	put_back(app);
	if ev.button != PointerButton::Primary || !app.park.open || app.park.moving() {
		return;
	}
	let cards = &app.park.cards;
	let Some(from) = cards.iter().position(|c| c.pane == pane) else {
		return;
	};
	let node = cards[from].node;
	let stack = stack_of(cards, from);
	app.ui.set_pointer_capture(node);
	let start = [ev.x, ev.y];
	app.park.hold = Some(Hold { pane, start, at: start, lifted: false, from, to: from, stack });
}

/// The places in the hand of card `i`'s stack among `cards`.
fn stack_of(cards: &[Card], i: usize) -> Range<usize> {
	let quiet = cards.iter().take_while(|c| !c.calling).count();
	if i < quiet {
		0..quiet
	} else {
		quiet..cards.len()
	}
}

/// The pointer moves with a card of the hand pressed: past the pane drag's
/// threshold the card lifts, then follows it.
fn follow(app: &mut Tern, ev: &mut Event) {
	let Some(hold) = app.park.hold.as_mut() else {
		return;
	};
	hold.at = [ev.x, ev.y];
	if !hold.lifted {
		if (ev.x - hold.start[0]).hypot(ev.y - hold.start[1]) < panedrag::THRESHOLD {
			return;
		}
		hold.lifted = true;
		// A drag, so the release deals nothing.
		app.ui.deny_click();
		if let Some(card) = app.park.cards.get(hold.from) {
			app.ui.add_class(card.node, "held");
		}
	}
	ev.stop();
	show_held(app);
}

/// Shows the held card where the pointer took it, over the hand, and the
/// cards of its stack it passed in the places they make for it: each in
/// its neighbor's toward the held card's place.
fn show_held(app: &mut Tern) {
	let Tern { ui, park, .. } = app;
	let Some(hold) = park.hold.as_mut().filter(|h| h.lifted) else {
		return;
	};
	let cards = &park.cards;
	let Some(held) = cards.get(hold.from) else {
		return;
	};
	let (dx, dy) = (hold.at[0] - hold.start[0], hold.at[1] - hold.start[1]);
	ui.style(held.node)
		.set(P::Transform, vec![TransformFn::translate(dx, dy), TransformFn::rotate(held.rest.turn)])
		.set(P::ZIndex, stacking(cards.len() + 1));
	// Cards are as wide as each other: past a neighbor's left edge is past
	// its middle.
	let left = held.rest.left + dx;
	let after = cards[hold.from + 1..hold.stack.end]
		.iter()
		.take_while(|c| left > c.rest.left)
		.count();
	let before = cards[hold.stack.start..hold.from]
		.iter()
		.rev()
		.take_while(|c| left < c.rest.left)
		.count();
	let to = hold.from + after - before;
	if to == hold.to {
		return;
	}
	hold.to = to;
	let (from, n) = (hold.from, cards.len());
	for j in hold.stack.clone().filter(|&j| j != from) {
		let at = if from < j && j <= to {
			j - 1
		} else if to <= j && j < from {
			j + 1
		} else {
			j
		};
		let card = &cards[j];
		cards[at].rest.show(ui, card.node);
		let sel = park.selected == Some(card.pane);
		ui.style(card.node)
			.set(P::ZIndex, stacking(if sel { n } else { at }));
	}
}

/// The press ends: a held card drops into the place it shows in, the deck
/// taking the new order, and eases there from where it was let go.
fn drop_held(app: &mut Tern) {
	let Some(hold) = app.park.hold.take() else {
		return;
	};
	if !hold.lifted {
		// A click: it deals the card.
		return;
	}
	if let Some(card) = app.park.cards.get(hold.from) {
		app.ui.remove_class(card.node, "held");
	}
	let moved = hold.to != hold.from
		&& app
			.session
			.move_parked(hold.pane, hold.to - hold.stack.start);
	if moved {
		app.render();
	} else {
		settle(app, &hold);
	}
}

/// Esc, a lost pointer or the hand going: a held card goes back to its
/// place and the cards it passed to theirs. False when none was held (an
/// unmoved press is forgotten too, and stays a click).
fn put_back(app: &mut Tern) -> bool {
	let Some(hold) = app.park.hold.take() else {
		return false;
	};
	if hold.lifted {
		settle(app, &hold);
	}
	hold.lifted
}

/// Shows `hold`'s stack at rest in deck order, the held card easing back
/// from the pointer.
fn settle(app: &mut Tern, hold: &Hold) {
	let Tern { ui, park, .. } = app;
	for card in park.cards.get(hold.stack.clone()).unwrap_or_default() {
		ui.remove_class(card.node, "held");
		card.rest.show(ui, card.node);
	}
	mark_selected(app);
}

/// After the hand's cards synced: a press follows its card to its place in
/// the new order, the cards it passed shown back in theirs (the sync put
/// them there), and ends when the card left the hand.
fn keep_hold(app: &mut Tern) {
	let Some(hold) = app.park.hold.as_mut() else {
		return;
	};
	let cards = &app.park.cards;
	let Some(from) = cards.iter().position(|c| c.pane == hold.pane) else {
		app.park.hold = None;
		return;
	};
	hold.from = from;
	hold.to = from;
	hold.stack = stack_of(cards, from);
}

/// Moves the selection `by` cards, stopping at the ends.
fn step(app: &mut Tern, by: isize) {
	let cards = &app.park.cards;
	let at = cards
		.iter()
		.position(|c| Some(c.pane) == app.park.selected)
		.unwrap_or(0);
	let to = at
		.saturating_add_signed(by)
		.min(cards.len().saturating_sub(1));
	app.park.selected = cards.get(to).map(|c| c.pane);
	mark_selected(app);
}

/// Keys while the hand has focus: ←→ pick, Home/End the ends, ↑ or ⏎
/// (Space) deals, ⌫ closes the pane, Esc or ↓ goes back; chords go on to
/// the app's shortcuts (⌃⇧↑ deals, ⌃⇧↓ goes back).
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	match key {
		Key::Escape if put_back(app) => {},
		Key::Left => step(app, -1),
		Key::Right => step(app, 1),
		Key::Home => step(app, isize::MIN),
		Key::End => step(app, isize::MAX),
		Key::Up | Key::Enter | Key::Space => {
			if let Some(pane) = app.park.selected {
				deal(app, pane);
			}
		},
		Key::Backspace | Key::Delete => {
			if let Some(pane) = app.park.selected {
				guard::close(app, guard::Target::Pane(pane));
				app.render();
			}
		},
		Key::Escape | Key::Down => close(app),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

// ------------------------------------------------------------ sync

/// Structural render: forgets faces of panes no longer parked, syncs the
/// pile and an open hand.
pub fn sync(app: &mut Tern) {
	let parked: Vec<u64> = app
		.session
		.spaces
		.iter()
		.flat_map(|s| s.park.cards())
		.collect();
	app.park.faces.retain(|f| parked.contains(&f.pane));
	app.park.due.retain(|p| parked.contains(p));
	// A face waiting for its pane's screen: the render that brings it may
	// change nothing a frame would be drawn for.
	if !app.park.due.is_empty() {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
	pile::sync(app);
	if app.park.open {
		if app.session.park().is_empty() {
			close(app);
		} else {
			sync_geometry(app);
			sync_cards(app);
		}
	}
}

/// The stage resized (the stage's size observer): the pile zooms and moves
/// for it.
pub fn stage_resized(app: &mut Tern, stage: stencil_ui::gfx::Size) {
	pile::staged(app, stage);
}

/// Post-layout pass, every frame (both read the frame's layout and are
/// flag- or queue-driven, cheap while idle): keeps the pile out of the
/// caret's way when the caret or the pile moved ([`pile::dodge`]), then
/// starts the next waiting face capture ([`face::fit`]). The cards' session
/// icons are fitted with the tabs' ([`deck::fit_faces`]).
pub fn fit(app: &mut Tern) {
	pile::fit(app);
	face::fit(app);
}

/// Scenario readiness: no face capture is under way or about to start
/// ([`face::pending`]), and the hand and its cards are still.
pub fn ready(app: &Tern) -> bool {
	app.park.taking.is_empty() && !face::pending(app) && !app.park.moving() && !app.park.turning
}

// ------------------------------------------------------------ scenarios

/// The `park` world commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Op {
	/// Parks the focused pane (⌃⇧↓).
	#[op("park")]
	Park,
	/// Opens the hand at rest on the first card.
	#[op("park hand")]
	Hand,
	/// Selects the hand's card `n` (1 is the first).
	#[op("park pick {n}")]
	Pick(usize),
	/// Deals the selected card (the first, with the hand closed).
	#[op("park deal")]
	Deal,
	/// Closes the hand at rest.
	#[op("park close")]
	Close,
	/// Rests the pile with its center `percent` of the way across the
	/// stage (50 is the middle), as sliding it there does.
	#[op("park at {percent}")]
	At(u8),
	/// Sizes the pile at `percent` of its own size (100; 50 to 200), as
	/// dragging a card up or down with the secondary button does.
	#[op("park size {percent}")]
	Size(u16),
}

impl Op {
	/// Runs it; `park` fails without a focused pane, `park hand` and
	/// `park deal` with nothing parked, `park pick` past the last card,
	/// `park at` past 100, `park size` outside 50 to 200.
	pub fn run(self, app: &mut Tern) -> Result<(), String> {
		app.render();
		match self {
			Self::Park => {
				let id = app
					.session
					.focus_id()
					.ok_or_else(|| String::from("no pane has focus"))?;
				park(app, id);
			},
			Self::Hand => {
				if app.session.park().is_empty() {
					return Err(String::from("nothing is parked"));
				}
				show(app, true);
			},
			Self::Pick(n) => {
				let pane = n
					.checked_sub(1)
					.and_then(|i| app.park.cards.get(i))
					.map(|c| c.pane)
					.ok_or_else(|| format!("the hand has no card {n}"))?;
				app.park.selected = Some(pane);
				mark_selected(app);
			},
			Self::Deal => {
				let pane = app
					.park
					.selected
					.filter(|_| app.park.open)
					.or_else(|| app.session.park().first())
					.ok_or_else(|| String::from("nothing is parked"))?;
				deal(app, pane);
				show(app, false);
			},
			Self::Close => show(app, false),
			Self::At(percent) => {
				if percent > 100 {
					return Err(format!("park at {percent}: past 100"));
				}
				pile::put(app, f32::from(percent) / 100.0);
			},
			Self::Size(percent) => {
				let size = f32::from(percent) / 100.0;
				let (least, most) = PARK_PILE_SIZE_RANGE;
				if !(least..=most).contains(&size) {
					return Err(format!("park size {percent}: outside 50 to 200"));
				}
				pile::size(app, size);
			},
		}
		Ok(())
	}
}

/// The deck for `state`: its cards in order with their stacks and states,
/// the pile's place and the hand.
pub fn state(app: &Tern) -> serde_json::Value {
	let s = &app.session;
	let park = s.park();
	let cards: Vec<serde_json::Value> = park
		.cards()
		.filter_map(|pane| {
			let p = s.pane(pane)?;
			let look = Look::of(s, p);
			Some(serde_json::json!({
				"pane": pane,
				"label": look.label,
				"stack": if park.calls(pane) { "calling" } else { "quiet" },
				"suit": look.suit.class(),
				"face": app.park.face(pane).is_some_and(|f| f.fragment.is_some()),
			}))
		})
		.collect();
	let selected = app
		.park
		.cards
		.iter()
		.position(|c| Some(c.pane) == app.park.selected);
	serde_json::json!({
		"cards": cards,
		"pile": pile::state(app),
		"hand": {
			"open": app.park.open,
			"pos": (app.park.pos * 100.0).round() / 100.0,
			"selected": selected,
		},
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_arc_centers_the_hand_and_parts_the_stacks() {
		let places = arc(1200.0, 120.0, 2, 1);
		assert_eq!(places.len(), 3);
		// Centered: the outer cards sit as far either side of the middle,
		// lower and turned outward alike.
		let (left, right) = (places[0], places[2]);
		assert!(((600.0 - left.0) - (right.0 - 600.0)).abs() < 0.01);
		assert!((left.1 - right.1).abs() < 0.01 && left.1 > 0.0);
		assert!(left.2 < 0.0 && right.2 > 0.0);
		// The stacks stand further apart than cards within one.
		assert!(places[2].0 - places[1].0 > places[1].0 - places[0].0);
	}

	#[test]
	fn a_crowded_hand_packs_its_cards_into_the_stage() {
		let places = arc(600.0, 120.0, 9, 3);
		let first = places.first().expect("cards").0;
		let last = places.last().expect("cards").0;
		assert!(first - 60.0 >= PAD - 0.5 && last + 60.0 <= 600.0 - PAD + 0.5);
	}

	#[test]
	fn a_lone_card_stands_upright_in_the_middle() {
		assert_eq!(arc(800.0, 120.0, 1, 0), [(400.0, 0.0, 0.0)]);
		assert_eq!(arc(800.0, 120.0, 0, 1), [(400.0, 0.0, 0.0)]);
	}

	/// A window of one tab split in two, laid out.
	fn split_app() -> (Tern, u64, u64) {
		use crate::view::commands::Command;

		let settings =
			crate::settings::Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let session = crate::session::Session::new(settings, std::env::temp_dir(), true);
		let mut app = Tern::new(session);
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		Command::SplitRight.run(&mut app);
		app.render();
		app.ui.update(1000.0);
		let [left, right] = leaves(&app)[..] else {
			panic!("two panes");
		};
		(app, left, right)
	}

	fn leaves(app: &Tern) -> Vec<u64> {
		app.session.tab().expect("a tab").root.leaves()
	}

	/// The window's post-layout pass: the size observers (the stage's sizes
	/// the pile), then the park's [`fit`].
	fn laid_out(app: &mut Tern) {
		app.ui.begin_layout_batch();
		stencil_ui::finish_layout(app, fit);
	}

	/// ⌃⇧↓ parks the focused pane; ⌃⇧↑ raises the hand on the first card and
	/// again deals it back beside the focused pane.
	#[test]
	fn parking_then_raising_twice_brings_the_pane_back() {
		use crate::view::commands::Command;

		let (mut app, left, right) = split_app();
		assert_eq!(app.session.focus_id(), Some(right));
		Command::ParkPane.run(&mut app);
		assert_eq!(leaves(&app), [left], "the split closed");
		assert_eq!(app.session.park().cards().collect::<Vec<_>>(), [right]);
		assert!(app.session.pane(right).is_some(), "its program runs on");

		Command::ParkedPanes.run(&mut app);
		assert!(app.park.open, "the hand rises");
		assert_eq!(app.park.selected, Some(right), "on the first card");

		Command::ParkedPanes.run(&mut app);
		assert!(!app.park.open, "dealing puts the hand away");
		assert_eq!(leaves(&app), [left, right]);
		assert_eq!(app.session.focus_id(), Some(right));
		assert!(app.session.park().is_empty());
	}

	/// The raised hand keeps the keys through renders: the focused pane
	/// doesn't take them back until ↓ puts the hand away.
	#[test]
	fn the_raised_hand_keeps_the_keys() {
		use stencil_ui::{InputEvent, Modifiers};

		use crate::view::commands::Command;

		let (mut app, left, _) = split_app();
		Command::ParkPane.run(&mut app);
		Command::ParkedPanes.run(&mut app);
		let hand = app.park.root();
		assert_eq!(app.ui.focused(), Some(hand));
		app.render();
		stage::focus_grid(&mut app);
		assert_eq!(app.ui.focused(), Some(hand), "the hand keeps the keys");
		Ui::handle_input(&mut app, InputEvent::KeyDown {
			key:      Key::Down,
			mods:     Modifiers::default(),
			repeat:   false,
			physical: Default::default(),
		});
		assert!(!app.park.open, "↓ puts the hand away");
		let grid = app.stage.grid(left).map(stencil_termview::Grid::root);
		let focused = app.ui.focused().expect("focus");
		assert!(
			grid.is_some_and(|g| app.ui.closest(focused, ".tv").is_some_and(|tv| tv == g)),
			"closing gives the keys back to the pane"
		);
	}

	/// A pane dragged onto the pile is parked; the pile takes it even with
	/// nothing parked yet.
	#[test]
	fn a_pane_dropped_on_the_pile_is_parked() {
		use stencil_ui::{DragData, DragOps, DropOp, InputEvent, Modifiers, input::DragKinds};

		use crate::view::panedrag::{self, Dragged, PAYLOAD};

		let (mut app, left, right) = split_app();
		panedrag::begin(&mut app, Dragged::Pane(left));
		let pile = app.ui.query_all(".pk-pile").expect("parses")[0];
		let r = app.ui.rect(pile);
		assert!(r.w > 0.0, "the pile shows while a pane is dragged");
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h - 20.0);
		let mods = Modifiers::default();
		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		input(&mut app, InputEvent::DragEnter { x, y, kinds, allowed: DragOps::MOVE, mods });
		assert_eq!(app.ui.input().drop_operation(), Some(DropOp::Move), "the pile takes it");
		let data = DragData { text: Some(format!("{PAYLOAD}{left}")), ..DragData::default() };
		input(&mut app, InputEvent::Drop { x, y, data, op: DropOp::Move });
		app.render();
		assert_eq!(leaves(&app), [right]);
		assert_eq!(app.session.park().cards().collect::<Vec<_>>(), [left]);
	}

	/// A card pressed and dragged out of the pile lands where the pane drag
	/// shows (here: left of the pane it is dropped on), and the press deals
	/// nothing by itself; the pile refuses its own card.
	#[test]
	fn a_card_dragged_out_of_the_pile_lands_where_it_is_dropped() {
		use stencil_ui::{
			DragData, DragOps, DropOp, InputEvent, Modifiers, Pointer, input::DragKinds,
		};

		use crate::view::panedrag::{Dragged, PAYLOAD};

		let (mut app, left, right) = split_app();
		park(&mut app, right);
		app.ui.update(2000.0);
		let card = app.ui.query_all(".pk-card").expect("parses")[0];
		let r = app.ui.rect(card);
		let (x, y) = (r.x + r.w / 2.0, r.y + 12.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		let button = PointerButton::Primary;
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x, y: y - 40.0, pointer, mods });
		assert_eq!(
			app.pane_drag.dragging(),
			Some(Dragged::Pane(right)),
			"the card left as a pane drag"
		);
		assert!(app.ui.has_class(card, "lifted"));
		assert_eq!(leaves(&app), [left], "the press dealt nothing");

		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let allowed = DragOps::MOVE;
		input(&mut app, InputEvent::DragEnter { x, y: y - 40.0, kinds, allowed, mods });
		assert_eq!(app.ui.input().drop_operation(), None, "the pile refuses its own card");

		let pane = app
			.ui
			.rect(app.stage.pane_root(left).expect("the pane's view"));
		let (x, y) = (pane.x + pane.w * 0.1, pane.y + pane.h / 2.0);
		input(&mut app, InputEvent::DragOver { x, y, allowed, mods });
		assert_eq!(app.ui.input().drop_operation(), Some(DropOp::Move), "the pane takes it");
		let data = DragData { text: Some(format!("{PAYLOAD}{right}")), ..DragData::default() };
		input(&mut app, InputEvent::Drop { x, y, data, op: DropOp::Move });
		app.render();
		assert_eq!(leaves(&app), [right, left]);
		assert!(app.session.park().is_empty());
		assert_eq!(app.session.focus_id(), Some(right));
		assert!(app.pane_drag.dragging().is_none());
	}

	/// The pointer resting near a pile card's outer edge keeps that card
	/// lifted while it rises, straightens and turns over: lifting it never
	/// takes the card out from under the pointer, which would drop it, lift
	/// it again and leave it flipping back and forth.
	#[test]
	fn a_pointed_pile_card_stays_lifted() {
		use stencil_ui::{InputEvent, Modifiers, Pointer};

		use crate::view::commands::Command;

		let (mut app, ..) = split_app();
		for _ in 0..2 {
			Command::SplitRight.run(&mut app);
			app.render();
		}
		for _ in 0..3 {
			Command::ParkPane.run(&mut app);
		}
		laid_out(&mut app);
		// The fan opens as cards join it.
		app.ui.update(2000.0);
		app.ui.update(3000.0);
		let first = app.session.park().first().expect("parked");
		let (bottom, angle, _) = pile::spot(&mut app, first).expect("in the pile");
		assert!(angle < 0.0, "the first card leans left");
		// Into the card's top, past where it stands once lifted.
		let (sin, cos) = angle.to_radians().sin_cos();
		let (up, out) = (75.0, -25.0);
		let (x, y) = (bottom[0] + up * sin + out * cos, bottom[1] - up * cos + out * sin);
		let pointer = Pointer::MOUSE;
		let mods = Modifiers::default();
		Ui::handle_input(&mut app, InputEvent::PointerMove { x, y, pointer, mods });
		let card = app.ui.query_all(".pk-card").expect("parses")[0];
		// A second and a half of frames: the lift, the turn and their ease.
		for frame in 1..=90_u32 {
			let now = 3000.0 + 16.0 * f64::from(frame);
			app.ui.update(now);
			tick(&mut app, now);
			Ui::update_hover(&mut app);
			let hovered = app.ui.query_all(".pk-card:hover").expect("parses");
			assert_eq!(hovered, [card], "the pointed card at {now} ms");
		}
		let face = app.ui.query_all(".pk-card .pk-c").expect("parses")[0];
		assert!(app.ui.has_class(face, "over"), "turned over to its title");
	}

	/// A card of the hand dragged past its neighbor takes that place in the
	/// deck and its press deals nothing; Esc puts a held card back, the hand
	/// staying open.
	#[test]
	fn a_card_dragged_along_the_hand_takes_the_place_it_is_dropped_in() {
		use stencil_ui::{InputEvent, Modifiers, Pointer};

		use crate::view::commands::Command;

		let (mut app, ..) = split_app();
		for _ in 0..2 {
			Command::SplitRight.run(&mut app);
			app.render();
		}
		for _ in 0..3 {
			Command::ParkPane.run(&mut app);
		}
		let tab = leaves(&app);
		let deck = |app: &Tern| app.session.park().cards().collect::<Vec<_>>();
		let [a, b, c] = deck(&app)[..] else {
			panic!("three cards");
		};
		show(&mut app, true);
		// The cards ease from the pile into their places.
		app.ui.update(2000.0);
		app.ui.update(3000.0);
		let rect = |app: &mut Tern, pane: u64| {
			let card = app.park.cards.iter().find(|c| c.pane == pane);
			let node = card.expect("in the hand").node;
			app.ui.rect(node)
		};
		let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		// Drags `pane`'s card right, just past `past`'s left edge.
		let drag = |app: &mut Tern, pane: u64, past: u64| {
			let (r, to) = (rect(app, pane), rect(app, past));
			let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
			input(app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
			input(app, InputEvent::PointerMove { x: x + to.x - r.x + 10.0, y, pointer, mods });
			(x + to.x - r.x + 10.0, y)
		};

		let (x, y) = drag(&mut app, a, b);
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(deck(&app), [b, a, c]);
		assert!(app.park.open, "the press dealt nothing");
		assert_eq!(leaves(&app), tab);
		app.ui.update(4000.0);
		app.ui.update(5000.0);

		let (x, y) = drag(&mut app, a, c);
		Ui::handle_input(&mut app, InputEvent::KeyDown {
			key: Key::Escape,
			mods,
			repeat: false,
			physical: Default::default(),
		});
		input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		app.render();
		assert_eq!(deck(&app), [b, a, c], "Esc put it back");
		assert!(app.park.open, "and kept the hand");
	}

	/// A card pressed and moved sideways slides the pile along the edge,
	/// which keeps that place; the card stays parked and its release deals
	/// nothing.
	#[test]
	fn a_card_moved_sideways_slides_the_pile() {
		use stencil_ui::{InputEvent, Modifiers, Pointer};

		let (mut app, left, right) = split_app();
		park(&mut app, right);
		laid_out(&mut app);
		app.ui.update(2000.0);
		let pile = app.ui.query_all(".pk-pile").expect("parses")[0];
		let before = app.ui.rect(pile);
		let card = app.ui.query_all(".pk-card").expect("parses")[0];
		let r = app.ui.rect(card);
		let (x, y) = (r.x + r.w / 2.0, r.y + 12.0);
		let (pointer, mods, button) = (Pointer::MOUSE, Modifiers::default(), PointerButton::Primary);
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x: x - 30.0, y: y - 4.0, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x: x - 200.0, y: y - 6.0, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x: x - 200.0, y: y - 6.0, button, pointer, mods });
		app.render();
		assert!(app.pane_drag.dragging().is_none(), "no pane drag");
		assert_eq!(leaves(&app), [left], "nothing dealt");
		assert_eq!(app.session.park().cards().collect::<Vec<_>>(), [right]);
		let after = app.ui.rect(pile);
		assert!((before.x - 200.0 - after.x).abs() < 0.5, "it followed the pointer");
		let stage = app.ui.rect(app.stage.root());
		let share = (after.x + after.w / 2.0 - stage.x) / stage.w;
		assert!((app.session.settings.park_pile - share).abs() < 1e-3, "and keeps that place");
	}

	/// A card dragged up with the secondary button grows the pile about its
	/// center, one dragged down shrinks it no smaller than its least, and the
	/// pile keeps that size; the press deals nothing.
	#[test]
	fn a_card_dragged_with_the_secondary_button_sizes_the_pile() {
		use stencil_ui::{InputEvent, Modifiers, Pointer};

		use crate::settings::PARK_PILE_SIZE_RANGE;

		let (mut app, left, right) = split_app();
		park(&mut app, right);
		laid_out(&mut app);
		app.ui.update(2000.0);
		let pile = app.ui.query_all(".pk-pile").expect("parses")[0];
		let before = app.ui.rect(pile);
		let card = app.ui.query_all(".pk-card").expect("parses")[0];
		let r = app.ui.rect(card);
		let (x, y) = (r.x + r.w / 2.0, r.y + 12.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let button = PointerButton::Secondary;
		let input = |app: &mut Tern, ev| Ui::handle_input(app, ev);
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x, y: y - 120.0, pointer, mods });
		app.render();
		let grown = app.ui.rect(pile);
		assert!((grown.w - 2.0 * before.w).abs() < 0.5, "120 px up doubles it");
		let middle = |r: gfx::Rect| r.x + r.w / 2.0;
		assert!((middle(grown) - middle(before)).abs() < 0.5, "about its center");
		assert!((grown.y + grown.h - before.y - before.h).abs() < 0.5, "on the edge");

		input(&mut app, InputEvent::PointerMove { x, y: y + 360.0, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x, y: y + 360.0, button, pointer, mods });
		app.render();
		assert_eq!(app.session.settings.park_pile_size, PARK_PILE_SIZE_RANGE.0);
		let shrunk = app.ui.rect(pile);
		assert!((shrunk.w - before.w * PARK_PILE_SIZE_RANGE.0).abs() < 0.5);
		assert!(app.pane_drag.dragging().is_none(), "no pane drag");
		assert_eq!(leaves(&app), [left], "nothing dealt");
		assert_eq!(app.session.park().cards().collect::<Vec<_>>(), [right]);
	}
}
