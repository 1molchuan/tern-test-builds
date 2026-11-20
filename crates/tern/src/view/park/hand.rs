//! The hand: the parked panes dealt out over the stage as a tableau.
//!
//! **Columns.** Each card goes to the column of its pane's standing
//! ([`Group`], the Agents widget's card sorts alike): needs you, failed,
//! working, done, idle; within one, the longest at it first while under
//! way, the most recent first once stopped. A column's cards stand open
//! while the stage has room for them ([`table`]); one too tall for it shuts
//! the cards it cannot open to their name and one line, never the selected
//! one.
//!
//! **Faces.** An open card says what its pane is up to ([`Digest`]): its
//! name and how long it has been in its state, where its plan stands (a box
//! a todo), what it does now, waits on or ended with, the trail of its last
//! tool calls (a tick each, taller the further it reached, red when it
//! failed) and how full its context is. No picture of the pane: the pile's
//! cards keep those, and the preview shows one.
//!
//! **The edit map.** Under the columns, the folders the cards' agents
//! changed ([`map`]) and a thread from each card's plug at its column's foot
//! to every folder it changed, in the card's color, as wide as the lines it
//! changed there. A file two cards changed is a clash: its folder and their
//! threads stand out, and a band under the folders names it. The selected
//! card's threads are lit.
//!
//! **The deal.** Opening deals the cards out of the pile one after another
//! ([`STAGGER_MS`]), column by column: each flies back up from its place in
//! the pile and turns over as it lands ([`turn::draw`]); then the plans and
//! trails fill in, the threads drop and a clash pulses (`park.css`, under
//! `.deal`). Putting the hand away flies them back together in half the
//! time. Reduced motion, and scenarios opening it at rest, show it dealt.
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
//! **The preview.** The pointer resting on a card ([`DWELL_MS`]) shows its
//! pane as it looks now ([`face`]) beside the card, on its roomier side at
//! the table's foot, taken again as the pane changes; moving on to another
//! card shows that one at once.
//!
//! **Size.** The table is laid out in its own px ([`table`]) and wears the
//! interface's zoom; a stage larger than [`BASE`] scales it up a little
//! ([`grow`]).
//!
//! While it is open the hand reads its panes again every [`REFRESH_MS`]: a
//! chat is read once per version of its document ([`Chat`]).

use std::{fmt::Write as _, path::PathBuf};

use jiff::Timestamp;
use stencil_kit::{Kbd, motion::OUT};
use stencil_ui::{
	Event, Key, NodeId, PointerButton, Tag, TimerId, Ui,
	css::{Length, Property as P, TransformFn, Value},
	gfx, ui,
};

