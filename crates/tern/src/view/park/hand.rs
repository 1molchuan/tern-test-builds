//! The hand: the parked panes dealt out over the stage as a tableau.
//!
//! **Columns.** Each card goes to the column of its pane's standing
//! ([`Group`]): needs you, done, failed, working, idle. The selection starts
//! at the top of the leftmost occupied column. Within a column, the longest at
//! it first while under way, the most recent first once stopped. A column's
//! cards stand open while the stage has room for them ([`table`]); one too tall
//! for it shuts the cards it cannot open to their name and one line, never the
//! selected one.
//!
//! **Faces.** An open card says what its pane is up to ([`Digest`]): its
//! name and how long it has been in its state, where its plan stands (a box
//! a todo), what it does now, waits on or ended with, the trail of its last
//! tool calls (a tick each, taller the further it reached, red when it
//! failed) and how full its context is. No picture of the pane: the pile's
//! cards keep those, and the preview shows one. A compact receipt beneath
//! an agent's card lists its most changed folders.
//!
//! **The deal.** Opening deals the cards out of the pile one after another
//! ([`STAGGER_MS`]), column by column: each flies back up from its place in
//! the pile and turns over as it lands ([`turn::draw`]); then the plans and
//! trails fill in (`park.css`, under `.deal`). Putting the hand away flies them
//! back together in half the time. Scenarios opening it at rest show it
//! dealt.
//!
//! **Keys.** Every arrow moves the selection while there is another card
//! that way round: ↓↑ go to the next and the previous card, down each
//! column in turn and around the table's ends; →← to the card at the same
//! height in the next and the previous column that holds cards, around
//! the ends too (with one column, along it). Home and End pick the first
//! and the last card; ⏎ or Space deals the selected card into the current
//! tab, ⌫ closes its pane (guarded), Esc puts the hand away. A click on an
//! open card deals it; on a shut one, picks it, which opens it.
//!
//! **The preview.** The selected card's pane shows in a preview, and the
//! pointer resting on another card ([`DWELL_MS`]) shows that one's
//! pane as it looks now ([`face`]): a translucent ghost over the half of
//! the table the card is not in, its latest rows at their own size
//! ([`ghost`]). The pointer goes through it to the cards under it. New
//! pane output refreshes the preview on the next capture, independently of
//! the card summary’s timer.
//!
//! **Size.** The table is laid out in its own px ([`table`]) and wears the
//! interface's zoom; a stage larger than [`BASE`] scales it up a little
//! ([`grow`]).
//!
//! While it is open the hand reads its panes again every [`REFRESH_MS`]: a
//! chat is read once per version of its document ([`Chat`]).

use std::{fmt::Write as _, path::PathBuf};

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_kit::{Kbd, motion::OUT};
use stencil_math::{Size, Vec2};
use stencil_ui::{
	Event, Key, NodeId, PointerButton, Tag, TimerId, Ui,
	css::{Length, Property as P, TransformFn},
	gfx, ui,
};

use super::{
	Look, Tern,
	digest::{Chat, Digest, Reach, Receipt, Step, Tick, Went},
	face, pile,
	table::{self, COLUMNS, Entry, Slot, Table},
	turn,
};
use crate::{
	plugins::ops::agents::chat,
	view::{
		deck::{self, Deck},
		guard, peek, stage,
		standing::Group,
		zoom,
	},
};

/// A card's flight from the pile (ms), on `--out`.
const FLIGHT_MS: f64 = 320.0;
/// The delay between one card setting off and the next (ms).
const STAGGER_MS: f64 = 40.0;
/// The most the cards' delays add up to (ms): a big deck deals faster.
const DEAL_MS: f64 = 360.0;
/// The hand's exit (ms): a sheet's (`--leave-sheet`), about half its
/// arrival.
const LEAVE_MS: f64 = 180.0;
/// How far into a deal the preview starts rising in (ms, `park.css`
/// `.pk-look`).
const LOOK_IN_MS: f64 = 120.0;
/// The part of its flight a card turns over in.
const TURN: (f32, f32) = (0.35, 0.95);
/// Time for the last card’s meters to fill (ms).
const SETTLE_MS: f64 = 360.0;
/// How often the open hand reads its panes again (ms).
const REFRESH_MS: f64 = 1000.0;
/// The most todo boxes a plan draws apart; more join into one bar.
const BOXES: usize = 24;
/// Where a card not in the pile rises from: this far under its place.
const RISE: f32 = 80.0;
/// The average advance of a char of the cards' type (px, `park.css`: 11 px
/// sans), a little wide so a line that may not fit wraps.
const CHAR: f32 = 6.2;
/// The column width (px) under which cards keep to what matters most: no
/// time by the name, the context as its share alone.
const NARROW: f32 = 150.0;
/// The largest stage the table is drawn at its own size on (px at the
/// interface's zoom).
const BASE: Size = Size::new(1440.0, 860.0);
/// The most a large stage scales the table up.
const GROW: f32 = 1.2;
/// How long the pointer rests on a card before its preview shows (ms).
const DWELL_MS: f64 = 180.0;
/// How long the preview stays once the pointer left its card (ms): the way
/// to the next card does not blink it.
const LINGER_MS: f64 = 120.0;
/// The preview's caption (px, `park.css`).
const CAPTION: f32 = 26.0;
/// Room between the preview and the cards, the table's middle and edges.
const ASIDE: f32 = 12.0;
/// The least room (px) under the cards the preview takes before it ghosts
/// over them instead.
const ROOM: f32 = 160.0;

/// The stage and the zoom the hand is laid out for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The panel's top left in the viewport (px).
	origin: Vec2,
	/// The stage, in the panel's px.
	stage:  gfx::Rect,
	/// The table's zoom: the interface's ([`zoom::factor`]) times what a
	/// large stage adds ([`grow`]). The table's px are the stage's over it.
	zoom:   f32,
}

impl Geometry {
	/// The table's size, in its own px.
	fn table(self) -> Size {
		self.stage.size() / self.zoom
	}
}

/// How much a `stage` px stage scales the table up: by its lesser proportion
/// past [`BASE`], up to [`GROW`], in twentieths so a live resize lays it out
/// again only now and then (as the pile's does).
fn grow(stage: Size) -> f32 {
	let by = (stage.w / BASE.w).min(stage.h / BASE.h);
	(by.clamp(1.0, GROW) * 20.0).round() / 20.0
}

/// Where a card flies from when the hand opens, and back to when it closes:
/// its card in the pile, as a move, turn and scale of the card in its place
/// about its bottom center (the pile card's face's).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
	/// From its place to the pile card's (the table's px).
	by:    Vec2,
	/// The pile card's turn (degrees).
	turn:  f32,
	/// The pile card's width over its own.
	scale: f32,
}

impl Flight {
	/// A card rising from under its place: one the pile leaves out.
	const RISING: Self = Self { by: Vec2::new(0.0, RISE), turn: 0.0, scale: 0.6 };

	/// The transform `p` of the way from the pile (0) to its place (1).
	fn at(self, p: f32) -> Vec<TransformFn> {
		let k = 1.0 - p;
		vec![
			TransformFn::translate(self.by.x * k, self.by.y * k),
			TransformFn::rotate(self.turn * k),
			TransformFn::scale(self.scale * k + p),
		]
	}
}

