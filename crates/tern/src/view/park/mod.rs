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
//! ([`pile`]): only their tops show, like a hand of cards held low. A card
//! dragged out of the pile lands where a dragged pane would
//! ([`super::panedrag`]); a swap parks the pane it lands on.
//!
//! **The hand.** ⌃⇧↑ (Parked panes) is the tab peek from the other edge: the
//! stage slides up by the hand's height on `transform` alone (nothing
//! reflows) and the cards rise on an arc, stack 1 then stack 2, the first
//! card lifted. ←→ pick a card; ⏎ or ⌃⇧↑ again deals it into the current tab
//! beside its focused block (so does a click on a card, here or on the
//! pile); ⌫ closes its pane (guarded); Esc or ⌃⇧↓ goes back. Arrivals ease
//! on `--out`, exits take half as long; reduced motion jumps.
//!
//! **Faces.** A card shows its pane as it last looked ([`face`]): captured
//! as it is parked, then again as the hand opens, every [`REFRESH_MS`] while
//! it is open and whenever the pane's state changes.
//!
//! **Turning over.** A card's face shows its index (a card-form title's icon
//! and code, else its program's tile and title), its pane as it last looked
//! and its state; its back, its full title set large. The hand's selected
//! card turns over, as does the pile's card under the pointer ([`turn`]).

mod face;
mod pile;
mod turn;

use stencil_kit::motion::OUT;
use stencil_ui::{
	Event, Key, NodeId, PointerButton, TimerId, Ui,
	css::{Length, Property as P, TransformFn},
	ui,
};
use stencil_window::grammar::Grammar;

pub use self::pile::{dodge, lift, typed};
use self::{
	face::{Face, Taking, want_changed},
	turn::Turn,
};
use super::{Tern, deck, guard, peek, stage};
use crate::{
	layout::Place,
	session::{Alert, Pane},
};

/// The hand's arrival (ms), on `--out`.
const ARRIVE_MS: f64 = 420.0;
/// The hand's exit (ms): half the arrival.
const LEAVE_MS: f64 = 210.0;
/// How often an open hand refreshes faces whose panes changed (ms).
const REFRESH_MS: f64 = 1000.0;
/// The hand's narrowest and widest cards (px).
const CARD_W: (f32, f32) = (112.0, 148.0);
/// A card's height over its width (a playing card's 7:5).
const ASPECT: f32 = 1.4;
/// Inset of the hand from the stage's bottom and of the stacks' labels from
/// its top (px).
const PAD: f32 = 14.0;
/// The stacks' label row (px at the default font size).
const LABEL: f32 = 24.0;
/// Room over the cards for the selected one's lift (px, `park.css`).
const LIFT: f32 = 20.0;
/// The arc's radius: how far below the hand its cards turn about (px).
const RADIUS: f32 = 1400.0;
/// Space between neighboring cards, in card widths.
const SPACING: f32 = 0.78;
/// Extra space between the two stacks, in card widths.
const GROUP_GAP: f32 = 0.4;