use super::{
	Look, Tern,
	digest::{Chat, Digest, Reach, Step, Tick, Went},
	face,
	map::{self, Map, Touch},
	pile,
	table::{self, Entry, Slot, Table, Wiring},
	turn,
};
use crate::{
	gitinfo,
	plugins::ops::agents::chat,
	session::hosts,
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
/// The hand's exit (ms).
const LEAVE_MS: f64 = 210.0;
/// The part of its flight a card turns over in.
const TURN: (f32, f32) = (0.35, 0.95);
/// How long the deal settles after the last card lands (ms): the bars,
/// threads and clash of `park.css`'s `.deal`.
const SETTLE_MS: f64 = 1200.0;
/// How often the open hand reads its panes again (ms).
const REFRESH_MS: f64 = 1000.0;
/// The most folders the edit map shows, and the least width it gives one.
const FOLDERS: (usize, f32) = (7, 132.0);
/// How many thread colors there are (`--lane-0` …, `park.css`).
const SERIES: u8 = 6;
/// The most todo boxes a plan draws apart; more join into one bar.
const BOXES: usize = 24;
/// Where a card not in the pile rises from: this far under its place.
const RISE: f32 = 80.0;
/// The advance of a char of the cards' type (px, `park.css`: 11 px mono),
/// a little wide so a line that may not fit wraps.
const CHAR: f32 = 6.7;
/// The column width (px) under which cards keep to what matters most: no
/// time by the name, the context as its share alone.
const NARROW: f32 = 150.0;
/// The largest stage the table is drawn at its own size on (px at the
/// interface's zoom).
const BASE: [f32; 2] = [1440.0, 860.0];
/// The most a large stage scales the table up.
const GROW: f32 = 1.2;
/// How long the pointer rests on a card before its preview shows (ms).
const DWELL_MS: f64 = 180.0;
/// How long the preview stays once the pointer left its card (ms): the way
/// to the next card does not blink it.
const LINGER_MS: f64 = 120.0;
/// The most of the table's width and height the preview's picture takes,
/// and its greatest size (px).
const PREVIEW: ([f32; 2], [f32; 2]) = ([0.46, 0.56], [640.0, 480.0]);
/// The preview's caption (px, `park.css`).
const CAPTION: f32 = 26.0;
/// Room between the preview and the card it shows, and the table's edges.
const ASIDE: f32 = 12.0;

/// The stage and the zoom the hand is laid out for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geometry {
	/// The panel's top left in the viewport (px).
	origin: [f32; 2],
	/// The stage, in the panel's px.
	stage:  gfx::Rect,
	/// The table's zoom: the interface's ([`zoom::factor`]) times what a
	/// large stage adds ([`grow`]). The table's px are the stage's over it.
	zoom:   f32,
}

impl Geometry {
	/// The table's size, in its own px.
	fn table(self) -> [f32; 2] {
		[self.stage.w / self.zoom, self.stage.h / self.zoom]
	}
}

/// How much a `stage` px stage scales the table up: by its lesser proportion
/// past [`BASE`], up to [`GROW`], in twentieths so a live resize lays it out
/// again only now and then (as the pile's does).
fn grow(stage: [f32; 2]) -> f32 {
	let by = (stage[0] / BASE[0]).min(stage[1] / BASE[1]);
	(by.clamp(1.0, GROW) * 20.0).round() / 20.0
}

/// Where a card flies from when the hand opens, and back to when it closes:
/// its card in the pile, as a move, turn and scale of the card in its place
/// about its bottom center (the pile card's face's).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
	/// From its place to the pile card's (the table's px).
	by:    [f32; 2],
	/// The pile card's turn (degrees).
	turn:  f32,
	/// The pile card's width over its own.
	scale: f32,
}

impl Flight {
	/// A card rising from under its place: one the pile leaves out.
	const RISING: Self = Self { by: [0.0, RISE], turn: 0.0, scale: 0.6 };