/// A move between the pile (0) and the table (1).
#[derive(Clone, Copy, Debug, Default)]
struct Run {
	/// Where it set off.
	from:  f32,
	/// When (ms).
	start: f64,
	/// How long it takes (ms).
	ms:    f64,
}

impl Run {
	/// Where it is at `now` on its way `to`, and whether it got there.
	fn at(self, to: f32, now: f64) -> (f32, bool) {
		if self.ms <= 0.0 {
			return (to, true);
		}
		#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
		let t = ((now - self.start) / self.ms).clamp(0.0, 1.0) as f32;
		(self.from + (to - self.from) * OUT.evaluate(t), t >= 1.0)
	}
}

/// What a card shows.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// Its pane's name, icon and paper.
	look:   Look,
	/// The line under its name: its title when a code names it, else where
	/// it works.
	sub:    String,
	/// What its pane is up to.
	digest: Digest,
}

/// A card's parts.
#[derive(Clone, Copy, Debug)]
struct Parts {
	/// `.pk-c`, the card itself, which turns over.
	card:    NodeId,
	/// The face's icon host.
	icon:    NodeId,
	/// Its name: a card-form title's code, else the title.
	name:    NodeId,
	/// How long it has been in its state.
	at:      NodeId,
	/// The line under the name.
	sub:     NodeId,
	/// The plan's boxes.
	plan:    NodeId,
	/// The plan's row of words.
	step:    NodeId,
	/// How many todos are done.
	count:   NodeId,
	/// The todo under way.
	label:   NodeId,
	/// The block's few words.
	head:    NodeId,
	/// Its progress.
	percent: NodeId,
	/// What the block is about.
	line:    NodeId,
	/// The trail's row.
	trail:   NodeId,
	/// Its ticks.
	ticks:   NodeId,
	/// How many calls it counts.
	calls:   NodeId,
	/// The context meter.
	context: NodeId,
	/// Its fill.
	fill:    NodeId,
	/// Its percent.
	full:    NodeId,
	/// The pane’s changes receipt.
	receipt: NodeId,
	/// The shut card's line.
	sum:     NodeId,
	/// The back's icon host.
	bicon:   NodeId,
	/// The back's name.
	bname:   NodeId,
}

/// A card of the hand.
struct Card {
	/// The pane.
	pane:  u64,
	/// `.pk-hc`.
	node:  NodeId,
	/// Its parts.
	parts: Parts,
	/// What it shows; `None` before its first fill.
	shown: Option<Shown>,
	/// Its place on the table.
	slot:  Slot,
	/// How many lines its block gives what it is about ([`lines`]).
	lines: u8,
	/// Its way from the pile.
	from:  Flight,
	/// Its move along that way.
	run:   Run,
	/// 0 in the pile … 1 in its place.
	pos:   f32,
}

/// What the hand keeps of a pane's chat between reads.
struct Read {
	/// The pane.
	pane:    u64,
	/// The version of its document `chat` was read at.
	version: Option<u64>,
	/// Where its agent works.
	cwd:     PathBuf,
	/// What its chat says.
	chat:    Chat,
}

/// A column's head.
#[derive(Clone, Copy, Debug, Default)]
struct Head {
	/// `.pk-col`.
	node:  NodeId,
	/// How many cards it holds.
	count: NodeId,
	/// How many of them it leaves out.
	more:  NodeId,
	/// `.pk-slot`, where an empty column's cards would go.
	slot:  NodeId,
}

/// The hand's views and state.
#[derive(Default)]
pub(super) struct Hand {
	/// `.pk-hand`.
	root:     NodeId,
	/// `.pk-away`, the scrim over the stage.
	away:     NodeId,
	/// `.pk-table`, the stage's box.
	table:    NodeId,
	/// `.pk-tz`, the table's zoomed layer: what is on it is in its px.
	layer:    NodeId,
	/// `.pk-heads`, the columns' heads.
	heads_at: NodeId,
	/// The heads, in [`COLUMNS`]'s order.
	heads:    [Head; 5],
	/// `.pk-cards`, the cards' layer.
	cards_at: NodeId,
	/// `.pk-look`, the preview: its box, its caption's name and place, and
	/// its picture.
	look:     [NodeId; 4],
	/// The card the pointer is on.
	over:     Option<u64>,
	/// The pane the preview shows.
	looking:  Option<u64>,
	/// The preview's next step: showing once the pointer rested, or going
	/// once it left.
	look_due: Option<TimerId>,
	/// It is open (or opening).
	open:     bool,
	/// The scrim: 0 closed … 1 open.
	pos:      f32,
	/// How the scrim moves.
	scrim:    Run,
	/// The scrim or a card is on its way.
	moving:   bool,
	/// Its cards are dealt: one mounted now stands in its place at once.
	dealt:    bool,
	/// The selected card's pane.
	selected: Option<u64>,
	/// The card each column opens whatever its room: the one last selected
	/// there.
	picked:   [Option<u64>; 5],
	/// The height →← keep to over several columns (the table's px): the
	/// top of the card they set off from.
	level:    Option<f32>,
	/// The cards, in the tableau's order.
	cards:    Vec<Card>,
	/// What it is laid out for.
	geometry: Geometry,
	/// The cards' places.
	laid:     Table,
	/// The chats read.
	reads:    Vec<Read>,
	/// The next read of the panes.
	refresh:  Option<TimerId>,
	/// The end of the deal's settling.
	settle:   Option<TimerId>,
}

impl Hand {
	/// `.pk-hand`.
	pub(super) const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether it is open or on its way.
	pub(super) fn is_open(&self) -> bool {
		self.open || self.pos > 0.0
	}

	/// Whether it is up (not on its way down).
	pub(super) const fn raised(&self) -> bool {
		self.open
	}

	/// Whether it moves.
	pub(super) const fn moving(&self) -> bool {
		self.moving
	}

	/// The selected card's pane.
	pub(super) const fn selected(&self) -> Option<u64> {
		self.selected
	}

	/// The scrim's position: 0 closed … 1 open.
	pub(super) const fn pos(&self) -> f32 {
		self.pos
	}

	/// The cards' panes, in the tableau's order.
	pub(super) fn panes(&self) -> impl Iterator<Item = u64> + '_ {
		self.cards.iter().map(|c| c.pane)
	}

	/// The pane currently shown in the preview, or waiting for its first image.
	pub(super) const fn previewed(&self) -> Option<u64> {
		self.looking
	}

	/// The column pane `pane`'s card stands in.
	pub(super) fn group(&self, pane: u64) -> Option<Group> {
		let card = self.cards.iter().find(|c| c.pane == pane)?;
		Some(card.shown.as_ref()?.digest.group)
	}
}