/// The hand's measurements, from the stage's size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The stage (px).
	stage: [f32; 2],
	/// A card (px).
	card:  [f32; 2],
	/// The hand's height, which the stage moves up by (px).
	push:  f32,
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
	const fn of(p: &Pane) -> Self {
		match p.alert {
			Some(Alert::Exited(_)) => Self::Failed,
			Some(Alert::Done(status)) if status != 0 => Self::Failed,
			Some(Alert::Done(_) | Alert::Waiting | Alert::AgentDone) => Self::Calling,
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

/// A card's own index from a title in the card form
/// `<emoji> <CODE>: <title>` (an agent's titler can be asked for it): the
/// emoji and the code head the card's face in place of its program's tile
/// and title (the hand's cards repeat the code upside down in the far
/// corner), and the title goes on its back.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mark {
	/// One emoji picturing the work (a sequence of non-ASCII characters).
	emoji: String,
	/// 1-6 capitals or digits naming it.
	code:  String,
}

/// Splits `label` in the card form into its mark and the title after it.
fn mark(label: &str) -> Option<(Mark, &str)> {
	let (head, title) = label.split_once(": ")?;
	let (emoji, code) = head.split_once(' ')?;
	let title = title.trim();
	let emoji_ok = (1..=8).contains(&emoji.chars().count()) && emoji.chars().all(|c| !c.is_ascii());
	let code_ok = (1..=6).contains(&code.len())
		&& code
			.bytes()
			.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
	(emoji_ok && code_ok && !title.is_empty())
		.then(|| (Mark { emoji: emoji.to_owned(), code: code.to_owned() }, title))
}

/// What a card shows of its pane.
#[derive(Clone, Debug, PartialEq)]
struct Look {
	/// The pane's label (tooltips, names for assistive tech).
	label:  String,
	/// The title the card's back shows: the label without its [`Mark`].
	title:  String,
	/// The label's card-form index, when it has one.
	mark:   Option<Mark>,
	/// Its state dot.
	suit:   Suit,
	/// Its state in words (the hand's footer, tooltips).
	status: String,
	/// Its program's Deck tile.
	deck:   deck::Deck,
}

impl Look {
	/// Pane `p`'s look.
	fn of(p: &Pane) -> Self {
		// The suit carries the state: the tile wears no ring of its own.
		let card = deck::Card { busy: false, alert: false, ..deck::Card::of(p) };
		let label = p.label();
		let (mark, title) = match mark(&label) {
			Some((mark, title)) => (Some(mark), title.to_owned()),
			None => (None, label.clone()),
		};
		Self {
			label,
			title,
			mark,
			suit: Suit::of(p),
			status: status(p),
			deck: deck::Deck { cards: vec![card], axis: None, pips: 0 },
		}
	}
}

/// Pane `p`'s state in words.
fn status(p: &Pane) -> String {
	match p.alert {
		Some(Alert::Waiting) => String::from("waiting for you"),
		Some(Alert::AgentDone) => String::from("turn done"),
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
	/// The index's Deck tile (or emoji) host.
	deck:   NodeId,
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
	/// The back's title.
	title:  NodeId,
	/// The back's state line.
	note:   NodeId,
}

/// Mounts a card's parts into `host`: its face (`.pk-fr`) and its back
/// (`.pk-bk`).
fn mount_parts(ui: &mut Ui<Tern>, host: NodeId) -> Parts {
	let r = ui!(ui, host =>
		<div class="pk-c">
			<div class="pk-fr">
				<div class="pk-ix">
					<span ref=deck class="pk-dk"/>
					<span ref=name class="pk-n"/>
					<span class="pk-suit"/>
				</div>
				<div ref=face class="pk-face"><span ref=tile class="pk-tile"/></div>
				<div ref=state class="pk-st"/>
				<span ref=corner class="pk-corner" aria-hidden="true"/>
			</div>
			<div class="pk-bk" aria-hidden="true">
				<div ref=title class="pk-bt"/>
				<div ref=note class="pk-bs"/>
			</div>
		</div>
	);
	Parts {
		card:   r.root,
		deck:   r.deck,
		name:   r.name,
		face:   r.face,
		tile:   r.tile,
		state:  r.state,
		corner: r.corner,
		title:  r.title,
		note:   r.note,
	}
}

/// Shows `look` on `parts`; `before` is what they showed. A card-form title
/// puts its emoji where the Deck tile goes, its code in the name and the
/// corner (`.marked`) and the title on the back.
fn fill(ui: &mut Ui<Tern>, parts: Parts, look: &Look, before: Option<&Look>) {
	if before.is_none_or(|b| (&b.deck, &b.mark) != (&look.deck, &look.mark)) {
		for host in [parts.deck, parts.tile, parts.corner] {
			ui.clear_children(host);
		}
		deck::mount(ui, parts.tile, &look.deck, None);
		if let Some(mark) = &look.mark {
			ui!(ui, parts.deck => <span class="pk-emoji">{mark.emoji.clone()}</span>);
			ui!(ui, parts.corner => <span class="pk-bc">{mark.code.clone()}</span>);
		} else {
			deck::mount(ui, parts.deck, &look.deck, None);
			deck::mount(ui, parts.corner, &look.deck, None);
		}
		ui.toggle_class(parts.card, "marked", look.mark.is_some());
	}
	let name = look
		.mark
		.as_ref()
		.map_or(look.title.as_str(), |m| m.code.as_str());
	ui.set_text(parts.name, name);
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
	app.ui.set_painter(parts.face, painter);
}

/// A card in the hand.
struct Card {
	/// The pane.
	pane:  u64,
	/// `.pk-hc`.
	node:  NodeId,
	/// Its parts.
	parts: Parts,
	/// What it shows.
	look:  Option<Look>,
	/// Its turn: the selected card turns over.
	turn:  Turn,
}

/// The pile, the hand and the faces.
#[derive(Default)]
pub struct View {
	/// The resting pile.
	pile:     pile::Pile,
	/// `.pk-hand`.
	root:     NodeId,
	/// `.pk-hand-row`, the strip the cards rise in.
	row:      NodeId,
	/// The stacks' labels and their counts: parked, then needing you.
	labels:   [(NodeId, NodeId); 2],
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
	/// The hand's measurements.
	geometry: Geometry,
	/// The stage wears the hand's transform.
	moved:    bool,
	/// Each parked pane's face.
	faces:    Vec<Face>,
	/// Captures under way.
	taking:   Vec<Taking>,
	/// Panes whose faces wait for a capture, in order.
	due:      Vec<u64>,
	/// Parked panes without a face whose first capture was asked for (once:
	/// opening the hand asks again).
	tried:    Vec<u64>,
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
			<div class="pk-away" title="Back to the terminal  Esc"
				on:click={|app: &mut Tern, _| close(app)}/>
			<div ref=row class="pk-hand-row" role="listbox" aria-label="Parked panes">
				<span ref=quiet class="pk-gh">"Parked"<span ref=quiet_n class="pk-gk"/></span>
				<span ref=calling class="pk-gh calling">"Needs you"<span ref=calling_n class="pk-gk"/></span>
			</div>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	app.park.root = r.root;
	app.park.row = r.row;
	app.park.labels = [(r.quiet, r.quiet_n), (r.calling, r.calling_n)];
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
	app.park.motion = Motion::Still;
	app.park.pos = 0.0;
	for card in std::mem::take(&mut app.park.cards) {
		app.ui.remove(card.node);
	}
	apply(app);
}

/// Places the stage, the row and the pile for the current position.
fn apply(app: &mut Tern) {
	let p = app.park.pos.clamp(0.0, 1.0);
	let stage = app.stage.root();
	let View { root, row, geometry, .. } = app.park;
	let shown = p > 0.001;
	pile::away(app, shown);
	let ui = &mut app.ui;
	ui.toggle_class(root, "open", shown);
	ui.toggle_class(root, "at-rest", app.park.open && p >= 1.0);
	if !shown {
		if std::mem::take(&mut app.park.moved) {
			ui.style(stage).clear(P::Transform);
		}
		return;
	}
	app.park.moved = true;
	ui.style(stage)
		.set(P::Transform, TransformFn::translate_y(-geometry.push * p));
	ui.style(row)
		.set(P::Transform, TransformFn::translate_y((1.0 - p) * geometry.push))
		.set(P::Opacity, (p * 1.6).min(1.0));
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
	let [w, h] = app.ui.box_size(app.stage.root());
	let cw = (h * 0.2).clamp(CARD_W.0, CARD_W.1);
	let ch = cw * ASPECT;
	let push = PAD + LABEL * super::zoom::factor(app) + LIFT + ch + PAD;
	let geometry = Geometry { stage: [w, h], card: [cw, ch], push };
	if app.park.geometry == geometry {
		return;
	}
	app.park.geometry = geometry;
	app.ui
		.style(app.park.root)
		.var("--pk-push", Length::Px(push))
		.var("--pk-card-w", Length::Px(cw))
		.var("--pk-card-h", Length::Px(ch));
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
	let mut d = -(step * steps + gap) / 2.0;
	let mut out = Vec::with_capacity(n);
	for i in 0..n {
		let phi = d / RADIUS;
		out.push((width / 2.0 + RADIUS * phi.sin(), RADIUS * (1.0 - phi.cos()), phi.to_degrees()));
		d += step;
		if i + 1 == quiet {
			d += gap;
		}
	}
	out
}

/// Syncs the hand's cards with the deck: mounts new ones, drops gone ones,
/// places each on the arc and labels the stacks.
fn sync_cards(app: &mut Tern) {
	let park = app.session.park();
	let (quiet, calling) = (park.quiet.len(), park.calling.len());
	let order: Vec<u64> = park.cards().collect();
	let gone: Vec<Card> = {
		let cards = std::mem::take(&mut app.park.cards);
		let (keep, gone) = cards.into_iter().partition(|c| order.contains(&c.pane));
		app.park.cards = keep;
		gone
	};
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
	let places = arc(g.stage[0], g.card[0], quiet, calling);
	let top = PAD + LABEL * super::zoom::factor(app) + LIFT;
	for (i, (card, &(x, drop, turn))) in cards.iter_mut().zip(&places).enumerate() {
		let Some(look) = app.session.pane(card.pane).map(Look::of) else {
			continue;
		};
		let ui = &mut app.ui;
		#[expect(clippy::cast_possible_wrap, clippy::cast_possible_truncation, reason = "a handful")]
		let z = i as i32;
		ui.style(card.node)
			.set(P::Left, x - g.card[0] / 2.0)
			.set(P::Top, top + drop)
			.set(P::Transform, TransformFn::rotate(turn))
			.set(P::ZIndex, z);
		ui.toggle_class(card.node, "calling", i >= quiet);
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
	let ui = &mut app.ui;
	for ((node, number), (count, range)) in app
		.park
		.labels
		.into_iter()
		.zip([(quiet, 0..quiet), (calling, quiet..quiet + calling)])
	{
		ui.toggle_class(node, "off", count == 0);
		if count == 0 {
			continue;
		}
		ui.set_text(number, &count.to_string());
		let mid = places[range].iter().map(|p| p.0).sum::<f32>();
		#[expect(clippy::cast_precision_loss, reason = "a handful of cards")]
		let mid = mid / count as f32;
		ui.style(node).set(P::Left, mid);
	}
	if app.park.selected.is_none_or(|p| !order.contains(&p)) {
		app.park.selected = order.first().copied();
	}
	mark_selected(app);
}

/// Mounts pane `pane`'s card into the hand.
fn mount_card(app: &mut Tern, pane: u64) -> Card {
	let row = app.park.row;
	let ui = &mut app.ui;
	let node = ui!(ui, row =>
		<div class="pk-hc" role="option" aria-selected="false"
			on:click={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Primary {
					ev.stop();
					deal(app, pane);
				}
			}}/>
	)
	.root;
	let parts = mount_parts(ui, node);
	Card { pane, node, parts, look: None, turn: Turn::default() }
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
		#[expect(clippy::cast_possible_wrap, clippy::cast_possible_truncation, reason = "a handful")]
		let z = if sel { n as i32 } else { i as i32 };
		ui.style(card.node).set(P::ZIndex, z);
	}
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

/// Keys while the hand has focus: ←→ pick, Home/End the ends, ⏎ (Space)
/// deals, ⌫ closes the pane, Esc goes back; chords go on to the app's
/// shortcuts (⌃⇧↑ deals, ⌃⇧↓ goes back).
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.meta || ev.mods.ctrl {
		return;
	}
	match key {
		Key::Left | Key::Up => step(app, -1),
		Key::Right | Key::Down => step(app, 1),
		Key::Home => step(app, isize::MIN),
		Key::End => step(app, isize::MAX),
		Key::Enter | Key::Space => {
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
		Key::Escape => close(app),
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
	app.park.tried.retain(|p| parked.contains(p));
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

/// Post-layout pass: sizes the pile to the stage, then starts the next
/// waiting face capture.
pub fn fit(app: &mut Tern) {
	pile::fit(app);
	face::fit(app);
}

/// Scenario readiness: no face capture is under way or waiting, and the
/// hand and its cards are still.
pub const fn ready(app: &Tern) -> bool {
	app.park.taking.is_empty() && app.park.due.is_empty() && !app.park.moving() && !app.park.turning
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
	/// Moves the pile to the bottom left corner.
	#[op("park left")]
	Left,
	/// Moves the pile to the bottom right corner.
	#[op("park right")]
	Right,
}

impl Op {
	/// Runs it; `park` fails without a focused pane, `park hand` and
	/// `park deal` with nothing parked, `park pick` past the last card.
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
			Self::Left => pile::put(app, pile::Side::Left),
			Self::Right => pile::put(app, pile::Side::Right),
		}
		Ok(())
	}
}

/// The deck for `state`: its cards in order with their stacks and states,
/// the pile's side and the hand.
pub fn state(app: &Tern) -> serde_json::Value {
	let s = &app.session;
	let park = s.park();
	let cards: Vec<serde_json::Value> = park
		.cards()
		.filter_map(|pane| {
			let p = s.pane(pane)?;
			let look = Look::of(p);
			Some(serde_json::json!({
				"pane": pane,
				"label": look.label,
				"stack": if park.calls(pane) { "calling" } else { "quiet" },
				"suit": look.suit.class(),
				"face": app.park.face(pane).is_some_and(|f| f.shot.is_some()),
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
	fn a_card_form_title_splits_into_its_index_and_title() {
		let (m, title) = mark("🧪 FLAKY: Fix flaky park tests").expect("card form");
		assert_eq!(
			(m.emoji.as_str(), m.code.as_str(), title),
			("🧪", "FLAKY", "Fix flaky park tests")
		);
		// Variation selectors and digits.
		let (m, _) = mark("🗄️ Z3: Exclude z3 from bun test").expect("card form");
		assert_eq!((m.emoji.as_str(), m.code.as_str()), ("🗄️", "Z3"));
		// Ordinary titles keep their colon.
		assert!(mark("Fix: the parser").is_none());
		assert!(mark("🧪 Flaky: fix it").is_none(), "codes are capitals");
		assert!(mark("🧪 FLAKIEST: fix it").is_none(), "at most 6");
		assert!(mark("🖥️ REDRAW: Fix renderer clearing").is_some());
		assert!(mark("ab CD: two letters are no emoji").is_none());
		assert!(mark("🧪 FLAKY: ").is_none(), "a title follows");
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
		app.session.set_wake(std::sync::Arc::new(|| {}));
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
	/// doesn't take them back until it goes down.
	#[test]
	fn the_raised_hand_keeps_the_keys() {
		use crate::view::commands::Command;

		let (mut app, left, _) = split_app();
		Command::ParkPane.run(&mut app);
		Command::ParkedPanes.run(&mut app);
		let hand = app.park.root();
		assert_eq!(app.ui.focused(), Some(hand));
		app.render();
		stage::focus_grid(&mut app);
		assert_eq!(app.ui.focused(), Some(hand), "the hand keeps the keys");
		close(&mut app);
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

		use crate::view::panedrag::{self, PAYLOAD};

		let (mut app, left, right) = split_app();
		panedrag::begin(&mut app, left);
		let pile = app.ui.query_all(".pk-pile").expect("parses")[0];
		let r = app.ui.rect(pile);
		assert!(r.w > 0.0, "the pile shows while a pane is dragged");
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h - 20.0);
		let mods = Modifiers::default();
		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let input = |app: &mut Tern, ev| Ui::handle_input(app, |app: &mut Tern| &mut app.ui, ev);
		input(&mut app, InputEvent::DragEnter { x, y, kinds, allowed: DragOps::MOVE, mods });
		assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Move), "the pile takes it");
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

		use crate::view::panedrag::PAYLOAD;

		let (mut app, left, right) = split_app();
		park(&mut app, right);
		app.ui.update(2000.0);
		let card = app.ui.query_all(".pk-card").expect("parses")[0];
		let r = app.ui.rect(card);
		let (x, y) = (r.x + r.w / 2.0, r.y + 12.0);
		let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
		let input = |app: &mut Tern, ev| Ui::handle_input(app, |app: &mut Tern| &mut app.ui, ev);
		let button = PointerButton::Primary;
		input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		input(&mut app, InputEvent::PointerMove { x, y: y - 40.0, pointer, mods });
		assert_eq!(app.pane_drag.dragging(), Some(right), "the card left as a pane drag");
		assert!(app.ui.has_class(card, "lifted"));
		assert_eq!(leaves(&app), [left], "the press dealt nothing");

		let kinds = DragKinds { text: true, ..DragKinds::default() };
		let allowed = DragOps::MOVE;
		input(&mut app, InputEvent::DragEnter { x, y: y - 40.0, kinds, allowed, mods });
		assert_eq!(app.ui.input.drop_operation(), None, "the pile refuses its own card");

		let pane = app
			.ui
			.rect(app.stage.pane_root(left).expect("the pane's view"));
		let (x, y) = (pane.x + pane.w * 0.1, pane.y + pane.h / 2.0);
		input(&mut app, InputEvent::DragOver { x, y, allowed, mods });
		assert_eq!(app.ui.input.drop_operation(), Some(DropOp::Move), "the pane takes it");
		let data = DragData { text: Some(format!("{PAYLOAD}{right}")), ..DragData::default() };
		input(&mut app, InputEvent::Drop { x, y, data, op: DropOp::Move });
		app.render();
		assert_eq!(leaves(&app), [right, left]);
		assert!(app.session.park().is_empty());
		assert_eq!(app.session.focus_id(), Some(right));
		assert!(app.pane_drag.dragging().is_none());
	}
}