	/// The transform `p` of the way from the pile (0) to its place (1).
	fn at(self, p: f32) -> Vec<TransformFn> {
		let k = 1.0 - p;
		vec![
			TransformFn::translate(self.by[0] * k, self.by[1] * k),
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
	/// Its threads' color, when it changed files.
	series: Option<u8>,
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
	/// The foot's row.
	foot:    NodeId,
	/// The context meter.
	context: NodeId,
	/// Its fill.
	fill:    NodeId,
	/// Its percent.
	full:    NodeId,
	/// The lines changed, at the foot and on the shut card's line.
	edits:   [NodeId; 2],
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
	/// The checkout that is in (its directory outside one, or on another
	/// machine).
	root:    PathBuf,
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

/// The edit map as drawn.
#[derive(Default)]
struct Drawn {
	/// What it draws.
	map:     Map,
	/// Where.
	wiring:  Wiring,
	/// Each card's color then.
	series:  Vec<(u64, u8)>,
	/// The threads: the card's pane, the path, and whether it joins a clash.
	threads: Vec<(u64, NodeId, bool)>,
	/// The plugs: the card's pane and its node.
	plugs:   Vec<(u64, NodeId)>,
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
	/// The heads, in [`Group::ALL`]'s order.
	heads:    [Head; 5],
	/// `svg.pk-wires`, the threads.
	wires:    NodeId,
	/// `.pk-cards`, the cards' layer.
	cards_at: NodeId,
	/// `.pk-plugs`.
	plugs_at: NodeId,
	/// `.pk-fds`, the folders.
	folders:  NodeId,
	/// `.pk-clash`, the band telling the clashes.
	clash:    NodeId,
	/// `.pk-keys`.
	keys:     NodeId,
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
	/// The cards' colors, kept while each has edits.
	series:   Vec<(u64, u8)>,
	/// The edit map as drawn.
	drawn:    Drawn,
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

	/// Whether the preview shows pane `pane`: its face is worth taking.
	pub(super) fn looks_at(&self, pane: u64) -> bool {
		self.looking == Some(pane)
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
		<div class="pk-hand" tabindex="-1" aria-label="Parked panes" on:keydown={keydown}>
			<div ref=away class="pk-away" title="Back to the terminal  Esc"
				on:click={|app: &mut Tern, _| close(app)}/>
			<div ref=table class="pk-table">
				<div ref=layer class="pk-tz">
					<div ref=heads class="pk-heads" aria-hidden="true"/>
					<svg ref=wires class="pk-wires" aria-hidden="true"/>
					<div ref=cards class="pk-cards" role="listbox" aria-label="Parked panes"/>
					<div ref=plugs class="pk-plugs" aria-hidden="true"/>
					<div ref=folders class="pk-fds"/>
					<div ref=clash class="pk-clash" role="status"/>
					<div ref=keys class="pk-keys" aria-hidden="true">
						<span><Kbd key="←"/><Kbd key="→"/>"column"</span>
						<span><Kbd key="↑"/><Kbd key="↓"/>"card"</span>
						<span><Kbd key="⏎"/>"deal into this tab"</span>
						<span><Kbd key="⌫"/>"close pane"</span>
						<span><Kbd key="esc"/>"put away"</span>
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
	for (head, group) in heads.iter_mut().zip(Group::ALL) {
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
	hand.wires = r.wires;
	hand.cards_at = r.cards;
	hand.plugs_at = r.plugs;
	hand.folders = r.folders;
	hand.clash = r.clash;
	hand.keys = r.keys;
	hand.look = [r.look, r.lookname, r.lookplace, r.lookpic];
}

// ------------------------------------------------------------ opening

/// Opens the hand on its most pressing card; `deal` flies the cards out of
/// the pile, else it stands dealt at once (reduced motion, scenarios).
pub(super) fn open(app: &mut Tern, deal: bool) {
	if peek::is_open(app) {
		peek::show(app, peek::Level::Closed);
	}
	let deal = deal && !app.ui.reduced_motion;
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
	app.ui.remove_class(root, "strung");
	app.ui.remove_class(root, "at-rest");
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
	let fly = !app.ui.reduced_motion;
	start(app, fly);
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

/// Every card is in its place: the edit map shows, and the deal settles.
fn landed(app: &mut Tern) {
	let root = app.park.hand.root;
	app.park.hand.dealt = true;
	app.ui.add_class(root, "strung");
	app.ui.add_class(root, "at-rest");
	if let Some(pane) = app.park.hand.over {
		hover(app, pane, true);
	}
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
	for layer in [hand.wires, hand.plugs_at, hand.folders, hand.clash] {
		ui.clear_children(layer);
	}
	hand.drawn = Drawn::default();
	hand.reads.clear();
	hand.series.clear();
	for timer in [hand.refresh.take(), hand.settle.take(), hand.look_due.take()]
		.into_iter()
		.flatten()
	{
		ui.cancel_timer(timer);
	}
	for class in ["open", "deal", "strung", "at-rest"] {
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
	hand.series.retain(|(pane, _)| parked.contains(pane));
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
						root: PathBuf::new(),
						chat: Chat::default(),
					});
					hand.reads.len() - 1
				});
			let read = &mut hand.reads[at];
			if read.cwd != p.cwd {
				read.cwd.clone_from(&p.cwd);
				let checkout = if hosts::host_of(pane) == hosts::LOCAL {
					gitinfo::root_of(&p.cwd)
				} else {
					None
				};
				read.root = checkout.unwrap_or_else(|| p.cwd.clone());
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
		seen.push(Seen { pane, shown: Shown { look, sub, digest, series: None }, since, deck });
	}
	seen.sort_by(|a, b| {
		let (ga, gb) = (a.shown.digest.group, b.shown.digest.group);
		let by_time = if ga.under_way() {
			a.since.cmp(&b.since)
		} else {
			b.since.cmp(&a.since)
		};
		ga.cmp(&gb).then(by_time).then(a.deck.cmp(&b.deck))
	});
	// A card keeps its color while it has edits; a new one takes the first
	// free.
	for seen in &mut seen {
		if seen.shown.digest.edits.is_empty() {
			hand.series.retain(|&(pane, _)| pane != seen.pane);
			continue;
		}
		let known = hand.series.iter().find(|&&(pane, _)| pane == seen.pane);
		let known = known.map(|&(_, series)| series);
		let series = known.unwrap_or_else(|| {
			let free = (0..SERIES).find(|s| !hand.series.iter().any(|&(_, used)| used == *s));
			#[expect(clippy::cast_possible_truncation, reason = "under SERIES")]
			let series = free.unwrap_or_else(|| (hand.series.len() % usize::from(SERIES)) as u8);
			hand.series.push((seen.pane, series));
			series
		});
		seen.shown.series = Some(series);
	}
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
	// The selection stays on its card; without one, the first card: the
	// most pressing column's.
	if hand.selected.is_none_or(|pane| hand.group(pane).is_none()) {
		hand.selected = hand.cards.first().map(|c| c.pane);
	}
	if let Some(pane) = hand.selected
		&& let Some(group) = hand.group(pane)
	{
		hand.picked[group.index()] = Some(pane);
	}
	lay(app);
	// The previewed pane may be gone, or have changed since its picture.
	if let Some(pane) = app.park.hand.looking {
		if app.park.hand.group(pane).is_none() {
			look(app, None);
		} else if face::stale(app, pane) {
			face::want(app, pane);
		}
	}
}

/// Measures the stage and the zoom, and sizes the table for them.
fn sync_geometry(app: &mut Tern) {
	let panel = app.ui.rect(app.regions.panel);
	let s = app.ui.rect(app.stage.root());
	let ui_zoom = zoom::factor(app).max(0.01);
	let geometry = Geometry {
		origin: [panel.x, panel.y],
		stage:  gfx::Rect::new(s.x - panel.x, s.y - panel.y, s.w, s.h),
		zoom:   ui_zoom * grow([s.w / ui_zoom, s.h / ui_zoom]),
	};
	let hand = &mut app.park.hand;
	if hand.geometry == geometry {
		return;
	}
	hand.geometry = geometry;
	let [w, h] = geometry.table();
	let (table, layer, wires) = (hand.table, hand.layer, hand.wires);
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
		.set(P::Width, w)
		.set(P::Height, h);
	app.ui.set_attr(wires, "viewBox", format!("0 0 {w} {h}"));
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
	if digest.context.is_some() || !digest.edits.is_empty() {
		height += 22.0;
	}
	height
}

/// Lays the table out for the cards as they show: each card's place, the
/// columns' heads and the edit map.
fn lay(app: &mut Tern) {
	let hand = &mut app.park.hand;
	let stage = hand.geometry.table();
	let counts = Group::ALL.map(|group| {
		let shown = hand.cards.iter().filter_map(|card| card.shown.as_ref());
		shown.filter(|shown| shown.digest.group == group).count()
	});
	let (_, wide) = table::columns(stage[0], counts);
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
			Some(Entry {
				pane:   card.pane,
				group:  digest.group,
				height: height(digest, card.lines),
				edits:  !digest.edits.is_empty(),
			})
		})
		.collect();
	let touches: Vec<Touch<'_>> = hand
		.cards
		.iter()
		.filter_map(|card| {
			let edits = &card.shown.as_ref()?.digest.edits;
			let read = hand.reads.iter().find(|r| r.pane == card.pane)?;
			(!edits.is_empty()).then_some(Touch { pane: card.pane, root: &read.root, edits })
		})
		.collect();
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a count of folders"
	)]
	let room = ((stage[0] - 2.0 * table::PAD) / FOLDERS.1).max(1.0) as usize;
	let map = map::map(&touches, room.min(FOLDERS.0));
	let laid = table::deal(stage, &entries, hand.picked, table::reserve(&map));
	let wiring = table::wire(stage, &entries, &laid, &map);
	place_cards(app, &laid);
	place_heads(app, &laid);
	draw_map(app, map, wiring);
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
		let base = [
			g.origin[0] + g.stage.x + (slot.left + laid.width / 2.0) * g.zoom,
			g.origin[1] + g.stage.y + (slot.top + slot.height) * g.zoom,
		];
		let from = pile::spot(app, pane).map_or(Flight::RISING, |(spot, turn, width)| Flight {
			by: [(spot[0] - base[0]) / g.zoom, (spot[1] - base[1]) / g.zoom],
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
					<div ref=sum class="pk-sum">
						<span ref=sumline class="pk-sl"/>
						<span ref=sumedits class="pk-ed"><i class="pk-sw"/><span/></span>
					</div>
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
					<div ref=foot class="pk-foot">
						<span ref=context class="pk-ctx">
							<span class="pk-cx">"ctx"</span>
							<span class="pk-cb"><i ref=fill/></span>
							<span ref=full class="pk-cp"/>
						</span>
						<span ref=edits class="pk-ed"><i class="pk-sw"/><span/></span>
					</div>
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
		foot:    r.foot,
		context: r.context,
		fill:    r.fill,
		full:    r.full,
		edits:   [r.edits, r.sumedits],
		sum:     r.sumline,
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
	ui.set_text(parts.percent, &digest.percent.map_or_default(|p| format!("{p}%")));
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
		1 => String::from("1 call"),
		n => format!("{n} calls"),
	};
	ui.set_text(parts.calls, &calls);
	// The foot: the context and the lines changed.
	let (added, removed) = digest.changed();
	let changed = changed(added, removed);
	let edits = !digest.edits.is_empty();
	ui.toggle_class(parts.foot, "off", digest.context.is_none() && !edits);
	ui.toggle_class(parts.context, "off", digest.context.is_none());
	if let Some(context) = digest.context {
		let percent = (context * 100.0).round();
		ui.style(parts.fill).set(P::Width, Length::Percent(percent));
		ui.set_text(parts.full, &format!("{percent}%"));
		let level = match context {
			c if c >= 0.9 => "bad",
			c if c >= 0.75 => "warn",
			_ => "",
		};
		ui.set_attr(parts.context, "data-level", level);
	}
	for host in parts.edits {
		ui.toggle_class(host, "off", !edits);
		let &[swatch, text] = ui.children(host) else {
			continue;
		};
		ui.set_text(text, &changed);
		match shown.series {
			Some(series) => ui.set_attr(swatch, "data-s", u32::from(series)),
			None => ui.remove_attr(swatch, "data-s"),
		}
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

/// The class of `tick`'s height on a trail.
const fn reach(tick: Tick) -> &'static str {
	match tick.reach {
		Reach::Read => "r",
		Reach::Run => "m",
		Reach::Edit => "e",
	}
}

/// Lines added and removed as a card or a folder counts them (`+8 −1`).
fn changed(added: u32, removed: u32) -> String {
	match (added, removed) {
		(0, 0) => String::from("±0"),
		(added, 0) => format!("+{added}"),
		(0, removed) => format!("−{removed}"),
		(added, removed) => format!("+{added} −{removed}"),
	}
}

// ------------------------------------------------------------ the edit map

/// Draws the edit map `map` where `wiring` puts it: the folders, the cards'
/// plugs, a thread from each plug to each folder its card changed, and the
/// band telling the clashes. One already drawn the same way stays.
fn draw_map(app: &mut Tern, map: Map, wiring: Wiring) {
	let Tern { ui, park, .. } = app;
	let hand = &mut park.hand;
	let drawn = &hand.drawn;
	if drawn.map == map && drawn.wiring == wiring && drawn.series == hand.series {
		return;
	}
	for layer in [hand.wires, hand.plugs_at, hand.folders, hand.clash] {
		ui.clear_children(layer);
	}
	let series = |pane: u64| {
		let found = hand.series.iter().find(|&&(p, _)| p == pane);
		found.map_or(0, |&(_, series)| u32::from(series))
	};
	let name = |pane: u64| {
		let card = hand.cards.iter().find(|c| c.pane == pane);
		let look = card.and_then(|c| Some(&c.shown.as_ref()?.look));
		look.map_or_default(|look| look.code.clone().unwrap_or_else(|| look.title.clone()))
	};
	let most = map
		.folders
		.iter()
		.map(map::Folder::lines)
		.max()
		.unwrap_or(0);
	let mixed = map.mixed();
	for (folder, rect) in map.folders.iter().zip(&wiring.folders) {
		let root = folder
			.root
			.file_name()
			.map_or_default(|name| name.to_string_lossy().into_owned());
		// The folder's own name under its checkout's; the checkout itself
		// goes by its own.
		let (within, name) = if folder.dir.is_empty() {
			("", format!("{root}/"))
		} else {
			(root.as_str(), folder.dir.clone())
		};
		let files = match folder.files {
			1 => String::from("1 file"),
			n => format!("{n} files"),
		};
		let others = match folder.others {
			0 => String::new(),
			n => format!("+{n}"),
		};
		let r = ui!(ui, hand.folders =>
			<div class="pk-fd">
				<div ref=checkout class="pk-fy">{within}</div>
				<div class="pk-fn">
					<b>{name.as_str()}</b>
					<span class="pk-fo">{others.as_str()}</span>
					<span ref=owners class="pk-own"/>
				</div>
				<div class="pk-fs">
					<span>{changed(folder.added, folder.removed)}</span>
					<span class="pk-ff">{files}</span>
				</div>
				<div ref=bar class="pk-fb"><i ref=add class="add"/><i ref=del class="del"/></div>
			</div>
		);
		ui.set_attr(r.root, "title", folder.root.join(&folder.dir).display().to_string());
		ui.toggle_class(r.root, "clash", !folder.clashing.is_empty());
		ui.toggle_class(r.checkout, "off", !mixed);
		ui.style(r.root)
			.set(P::Left, rect.x)
			.set(P::Top, rect.y)
			.set(P::Width, rect.w)
			.set(P::Height, rect.h);
		for share in &folder.shares {
			let owner = ui.create(Tag::I);
			ui.set_attr(owner, "data-s", series(share.pane));
			ui.append(r.owners, owner);
		}
		#[expect(clippy::cast_precision_loss, reason = "lines of code")]
		let (lines, added, removed) =
			(folder.lines() as f32, folder.added as f32, folder.removed as f32);
		#[expect(clippy::cast_precision_loss, reason = "lines of code")]
		let share = if most == 0 { 0.0 } else { lines / most as f32 };
		ui.style(r.bar)
			.set(P::Width, Length::Percent(share * 100.0));
		ui.style(r.add).set(P::FlexGrow, Value::Number(added));
		ui.style(r.del).set(P::FlexGrow, Value::Number(removed));
	}
	let mut plugs = Vec::with_capacity(wiring.plugs.len());
	for plug in &wiring.plugs {
		let node = ui.create(Tag::I);
		ui.add_class(node, "pk-plug");
		ui.set_attr(node, "data-s", series(plug.pane));
		ui.style(node)
			.set(P::Left, plug.at[0] - table::PLUG / 2.0)
			.set(P::Top, plug.at[1] - table::PLUG / 2.0);
		ui.append(hand.plugs_at, node);
		plugs.push((plug.pane, node));
	}
	let mut threads = Vec::with_capacity(wiring.threads.len());
	for (i, thread) in wiring.threads.iter().enumerate() {
		let node = ui.create(Tag::Path);
		let clash = map.folders[thread.folder].clashing.contains(&thread.pane);
		ui.add_class(node, "pk-thr");
		ui.toggle_class(node, "clash", clash);
		ui.set_attr(node, "data-s", series(thread.pane));
		ui.set_attr(node, "d", thread.path());
		ui.set_attr(node, "pathLength", 1);
		ui.set_attr(node, "stroke-width", thread.width);
		ui.style(node).var("--i", i);
		ui.append(hand.wires, node);
		threads.push((thread.pane, node, clash));
	}
	if let (Some(band), Some(clash)) = (wiring.clashes, map.clashes.first()) {
		let root = clash
			.root
			.file_name()
			.map_or_default(|name| format!("{}/", name.to_string_lossy()));
		let cards = match clash.by.len() {
			2 => String::from("two cards"),
			n => format!("{n} cards"),
		};
		let mut by = String::new();
		for &(pane, added, removed) in &clash.by {
			if !by.is_empty() {
				by.push_str(" · ");
			}
			let _ = write!(by, "{} {}", name(pane), changed(added, removed));
		}
		if map.clashes.len() > 1 {
			let _ = write!(by, " · and {} more", match map.clashes.len() - 1 {
				1 => String::from("1 file"),
				n => format!("{n} files"),
			});
		}
		ui!(ui, hand.clash =>
			<div class="pk-cl1">
				<span class="pk-fr-root">{root.as_str()}</span><b>{clash.file.as_str()}</b>
				{format!(" is edited by {cards} in the same checkout")}
			</div>
		);
		ui!(ui, hand.clash => <div class="pk-cl2">{by}</div>);
		ui.style(hand.clash)
			.set(P::Left, band.x)
			.set(P::Top, band.y)
			.set(P::Width, band.w)
			.set(P::Height, band.h);
		// The stem up to the folder the file is in.
		if let Some(folder) = wiring.folders.get(clash.folder) {
			let stem = ui.create(Tag::I);
			ui.add_class(stem, "pk-stem");
			ui.style(stem)
				.set(P::Left, folder.x + folder.w / 2.0 - band.x)
				.set(P::Height, band.y - folder.y - folder.h);
			ui.append(hand.clash, stem);
		}
	}
	ui.toggle_class(hand.clash, "off", wiring.clashes.is_none());
	ui.toggle_class(hand.folders, "off", map.folders.is_empty());
	hand.drawn = Drawn { map, wiring, series: hand.series.clone(), threads, plugs };
}

// ------------------------------------------------------------ selection

/// Marks the selected card, and lights its threads and the clashes'.
fn mark(app: &mut Tern) {
	let Tern { ui, park, .. } = app;
	let hand = &park.hand;
	for card in &hand.cards {
		let selected = Some(card.pane) == hand.selected;
		ui.toggle_class(card.node, "sel", selected);
		ui.set_attr(card.node, "aria-selected", if selected { "true" } else { "false" });
	}
	for &(pane, node, clash) in &hand.drawn.threads {
		ui.toggle_class(node, "lit", clash || Some(pane) == hand.selected);
	}
	for &(pane, node) in &hand.drawn.plugs {
		ui.toggle_class(node, "lit", Some(pane) == hand.selected);
	}
}

/// Selects pane `pane`'s card, which opens if its column had shut it.
pub(super) fn select(app: &mut Tern, pane: u64) {
	let hand = &mut app.park.hand;
	let Some(group) = hand.group(pane) else {
		return;
	};
	hand.selected = Some(pane);
	hand.picked[group.index()] = Some(pane);
	hand.level = None;
	lay(app);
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
	let columns: Vec<Group> = Group::ALL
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
	let (over, looking) = (hand.over, hand.looking);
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
		let over = app.park.hand.over;
		look(app, over);
	});
	app.park.hand.look_due = Some(timer);
}