/// Mounts the hand into the panel (after the stage).
pub(super) fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="pk-hand" tabindex="-1" aria-label={tr!("blocks.park.parked_panes")} on:keydown={keydown}>
			<div ref=away class="pk-away" title={tr!("blocks.park.back_to_the_terminal_esc")}
				on:click={|app: &mut Tern, _| close(app)}/>
			<div ref=table class="pk-table">
				<div ref=layer class="pk-tz">
					<div ref=heads class="pk-heads" aria-hidden="true"/>
					<div ref=cards class="pk-cards" role="listbox" aria-label={tr!("blocks.park.parked_panes")}/>
					<div class="pk-keys" aria-hidden="true">
						<span><Kbd key="←"/><Kbd key="→"/>{tr!("blocks.park.column")}</span>
						<span><Kbd key="↑"/><Kbd key="↓"/>{tr!("blocks.park.card")}</span>
						<span><Kbd key="⏎"/>{tr!("blocks.park.deal_into_this_tab")}</span>
						<span><Kbd key="⌫"/>{tr!("blocks.park.close_pane")}</span>
						<span><Kbd key="esc"/>{tr!("blocks.park.put_away")}</span>
					</div>
					<div ref=look class="pk-look" aria-hidden="true">
						<div class="pk-lc"><b ref=lookname/><span ref=lookplace/></div>
						<div ref=lookpic class="pk-lp"/>
					</div>
				</div>
			</div>
		</div>
	);
	stencil_kit::focus::contain(ui, r.root);
	let mut heads = [Head::default(); 5];
	for (head, group) in heads.iter_mut().zip(COLUMNS) {
		let h = ui!(ui, r.heads =>
			<div class="pk-col">
				<i class="pk-cd"/>
				<span class="pk-ch">{group.heading()}</span>
				<span ref=more class="pk-cm"/>
				<span ref=count class="pk-cn"/>
			</div>
		);
		let slot = ui!(ui, r.heads => <div class="pk-slot"/>).root;
		for node in [h.root, slot] {
			ui.set_attr(node, "data-group", group.key());
		}
		*head = Head { node: h.root, count: h.count, more: h.more, slot };
	}
	let hand = &mut app.park.hand;
	hand.root = r.root;
	hand.away = r.away;
	hand.table = r.table;
	hand.layer = r.layer;
	hand.heads_at = r.heads;
	hand.heads = heads;
	hand.cards_at = r.cards;
	hand.look = [r.look, r.lookname, r.lookplace, r.lookpic];
}

// ------------------------------------------------------------ opening

/// Opens the hand on the first card at the left; `deal` flies the cards out of
/// the pile, else it stands dealt at once (scenarios).
pub(super) fn open(app: &mut Tern, deal: bool) {
	if peek::is_open(app) {
		peek::show(app, peek::Level::Closed);
	}
	let hand = &mut app.park.hand;
	hand.open = true;
	hand.dealt = false;
	hand.selected = None;
	hand.picked = [None; 5];
	hand.level = None;
	sync(app);
	let root = app.park.hand.root;
	app.ui.focus(root);
	refresh_later(app);
	start(app, deal);
}

/// Sets the hand off toward where it is going: its cards one after another
/// when it opens with `deal`, all at once when it closes; without, it is
/// there.
fn start(app: &mut Tern, deal: bool) {
	let now = app.ui.now;
	let hand = &mut app.park.hand;
	let open = hand.open;
	let ms = match (deal, open) {
		(false, _) => 0.0,
		(true, true) => FLIGHT_MS,
		(true, false) => LEAVE_MS,
	};
	#[expect(clippy::cast_precision_loss, reason = "a deck's cards")]
	let stagger = STAGGER_MS.min(DEAL_MS / hand.cards.len().max(1) as f64);
	hand.scrim = Run { from: hand.pos, start: now, ms };
	for (i, card) in hand.cards.iter_mut().enumerate() {
		#[expect(clippy::cast_precision_loss, reason = "a deck's cards")]
		let delay = if open { stagger * i as f64 } else { 0.0 };
		card.run = Run { from: card.pos, start: now + delay, ms };
	}
	hand.moving = true;
	if let Some(timer) = hand.settle.take() {
		app.ui.cancel_timer(timer);
	}
	let root = hand.root;
	app.ui.toggle_class(root, "deal", deal && open);
	app.ui.remove_class(root, "at-rest");
	if deal && open {
		// The preview rises in with the cards rather than popping in once
		// the last has landed.
		if let Some(timer) = app.park.hand.look_due.take() {
			app.ui.cancel_timer(timer);
		}
		let timer = app.ui.after(LOOK_IN_MS, |app: &mut Tern| {
			app.park.hand.look_due = None;
			let hand = &app.park.hand;
			if hand.open {
				let target = hand.over.or(hand.selected);
				look(app, target);
			}
		});
		app.park.hand.look_due = Some(timer);
	}
	tick(app, now);
}

/// Reads the panes again in [`REFRESH_MS`], while the hand stays open.
fn refresh_later(app: &mut Tern) {
	if let Some(timer) = app.park.hand.refresh.take() {
		app.ui.cancel_timer(timer);
	}
	let timer = app.ui.after(REFRESH_MS, |app: &mut Tern| {
		app.park.hand.refresh = None;
		if app.park.hand.open {
			sync(app);
			refresh_later(app);
		}
	});
	app.park.hand.refresh = Some(timer);
}

/// Puts the hand away, its cards flying back to the pile; keyboard focus
/// goes back to the focused pane at once.
pub(super) fn close(app: &mut Tern) {
	if !app.park.hand.open {
		return;
	}
	app.park.hand.open = false;
	look(app, None);
	start(app, true);
	stage::focus_grid(app);
}

/// Opens (`open`) or closes the hand at rest, without motion (scenarios,
/// another overview opening over it).
pub(super) fn show(app: &mut Tern, open: bool) {
	if open {
		self::open(app, false);
	} else if app.park.hand.is_open() {
		app.park.hand.open = false;
		look(app, None);
		start(app, false);
	}
}

/// The stage resized: an open hand lays itself out for the new size once
/// the frame that measured it is laid out.
pub(super) fn resized(app: &mut Tern) {
	if !app.park.hand.open {
		return;
	}
	app.ui.after(0.0, |app: &mut Tern| {
		if app.park.hand.open {
			sync(app);
		}
	});
}

/// Advances the hand's motion; returns whether frames are needed.
pub(super) fn tick(app: &mut Tern, now: f64) -> bool {
	if !app.park.hand.moving {
		return false;
	}
	let Tern { ui, park, .. } = app;
	let hand = &mut park.hand;
	let to = f32::from(u8::from(hand.open));
	let (pos, mut there) = hand.scrim.at(to, now);
	hand.pos = pos;
	for card in &mut hand.cards {
		let (pos, landed) = card.run.at(to, now);
		there &= landed;
		if pos != card.pos {
			card.pos = pos;
			fly(ui, card);
		}
	}
	let shown = hand.is_open();
	ui.toggle_class(hand.root, "open", shown);
	ui.style(hand.away).set(P::Opacity, pos);
	ui.style(hand.heads_at).set(P::Opacity, pos);
	pile::away(app, shown);
	if !there {
		return true;
	}
	app.park.hand.moving = false;
	if app.park.hand.open {
		landed(app);
	} else {
		closed(app);
	}
	false
}

/// Shows `card` where its flight has it: on its way from the pile, back up
/// in its paper's color, then turning over to its face ([`TURN`], `.up`
/// once that shows) and landed (`.landed`).
fn fly(ui: &mut Ui<Tern>, card: &Card) {
	let p = card.pos;
	let landed = p >= 1.0;
	if landed {
		ui.style(card.node).clear(P::Transform);
	} else {
		ui.style(card.node).set(P::Transform, card.from.at(p));
	}
	let over = 1.0 - ((p - TURN.0) / (TURN.1 - TURN.0)).clamp(0.0, 1.0);
	// Smoothstep: the turn eases in and out of the flight.
	turn::draw(ui, card.parts.card, over * over * (3.0 - 2.0 * over));
	ui.toggle_class(card.node, "up", over < 0.5);
	ui.toggle_class(card.node, "landed", landed);
}

/// Every card is in its place; its meters finish filling.
fn landed(app: &mut Tern) {
	let root = app.park.hand.root;
	app.park.hand.dealt = true;
	app.ui.add_class(root, "at-rest");
	let hand = &app.park.hand;
	let target = hand.over.or(hand.selected);
	look(app, target);
	if app.ui.has_class(root, "deal") {
		let timer = app.ui.after(SETTLE_MS, move |app: &mut Tern| {
			app.park.hand.settle = None;
			app.ui.remove_class(root, "deal");
		});
		app.park.hand.settle = Some(timer);
	}
}

/// Back in the pile: drops the hand's cards and what it read, and has the
/// pile's faces that went stale meanwhile taken again.
fn closed(app: &mut Tern) {
	let Tern { ui, park, .. } = app;
	let hand = &mut park.hand;
	hand.pos = 0.0;
	hand.dealt = false;
	hand.selected = None;
	hand.over = None;
	ui.clear_painted(hand.look[3]);
	for card in std::mem::take(&mut hand.cards) {
		ui.remove(card.node);
	}
	hand.reads.clear();
	for timer in [hand.refresh.take(), hand.settle.take(), hand.look_due.take()]
		.into_iter()
		.flatten()
	{
		ui.cancel_timer(timer);
	}
	for class in ["open", "deal", "at-rest"] {
		ui.remove_class(hand.root, class);
	}
	pile::away(app, false);
	face::want_changed(app);
}

// ------------------------------------------------------------ reading

/// A parked pane as the hand read it.
struct Seen {
	/// The pane.
	pane:  u64,
	/// What its card shows.
	shown: Shown,
	/// When it came into its state.
	since: Option<Timestamp>,
	/// Its place in the deck.
	deck:  usize,
}

/// Reads the current session's parked panes, in the tableau's order: by
/// column, the longest at it first while under way, the most recent first
/// once stopped, then as they were parked.
fn read(app: &mut Tern) -> Vec<Seen> {
	let now = stencil_time::clock::now();
	let Tern { session: s, park, .. } = app;
	let hand = &mut park.hand;
	let parked: Vec<u64> = s.park().cards().collect();
	hand.reads.retain(|r| parked.contains(&r.pane));
	let mut seen = Vec::with_capacity(parked.len());
	for (deck, &pane) in parked.iter().enumerate() {
		let Some(p) = s.pane(pane) else {
			continue;
		};
		let read = chat(p).map(|surface| {
			let doc = surface.doc();
			let at = hand
				.reads
				.iter()
				.position(|r| r.pane == pane)
				.unwrap_or_else(|| {
					hand.reads.push(Read {
						pane,
						version: None,
						cwd: PathBuf::new(),
						chat: Chat::default(),
					});
					hand.reads.len() - 1
				});
			let read = &mut hand.reads[at];
			if read.cwd != p.dir.path {
				read.cwd.clone_from(&p.dir.path);
				read.version = None;
			}
			if read.version != Some(doc.version()) {
				read.chat = Chat::read(doc, &read.cwd);
				read.version = Some(doc.version());
			}
			at
		});
		let digest = Digest::of(s, p, read.map(|at| &hand.reads[at].chat), now);
		let look = Look::of(s, p);
		let sub = if look.code.is_some() {
			look.title.clone()
		} else {
			s.place(p).label
		};
		let since = digest.since;
		seen.push(Seen { pane, shown: Shown { look, sub, digest }, since, deck });
	}
	seen.sort_by(|a, b| {
		let (ga, gb) = (a.shown.digest.group, b.shown.digest.group);
		let by_time = if ga.under_way() {
			a.since.cmp(&b.since)
		} else {
			b.since.cmp(&a.since)
		};
		table::column(ga)
			.cmp(&table::column(gb))
			.then(by_time)
			.then(a.deck.cmp(&b.deck))
	});
	seen
}

// ------------------------------------------------------------ sync

/// Syncs the hand with the deck: reads the panes, mounts new cards, drops
/// gone ones, fills those whose panes changed and lays the table out.
pub(super) fn sync(app: &mut Tern) {
	sync_geometry(app);
	let seen = read(app);
	let old = std::mem::take(&mut app.park.hand.cards);
	let (mut kept, gone): (Vec<Card>, Vec<Card>) = old
		.into_iter()
		.partition(|c| seen.iter().any(|s| s.pane == c.pane));
	for card in gone {
		app.ui.remove(card.node);
	}
	let mut cards = Vec::with_capacity(seen.len());
	for seen in seen {
		let mut card = match kept.iter().position(|c| c.pane == seen.pane) {
			Some(at) => kept.swap_remove(at),
			None => mount_card(app, seen.pane),
		};
		if card.shown.as_ref() != Some(&seen.shown) {
			fill(&mut app.ui, &card, &seen.shown);
			card.shown = Some(seen.shown);
		}
		cards.push(card);
	}
	let hand = &mut app.park.hand;
	hand.cards = cards;
	// Keep the selection on its card, or start in the leftmost occupied column.
	if hand.selected.is_none_or(|pane| hand.group(pane).is_none()) {
		hand.selected = hand.cards.first().map(|c| c.pane);
	}
	if let Some(pane) = hand.selected
		&& let Some(group) = hand.group(pane)
	{
		hand.picked[table::column(group)] = Some(pane);
	}
	lay(app);
	if let Some(pane) = app.park.hand.looking
		&& app.park.hand.group(pane).is_none()
	{
		look(app, None);
	}
}

/// Measures the stage and the zoom, and sizes the table for them.
fn sync_geometry(app: &mut Tern) {
	let panel = app.ui.rect(app.regions.panel);
	let s = app.ui.rect(app.stage.root());
	let ui_zoom = zoom::factor(app).max(0.01);
	let geometry = Geometry {
		origin: panel.origin(),
		stage:  gfx::Rect::from_origin_size(s.origin() - panel.origin(), s.size()),
		zoom:   ui_zoom * grow(s.size() / ui_zoom),
	};
	let hand = &mut app.park.hand;
	if hand.geometry == geometry {
		return;
	}
	hand.geometry = geometry;
	let size = geometry.table();
	let (table, layer) = (hand.table, hand.layer);
	let stage = geometry.stage;
	app.ui
		.style(table)
		.set(P::Left, stage.x)
		.set(P::Top, stage.y)
		.set(P::Width, stage.w)
		.set(P::Height, stage.h);
	app.ui
		.style(layer)
		.set(P::Zoom, geometry.zoom)
		.set(P::Width, size.w)
		.set(P::Height, size.h);
}

/// How many lines a card `wide` px gives `line`, what its block is about:
/// none when that only repeats one of the card's `names` (a shell's
/// command), two when one does not hold it.
fn lines(line: &str, names: [&str; 2], wide: f32) -> u8 {
	let said = line.strip_prefix("$ ").unwrap_or(line);
	if line.is_empty() || names.contains(&said) {
		return 0;
	}
	// The face's and the block's paddings (`park.css`).
	let fits = ((wide - 36.0) / CHAR).floor();
	#[expect(clippy::cast_precision_loss, reason = "a line's chars")]
	let long = line.chars().count() as f32 > fits;
	if long { 2 } else { 1 }
}