/// Shows pane `pane`'s preview, or with none (and while the hand moves or
/// is on its way down) hides it. A pane that changed since its picture has
/// it taken again ([`face::want`]; [`pictured`] draws it).
fn look(app: &mut Tern, pane: Option<u64>) {
	let hand = &mut app.park.hand;
	hand.looking = pane.filter(|_| hand.open && !hand.moving);
	let Some(pane) = hand.looking else {
		let node = hand.look[0];
		app.ui.remove_class(node, "on");
		return;
	};
	if face::stale(app, pane) {
		face::want(app, pane);
	}
	draw_look(app);
}

/// Pane `pane`'s picture was taken: the preview showing that pane draws it.
pub(super) fn pictured(app: &mut Tern, pane: u64) {
	if app.park.hand.looks_at(pane) {
		draw_look(app);
	}
}

/// Draws the preview of the pane it shows: its picture at the pane's
/// proportions, as large as [`PREVIEW`] allows, beside its card on the
/// roomier side, down at the table's foot: over the edit map rather than
/// the cards. A pane without a picture yet shows none until one is taken
/// ([`pictured`]).
fn draw_look(app: &mut Tern) {
	let hand = &app.park.hand;
	let [node, name, place, picture] = hand.look;
	let card = hand
		.looking
		.and_then(|pane| hand.cards.iter().find(|c| c.pane == pane));
	let shown = card.and_then(|card| {
		let face = app.park.face(card.pane)?;
		Some((card, face.painter()?, face.content(), card.shown.as_ref()?))
	});
	let Some((card, painter, content, shown)) = shown else {
		app.ui.remove_class(node, "on");
		return;
	};
	let [w, h] = hand.geometry.table();
	let before = card.slot.left - ASIDE - table::PAD;
	let after = w - table::PAD - (card.slot.left + hand.laid.width + ASIDE);
	let most = [
		(w * PREVIEW.0[0]).min(PREVIEW.1[0]).min(before.max(after)),
		(h * PREVIEW.0[1]).min(PREVIEW.1[1]),
	];
	let by = (most[0] / content[0]).min(most[1] / content[1]).min(1.0);
	let size = [content[0] * by, content[1] * by];
	let left = if after >= before {
		card.slot.left + hand.laid.width + ASIDE
	} else {
		card.slot.left - ASIDE - size[0]
	};
	let top = h - table::KEYS - ASIDE - CAPTION - size[1];
	let (title, sub) = (shown.look.code.as_deref().unwrap_or(&shown.look.title), shown.sub.as_str());
	let (title, sub) = (title.to_owned(), sub.to_owned());
	let ui = &mut app.ui;
	ui.set_text(name, &title);
	ui.set_text(place, &sub);
	ui.set_painted(picture, painter);
	ui.style(picture).set(P::Height, size[1]);
	ui.style(node)
		.set(P::Left, left)
		.set(P::Top, top)
		.set(P::Width, size[0]);
	ui.toggle_class(node, "on", size[0] >= 1.0 && size[1] >= 1.0);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_flight_ends_in_the_cards_place_at_its_own_size() {
		let flight = Flight { by: [120.0, 300.0], turn: -13.0, scale: 0.3 };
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
		assert_eq!(grow([900.0, 600.0]), 1.0, "small windows keep its own size");
		assert_eq!(grow(BASE), 1.0);
		// The lesser proportion rules.
		assert_eq!(grow([2880.0, 946.0]), 1.1);
		assert_eq!(grow([1656.0, 1720.0]), 1.15);
		assert_eq!(grow([4000.0, 3000.0]), GROW);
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

	#[test]
	fn lines_changed_read_as_a_diff_stat() {
		assert_eq!(changed(8, 1), "+8 −1");
		assert_eq!(changed(8, 0), "+8");
		assert_eq!(changed(0, 3), "−3");
		assert_eq!(changed(0, 0), "±0");
	}
}