/// A card's height when open, by the rows its face shows (`park.css`); its
/// block gives `lines` lines to what it is about.
fn height(digest: &Digest, lines: u8) -> f32 {
	// The name, the line under it and the paddings; the block's margin,
	// paddings and few words.
	let mut height = 62.0 + 36.0 + 14.0 * f32::from(lines);
	if !digest.plan.steps.is_empty() {
		height += 36.0;
	}
	if !digest.trail.is_empty() {
		height += 28.0;
	}
	if digest.context.is_some() {
		height += 22.0;
	}
	if let Some(receipt) = &digest.receipt {
		let rows = receipt.folders.len() + usize::from(receipt.more > 0);
		// Top margin and vertical padding, then the 18 px rows in park.css.
		height += [16.0, 34.0, 52.0, 70.0][rows];
	}
	height
}

/// Places the cards and column headings.
fn lay(app: &mut Tern) {
	let hand = &mut app.park.hand;
	let stage = hand.geometry.table();
	let counts = COLUMNS.map(|group| {
		let shown = hand.cards.iter().filter_map(|card| card.shown.as_ref());
		shown.filter(|shown| shown.digest.group == group).count()
	});
	let (_, wide) = table::columns(stage.w, counts);
	for card in &mut hand.cards {
		card.lines = card.shown.as_ref().map_or(1, |shown| {
			lines(&shown.digest.line, [&shown.look.label, &shown.look.title], wide)
		});
	}
	let hand = &app.park.hand;
	let entries: Vec<Entry> = hand
		.cards
		.iter()
		.filter_map(|card| {
			let digest = &card.shown.as_ref()?.digest;
			Some(Entry { pane: card.pane, group: digest.group, height: height(digest, card.lines) })
		})
		.collect();
	let laid = table::deal(stage, &entries, hand.picked);
	place_cards(app, &laid);
	place_heads(app, &laid);
	mark(app);
	app.park.hand.laid = laid;
	draw_look(app);
}

/// Stands every card in its slot of `laid`, and sets its way from the
/// pile.
fn place_cards(app: &mut Tern, laid: &Table) {
	let g = app.park.hand.geometry;
	app.ui
		.toggle_class(app.park.hand.table, "narrow", laid.width < NARROW);
	for at in 0..app.park.hand.cards.len() {
		let Some(&slot) = laid.slots.get(at) else {
			continue;
		};
		let pane = app.park.hand.cards[at].pane;
		// Its bottom center in its place (viewport px), which it turns and
		// scales about.
		let base = Vec2::new(
			g.origin.x + g.stage.x + (slot.left + laid.width / 2.0) * g.zoom,
			g.origin.y + g.stage.y + (slot.top + slot.height) * g.zoom,
		);
		let from = pile::spot(app, pane).map_or(Flight::RISING, |(spot, turn, width)| Flight {
			by: (spot - base) / g.zoom,
			turn,
			scale: width / (laid.width * g.zoom).max(1.0),
		});
		let Tern { ui, park, .. } = app;
		let card = &mut park.hand.cards[at];
		card.slot = slot;
		card.from = from;
		ui.style(card.node)
			.set(P::Left, slot.left)
			.set(P::Top, slot.top)
			.set(P::Width, laid.width)
			.set(P::Height, slot.height)
			.set(P::ZIndex, i32::try_from(at).unwrap_or(i32::MAX));
		ui.toggle_class(card.node, "shut", !slot.open);
		ui.toggle_class(card.node, "out", !slot.shown);
		ui.toggle_class(card.node, "pk-l0", card.lines == 0);
		ui.toggle_class(card.node, "pk-l2", card.lines == 2);
		fly(ui, card);
	}
}

/// Puts the columns' heads over `laid`'s columns, with their counts.
fn place_heads(app: &mut Tern, laid: &Table) {
	let Tern { ui, park, .. } = app;
	for (head, column) in park.hand.heads.iter().zip(&laid.columns) {
		ui.toggle_class(head.node, "off", !column.shown);
		ui.toggle_class(head.node, "none", column.cards == 0);
		ui.toggle_class(head.slot, "off", !column.shown || column.cards > 0);
		if !column.shown {
			continue;
		}
		ui.style(head.node)
			.set(P::Left, column.left)
			.set(P::Width, laid.width);
		ui.style(head.slot)
			.set(P::Left, column.left)
			.set(P::Width, laid.width);
		ui.set_text(head.count, &column.cards.to_string());
		let more = if column.hidden > 0 {
			format!("{} more", column.hidden)
		} else {
			String::new()
		};
		ui.set_text(head.more, &more);
	}
}

// ------------------------------------------------------------ cards

/// Mounts pane `pane`'s card: its face (`.pk-fr`) and its back (`.pk-bk`).
/// A card joining a hand already dealt stands in its place at once.
fn mount_card(app: &mut Tern, pane: u64) -> Card {
	let layer = app.park.hand.cards_at;
	let dealt = app.park.hand.dealt;
	let ui = &mut app.ui;
	let r = ui!(ui, layer =>
		<div class="pk-hc" role="option" aria-selected="false"
			on:pointerenter={move |app: &mut Tern, _| hover(app, pane, true)}
			on:pointerleave={move |app: &mut Tern, _| hover(app, pane, false)}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Primary {
					ev.stop();
					press(app, pane);
				}
			}}>
			<div ref=card class="pk-c">
				<div class="pk-fr pk-tf">
					<div class="pk-th">
						<span ref=icon class="pk-ti"/>
						<span ref=name class="pk-n"/>
						<span ref=at class="pk-at"/>
					</div>
					<div ref=sub class="pk-tt"/>
					<div ref=sum class="pk-sum"/>
					<div ref=plan class="pk-plan" aria-hidden="true"/>
					<div ref=step class="pk-step"><b ref=count/><span ref=label/></div>
					<div class="pk-now">
						<div class="pk-nh"><span ref=head/><span ref=percent class="pk-np"/></div>
						<div ref=line class="pk-nl"/>
					</div>
					<div ref=trail class="pk-trail">
						<span ref=ticks class="pk-ticks" aria-hidden="true"/>
						<span ref=calls class="pk-calls"/>
					</div>
					<div ref=context class="pk-ctx">
						<span class="pk-cx">{tr!("blocks.park.ctx")}</span>
						<span class="pk-cb"><i ref=fill/></span>
						<span ref=full class="pk-cp"/>
					</div>
					<div ref=receipt class="pk-receipt"/>
				</div>
				<div class="pk-bk pk-tb" aria-hidden="true">
					<span ref=bicon class="pk-ic"/>
					<span ref=bname class="pk-n"/>
				</div>
			</div>
		</div>
	);
	let parts = Parts {
		card:    r.card,
		icon:    r.icon,
		name:    r.name,
		at:      r.at,
		sub:     r.sub,
		plan:    r.plan,
		step:    r.step,
		count:   r.count,
		label:   r.label,
		head:    r.head,
		percent: r.percent,
		line:    r.line,
		trail:   r.trail,
		ticks:   r.ticks,
		calls:   r.calls,
		context: r.context,
		fill:    r.fill,
		full:    r.full,
		receipt: r.receipt,
		sum:     r.sum,
		bicon:   r.bicon,
		bname:   r.bname,
	};
	Card {
		pane,
		node: r.root,
		parts,
		shown: None,
		slot: Slot::default(),
		lines: 1,
		from: Flight::RISING,
		run: Run::default(),
		pos: f32::from(u8::from(dealt)),
	}
}

/// Shows `shown` on `card`, in place of what it showed.
fn fill(ui: &mut Ui<Tern>, card: &Card, shown: &Shown) {
	let (parts, before) = (card.parts, card.shown.as_ref());
	let (look, digest) = (&shown.look, &shown.digest);
	if before.is_none_or(|b| (&b.look.icon, &b.look.code) != (&look.icon, &look.code)) {
		for host in [parts.icon, parts.bicon] {
			ui.clear_children(host);
		}
		let tile = Deck { cards: vec![look.icon], ..Deck::default() };
		deck::mount(ui, parts.icon, &tile, None);
		deck::face(ui, parts.bicon, &look.icon);
		ui.toggle_class(parts.card, "marked", look.code.is_some());
	}
	let name = look.code.as_deref().unwrap_or(&look.title);
	ui.set_text(parts.name, name);
	ui.set_text(parts.bname, name);
	ui.set_text(parts.sub, &shown.sub);
	ui.set_text(parts.at, &digest.at);
	ui.set_attr(card.node, "data-group", digest.group.key());
	for suit in super::Suit::ALL {
		ui.toggle_class(parts.card, suit.class(), suit == look.suit);
	}
	// The plan: a box a todo, then how many are done and the one under way.
	let plan = &digest.plan;
	if before.is_none_or(|b| b.digest.plan.steps != plan.steps) {
		ui.clear_children(parts.plan);
		for step in &plan.steps {
			let node = ui.create(Tag::I);
			ui.add_class(node, match step {
				Step::Done => "d",
				Step::Now => "n",
				Step::Todo => "t",
			});
			ui.append(parts.plan, node);
		}
		ui.toggle_class(parts.plan, "many", plan.steps.len() > BOXES);
	}
	for row in [parts.plan, parts.step] {
		ui.toggle_class(row, "off", plan.steps.is_empty());
	}
	ui.set_text(parts.count, &format!("{}/{}", plan.done(), plan.steps.len()));
	ui.set_text(parts.label, &plan.label);
	// The block.
	ui.set_text(parts.head, &digest.head);
	ui.set_text(
		parts.percent,
		&digest
			.percent
			.map_or_default(|p| tr!("blocks.park.p", p = p)),
	);
	ui.set_text(parts.line, &digest.line);
	ui.set_attr(parts.line, "title", digest.line.clone());
	// The trail.
	if before.is_none_or(|b| b.digest.trail != digest.trail) {
		ui.clear_children(parts.ticks);
		let last = digest.trail.len().saturating_sub(1);
		for (i, tick) in digest.trail.iter().enumerate() {
			let node = ui.create(Tag::I);
			ui.add_class(node, reach(*tick));
			ui.toggle_class(node, "bad", tick.went == Went::Wrong);
			ui.toggle_class(node, "now", i == last && tick.went == Went::Running);
			ui.append(parts.ticks, node);
		}
	}
	ui.toggle_class(parts.trail, "off", digest.trail.is_empty());
	let calls = match digest.calls {
		0 => String::new(),
		n => tr!("blocks.park.call_count", count = n),
	};
	ui.set_text(parts.calls, &calls);
	ui.toggle_class(parts.context, "off", digest.context.is_none());
	if let Some(context) = digest.context {
		let percent = (context * 100.0).round();
		ui.style(parts.fill).set(P::Width, Length::Percent(percent));
		ui.set_text(parts.full, &tr!("blocks.park.percent", percent = percent));
		let level = match context {
			c if c >= 0.9 => "bad",
			c if c >= 0.75 => "warn",
			_ => "",
		};
		ui.set_attr(parts.context, "data-level", level);
	}
	if before.is_none_or(|b| b.digest.receipt != digest.receipt) {
		fill_receipt(ui, parts.receipt, digest.receipt.as_deref());
	}
	// A shut card's line: where its plan stands, and what it is at.
	let at = if digest.line.is_empty() {
		&digest.head
	} else {
		&digest.line
	};
	let sum = if plan.steps.is_empty() {
		at.clone()
	} else {
		format!("{}/{} · {at}", plan.done(), plan.steps.len())
	};
	ui.set_text(parts.sum, &sum);
	let mut label = format!("{}, {}, {}", look.label, digest.group.heading(), digest.head);
	if !digest.line.is_empty() {
		let _ = write!(label, ": {}", digest.line);
	}
	ui.set_attr(card.node, "aria-label", label);
}

/// Shows a pane’s folder receipt, or hides its box when it has no edits.
fn fill_receipt(ui: &mut Ui<Tern>, node: NodeId, receipt: Option<&Receipt>) {
	ui.clear_children(node);
	ui.toggle_class(node, "off", receipt.is_none());
	let Some(receipt) = receipt else {
		return;
	};
	for folder in &receipt.folders {
		let added = (folder.added > 0).then(|| format!("+{}", folder.added));
		let removed = (folder.removed > 0).then(|| format!("−{}", folder.removed));
		ui!(ui, node =>
			<div class="pk-receipt-row">
				<span class="pk-receipt-dir" title={folder.label.clone()}>{folder.label.as_str()}</span>
				<span class="pk-receipt-add">{added.unwrap_or_default()}</span>
				<span class="pk-receipt-del">{removed.unwrap_or_default()}</span>
			</div>
		);
	}
	if receipt.more > 0 {
		let suffix = if receipt.more == 1 {
			"folder"
		} else {
			"folders"
		};
		ui!(ui, node => <div class="pk-receipt-more">{format!("+{} more {suffix}", receipt.more)}</div>);
	}
}

/// The class of `tick`'s height on a trail.
const fn reach(tick: Tick) -> &'static str {
	match tick.reach {
		Reach::Read => "r",
		Reach::Run => "m",
		Reach::Edit => "e",
	}
}

// ------------------------------------------------------------ selection

/// Marks the selected card.
fn mark(app: &mut Tern) {
	let Tern { ui, park, .. } = app;
	let hand = &park.hand;
	for card in &hand.cards {
		let selected = Some(card.pane) == hand.selected;
		ui.toggle_class(card.node, "sel", selected);
		ui.set_attr(card.node, "aria-selected", if selected { "true" } else { "false" });
	}
}

/// Selects pane `pane`'s card, which opens if its column had shut it.
pub(super) fn select(app: &mut Tern, pane: u64) {
	let hand = &mut app.park.hand;
	let Some(group) = hand.group(pane) else {
		return;
	};
	hand.selected = Some(pane);
	hand.picked[table::column(group)] = Some(pane);
	hand.level = None;
	lay(app);
	// The preview follows the selection while the pointer rests on no card.
	if app.park.hand.over.is_none() {
		look(app, Some(pane));
	}
}

/// A click on pane `pane`'s card: an open one is dealt, a shut one picked.
fn press(app: &mut Tern, pane: u64) {
	let hand = &app.park.hand;
	if !hand.open {
		return;
	}
	let open = hand.cards.iter().any(|c| c.pane == pane && c.slot.open);
	if open {
		super::deal(app, pane);
	} else {
		select(app, pane);
	}
}

/// Moves the selection one card back or on (`by`) in the tableau's order:
/// down each column in turn, around the table's ends.
fn along(app: &mut Tern, by: isize) {
	let hand = &app.park.hand;
	let n = hand.cards.len();
	let Some(at) = hand
		.cards
		.iter()
		.position(|c| Some(c.pane) == hand.selected)
	else {
		return;
	};
	let to = at.checked_add_signed(by).map_or(n - 1, |to| to % n);
	let pane = hand.cards[to].pane;
	select(app, pane);
}

/// Moves the selection one column back or on (`by`) among those holding
/// cards, around the table's ends, to the card standing nearest the height
/// of the one it set off from (so going back comes back to that card); a
/// table of one column moves along it instead.
fn across(app: &mut Tern, by: isize) {
	let hand = &app.park.hand;
	let columns: Vec<Group> = COLUMNS
		.into_iter()
		.filter(|&group| hand.cards.iter().any(|c| hand.group(c.pane) == Some(group)))
		.collect();
	let from = hand.cards.iter().find(|c| Some(c.pane) == hand.selected);
	let at = from.and_then(|card| {
		let now = hand.group(card.pane)?;
		Some((card.slot.top, columns.iter().position(|&group| group == now)?))
	});
	let Some((top, at)) = at else {
		return;
	};
	let n = columns.len();
	if n < 2 {
		return along(app, by);
	}
	let level = hand.level.unwrap_or(top);
	let to = columns[at.checked_add_signed(by).map_or(n - 1, |to| to % n)];
	let nearest = hand
		.cards
		.iter()
		.filter(|c| c.slot.shown && hand.group(c.pane) == Some(to))
		.min_by(|a, b| {
			let off = |card: &Card| (card.slot.top - level).abs();
			off(a).total_cmp(&off(b))
		});
	if let Some(pane) = nearest.map(|card| card.pane) {
		select(app, pane);
		app.park.hand.level = Some(level);
	}
}

/// Keys while the hand has focus (see the module docs); chords go on to
/// the app's shortcuts (⌃⇧↑ deals, ⌃⇧↓ puts the hand away).
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	match key {
		Key::Left => across(app, -1),
		Key::Right => across(app, 1),
		Key::Up => along(app, -1),
		Key::Down => along(app, 1),
		Key::Home | Key::End => {
			let cards = &app.park.hand.cards;
			let card = if key == Key::Home {
				cards.first()
			} else {
				cards.last()
			};
			if let Some(pane) = card.map(|card| card.pane) {
				select(app, pane);
			}
		},
		Key::Enter | Key::Space => {
			if let Some(pane) = app.park.hand.selected {
				super::deal(app, pane);
			}
		},
		Key::Backspace | Key::Delete => {
			if let Some(pane) = app.park.hand.selected {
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

// ------------------------------------------------------------ the preview

/// The pointer comes onto (`on`) or leaves pane `pane`'s card: its preview
/// shows once the pointer rested there ([`DWELL_MS`]; at once in place of
/// another card's), and goes a moment after it left ([`LINGER_MS`]).
fn hover(app: &mut Tern, pane: u64, on: bool) {
	let hand = &mut app.park.hand;
	if on {
		hand.over = Some(pane);
	} else if hand.over == Some(pane) {
		hand.over = None;
	} else {
		return;
	}
	let (over, looking) = (hand.over.or(hand.selected), hand.looking);
	if let Some(timer) = hand.look_due.take() {
		app.ui.cancel_timer(timer);
	}
	if over == looking {
		return;
	}
	if on && looking.is_some() {
		return look(app, over);
	}
	let wait = if on { DWELL_MS } else { LINGER_MS };
	let timer = app.ui.after(wait, |app: &mut Tern| {
		app.park.hand.look_due = None;
		let hand = &app.park.hand;
		let target = hand.over.or(hand.selected);
		look(app, target);
	});
	app.park.hand.look_due = Some(timer);
}

/// Shows pane `pane`'s preview, or with none (and while the hand is on its
/// way down) hides it; while it deals the preview comes in with the cards,
/// at the place its card lands ([`LOOK_IN_MS`]). [`face::refresh_preview`]
/// queues a capture if its contents changed.
fn look(app: &mut Tern, pane: Option<u64>) {
	let hand = &mut app.park.hand;
	let before = hand.looking;
	hand.looking = pane.filter(|_| hand.open);
	if let Some(selected) = hand.looking.filter(|p| Some(*p) != before) {
		face::selected_preview(app, selected);
	} else {
		face::refresh_preview(app);
	}
	draw_look(app);
}

/// Pane `pane`'s picture was taken: the preview showing that pane draws it.
pub(super) fn pictured(app: &mut Tern, pane: u64) {
	if app.park.hand.previewed() == Some(pane) {
		draw_look(app);
	}
}

/// Where the preview goes and how large it draws its pane ([`ghost`]), in
/// the table's px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ghost {
	left:   f32,
	top:    f32,
	width:  f32,
	/// The picture's height, under the caption.
	height: f32,
	/// Table px per pane px.
	scale:  f32,
}

/// The preview of a pane whose content is `content` px on a `table` px
/// table drawn at `zoom`, whose columns' cards end at `clears`: in the free
/// room under a run of neighbouring columns (out to the table's edges at
/// its ends), the run showing the most of the pane at the largest size,
/// nearest `card` on a tie. The pane draws at its own size on screen,
/// smaller only to fit the run's width, centered there on the keys' line,
/// cut to its latest rows. With no run [`ROOM`] tall, a ghost over the half
/// of the table the card is not in (the foot, unless the card sits low).
fn ghost(table: Size, zoom: f32, content: Size, clears: &[table::Clear], card: gfx::Rect) -> Ghost {
	let (w, h) = (table.w, table.h);
	let full = 1.0 / zoom;
	let floor = h - table::KEYS - ASIDE;
	let card_x = card.center().x;
	// The pane at the most room `left..right` gives it, centered there and
	// on the keys' line, its rows below `top` cut.
	let fit = |left: f32, right: f32, top: f32| {
		let scale = full.min((right - left) / content.w.max(1.0));
		let width = content.w * scale;
		let height = (content.h * scale).min((floor - top - CAPTION).max(0.0));
		Ghost {
			left: (left + right - width) / 2.0,
			top: floor - CAPTION - height,
			width,
			height,
			scale,
		}
	};
	let mut best: Option<(f32, f32, Ghost)> = None;
	for i in 0..clears.len() {
		for j in i..clears.len() {
			let left = if i == 0 { table::PAD } else { clears[i].left };
			let right = if j + 1 == clears.len() {
				w - table::PAD
			} else {
				clears[j].right
			};
			let top = clears[i..=j].iter().map(|c| c.foot).fold(0.0, f32::max) + ASIDE;
			if floor - top - CAPTION < ROOM {
				continue;
			}
			let at = fit(left, right, top);
			// The most of the pane at the largest size; the nearer the card on a
			// tie.
			let score = at.width * at.height * at.scale;
			let far = (at.left + at.width / 2.0 - card_x).abs();
			if best.is_none_or(|(s, f, _)| score > s + 1.0 || (score > s - 1.0 && far < f)) {
				best = Some((score, far, at));
			}
		}
	}
	if let Some((.., at)) = best {
		return at;
	}
	// No room under the cards: a ghost over the half the card is not in.
	let scale = full.min((w - 2.0 * table::PAD) / content.w.max(1.0));
	let width = content.w * scale;
	let left = (card_x - width / 2.0).clamp(table::PAD, (w - table::PAD - width).max(table::PAD));
	let middle = h / 2.0;
	let low = card.center().y > middle;
	let (from, to) = if low {
		(ASIDE, middle - ASIDE)
	} else {
		(middle, floor)
	};
	let height = (content.h * scale).min((to - from - CAPTION).max(0.0));
	// High, it sits on the keys' line; low, it hangs from the table's top.
	let top = if low { from } else { to - CAPTION - height };
	Ghost { left, top, width, height, scale }
}

/// Draws the preview of the pane it shows where [`ghost`] puts it. A pane
/// without a picture yet shows none until one is taken ([`pictured`]).
fn draw_look(app: &mut Tern) {
	let hand = &app.park.hand;
	let [node, name, place, picture] = hand.look;
	let card = hand
		.looking
		.and_then(|pane| hand.cards.iter().find(|c| c.pane == pane));
	let shown = card.and_then(|card| {
		let face = app.park.face(card.pane)?;
		let slot = gfx::Rect::new(card.slot.left, card.slot.top, hand.laid.width, card.slot.height);
		let clears = table::clears(&hand.laid);
		let at = ghost(hand.geometry.table(), hand.geometry.zoom, face.content(), &clears, slot);
		// The preview paints in the window's px, under the table's zoom.
		let painted = at.scale * hand.geometry.zoom;
		Some((at, face.glimpse(painted)?, card.shown.as_ref()?))
	});
	let Some((at, painter, shown)) = shown else {
		app.ui.remove_class(node, "on");
		return;
	};
	let (title, sub) = (shown.look.code.as_deref().unwrap_or(&shown.look.title), shown.sub.as_str());
	let ui = &mut app.ui;
	ui.set_text(name, title);
	ui.set_text(place, sub);
	painter.install(ui, picture);
	ui.style(picture).set(P::Height, at.height);
	ui.style(node)
		.set(P::Left, at.left)
		.set(P::Top, at.top)
		.set(P::Width, at.width);
	ui.toggle_class(node, "on", at.width >= 1.0 && at.height >= 1.0);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_flight_ends_in_the_cards_place_at_its_own_size() {
		let flight = Flight { by: Vec2::new(120.0, 300.0), turn: -13.0, scale: 0.3 };
		assert_eq!(flight.at(0.0), [
			TransformFn::translate(120.0, 300.0),
			TransformFn::rotate(-13.0),
			TransformFn::scale(0.3)
		]);
		assert_eq!(flight.at(1.0), [
			TransformFn::translate(0.0, 0.0),
			TransformFn::rotate(0.0),
			TransformFn::scale(1.0)
		]);
	}

	#[test]
	fn a_run_eases_from_where_it_set_off() {
		let run = Run { from: 0.25, start: 100.0, ms: 200.0 };
		assert_eq!(run.at(1.0, 50.0), (0.25, false), "not yet off");
		let (mid, there) = run.at(1.0, 200.0);
		assert!(mid > 0.25 && mid < 1.0 && !there);
		assert_eq!(run.at(1.0, 300.0), (1.0, true));
		// Turned around: back down from where it was.
		assert_eq!(Run { from: mid, start: 200.0, ms: 0.0 }.at(0.0, 200.0), (0.0, true));
	}

	#[test]
	fn a_larger_stage_grows_the_table_up_to_its_cap() {
		assert_eq!(grow(Size::new(900.0, 600.0)), 1.0, "small windows keep its own size");
		assert_eq!(grow(BASE), 1.0);
		// The lesser proportion rules.
		assert_eq!(grow(Size::new(2880.0, 946.0)), 1.1);
		assert_eq!(grow(Size::new(1656.0, 1720.0)), 1.15);
		assert_eq!(grow(Size::new(4000.0, 3000.0)), GROW);
	}

	#[test]
	fn the_preview_takes_the_roomiest_free_run_under_the_cards_at_the_panes_own_size() {
		let table = Size::new(1440.0, 900.0);
		let floor = 900.0 - table::KEYS - ASIDE;
		// Five 272 px columns from 16 px, the fourth's cards reaching low.
		let clears = |feet: [f32; 5]| -> Vec<table::Clear> {
			[16.0, 300.0, 584.0, 868.0, 1152.0]
				.into_iter()
				.zip(feet)
				.map(|(left, foot)| table::Clear { left, right: left + 272.0, foot })
				.collect()
		};
		let low_fourth = clears([350.0, 350.0, 350.0, 800.0, 350.0]);
		let card = gfx::Rect::new(868.0, 46.0, 272.0, 460.0);
		// The empty room under the first three, at full size, on the keys' line.
		let at = ghost(table, 1.0, Size::new(700.0, 1600.0), &low_fourth, card);
		assert_eq!(at.scale, 1.0);
		assert_eq!((at.left, at.width), ((16.0 + 856.0 - 700.0) / 2.0, 700.0));
		assert_eq!(
			(at.top, at.top + CAPTION + at.height),
			(350.0 + ASIDE, floor),
			"under their cards"
		);
		// A zoomed table draws the pane at its own size on screen.
		assert_eq!(ghost(table, 1.25, Size::new(700.0, 1600.0), &low_fourth, card).scale, 0.8);
		// Even feet: the whole width, so a wide pane keeps its size; a
		// narrow one goes nearest its card.
		let even = clears([350.0; 5]);
		let wide = ghost(table, 1.0, Size::new(1300.0, 400.0), &even, card);
		assert_eq!((wide.scale, wide.height), (1.0, 400.0), "a short pane keeps its own height");
		let narrow = ghost(table, 1.0, Size::new(200.0, 400.0), &even, card);
		assert_eq!(narrow.left, 868.0 + 36.0, "under its own column");
		// No room under any card: a ghost over the half the card is not in.
		let full = clears([820.0; 5]);
		let over = ghost(table, 1.0, Size::new(700.0, 1600.0), &full, card);
		assert_eq!((over.top, over.top + CAPTION + over.height), (450.0, floor));
		let low = ghost(
			table,
			1.0,
			Size::new(700.0, 1600.0),
			&full,
			gfx::Rect::new(16.0, 600.0, 272.0, 200.0),
		);
		assert_eq!((low.top, low.left), (ASIDE, table::PAD));
	}

	#[test]
	fn a_block_gives_its_line_the_lines_it_needs() {
		let names = ["cargo build", "tern"];
		// 200 px hold 24 chars.
		assert_eq!(lines("", names, 200.0), 0);
		assert_eq!(lines("$ cargo build", names, 200.0), 0, "a shell's command names it already");
		assert_eq!(lines("Allow bash: git push -f?", names, 200.0), 1);
		assert_eq!(lines("Allow bash: git push -f origin omp2", names, 200.0), 2);
	}
}
