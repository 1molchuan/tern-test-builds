//! The tray (host feature `tray`, `docs/src/protocol/surfaces.md#tray`).
//!
//! It shows omp's running subagents and background jobs as a row of live
//! cards joined to the top of the composer, one `omp.tray.card` each, under the
//! dock's status row (`omp.hud.activity`), which floats above it as with no
//! tray.
//!
//! The program sends the data, the words and the cards' order; the tray
//! owns how they show: the cards' widths and paging, scrolling, the
//! selection and keyboard movement. `omp.tray` (a `col`) draws its own
//! children ([`crate::kinds::Children::Own`]): the cards into its row, in
//! the document's order (a card's `acted` is not read), its closer look
//! into the panel.
//!
//! DOM: `div.sf-col.sf-tray[data-role=omp.tray][.over][.more-l][.more-r]
//! [.peek][.free][.closed][.under] > [div.sf-tray-peek (the `omp.tray.peek`
//! child), div.sf-tray-cards > [div.sf-tray-strip[role=listbox] (the cards,
//! each `.sf-tray-card[role=option][aria-selected][data-item][data-status]
//! [data-waiting][data-origin][.viewed][.kill]`), button.sf-tray-chev.prev,
//! button.sf-tray-chev.next, div.sf-tray-scrub[aria-hidden] >
//! [div.sf-tray-segs > i[data-status][data-waiting] (.sel, .out, .hov,
//! .viewed)…, div.sf-tray-win], span.sf-tray-counts > span[data-status]…,
//! button.sf-tray-tape, div.sf-tray-tip[.on] >
//! [span.sf-tray-dot, b, span.sf-tray-tip-word, span]]]`. The tray is its own
//! box from its top (the closer look's panel, else the cards or the one line):
//! the status row right before it floats above it, as with no tray, and the
//! context line rides the box's top edge ([`ride`]), `.under` keeping its
//! labels' band clear of whatever shows above. The tray always joins the
//! composer: what omp docks between the tray and the composer (its queue) shows
//! above the tray, under the status row (the tray, the composer's dock child
//! and what follows it carry `.sf-tray-low`, `order: 1` in the dock's flex
//! column). `.closed` only without a composer: the tray then closes with its
//! own bottom radius instead of tucking behind it.
//!
//! Widths ([`fit`]): every card is at least [`MIN_CARD`] wide, `k = ⌊row
//! width / MIN_CARD⌋` cards a page (one under [`NARROW`]); when all fit they
//! share the row equally (a lone card at most [`LONE`]), else the row
//! scrolls sideways a card at a time (`.over`: CSS snaps per card, fades
//! the side that has more and shows the chevrons there on hover, which page
//! by `k`; a vertical wheel moves it a card per [`WHEEL_STEP`] px), and the
//! scrubber under it maps every card: its state's color, the visible window
//! underlined, a dot over the selection; hovering names the card, a press or
//! drag scrolls there live and the release selects and centres it. Narrow
//! cards keep their names whole by their first line's other parts
//! ([`Squeeze`], decided for the whole row by the cards' width): under
//! [`BRIEF_W`] the clock shows one unit (`2h`, [`Format::Brief`] on every
//! card's `omp.tray.time`, [`clocks`]); only then does the name truncate.
//!
//! Selection: one card, `aria-selected` (a tint, no bar: the box's top edge
//! is the context line's). At
//! rest it is the first card (the viewed agent's while the user views one)
//! and the row is scrolled home ([`Tray::home`]: its start, or that card's
//! page); while
//! the user interacts ([`Tray::interacting`]: the pointer over the tray or
//! the status row and [`REST_MS`] after it leaves, a finger on it and
//! [`TOUCH_MS`] after (a press elsewhere ends that at once), keyboard focus
//! in the row, the closer look open, a scrubber drag) it is theirs. A click
//! selects.
//!
//! States ([`crate::fleet`]): omp's card's `status` is `failed`, `queued`,
//! `running`, `done` or `stopped` (its subagents never wait on the user;
//! only a card from elsewhere needs them, below), drawn as a shape and a
//! word, color adding meaning: `i.sf-deco.sf-fg.sf-tray-g` (◆ ▲ ○ ● ✓ ■)
//! first in its head, in place of omp's dot, and
//! `span.sf-deco.sf-tray-word` (`needs you`, `failed`, …) after the name,
//! which takes the clock's place for every state but `running` and
//! `done`. The scrubber's label, the dots tier's dots and the one-line
//! tier's counts use the same glyphs; the scrubber's `needs` and `failed`
//! segments carry their shape over the bar.
//!
//! What a card says after the usual lines: `omp.tray.why` (why a `failed`
//! one failed) takes the line of what it does; `omp.tray.acts`, a row of
//! `button`s whose clicks are `<act>=<ref>` (`tray.retry`, `tray.thread`),
//! takes the model's line, its first button in the state's tint. Their clicks
//! are the buttons' own; a press the row turned into a scroll (the strip moving
//! under it) clicks nothing.
//!
//! Cards from elsewhere ([`Away`], [`crate::Env::fleet`]): what waits on the
//! user or failed in the host's other panes comes first in the row as cards the
//! tray draws itself (`.sf-tray-card[data-origin=elsewhere]`): the glyph,
//! `<session> · <label>` and the word, the entry's line, then Allow once and
//! Deny while that pane asks an approval, else Jump, and its age. Their acts
//! are [`Output::Fleet`] for the host; one whose label names a card of this
//! tray is that card already, and is left out.
//!
//! Looking closer: a click on a card (taking the keyboard), or Space on the
//! selection, sends `tray.peek=<ref>` on the tray node (on the selected card
//! while its panel shows, `tray.peek=` closes it); when the program answers
//! with an `omp.tray.peek` child (prop `peek` naming its card) the panel opens
//! over the cards (`.peek`, the tray growing upward) and
//! that card is selected. Without [`PEEK_H`] of room above [`ROOM`] px of
//! transcript the panel stays shut, and a click sends `tray.thread`
//! instead. A double click or ⏎ sends `tray.thread=<ref>`: omp unfolds the
//! item inline in the conversation (a card from elsewhere jumps there). A
//! card with `look: false` has nothing more to show: nothing expands for
//! it, a click selects and unfolds it (closing another card's look; a card
//! from elsewhere only selects), Space only selects it, and the
//! selection moving onto it closes an open look (`tray.peek=`); cards with
//! a look show a chevron-up (`span.sf-deco.sf-tray-cue`) at their top right
//! while hovered or selected. A card's menu (a secondary press,
//! [`Output::Menu`] on the tray node) offers Open chat (`tray.open`, the
//! agent's transcript), Steer… for an agent under way
//! (`agent.steer`), Stop turn or Cancel while it is live (`tray.stop`), Kill…
//! for an agent (`tray.kill`) and Dismiss once it settled (`tray.dismiss`); the
//! done card has none. Kill takes a second press within [`KILL_MS`]: the first
//! draws `button.sf-deco.sf-tray-kill` ("Kill? Press again") over the card's
//! last line, which sends it, as does the menu's item again. A card from
//! elsewhere offers its answers and Jump.
//!
//! The lane under the cards holds the scrubber, the counts per state and
//! the Tape button (`button.sf-tray-tape`), which sends `fleet.tape=on` on
//! the tray node, as T in the row does.
//!
//! At rest the row is scrolled home; after an interaction it glides home
//! first ([`tick`]).
//!
//! When it shows cards: while anything is live (the tray not `quiet`, or a
//! card from elsewhere), whatever omp's main agent does (the tray's `main`
//! prop is not read), at the tier the room allows, or while the user holds
//! them (below). Turning live or quiet settles first ([`CARDS_IN_MS`]
//! before cards come in, [`CARDS_OUT_MS`] before they fold), so a moment's
//! gap never flaps them. ←← (a `focus` bump), the glance key (⌘.), the
//! dots' `+N` or a click on a dot brings the cards in at once for the
//! user, with the keyboard; they stay while the keyboard or the pointer is
//! in them, and fold [`HOLD_MS`] after both left, or at once on Esc away
//! from the pointer. Cards that stop being wanted while the user is in them
//! are held the same way, and so is the tray while the user views a
//! subagent (omp's composer shows its viewing header, `omp.composer.focus`):
//! viewing opens the cards when it starts, without the keyboard, and holds
//! them until it ends. The room then caps what shows.
//!
//! Quiet (the tray's `quiet` prop: nothing needs the user, is queued,
//! running or failed, only finished cards): no cards are wanted, so a
//! quiet tray nobody opened is its dots: a tray with cards is never out of
//! sight. Becoming quiet folds the cards ([`CARDS_OUT_MS`], held while the
//! user is in them). ←← and viewing a subagent open it as above, at least
//! as the one-line tier (the user asked for its cards).
//!
//! The viewed agent ([`mark`]): while omp's viewing header names an agent
//! (`omp.composer.agent`, its id) that has a card, that card and its
//! scrubber segment carry `.viewed` (the header's amber, an eye before the
//! name, a title saying what that means), the selection rests on it and
//! the row rests on its page; viewing starting or moving selects it and
//! centres it, the one-line tier's line with it. While it shows as a card
//! (the full or the one-line tier) and the header names no levels between
//! it and the main session (no
//! `omp.composer.crumb`, the only place a nested agent's lineage shows) the
//! dock carries `.sf-tray-viewed`, which hides the header: the card says
//! it instead.
//!
//! The room caps what shows:
//!
//! Tiers ([`Tier`], [`fit`] on every pass): from the pane's own height,
//! `room = pane − what the dock holds from the tray down − 200` (the
//! transcript keeps 200px). `full` (`.tier-full`, `room ≥ 116`) is the
//! above; `row` (`room ≥ 66`) the urgency bar, one 28px line under the
//! status row: the selected card (at rest the first, the most urgent) as
//! its glyph, name, word, what it does or asks and its first action, then
//! the counts per state (`span.sf-tray-counts`: `◆1 ▲2 ●4 ✓1`, [`counts`]),
//! the wheel and ←/→ rolling through the cards, a click or ⏎ unfolding;
//! `dots` no tray surface: the
//! composer and its context line as without a tray, and in the status row
//! (`.sf-tray-dotted`), at its start (before its todo in the DOM; CSS
//! `order` keeps them first, so they never move as the row's own words come
//! and go), `span.sf-deco.sf-tray-dots > [i.sf-tray-pip[data-status]
//! [data-waiting]…, button.sf-tray-more]`: a dot per card ([`sync_dots`],
//! in the cards' order as the scrubber's segments, the settled ones quiet),
//! at most [`MAX_DOTS`] then a `+N` pill (its title how many more);
//! the tray mounts them again when the status row they sat in went
//! ([`live_dots`]); resting on a dot
//! seats its card in `div.sf-tray-float` over it (`.float-open`, the dot
//! ringed); a click on a dot or the pill brings the cards in (the dot's item
//! selected), or, without room for cards, a dot's click sends `tray.open`;
//! the keyboard moves along the dots. A tier change animates the tray's height
//! (CSS).
//!
//! Phone ([`crate::view::Env::phone`], `.phone`): the tray shows nothing;
//! holding the composer lists its agents and opens the hub on the tray node
//! ([`crate::agents`]).
//!
//! MAIN bar (`button.sf-tray-main[.live][.sel]` before the strip, outside
//! it: it never scrolls and the cards' width is the strip's): `MAIN` read
//! bottom to top in the full tier, a short `Main` chip at the one-line
//! tier's left, nothing in the dots tier or on the phone. While the user
//! views a subagent (`.live`, [`Tray::backable`]) a click runs the viewing
//! header's `omp.composer.exit` click action on that node, as the header's
//! own way back does ([`back_to_main`]); on the main session it says where
//! the user is (disabled, `aria-current`) and a click does nothing.
//!
//! Keyboard: the keyboard is in the composer or in the row, and the row's
//! selection carries the keyboard's ring only while the row has it (CSS
//! `:focus`). It comes in ([`enter`]) on the viewed agent's card, else the
//! first, in every tier: on ←← from the host (Tern detects it,
//! [`enter_keys`]) or on a change of the tray's `focus` prop (never its
//! first value; one while the row has the keyboard changes nothing), and
//! on the host's glance key ([`enter_keys`], Tern's ⌘.). A
//! click that opens a closer look or an agent, or the MAIN bar's, also
//! brings it in on what it opened. In the
//! row the navigation keys are the tray's, never the program's: ←/→ select
//! (Home/End the ends), the row scrolling to the selection at once
//! ([`Reveal::Step`]: a glide would trail a held arrow), the open look
//! following the selection; while the user views a subagent the MAIN bar is
//! the row's first slot, ⏎ or ← on it going back to the main session with the
//! keyboard staying on it (there it is no stop, only where the keyboard
//! went back from). ↑ does
//! nothing and ↓ goes back to the composer (in the done card's list they
//! walk its rows); Tab and ⇧Tab go back to the composer; Space looks closer
//! at a card that has a look the pane can show, and closes it again, never
//! opening anything; ⏎ unfolds the card's thread (`tray.thread`), handing
//! the keyboard back to the composer ([`hand_back`], [`threading`]) for
//! the thread omp reveals (⏎ on the done card opens its list, the keyboard
//! staying for its rows; ⏎ on one of them opens that agent, as its click
//! does); on a card from elsewhere whose pane asks, A allows and D denies;
//! R retries a card offering it (else the letter is typed); T opens the
//! Tape; typing, Tab, ↓ and Esc reach the composer. Esc closes the
//! look, then goes back
//! to the composer, folding cards the user opened ([`fold`]). A plain
//! Escape the host gets while a look shows closes it ([`close_look`]), and
//! one within [`ESC_ECHO_MS`] of an Escape the tray took is dropped
//! ([`echoes_escape`]) rather than interrupt the program's turn. Text,
//! Backspace and chords go on to the program as from its composer, focus
//! going back there ([`crate::View::tray_focused`]). Nothing in the tray
//! opens omp's agents hub.

use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, Key, NodeId, PointerType, ScrollBehavior, ScrollBlock, Tag, Ui,
	css::{Keyword, Length, Property},
};

use crate::{
	clock::Format,
	fleet::{self, Status},
	kinds::{chips, motion::reformat},
	props::Props,
	view::{Cx, FitWhen, MenuItem, Mounted, Output, Pass, State, place},
};

/// The tray's role.
pub const ROLE: &str = "omp.tray";
/// A card's role.
const CARD: &str = "omp.tray.card";
/// The closer look's role.
const PEEK: &str = "omp.tray.peek";
/// The status row's role.
const HEAD: &str = "omp.hud.activity";
/// Under this card width (CSS px) a card's clock shows one unit (`2h`, not
/// `2h 10m`): a 12-character name (77px in the card's face) beside a
/// 7-cell clock and a three-digit count with its gear needs 210.
pub const BRIEF_W: f32 = 216.0;

/// The narrowest card (CSS px): a name and a status line both read, so
/// three share a 640px column beside the MAIN bar. A card that narrow keeps
/// its tool gear and gives up only its clock's second unit.
pub const MIN_CARD: f32 = 200.0;
/// The widest lone card (CSS px).
pub const LONE: f32 = 360.0;
/// Under this row width (CSS px) a page holds one card.
pub const NARROW: f32 = 420.0;
/// The vertical wheel distance (px) that moves the row one card.
pub const WHEEL_STEP: f32 = 80.0;
/// The closer look's panel height (CSS px).
pub const PEEK_H: f32 = 152.0;
/// The transcript the panel must leave (CSS px).
pub const ROOM: f32 = 150.0;
/// How long (ms) the selection stays the user's after the pointer left.
pub const REST_MS: f64 = 1200.0;
/// How long (ms) the selection stays the user's after a touch inside.
pub const TOUCH_MS: f64 = 4000.0;
/// How long (ms) a run of wheel steps keeps counting from where it began.
const WHEEL_RUN_MS: f64 = 260.0;
/// How often (ms) the glide home is checked on.
const GLIDE_POLL_MS: f64 = 50.0;
/// How far inside the tray's sides (CSS px) the context line runs: clear of
/// its corners.
const CTX_INSET: f32 = 16.0;
/// The dock's gap between its children (CSS px, `surface.css`).
const DOCK_GAP: f32 = 4.0;
/// How long (ms) the tray must have been live before the cards come in:
/// long enough to skip a moment's flicker of work.
pub const CARDS_IN_MS: f64 = 250.0;
/// How long (ms) it must have been quiet before the cards fold to dots: a
/// quick finish and a new start never flap them.
pub const CARDS_OUT_MS: f64 = 900.0;
/// How long (ms) Kill… waits for its second press.
pub const KILL_MS: f64 = 3000.0;
/// How far (px) the row may scroll under a press before it clicks nothing.
const PRESS_SLIP: f32 = 3.0;
/// How long (ms) cards the user holds (opened with ←←, or under the
/// pointer or keyboard when omp went back to work) stay after both left.
pub const HOLD_MS: f64 = 600.0;
/// What the transcript keeps under the tray (CSS px).
pub const TRANSCRIPT: f32 = 200.0;
/// The most the full tier takes over the composer (CSS px).
///
/// The status row above the tray (26) with the labels' clear band over the
/// tray's top edge (12), and the cards (64) with the lane under them (14:
/// the scrubber, the counts and the Tape button).
pub const FULL_H: f32 = 116.0;
/// The same for the one-line tier: the status row and the band, the line
/// (28).
pub const ROW_H: f32 = 66.0;
/// How soon (ms) after an Escape the tray took a second one is dropped:
/// three quick Escapes to get out of a look, then the row, then the
/// composer would otherwise reach the program and interrupt its turn.
pub const ESC_ECHO_MS: f64 = 350.0;
/// How long (ms) the dots tier's card stays after the pointer left.
const FLOAT_GRACE_MS: f64 = 280.0;
/// The most dots the dots tier draws before its `…`.
pub const MAX_DOTS: usize = 8;

/// A pane elsewhere in the host that needs the user or failed, as its
/// inbox has it: the tray draws it as a card of its own ([`Env::fleet`]).
///
/// [`Env::fleet`]: crate::Env::fleet
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Away {
	/// The host's key for the pane, which [`Output::Fleet`] carries back.
	pub origin:   u64,
	/// It failed (`failed`); else it waits on the user (`needs`).
	pub failed:   bool,
	/// The session it is in.
	pub session:  String,
	/// What the pane is called.
	pub label:    String,
	/// Its one line: what it asks, or how it failed.
	pub detail:   String,
	/// How long ago (`3m`); empty when the host keeps no clock.
	pub age:      String,
	/// The approval it waits on, if any: `Some(scopes)`, `scopes` when it
	/// offers Allow for this session too. Its card answers it; without one
	/// it offers Jump.
	pub approval: Option<bool>,
}

/// What the host's other panes ask of the user ([`Away`]), the view's own
/// pane left out by its key.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fleet<'a> {
	/// Every pane that needs the user or failed, most urgent first.
	pub away: &'a [Away],
	/// The host's key for the view's own pane, whose entries are its cards.
	pub here: u64,
}

/// What a card from elsewhere asks the host to do ([`Output::Fleet`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FleetAct {
	/// Allow what it asks: once, or for the session.
	Allow {
		/// For the rest of the session.
		session: bool,
	},
	/// Deny what it asks.
	Deny,
	/// Go to that pane.
	Jump,
}

/// How much a full-tier card's first line gives up so the name shows whole
/// ([`size`], by the cards' width): the clock first, only then does the
/// name truncate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Squeeze {
	/// The clock as omp sent it (`2h 10m`) and the count with its gear.
	#[default]
	Roomy,
	/// The clock in one unit (`2h/236` and the gear).
	Brief,
}

impl Squeeze {
	/// What a card `cw` CSS px wide gives up.
	fn of(cw: f32) -> Self {
		if cw < BRIEF_W {
			Self::Brief
		} else {
			Self::Roomy
		}
	}
}

/// Whether `node` is a tray.
pub fn is_tray(node: &Node) -> bool {
	node.kind() == Kind::Col && Props(node.props()).str("role") == Some(ROLE)
}

/// The parts [`build`] makes.
struct Dom {
	/// The tray's element.
	root:   NodeId,
	/// The closer look's panel.
	peek:   NodeId,
	/// The cards row: strip, chevrons, scrubber, label.
	cards:  NodeId,
	/// The scrolling listbox of cards.
	strip:  NodeId,
	/// The scrubber's segments' row and its window mark.
	segs:   NodeId,
	win:    NodeId,
	/// The scrubber's label: dot, name, index.
	tip:    NodeId,
	dot:    NodeId,
	name:   NodeId,
	word:   NodeId,
	index:  NodeId,
	/// The counts per state (`◆1 ▲2 ●4 ✓1`, [`counts`]).
	counts: NodeId,
	/// The dots tier's dots (`.sf-deco` in the status row) and its `…`.
	dots:   NodeId,
	more:   NodeId,
	/// The dots tier's floating card: the hovered dot's card is seated in it.
	float:  NodeId,
	/// The MAIN bar at the left of the cards: the way back to the main
	/// session while the user views a subagent.
	main:   NodeId,
}

/// How much of the tray a pane has room for ([`fit`]): `room = pane −
/// what the dock holds from the tray down − 200` (CSS px; the transcript
/// keeps 200).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tier {
	/// The cards row (`room ≥ 114`).
	#[default]
	Full,
	/// One 28px line (`room ≥ 66`).
	Row,
	/// A few dots in the status row, the composer as without a tray.
	Dots,
}

impl Tier {
	/// The tier a pane with `room` CSS px to spare takes.
	#[must_use]
	pub fn of(room: f32) -> Self {
		if room >= FULL_H {
			Self::Full
		} else if room >= ROW_H {
			Self::Row
		} else {
			Self::Dots
		}
	}

	/// Its class on the tray.
	const fn class(self) -> &'static str {
		match self {
			Self::Full => "tier-full",
			Self::Row => "tier-row",
			Self::Dots => "tier-dots",
		}
	}
}

/// A card as drawn.
#[derive(Clone, Debug)]
struct Card {
	/// Its node.
	id:      String,
	/// Its `ref`: what the events carry.
	r#ref:   String,
	/// Its `status`.
	status:  Status,
	/// Its `waiting`: it runs, but only waits on its own agents or jobs.
	waiting: bool,
	/// What the scrubber's label names it.
	name:    String,
	/// Its element.
	el:      NodeId,
	/// An agent (`item: agent`): only agents move.
	agent:   bool,
	/// It has a closer look (not `look: false`): else nothing expands for
	/// it and a click opens it.
	look:    bool,
	/// A card from elsewhere: its pane's key ([`Away::origin`]).
	origin:  Option<u64>,
	/// What its buttons do, in order ([`CardAct`]).
	acts:    Vec<CardAct>,
}

/// One of a card's actions: its `omp.tray.acts` button's click.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CardAct {
	/// The button's node (none on a card from elsewhere, whose buttons are
	/// the tray's).
	node:  Option<String>,
	/// The act (`tray.retry`).
	act:   String,
	/// Its value (`UxCharts`).
	value: String,
}

impl Card {
	/// Its first action whose act is `act`.
	fn act(&self, act: &str) -> Option<&CardAct> {
		self.acts.iter().find(|a| a.act == act)
	}
}

/// A drawn tray (see the module docs).
#[derive(Default)]
pub struct Tray {
	/// What [`build`] made.
	dom:         Option<Dom>,
	/// The cards: those from elsewhere, then the document's in its order.
	cards:       Vec<Card>,
	/// The document's cards, as last drawn.
	own:         Vec<Card>,
	/// What needs the user elsewhere ([`crate::Env::fleet`]), each with its
	/// card's element.
	away:        Vec<(Away, NodeId)>,
	/// Kill… pressed once, waiting for its second press ([`KILL_MS`]).
	kill:        Option<Kill>,
	/// The row's scroll when a press in it began, while it lasts.
	press:       Option<f32>,
	/// The counts drawn ([`counts`]).
	counted:     [usize; 6],
	/// The scrubber's segments, one per card.
	segs:        Vec<NodeId>,
	/// The selected card's node.
	sel:         Option<String>,
	/// The card whose closer look the panel shows.
	open:        Option<String>,
	/// The `focus` prop last seen (`None`: none seen yet).
	#[expect(clippy::option_option, reason = "never seen differs from seen absent")]
	focus:       Option<Option<f64>>,
	/// Where focus was before the row took it.
	restore:     Option<NodeId>,
	/// Cards a page.
	per:         usize,
	/// A card's width (window px).
	cw:          f32,
	/// The cards overflow the row.
	over:        bool,
	/// The pointer is over the tray, over the status row.
	hover:       [bool; 2],
	/// When the pointer's interaction ends after it left (ms).
	resume_at:   f64,
	/// Fingers or pens down on the tray.
	touches:     u32,
	/// When a finger's interaction ends after it lifted (ms).
	touch_at:    f64,
	/// The scrubber is being dragged.
	drag:        bool,
	/// The wheel's leftover distance, the card a run of steps is at and when
	/// its last step came.
	wheel:       (f32, Option<usize>, f64),
	/// The status row hooked for hover.
	head:        Option<NodeId>,
	/// The selection and the row went back to rest since the last
	/// interaction.
	rested:      bool,
	/// The row glides home.
	gliding:     bool,
	/// The tier the pane has room for ([`fit`]).
	tier:        Tier,
	/// The dots tier's dots: dot `i` is card `i`'s.
	dotted:      Vec<NodeId>,
	/// Cards past [`MAX_DOTS`] that the `…` stands for.
	hidden:      usize,
	/// The dots tier's card shows; when it goes once the pointer left (ms).
	float_open:  bool,
	float_close: Option<f64>,
	/// The host is a phone: the tray shows nothing.
	phone:       bool,
	/// Nothing needs the user, is queued, running or failed (`quiet`).
	quiet:       bool,
	/// When [`Tray::want`] last changed (ms).
	want_since:  f64,
	/// The cards are wanted: the tray has been live long enough
	/// ([`CARDS_IN_MS`], [`CARDS_OUT_MS`]).
	wants:       bool,
	/// The user holds the cards open (←←, or in them when omp went back to
	/// work), and when that ends once they left ([`HOLD_MS`]).
	opened:      bool,
	close_at:    Option<f64>,
	/// The tier the pane's room allows ([`fit`]).
	room:        Tier,
	/// The done card's closer look: its rows (element, the agent's ref),
	/// and the one ↑/↓ are on.
	done_rows:   Vec<(NodeId, String)>,
	done_at:     Option<usize>,
	/// The agent omp shows (its viewing header's `omp.composer.agent`), and
	/// whether the header names levels between it and the main session.
	viewing:     Option<String>,
	nested:      bool,
	/// The viewed agent's card as last marked ([`mark`]), and the card
	/// element its title is on.
	viewed:      Option<String>,
	titled:      Option<NodeId>,
	/// The eye before the viewed card's name.
	eye:         Option<NodeId>,
	/// The dock, whose `.sf-tray-viewed` hides the viewing header.
	dock:        Option<NodeId>,
	/// The viewing header's way back: its exit node and click action.
	exit:        Option<(String, String)>,
	/// The keyboard is on the MAIN bar instead of a card ([`Tray::backable`]).
	on_main:     bool,
	/// When the tray last took an Escape (ms): one right after it is
	/// dropped ([`ESC_ECHO_MS`]).
	esc_at:      Option<f64>,
	/// What the cards' first lines give up ([`Squeeze`]), and the clocks
	/// shown in one unit for it ([`clocks`]).
	squeeze:     Squeeze,
	briefed:     Vec<String>,
}

/// Kill… pressed once ([`arm_kill`]).
struct Kill {
	/// The card's ref.
	r#ref: String,
	/// When its second press is no longer waited for (ms).
	until: f64,
	/// The "Kill? Press again" button over the card.
	el:    NodeId,
}

/// What a user's move asks the program (or the host) for.
enum Ask {
	/// `tray.peek` with a ref, or empty.
	Peek(String),
	/// `tray.open`: the agent's transcript (the done list's rows).
	Open(String),
	/// `tray.thread`: the item unfolded inline.
	Thread(String),
	/// `fleet.tape=on`.
	Tape,
	/// An act a card's button names, run as its click: on its node, else
	/// on the tray's.
	Act(CardAct),
	/// A card from elsewhere's act, for the host.
	Fleet(u64, FleetAct),
}

impl Tray {
	/// The selected card's index.
	fn sel_index(&self) -> Option<usize> {
		let sel = self.sel.as_deref()?;
		self.cards.iter().position(|c| c.id == sel)
	}

	/// Whether keyboard focus is in the row.
	fn focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self.dom.as_ref().is_some_and(|d| {
			ui.focused()
				.is_some_and(|f| ui.inclusive_ancestors(f).any(|a| a == d.root))
		})
	}

	/// Whether the user is interacting with the tray (see the module docs).
	fn interacting<A: 'static>(&self, ui: &Ui<A>, now: f64) -> bool {
		self.hover.iter().any(|&h| h)
			|| now < self.resume_at
			|| self.touches > 0
			|| now < self.touch_at
			|| self.drag
			|| self.open.is_some()
			|| self.focused(ui)
	}

	/// Whether the user is in the tray, or holds it open from elsewhere:
	/// keyboard focus or the pointer, or viewing a subagent.
	fn user_in<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self.hover.iter().any(|&h| h) || self.focused(ui) || self.viewing.is_some()
	}

	/// Whether the cards are asked for on their own: something needs the
	/// user, is queued, running or failed, here or elsewhere.
	fn want(&self) -> bool {
		!self.quiet || self.cards.iter().any(|c| c.origin.is_some())
	}

	/// The tier shown: the room's while cards are wanted or held open (a
	/// quiet tray the user opened at least one line: they asked for its
	/// cards), else dots.
	const fn shown_tier(&self) -> Tier {
		if self.phone || self.wants {
			self.room
		} else if self.opened {
			match self.room {
				Tier::Dots if self.quiet => Tier::Row,
				room => room,
			}
		} else {
			Tier::Dots
		}
	}

	/// Whether the MAIN bar is the way back: the user views a subagent and
	/// its header has an exit.
	const fn backable(&self) -> bool {
		self.viewing.is_some() && self.exit.is_some()
	}

	/// The viewed agent's card ([`Tray::viewing`]).
	fn viewed_card(&self) -> Option<usize> {
		let agent = self.viewing.as_deref()?;
		self.cards.iter().position(|c| c.agent && c.r#ref == agent)
	}

	/// The card the selection rests on: the viewed agent's, else the first.
	fn rest_card(&self) -> Option<String> {
		let i = self
			.viewed_card()
			.or_else(|| (!self.cards.is_empty()).then_some(0))?;
		Some(self.cards[i].id.clone())
	}

	/// Where the row rests (window px): its start, or the page centred on
	/// the viewed agent's card.
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	fn home(&self) -> f32 {
		match self.viewed_card() {
			Some(i) if self.over => centred(self, i) as f32 * self.cw,
			_ => 0.0,
		}
	}

	/// When the interaction under way ends on its own (ms), if it waits on
	/// the clock.
	fn rest_at(&self, now: f64) -> Option<f64> {
		[self.resume_at, self.touch_at]
			.into_iter()
			.filter(|&t| t > now)
			.reduce(f64::max)
	}
}

/// The tray `id`'s state, when drawn.
fn tray_mut<'s>(st: &'s mut State, id: &str) -> Option<&'s mut Tray> {
	st.nodes
		.get_mut(id)
		.and_then(|m| m.state.as_mut())
		.and_then(|s| s.downcast_mut::<Tray>())
}

/// Builds or patches the tray (see the module docs): places its cards in
/// the document's order and its closer look in the panel, keeps the selection
/// and moves focus into the row on a new `focus`.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let id = node.id().to_owned();
	if pass.first {
		let dom = build(cx, m.el, &id);
		let t = m.state::<Tray>();
		*t = Tray { dom: Some(dom), ..Tray::default() };
	}
	// Follows the pane's height (layer) and the composer's box (dock), plus
	// its own size and width resizes, without keeping settled panes dirty.
	m.fit = Some(FitWhen { box_size: true, resize: true, regions: true, ..FitWhen::default() });
	let doc = cx.doc();
	let p = Props(node.props());
	let mut cards = Vec::new();
	let mut peek = None;
	for kid in node.children() {
		let Some(child) = doc.get(kid) else { continue };
		match Props(child.props()).str("role") {
			Some(CARD) => cards.push(kid.to_string()),
			Some(PEEK) if peek.is_none() => peek = Some(child),
			_ => {},
		}
	}
	let t = m.state::<Tray>();
	let Some((strip, panel)) = t.dom.as_ref().map(|d| (d.strip, d.peek)) else {
		return;
	};
	let mut kids = Vec::with_capacity(cards.len() + 1);
	let mut drawn = Vec::with_capacity(cards.len());
	for cid in cards {
		let Some(el) = cx.child(&cid) else { continue };
		let Some(card) = doc.get(&cid) else { continue };
		let cp = Props(card.props());
		let agent = cp.str("item").unwrap_or("agent") == "agent";
		kids.push(cid.clone());
		drawn.push(Card {
			r#ref: cp.str("ref").unwrap_or(&cid).to_owned(),
			status: Status::parse(cp.str("status").unwrap_or_default()),
			waiting: cp.flag("waiting"),
			name: card_name(doc, card),
			el,
			agent,
			look: cp.bool("look") != Some(false),
			origin: None,
			acts: card_acts(doc, card),
			id: cid,
		});
	}
	let peek_el = peek.and_then(|n| {
		let el = cx.child(n.id())?;
		kids.push(n.id().to_owned());
		Some((el, Props(n.props()).str("ref").unwrap_or_default().to_owned()))
	});
	place(cx.ui, panel, &peek_el.iter().map(|(el, _)| *el).collect::<Vec<_>>());
	// The done card's closer look: its rows, for the keyboard.
	let mut done_rows = Vec::new();
	if let Some(n) = peek {
		collect_done(doc, n, &mut |id, r, status| {
			if let Some(m) = cx.st.nodes.get(id) {
				cx.ui.set_attr(m.el, "data-status", status.to_owned());
				done_rows.push((m.el, r.to_owned()));
			}
		});
	}
	// The closer look's operations say how they went (`state`).
	let mut ev_states = Vec::new();
	if let Some(n) = peek {
		collect_evs(doc, n, &mut |id, state| {
			if let Some(m) = cx.st.nodes.get(id) {
				ev_states.push((m.el, state.to_owned()));
			}
		});
	}
	m.kids = kids;
	let now = cx.ui.now;
	let phone = cx.env.phone;
	let cx_regions = cx.st.regions;
	let ui = &mut *cx.ui;
	let t = m.state::<Tray>();
	for c in &drawn {
		ui.add_class(c.el, "sf-tray-card");
		// The done card has no menu to hold for.
		ui.toggle_class(c.el, "sf-tray-holds", c.r#ref != "done");
		ui.set_attr(c.el, "role", "option");
		ui.set_attr(c.el, "id", card_dom_id(&c.id));
		mark_status(ui, c.el, c);
		let item = doc
			.get(&c.id)
			.and_then(|n| Props(n.props()).str("item"))
			.unwrap_or("agent");
		ui.set_attr(c.el, "data-item", item.to_owned());
		if c.look {
			ui.remove_attr(c.el, "data-look");
		} else {
			ui.set_attr(c.el, "data-look", "false");
		}
		cue(ui, c.el);
		decorate(ui, c);
	}
	t.own = drawn;
	merge(ui, t);
	t.phone = phone;
	arrange(ui, t, strip);
	if let Some(d) = &t.dom {
		ui.toggle_class(d.root, "phone", phone);
	}
	// The closer look the program sent: its card is the selection, and the
	// panel opens when there is room for it.
	let peek_ref = peek_el
		.as_ref()
		.map(|(_, r)| r.as_str())
		.filter(|r| !r.is_empty())
		.or_else(|| p.str("peek"));
	let peek_card = peek_el
		.as_ref()
		.and(peek_ref)
		.and_then(|r| t.cards.iter().find(|c| c.r#ref == r))
		.map(|c| c.id.clone());
	let was = t.open.clone();
	t.open = peek_card.filter(|_| was.is_some() || fits(ui, cx_regions, panel));
	if let Some((el, _)) = &peek_el {
		let open = t
			.open
			.as_deref()
			.and_then(|o| t.cards.iter().find(|c| c.id == o));
		if let Some(c) = open {
			mark_status(ui, *el, c);
		} else {
			ui.set_attr(*el, "data-status", "running");
			ui.remove_attr(*el, "data-waiting");
		}
	}
	for (el, state) in ev_states {
		ui.set_attr(el, "data-state", state);
	}
	if done_rows
		.iter()
		.map(|r| r.0)
		.ne(t.done_rows.iter().map(|r| r.0))
	{
		t.done_at = None;
	}
	t.done_rows = done_rows;
	mark_done(ui, t);
	if t.open.is_some() && t.open != was {
		t.sel.clone_from(&t.open);
		if let Some(i) = t.sel_index() {
			select(ui, t, i, Reveal::Nearest);
		}
	}
	if t.sel_index().is_none() || !t.interacting(ui, now) {
		t.sel = t.rest_card();
	}
	// Whether anything is still live: the cards follow it once settled
	// ([`tick`]); on first sight at once.
	let quiet = p.flag("quiet");
	if pass.first {
		t.quiet = quiet;
		t.wants = t.want();
	}
	if quiet != t.quiet {
		let was = t.want();
		t.quiet = quiet;
		if t.want() != was {
			t.want_since = now;
		}
		ui.wake_at(now);
	}
	// A new `focus` asks for the keyboard (omp's ←←); its first value does
	// not. While the cards are folded it also brings them in.
	let focus = p.num("focus");
	let ask = t.focus.is_some_and(|seen| seen != focus);
	t.focus = Some(focus);
	let shown = !p.flag("hidden") && !t.cards.is_empty();
	if ask && shown && !t.phone && !t.wants && !t.opened {
		t.opened = true;
		t.close_at = None;
	}
	apply(ui, t);
	if ask && shown {
		enter(ui, t);
	} else if !shown && t.focused(ui) {
		give_back(ui, t);
	}
	draw(ui, t);
}

/// Calls `f` with every `omp.tray.done.item` under `node`, its `ref` and
/// its `status` (`done` when the program names none).
fn collect_done(doc: &Document, node: &Node, f: &mut impl FnMut(&str, &str, &str)) {
	for kid in doc.children(node) {
		let p = Props(kid.props());
		if p.str("role") == Some("omp.tray.done.item") {
			f(kid.id(), p.str("ref").unwrap_or_default(), p.str("status").unwrap_or("done"));
		} else {
			collect_done(doc, kid, f);
		}
	}
}

/// Marks the done list's row the keyboard is on (`.cur`).
fn mark_done<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	for (i, (el, _)) in t.done_rows.iter().enumerate() {
		ui.toggle_class(*el, "cur", Some(i) == t.done_at);
	}
}

/// Calls `f` with every `omp.tray.ev` under `node` and its `state`.
fn collect_evs(doc: &Document, node: &Node, f: &mut impl FnMut(&str, &str)) {
	for kid in doc.children(node) {
		let p = Props(kid.props());
		if p.str("role") == Some("omp.tray.ev") {
			f(kid.id(), p.str("state").unwrap_or("ok"));
		} else {
			collect_evs(doc, kid, f);
		}
	}
}

/// The first node under `node` (itself left out) whose role is `role`,
/// depth first.
fn find_role<'d>(doc: &'d Document, node: &'d Node, role: &str) -> Option<&'d Node> {
	doc.children(node).find_map(|kid| {
		if Props(kid.props()).str("role") == Some(role) {
			Some(kid)
		} else {
			find_role(doc, kid, role)
		}
	})
}

/// What omp's viewing header (`omp.composer.focus`) says ([`viewing`]).
#[derive(Default)]
struct Header {
	/// The agent shown: its `omp.composer.agent`'s text.
	agent:  Option<String>,
	/// It names levels between the agent and the main session
	/// (`omp.composer.crumb`).
	nested: bool,
	/// Its way back (`omp.composer.exit`): the node and its click action.
	exit:   Option<(String, String)>,
}

/// What the viewing header in `composer` says while the user views a
/// subagent; nothing on the main session.
fn viewing(doc: &Document, composer: Option<&Node>) -> Header {
	let Some(header) = composer.and_then(|c| find_role(doc, c, "omp.composer.focus")) else {
		return Header::default();
	};
	let agent = find_role(doc, header, "omp.composer.agent")
		.map(|a| crate::text::plain(&Props(a.props()).spans_or_text()))
		.filter(|a| !a.is_empty());
	let exit = find_role(doc, header, "omp.composer.exit").and_then(|n| {
		let act = Props(n.props()).obj("actions")?.str("click")?;
		Some((n.id().to_owned(), act.to_owned()))
	});
	Header { agent, nested: find_role(doc, header, "omp.composer.crumb").is_some(), exit }
}

/// Whether element `el` draws a node of role `role`.
fn role_is<A: 'static>(ui: &Ui<A>, el: NodeId, role: &str) -> bool {
	ui.attr(el, "data-role")
		.and_then(|v| v.text())
		.is_some_and(|r| r == role)
}

/// Marks the viewed agent's card (see the module docs): selected and
/// brought into view when viewing starts or moves to it, titled, an eye
/// before its name ([`draw`] gives it and its segment `.viewed`), and the
/// dock's `.sf-tray-viewed` that hides the composer's viewing header while
/// the card shows in its place.
fn mark<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let at = t.viewed_card();
	let id = at.map(|i| t.cards[i].id.clone());
	if id != t.viewed {
		t.viewed = id;
		match at {
			Some(i) => {
				t.gliding = false;
				select(ui, t, i, Reveal::Center);
			},
			// Viewing ended: the mark goes with it.
			None => draw(ui, t),
		}
	}
	let el = at.map(|i| t.cards[i].el);
	if t.titled != el {
		if let Some(old) = t.titled.filter(|&e| ui.contains(e)) {
			ui.remove_attr(old, "title");
		}
		if let Some(i) = at {
			let name = &t.cards[i].name;
			let title = tr!("tray.agent_recipient", name = name);
			ui.set_attr(t.cards[i].el, "title", title);
		}
		t.titled = el;
	}
	seat_eye(ui, t, el);
	let Some(dock) = t.dock.filter(|&d| ui.contains(d)) else {
		return;
	};
	let shown = t
		.dom
		.as_ref()
		.is_some_and(|d| !ui.has_class(d.root, "sf-hidden"));
	let carded = shown && !t.phone && matches!(t.tier, Tier::Full | Tier::Row);
	ui.toggle_class(dock, "sf-tray-viewed", carded && at.is_some() && !t.nested);
}

/// Gives card element `el` its closer look's cue, once: a chevron-up at its
/// top right, which CSS shows while the card is hovered or selected, and
/// never on a card without a look (`data-look=false`).
fn cue<A: 'static>(ui: &mut Ui<A>, el: NodeId) {
	if ui
		.children(el)
		.iter()
		.any(|&c| ui.has_class(c, "sf-tray-cue"))
	{
		return;
	}
	let cue = ui.create(Tag::Span);
	ui.add_class(cue, "sf-deco");
	ui.add_class(cue, "sf-tray-cue");
	ui.set_attr(cue, "aria-hidden", "true");
	chips::append_icon(ui, cue, Icon::ChevUp);
	ui.append(el, cue);
}

/// Puts the eye before the name of card element `card` (the viewed
/// agent's), or takes it away without one.
fn seat_eye<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, card: Option<NodeId>) {
	let spot = card.and_then(|card| {
		let head = ui
			.children(card)
			.iter()
			.copied()
			.find(|&c| role_is(ui, c, "omp.tray.head"))?;
		let name = ui
			.children(head)
			.iter()
			.copied()
			.find(|&c| role_is(ui, c, "omp.tray.name"))?;
		Some((head, name))
	});
	let eye = t.eye.filter(|&e| ui.contains(e));
	let Some((head, name)) = spot else {
		if let Some(eye) = eye.filter(|&e| ui.parent(e).is_some()) {
			ui.lift(eye);
		}
		return;
	};
	let eye = eye.unwrap_or_else(|| {
		let eye = ui.create(Tag::Span);
		ui.add_class(eye, "sf-deco");
		ui.add_class(eye, "sf-tray-eye");
		ui.set_attr(eye, "aria-hidden", "true");
		chips::append_icon(ui, eye, Icon::Eye);
		eye
	});
	t.eye = Some(eye);
	let kids = ui.children(head);
	let placed = kids
		.iter()
		.position(|&c| c == eye)
		.is_some_and(|p| kids.get(p + 1) == Some(&name));
	if !placed {
		ui.lift(eye);
		ui.insert_before(head, eye, Some(name));
	}
}

/// What the scrubber's label calls card `node`: its `omp.tray.name`.
fn card_name(doc: &Document, node: &Node) -> String {
	let Some(name) = find_role(doc, node, "omp.tray.name") else {
		return String::new();
	};
	let p = Props(name.props());
	if let Some(text) = p.str("text") {
		return text.to_owned();
	}
	p.arr("spans")
		.iter()
		.filter_map(|s| s.get("t").and_then(Value::as_str))
		.collect()
}

/// A card's element id (`aria-activedescendant`).
fn card_dom_id(id: &str) -> String {
	format!("sf-tray-{id}")
}

/// What card `node`'s buttons do (its `omp.tray.acts` row): each button's
/// click, `act=value`, in order.
fn card_acts(doc: &Document, node: &Node) -> Vec<CardAct> {
	let Some(row) = find_role(doc, node, "omp.tray.acts") else {
		return Vec::new();
	};
	doc.children(row)
		.filter_map(|b| {
			let click = Props(b.props()).obj("actions")?.str("click")?;
			let (act, value) = click.split_once('=').unwrap_or((click, ""));
			Some(CardAct {
				node:  Some(b.id().to_owned()),
				act:   act.to_owned(),
				value: value.to_owned(),
			})
		})
		.collect()
}

/// The `.sf-deco` child of `parent` with class `class`, made by `make` (and
/// put where `seat` says) when it has none.
fn deco<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	seat: impl FnOnce(&mut Ui<A>, NodeId),
) -> NodeId {
	if let Some(el) = ui
		.children(parent)
		.iter()
		.copied()
		.find(|&c| ui.has_class(c, class))
	{
		return el;
	}
	let el = ui.create(Tag::Span);
	ui.add_class(el, "sf-deco");
	ui.add_class(el, class);
	seat(ui, el);
	el
}

/// Gives card `c` its state's shape and word ([`crate::fleet`]): the
/// glyph first in its head, in place of omp's dot, the word after the
/// name.
fn decorate<A: 'static>(ui: &mut Ui<A>, c: &Card) {
	let Some(head) = ui
		.children(c.el)
		.iter()
		.copied()
		.find(|&k| role_is(ui, k, "omp.tray.head"))
	else {
		return;
	};
	let found = ui
		.children(head)
		.iter()
		.copied()
		.find(|&k| ui.has_class(k, "sf-tray-g"));
	let g = found.unwrap_or_else(|| {
		let g = fleet::glyph(ui, head, c.status);
		ui.add_class(g, "sf-deco");
		ui.add_class(g, "sf-tray-g");
		ui.lift(g);
		let first = ui.children(head).first().copied();
		ui.insert_before(head, g, first);
		g
	});
	fleet::shape(ui, g, c.status);
	let w = deco(ui, head, "sf-tray-word", |ui, el| {
		let name = ui
			.children(head)
			.iter()
			.position(|&k| role_is(ui, k, "omp.tray.name"));
		let after = name.and_then(|i| ui.children(head).get(i + 1).copied());
		ui.insert_before(head, el, after);
	});
	ui.set_text(w, &c.status.word());
}

/// The cards in the row: those from elsewhere first (save one whose label
/// names a card of the document's, which is that card), then the
/// document's. A change in what is live is noted for [`tick`].
fn merge<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let was = t.want();
	let mut cards = Vec::with_capacity(t.away.len() + t.own.len());
	for (a, el) in &t.away {
		let shadowed = t
			.own
			.iter()
			.any(|c| c.name.eq_ignore_ascii_case(&a.label) || c.r#ref == a.label);
		if !shadowed {
			cards.push(away_card(a, *el));
		}
	}
	cards.extend(t.own.iter().cloned());
	t.cards = cards;
	if t.want() != was {
		let now = ui.now;
		t.want_since = now;
		ui.wake_at(now);
	}
}

/// Card `a` from elsewhere, drawn in `el`.
fn away_card(a: &Away, el: NodeId) -> Card {
	let id = format!("away:{}", a.origin);
	let o = a.origin.to_string();
	let act = |act: &str, value: String| CardAct { node: None, act: act.to_owned(), value };
	let acts = if a.approval.is_some() {
		vec![act("fleet.allow", format!("{o}:once")), act("fleet.deny", o)]
	} else {
		vec![act("fleet.jump", o)]
	};
	Card {
		r#ref: id.clone(),
		status: if a.failed {
			Status::Failed
		} else {
			Status::Needs
		},
		waiting: false,
		name: format!("{} · {}", a.session, a.label),
		el,
		agent: false,
		look: false,
		origin: Some(a.origin),
		acts,
		id,
	}
}

/// What card act `act` of a card from elsewhere (`fleet.allow=<origin>:once`)
/// asks the host; `None` for any other act.
fn fleet_act(act: &str, value: &str) -> Option<Ask> {
	let (origin, scope) = value.split_once(':').unwrap_or((value, ""));
	let origin = origin.parse().ok()?;
	let act = match act {
		"fleet.allow" => FleetAct::Allow { session: scope == "session" },
		"fleet.deny" => FleetAct::Deny,
		"fleet.jump" => FleetAct::Jump,
		_ => return None,
	};
	Some(Ask::Fleet(origin, act))
}

/// Whether the cards from elsewhere the view's tray draws are those of
/// `fleet` ([`sync_away`]): a view without a tray draws none.
pub(crate) fn fleet_holds(st: &State, fleet: Fleet<'_>) -> bool {
	tray_of(st).is_none_or(|t| {
		t.away
			.iter()
			.map(|(a, _)| a)
			.eq(fleet.away.iter().filter(|a| a.origin != fleet.here))
	})
}

/// Draws the cards from elsewhere in `fleet` (see the module docs), the
/// view's own pane left out, reusing their elements by pane; true when they
/// changed.
fn sync_away<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, fleet: Fleet<'_>) -> bool {
	let away = || fleet.away.iter().filter(move |a| a.origin != fleet.here);
	let Some(t) = tray_mut(cx.st, id) else {
		return false;
	};
	if t.away.iter().map(|(a, _)| a).eq(away()) {
		return false;
	}
	let old = std::mem::take(&mut t.away);
	let mut next = Vec::with_capacity(fleet.away.len());
	for a in away() {
		let el = old
			.iter()
			.find(|(o, _)| o.origin == a.origin)
			.map_or_else(|| cx.ui.create(Tag::Div), |(_, el)| *el);
		fill_away(cx.ui, el, a);
		next.push((a.clone(), el));
	}
	for (_, el) in old {
		if !next.iter().any(|(_, e)| *e == el) {
			cx.ui.remove(el);
		}
	}
	let Some(t) = tray_mut(cx.st, id) else {
		return true;
	};
	t.away = next;
	true
}

/// Fills card element `el` for `a` from elsewhere, as omp's cards read:
/// a head (the glyph, `<session> · <label>`, the word), its line, its
/// buttons and age.
fn fill_away<A: 'static>(ui: &mut Ui<A>, el: NodeId, a: &Away) {
	ui.clear_children(el);
	ui.add_class(el, "sf-tray-away");
	ui.set_attr(el, "data-origin", "elsewhere");
	ui.set_attr(el, "data-away", a.origin.to_string());
	ui.set_attr(el, "data-item", "elsewhere");
	let status = if a.failed {
		Status::Failed
	} else {
		Status::Needs
	};
	ui.set_attr(
		el,
		"aria-label",
		format!("{} · {}, {}, {}", a.session, a.label, status.word(), a.detail),
	);
	let part = |ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str, role: &str| {
		let p = ui.create(tag);
		ui.add_class(p, class);
		ui.set_attr(p, "data-role", role.to_owned());
		ui.append(parent, p);
		p
	};
	let head = part(ui, el, Tag::Div, "sf-row", "omp.tray.head");
	let name = part(ui, head, Tag::Span, "sf-text", "omp.tray.name");
	let session = ui.create(Tag::Span);
	ui.add_class(session, "sf-tray-session");
	ui.append_text(session, &format!("{} · ", a.session));
	ui.append(name, session);
	ui.append_text(name, &a.label);
	ui.set_attr(el, "title", format!("{} · {}", a.session, a.label));
	let line = part(ui, el, Tag::Div, "sf-text", "omp.tray.doing");
	ui.append_text(line, &a.detail);
	let acts = part(ui, el, Tag::Div, "sf-row", "omp.tray.acts");
	let button = |ui: &mut Ui<A>, label: String, i: usize| {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "sf");
		ui.add_class(b, "sf-button");
		ui.add_class(b, "sf-tray-act");
		ui.set_attr(b, "data-size", "sm");
		ui.set_attr(b, "data-act", i.to_string());
		ui.set_attr(b, "tabindex", "-1");
		let l = ui.create(Tag::Span);
		ui.add_class(l, "sf-btn-label");
		ui.append_text(l, &label);
		ui.append(b, l);
		ui.append(acts, b);
	};
	if a.approval.is_some() {
		button(ui, tr!("tray.allow_once").into_owned(), 0);
		button(ui, tr!("tray.deny").into_owned(), 1);
	} else {
		button(ui, tr!("tray.jump", session = &a.session), 0);
	}
	if !a.age.is_empty() {
		let age = part(ui, acts, Tag::Span, "sf-text", "omp.tray.stats");
		ui.append_text(age, &a.age);
	}
}

/// The counts per state, in urgency order ([`Status::ALL`]).
fn tally(t: &Tray) -> [usize; 6] {
	let mut n = [0; 6];
	for c in &t.cards {
		let i = Status::ALL.iter().position(|s| *s == c.status).unwrap_or(3);
		n[i] += 1;
	}
	n
}

/// Draws the counts per state (`◆1 ▲2 ●4 ✓1`) into the lane and the one
/// line: a `span[data-status]` with the glyph and the count for each state
/// that has cards.
fn counts<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some(el) = t.dom.as_ref().map(|d| d.counts) else {
		return;
	};
	let n = tally(t);
	if n == t.counted && !ui.children(el).is_empty() {
		return;
	}
	t.counted = n;
	ui.clear_children(el);
	let mut said = Vec::new();
	for (&status, &count) in Status::ALL.iter().zip(&n).filter(|(_, c)| **c > 0) {
		let s = ui.create(Tag::Span);
		ui.set_attr(s, "data-status", status.name());
		fleet::glyph(ui, s, status);
		ui.append_text(s, &count.to_string());
		ui.append(el, s);
		said.push(format!("{count} {}", status.word()));
	}
	ui.set_attr(el, "title", said.join(" · "));
}

/// Kill… on card `r`: its first press waits [`KILL_MS`] for a second, the
/// card saying so ("Kill? Press again", which sends it too); the second
/// sends `tray.kill`. Whether this press was the second.
fn arm_kill<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, r: &str) -> bool {
	let now = ui.now;
	if t
		.kill
		.as_ref()
		.is_some_and(|k| k.r#ref == r && now < k.until)
	{
		disarm(ui, t);
		return true;
	}
	disarm(ui, t);
	let Some(card) = t.cards.iter().find(|c| c.r#ref == r).map(|c| c.el) else {
		return false;
	};
	let el = ui.create(Tag::Button);
	ui.add_class(el, "sf-deco");
	ui.add_class(el, "sf-tray-kill");
	ui.set_attr(el, "tabindex", "-1");
	ui.append_text(el, &tr!("tray.kill_again"));
	ui.append(card, el);
	ui.add_class(card, "kill");
	t.kill = Some(Kill { r#ref: r.to_owned(), until: now + KILL_MS, el });
	ui.wake_at(now + KILL_MS);
	false
}

/// Ends Kill…'s wait for a second press.
fn disarm<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some(k) = t.kill.take() else { return };
	if let Some(card) = ui.parent(k.el) {
		ui.remove_class(card, "kill");
	}
	ui.remove(k.el);
}

/// The tray's own acts on its node (a menu's choice, [`View::menu_chosen`]):
/// Kill…'s first press, which waits for a second, and the answers of the
/// cards from elsewhere, which are the host's. Whether it took `act`.
///
/// [`View::menu_chosen`]: crate::View::menu_chosen
pub(crate) fn local<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, act: &str) -> bool {
	let Some(tray) = cx.st.chrome.tray.clone() else {
		return false;
	};
	// On the tray, or on one of its cards (omp's own menu of it).
	let ours =
		tray == id || tray_mut(cx.st, &tray).is_some_and(|t| t.own.iter().any(|c| c.id == id));
	if !ours {
		return false;
	}
	let id = tray.as_str();
	let (verb, value) = act.split_once('=').unwrap_or((act, ""));
	if let Some(ask) = fleet_act(verb, value) {
		send(cx.st, id, vec![ask]);
		return true;
	}
	if verb != "tray.kill" {
		return false;
	}
	let Some(t) = tray_mut(cx.st, id) else {
		return false;
	};
	// The second press goes on to the program.
	!arm_kill(cx.ui, t, value)
}

/// Whether the panel `panel` fits the pane: the transcript keeps [`ROOM`]
/// px with it open. The pane is what the layer region covers; one not laid
/// out yet has room.
fn fits<A: 'static>(ui: &mut Ui<A>, regions: [NodeId; 3], panel: NodeId) -> bool {
	let pane = ui.box_size(regions[2]).h;
	if pane <= 0.0 {
		return true;
	}
	let shut = ui.box_size(regions[1]).h - ui.box_size(panel).h;
	ui.zoom_of(panel).at_least(0.01).local(pane - shut) - PEEK_H >= ROOM
}

/// Creates the parts and wires them (see the module docs).
fn build<A: HasUi>(cx: &mut Cx<'_, A>, el: NodeId, id: &str) -> Dom {
	let ui = &mut *cx.ui;
	let div = |ui: &mut Ui<A>, parent: NodeId, class: &str, tag: Tag| {
		let d = ui.create(tag);
		ui.add_class(d, class);
		ui.append(parent, d);
		d
	};
	ui.add_class(el, "sf-tray");
	ui.add_class(el, Tier::Full.class());
	let peek = div(ui, el, "sf-tray-peek", Tag::Div);
	let cards = div(ui, el, "sf-tray-cards", Tag::Div);
	// Before the strip, outside it: it never scrolls, and the cards' width
	// is the strip's.
	let main = div(ui, cards, "sf-tray-main", Tag::Button);
	ui.set_attr(main, "tabindex", "-1");
	ui.set_attr(main, "id", format!("sf-tray-main-{id}"));
	ui.set_attr(main, "aria-label", tr!("tray.main_session"));
	let main_label = div(ui, main, "sf-tray-main-label", Tag::Span);
	ui.append_text(main_label, &tr!("tray.main"));
	let strip = div(ui, cards, "sf-tray-strip", Tag::Div);
	ui.set_attr(strip, "role", "listbox");
	ui.set_attr(strip, "tabindex", "0");
	ui.set_attr(strip, "aria-label", tr!("tray.agents_and_jobs"));
	ui.set_attr(strip, "aria-orientation", "horizontal");
	let chev = |ui: &mut Ui<A>, class: &str, label: &str| {
		let b = div(ui, cards, "sf-tray-chev", Tag::Button);
		ui.add_class(b, class);
		ui.set_attr(b, "tabindex", "-1");
		ui.set_attr(b, "aria-label", label.to_owned());
		ui.set_attr(b, "title", label.to_owned());
		chips::append_icon(ui, b, Icon::ChevR);
		b
	};
	let prev = chev(ui, "prev", &tr!("tray.previous_cards"));
	let next = chev(ui, "next", &tr!("tray.next_cards"));
	// The lane under the cards: the scrubber, the counts, the Tape button.
	let lane = div(ui, cards, "sf-tray-lane", Tag::Div);
	let scrub = div(ui, lane, "sf-tray-scrub", Tag::Div);
	ui.set_attr(scrub, "aria-hidden", "true");
	let segs = div(ui, scrub, "sf-tray-segs", Tag::Div);
	let win = div(ui, scrub, "sf-tray-win", Tag::Div);
	let tip = div(ui, cards, "sf-tray-tip", Tag::Div);
	ui.set_attr(tip, "aria-hidden", "true");
	let dot = fleet::glyph(ui, tip, Status::Running);
	ui.add_class(dot, "sf-tray-dot");
	let name = div(ui, tip, "sf-tray-tip-name", Tag::B);
	let word = div(ui, tip, "sf-tray-tip-word", Tag::Span);
	let index = div(ui, tip, "sf-tray-tip-index", Tag::Span);
	let counts = div(ui, lane, "sf-tray-counts", Tag::Span);
	let tape = div(ui, lane, "sf-tray-tape", Tag::Button);
	ui.set_attr(tape, "tabindex", "-1");
	ui.set_attr(tape, "title", tr!("tray.tape_key"));
	ui.set_attr(tape, "aria-label", tr!("tray.tape"));
	let tape_label = div(ui, tape, "sf-tray-tape-label", Tag::Span);
	ui.append_text(tape_label, &tr!("tray.tape"));
	let tape_key = div(ui, tape, "kbd", Tag::Span);
	ui.append_text(tape_key, "T");
	let float = div(ui, el, "sf-tray-float", Tag::Div);
	let hint = div(ui, float, "sf-tray-hint", Tag::Div);
	ui.append_text(hint, &tr!("tray.open_esc_back"));

	let key = id.to_owned();
	// Presses act without taking the keyboard from where it is: the
	// composer keeps typing, a focused row keeps its keys.
	cx.on(el, EventKind::PointerDown, move |st, _ui, ev| {
		ev.keep_focus();
		if ev.pointer.kind != PointerType::Mouse
			&& let Some(t) = tray_mut(st, &key)
		{
			t.touches += 1;
		}
	});
	let key = id.to_owned();
	cx.on(el, EventKind::PointerUp, move |st, ui, ev| {
		if ev.pointer.kind == PointerType::Mouse {
			return;
		}
		let now = ui.now;
		if let Some(t) = tray_mut(st, &key) {
			t.touches = t.touches.saturating_sub(1);
			t.touch_at = now + TOUCH_MS;
			ui.wake_at(t.touch_at);
		}
	});
	let key = id.to_owned();
	cx.on(el, EventKind::PointerEnter, move |st, ui, ev| hover(st, ui, &key, 0, ev, true));
	let key = id.to_owned();
	cx.on(el, EventKind::PointerLeave, move |st, ui, ev| hover(st, ui, &key, 0, ev, false));
	let key = id.to_owned();
	cx.on(strip, EventKind::Click, move |st, ui, ev| {
		let Some(card) = card_at(ui, ev.target) else {
			return;
		};
		ev.stop();
		let asks = match button_ask(st, ui, &key, card, ev.target) {
			Some(asks) => asks,
			None => click(st, ui, &key, card),
		};
		threading(st, ui, &key, &asks);
		send(st, &key, asks);
	});
	// A press the row scrolls under clicks nothing ([`PRESS_SLIP`]): the
	// buttons under the finger or pointer moved on.
	let key = id.to_owned();
	cx.on_capture(strip, EventKind::PointerDown, move |st, ui, _ev| {
		if let Some(t) = tray_mut(st, &key)
			&& let Some(strip) = t.dom.as_ref().map(|d| d.strip)
		{
			t.press = Some(ui.node(strip).scroll[0]);
		}
	});
	let key = id.to_owned();
	cx.on(strip, EventKind::PointerUp, move |st, _ui, _ev| {
		if let Some(t) = tray_mut(st, &key) {
			t.press = None;
		}
	});
	let key = id.to_owned();
	cx.on(tape, EventKind::Click, move |st, _ui, ev| {
		ev.stop();
		send(st, &key, vec![Ask::Tape]);
	});
	// A card's menu (a secondary press, a finger's long press): its actions,
	// with or without a closer look.
	// Ahead of a card's own (omp's `actions.menu`): this one says the same
	// and more, and guards Kill….
	for part in [strip, float] {
		let key = id.to_owned();
		cx.on_capture(part, EventKind::PointerDown, move |st, ui, ev| {
			if ev.button != stencil_ui::PointerButton::Secondary {
				return;
			}
			let Some(card) = card_at(ui, ev.target) else {
				return;
			};
			let Some(items) = tray_mut(st, &key).and_then(|t| card_menu(t, card, ui.now)) else {
				return;
			};
			ev.stop();
			ev.keep_focus();
			st.out.push(Output::Haptic(crate::Haptic::Medium));
			st.out.push(Output::Menu {
				node: key.clone(),
				item: None,
				x: ev.x,
				y: ev.y,
				items,
				from: None,
			});
		});
	}
	let key = id.to_owned();
	cx.on(strip, EventKind::DblClick, move |st, ui, ev| {
		let Some(card) = card_at(ui, ev.target) else {
			return;
		};
		ev.stop();
		// A button's second click is its own.
		if ui.closest(ev.target, "button").is_some() {
			return;
		}
		let ask = tray_mut(st, &key).and_then(|t| t.cards.iter().find(|c| c.el == card).map(thread));
		if let Some(ask) = ask {
			let asks = vec![ask];
			threading(st, ui, &key, &asks);
			send(st, &key, asks);
		}
	});
	let key = id.to_owned();
	cx.on(strip, EventKind::KeyDown, move |st, ui, ev| {
		let asks = keydown(st, ui, &key, ev);
		send(st, &key, asks);
	});
	let key = id.to_owned();
	cx.on(strip, EventKind::Scroll, move |st, ui, _ev| {
		if let Some(t) = tray_mut(st, &key) {
			window(ui, t);
			let left = t.dom.as_ref().map(|d| ui.node(d.strip).scroll[0]);
			if let (Some(at), Some(left)) = (t.press, left)
				&& (left - at).abs() > PRESS_SLIP
			{
				t.press = None;
				ui.deny_click();
			}
		}
	});
	let key = id.to_owned();
	cx.on(cards, EventKind::Wheel, move |st, ui, ev| {
		if let Some(t) = tray_mut(st, &key) {
			wheel(ui, t, ev);
		}
	});
	for (button, dir) in [(prev, -1), (next, 1)] {
		let key = id.to_owned();
		cx.on(button, EventKind::Click, move |st, ui, ev| {
			ev.stop();
			if let Some(t) = tray_mut(st, &key) {
				page(ui, t, dir);
			}
		});
	}
	let key = id.to_owned();
	cx.on(scrub, EventKind::PointerDown, move |st, ui, ev| {
		if ev.button != stencil_ui::PointerButton::Primary {
			return;
		}
		let Some(t) = tray_mut(st, &key) else { return };
		if t.cards.is_empty() {
			return;
		}
		ev.prevent();
		ev.stop();
		ev.keep_focus();
		ui.set_pointer_capture(ev.current);
		t.drag = true;
		draw(ui, t);
		drag_to(ui, t, ev.x);
		show_tip(ui, t, ev.x);
	});
	let key = id.to_owned();
	cx.on(scrub, EventKind::PointerMove, move |st, ui, ev| {
		let Some(t) = tray_mut(st, &key) else { return };
		if t.drag {
			drag_to(ui, t, ev.x);
		}
		show_tip(ui, t, ev.x);
	});
	let key = id.to_owned();
	cx.on(scrub, EventKind::PointerUp, move |st, ui, ev| {
		let Some(t) = tray_mut(st, &key) else { return };
		if !t.drag {
			return;
		}
		ev.stop();
		ui.release_pointer_capture();
		t.drag = false;
		if let Some(i) = scrub_index(ui, t, ev.x) {
			select(ui, t, i, Reveal::Center);
		}
		draw(ui, t);
	});
	let key = id.to_owned();
	cx.on(scrub, EventKind::PointerLeave, move |st, ui, _ev| {
		if let Some(t) = tray_mut(st, &key)
			&& !t.drag
		{
			hide_tip(ui, t);
		}
	});
	let (dots, more) = mount_dots(cx, id);
	let key = id.to_owned();
	cx.on(float, EventKind::PointerLeave, move |st, ui, _ev| float_left(st, ui, &key));
	let key = id.to_owned();
	cx.on(float, EventKind::PointerEnter, move |st, _ui, _ev| {
		if let Some(t) = tray_mut(st, &key) {
			t.float_close = None;
		}
	});
	let key = id.to_owned();
	cx.on(float, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		let card = card_at(ui, ev.target);
		let asks = match card.and_then(|card| button_ask(st, ui, &key, card, ev.target)) {
			Some(asks) => asks,
			None => tray_mut(st, &key)
				.and_then(|t| t.sel_index().map(|i| thread(&t.cards[i])))
				.into_iter()
				.collect(),
		};
		threading(st, ui, &key, &asks);
		send(st, &key, asks);
	});
	// The MAIN bar goes back to the main session while the user views a
	// subagent; on the main session it only says where they are.
	let key = id.to_owned();
	cx.on(main, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		back_to_main(st, ui, &key, ev);
	});
	Dom {
		root: el,
		peek,
		cards,
		strip,
		segs,
		win,
		tip,
		dot,
		name,
		word,
		index,
		counts,
		dots,
		more,
		float,
		main,
	}
}

/// Creates the dots tier's dots (drawn into the status row by [`sync`]) and
/// their `+N` pill, and wires them: resting on a dot floats its card over
/// the status row, a click brings the cards in (or opens it without room
/// for them).
fn mount_dots<A: HasUi>(cx: &mut Cx<'_, A>, id: &str) -> (NodeId, NodeId) {
	let ui = &mut *cx.ui;
	let dots = ui.create(Tag::Span);
	ui.add_class(dots, "sf-deco");
	ui.add_class(dots, "sf-tray-dots");
	ui.add_class(dots, "sf-hidden");
	ui.set_attr(dots, "role", "group");
	ui.set_attr(dots, "aria-label", tr!("tray.agents_and_jobs"));
	let more = ui.create(Tag::Button);
	ui.add_class(more, "sf-tray-more");
	ui.append(dots, more);
	let key = id.to_owned();
	cx.on(dots, EventKind::PointerMove, move |st, ui, ev| {
		let Some(t) = tray_mut(st, &key) else { return };
		t.float_close = None;
		if let Some(i) = dot_at(ui, t, ev.target)
			&& (!t.float_open || t.sel_index() != Some(i))
		{
			t.sel = Some(t.cards[i].id.clone());
			t.float_open = true;
			draw(ui, t);
		}
	});
	let key = id.to_owned();
	cx.on(dots, EventKind::PointerLeave, move |st, ui, _ev| float_left(st, ui, &key));
	let key = id.to_owned();
	cx.on(dots, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		let Some(t) = tray_mut(st, &key) else { return };
		let more = t
			.dom
			.as_ref()
			.is_some_and(|d| ui.inclusive_ancestors(ev.target).any(|a| a == d.more));
		let dot = dot_at(ui, t, ev.target);
		if !more && dot.is_none() {
			return;
		}
		// The `+N` and a dot bring the cards in, as ←← does (a dot's item
		// selected); without room for cards a dot unfolds its item.
		if t.room == Tier::Dots && !more {
			let ask = dot.map(|i| thread(&t.cards[i]));
			send(st, &key, ask.into_iter().collect());
			return;
		}
		if open_cards(ui, t, dot) {
			st.refit.push(key.clone());
		}
	});
	(dots, more)
}

/// The pointer left the dots or the floating card: the card goes
/// [`FLOAT_GRACE_MS`] later, unless it comes back.
fn float_left<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let now = ui.now;
	if let Some(t) = tray_mut(st, id)
		&& t.float_open
	{
		t.float_close = Some(now + FLOAT_GRACE_MS);
		ui.wake_at(now + FLOAT_GRACE_MS);
	}
}

/// The tray's dots, mounted again when they are gone. They live in omp's
/// status row, not in the tray: a row omp replaces (its empty slot and its
/// activity line are different kinds) is freed with them inside unless an
/// exit keeps it around for [`sync`] to lift them out first, which a pane
/// out of sight or a row without a box never has.
fn live_dots<A: HasUi>(cx: &mut Cx<'_, A>, id: &str) -> Option<NodeId> {
	let dots = tray_mut(cx.st, id)?.dom.as_ref()?.dots;
	if cx.ui.contains(dots) {
		return Some(dots);
	}
	let (dots, more) = mount_dots(cx, id);
	let t = tray_mut(cx.st, id)?;
	let d = t.dom.as_mut()?;
	d.dots = dots;
	d.more = more;
	// Its dots went with the old ones, and the card floating over one.
	t.dotted.clear();
	t.float_open = false;
	t.float_close = None;
	sync_dots(cx.ui, t);
	Some(dots)
}

/// The pointer entered (`on`) or left the tray (`which` 0) or the status row
/// (1): a mouse over either is an interaction, which lasts [`REST_MS`]
/// after it left both.
fn hover<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, which: usize, ev: &Event, on: bool) {
	if ev.pointer.kind != PointerType::Mouse {
		return;
	}
	let now = ui.now;
	let Some(t) = tray_mut(st, id) else { return };
	let was = t.hover.iter().any(|&h| h);
	t.hover[which] = on;
	if was && !t.hover.iter().any(|&h| h) {
		t.resume_at = now + REST_MS;
		ui.wake_at(t.resume_at);
		// Cards the user holds fold a moment after the pointer left
		// ([`tick`] keeps them while the keyboard is in them).
		if t.opened {
			t.close_at = Some(now + HOLD_MS);
			ui.wake_at(now + HOLD_MS);
		}
	}
}

/// Card element `card`'s menu, run as the tray node's actions (see the
/// module docs), `now` the press's time. The done card has none: its
/// closer look lists and opens its agents.
fn card_menu(t: &Tray, card: NodeId, now: f64) -> Option<Vec<MenuItem>> {
	let c = t.cards.iter().find(|c| c.el == card)?;
	if c.r#ref == "done" {
		return None;
	}
	let item = |act: String, label: std::borrow::Cow<'_, str>, icon: &str| MenuItem {
		icon: Some(icon.into()),
		..MenuItem::new(act, label)
	};
	// A card from elsewhere: its answers, then the way there.
	if let Some(o) = c.origin {
		let scopes = t
			.away
			.iter()
			.find(|(a, _)| a.origin == o)
			.and_then(|(a, _)| a.approval);
		let mut items = Vec::with_capacity(4);
		if let Some(scopes) = scopes {
			items.push(item(format!("fleet.allow={o}:once"), tr!("tray.allow_once"), "check"));
			if scopes {
				items.push(item(
					format!("fleet.allow={o}:session"),
					tr!("tray.allow_session"),
					"check",
				));
			}
			items.push(MenuItem {
				danger: true,
				..item(format!("fleet.deny={o}"), tr!("tray.deny"), "x")
			});
		}
		let session = t
			.away
			.iter()
			.find(|(a, _)| a.origin == o)
			.map_or("", |(a, _)| a.session.as_str());
		items.push(item(
			format!("fleet.jump={o}"),
			tr!("tray.jump", session = session).into(),
			"open",
		));
		return Some(items);
	}
	let r = &c.r#ref;
	let label = if c.agent {
		tr!("tray.open_chat")
	} else {
		tr!("tray.open")
	};
	let mut items = vec![item(format!("tray.open={r}"), label, "open")];
	let live = matches!(c.status, Status::Running | Status::Queued);
	if live && c.agent {
		items.push(item(format!("agent.steer={r}"), tr!("tray.steer"), "message"));
	}
	if live {
		let label = if c.agent {
			tr!("tray.stop_turn")
		} else {
			tr!("tray.cancel")
		};
		items.push(MenuItem { danger: !c.agent, ..item(format!("tray.stop={r}"), label, "stop") });
	}
	if c.agent && c.status != Status::Stopped {
		let armed = t
			.kill
			.as_ref()
			.is_some_and(|k| k.r#ref == *r && now < k.until);
		let label = if armed {
			tr!("tray.kill_again")
		} else {
			tr!("tray.kill")
		};
		items.push(MenuItem { danger: true, ..item(format!("tray.kill={r}"), label, "x") });
	}
	if matches!(c.status, Status::Done | Status::Failed | Status::Stopped) {
		items.push(item(format!("tray.dismiss={r}"), tr!("tray.dismiss"), "x"));
	}
	Some(items)
}

/// What unfolds card `c`: its thread (`tray.thread`), or for a card from
/// elsewhere its pane.
fn thread(c: &Card) -> Ask {
	match c.origin {
		Some(o) => Ask::Fleet(o, FleetAct::Jump),
		None => Ask::Thread(c.r#ref.clone()),
	}
}

/// A click on one of the tray's own buttons in card element `card`
/// (`target` under it): a card from elsewhere's act, or Kill's second
/// press; `None` for a click elsewhere on the card.
fn button_ask<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	id: &str,
	card: NodeId,
	target: NodeId,
) -> Option<Vec<Ask>> {
	let t = tray_mut(st, id)?;
	let button = ui.closest(target, "button")?;
	if t.kill.as_ref().is_some_and(|k| k.el == button) {
		let r = t.kill.as_ref().map(|k| k.r#ref.clone())?;
		disarm(ui, t);
		return Some(vec![Ask::Act(CardAct { node: None, act: "tray.kill".into(), value: r })]);
	}
	let at: usize = ui.attr(button, "data-act")?.text()?.parse().ok()?;
	let c = t.cards.iter().find(|c| c.el == card)?;
	let act = c.acts.get(at)?;
	fleet_act(&act.act, &act.value).map(|ask| vec![ask])
}

/// The card element `target` is in.
fn card_at<A: 'static>(ui: &Ui<A>, target: NodeId) -> Option<NodeId> {
	ui.inclusive_ancestors(target)
		.find(|&n| ui.has_class(n, "sf-tray-card"))
}

/// A click on card element `card`: selects it and asks for its closer
/// look, or closes the look it shows; without room for the panel, or for a
/// card without a look (closing another's), unfolds it ([`thread`]).
fn click<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, card: NodeId) -> Vec<Ask> {
	let regions = st.regions;
	let Some(t) = tray_mut(st, id) else {
		return Vec::new();
	};
	let Some(i) = t.cards.iter().position(|c| c.el == card) else {
		return Vec::new();
	};
	let c = t.cards[i].clone();
	// A card from elsewhere goes there only by its buttons or ⏎: a click
	// selects it, with the keyboard.
	if c.origin.is_some() {
		t.on_main = false;
		select(ui, t, i, Reveal::Nearest);
		take_focus(ui, t);
		return t
			.open
			.as_ref()
			.map(|_| Ask::Peek(String::new()))
			.into_iter()
			.collect();
	}
	if t.tier != Tier::Full {
		return vec![thread(&c)];
	}
	if t.open.as_deref() == Some(&c.id) {
		return vec![Ask::Peek(String::new())];
	}
	select(ui, t, i, Reveal::Nearest);
	if !c.look {
		let mut asks = Vec::with_capacity(2);
		if t.open.is_some() {
			asks.push(Ask::Peek(String::new()));
		}
		asks.push(thread(&c));
		return asks;
	}
	let panel = t.dom.as_ref().map(|d| d.peek);
	if panel.is_none_or(|p| fits(ui, regions, p)) {
		// The look it opens is the keyboard's: Esc closes it, the arrows
		// move along the row.
		t.on_main = false;
		take_focus(ui, t);
		vec![Ask::Peek(c.r#ref)]
	} else {
		vec![thread(&c)]
	}
}

/// What the keyboard does after one of the row's keys ([`keydown`]).
enum Then {
	/// It stays in the row.
	Stay,
	/// It goes back to the composer ([`hand_back`]): ↓, Tab, a job opened.
	HandBack,
	/// It goes back, and cards the user opened fold ([`fold`]).
	Fold,
	/// The MAIN bar's way back runs ([`back_to_main`]).
	Main,
}

/// The row's keys (see the module docs): the navigation keys are the
/// tray's, never the program's; the rest (text, Backspace, chords) go on
/// unhandled, as from the composer.
fn keydown<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, ev: &mut Event) -> Vec<Ask> {
	let Some(press) = ev.key_press() else {
		return Vec::new();
	};
	let m = press.mods;
	if m.primary || m.secondary || m.alt {
		return Vec::new();
	}
	let regions = st.regions;
	let Some(t) = tray_mut(st, id) else {
		return Vec::new();
	};
	let n = t.cards.len();
	let at = t.sel_index();
	let rows = t.done_rows.len();
	// The MAIN bar is part of the row while it is the way back, and keeps
	// the keyboard once it went back.
	let main = (t.backable() || t.on_main) && t.tier != Tier::Dots;
	let on_main = main && t.on_main;
	let key = press.key;
	let (asks, then) = match key {
		Key::Escape => {
			t.esc_at = Some(ev.time);
			if t.open.is_some() {
				(vec![Ask::Peek(String::new())], Then::Stay)
			} else {
				(Vec::new(), Then::Fold)
			}
		},
		// The done card's list: ↑/↓ walk its finished agents, ⏎ opens the
		// one the keyboard is on.
		Key::Up | Key::Down if rows > 0 && t.tier == Tier::Full => {
			let to = match (key, t.done_at) {
				(Key::Down, Some(i)) => (i + 1).min(rows - 1),
				(Key::Up, Some(i)) => i.saturating_sub(1),
				(Key::Down, None) => 0,
				_ => rows - 1,
			};
			t.done_at = Some(to);
			mark_done(ui, t);
			ui.scroll_into_view(t.done_rows[to].0, ScrollBlock::Nearest);
			(Vec::new(), Then::Stay)
		},
		// Its agents open as cards do: the keyboard stays to switch on.
		Key::Enter if rows > 0 && t.done_at.is_some() => {
			let r = t.done_rows[t.done_at.unwrap_or(0)].1.clone();
			(vec![Ask::Open(r)], Then::Stay)
		},
		Key::Up => (Vec::new(), Then::Stay),
		Key::Down | Key::Tab => (Vec::new(), Then::HandBack),
		// ← past the first card onto the bar stops there; ← again goes back.
		Key::Enter | Key::Left if on_main => (Vec::new(), Then::Main),
		// The dots tier moves along its dots, the card floating over each.
		Key::Left | Key::Right | Key::Home | Key::End if t.tier == Tier::Dots => {
			if let Some(last) = t.dotted.len().checked_sub(1) {
				let pos = at.filter(|&a| a <= last);
				let to = match (key, pos) {
					(Key::Left, Some(p)) => p.saturating_sub(1),
					(Key::Right, Some(p)) => (p + 1).min(last),
					(Key::End, _) => last,
					_ => 0,
				};
				t.sel = Some(t.cards[to].id.clone());
				draw(ui, t);
			}
			(Vec::new(), Then::Stay)
		},
		Key::Left | Key::Right | Key::Home | Key::End if n > 0 => {
			// Slots left to right, the MAIN bar first while it is in the row.
			let first = usize::from(!main);
			let slot = if on_main { 0 } else { at.unwrap_or(0) + 1 };
			let to = match key {
				Key::Left => slot.saturating_sub(1).max(first),
				Key::Right => (slot + 1).min(n),
				Key::Home => first,
				_ => n,
			};
			let look = t.open.clone();
			if to == 0 {
				t.on_main = true;
				draw(ui, t);
				// The bar has no look: an open one closes.
				let asks: Vec<Ask> = look.map(|_| Ask::Peek(String::new())).into_iter().collect();
				(asks, Then::Stay)
			} else {
				t.on_main = false;
				select(ui, t, to - 1, Reveal::Step);
				// The open look follows the selection; onto a card without one,
				// it closes.
				let c = &t.cards[to - 1];
				let asks = match look {
					Some(open) if open != c.id && c.look => vec![Ask::Peek(c.r#ref.clone())],
					Some(open) if open != c.id => vec![Ask::Peek(String::new())],
					_ => Vec::new(),
				};
				(asks, Then::Stay)
			}
		},
		// Space looks closer at a card that has a look the pane can show,
		// and closes it again; it never opens anything.
		Key::Space => {
			let c = at.filter(|_| !on_main).map(|i| t.cards[i].clone());
			let asks = match c {
				Some(c) if t.open.as_deref() == Some(&c.id) => vec![Ask::Peek(String::new())],
				Some(c)
					if c.look
						&& t.tier == Tier::Full
						&& t.dom.as_ref().is_none_or(|d| fits(ui, regions, d.peek)) =>
				{
					vec![Ask::Peek(c.r#ref)]
				},
				_ => Vec::new(),
			};
			(asks, Then::Stay)
		},
		// The done card has no agent to open: ⏎ looks closer, as a click,
		// the keyboard staying for its rows.
		Key::Enter if n > 0 && !on_main && t.cards[at.unwrap_or(0)].r#ref == "done" => {
			(vec![Ask::Peek(String::from("done"))], Then::Stay)
		},
		// The item unfolds in the conversation (a card from elsewhere: its
		// pane), which takes the keyboard.
		Key::Enter if n > 0 && !on_main => (vec![thread(&t.cards[at.unwrap_or(0)])], Then::HandBack),
		// T: the Tape.
		Key::Char('t') if !m.shift => (vec![Ask::Tape], Then::Stay),
		// A and D: a card from elsewhere's allow and deny, while its pane asks;
		// R: the selected card's retry. Where none applies the letter is
		// typed, as from the composer.
		Key::Char(letter @ ('a' | 'd' | 'r')) if !m.shift && n > 0 && !on_main => {
			let c = &t.cards[at.unwrap_or(0)];
			let has = |act: &str| c.acts.iter().any(|a| a.act == act);
			let ask = match (letter, c.origin) {
				('a', Some(o)) if has("fleet.allow") => {
					Some(Ask::Fleet(o, FleetAct::Allow { session: false }))
				},
				('d', Some(o)) if has("fleet.deny") => Some(Ask::Fleet(o, FleetAct::Deny)),
				('r', None) => c.act("tray.retry").cloned().map(Ask::Act),
				_ => None,
			};
			let Some(ask) = ask else {
				return Vec::new();
			};
			(vec![ask], Then::Stay)
		},
		_ => return Vec::new(),
	};
	ev.prevent();
	ev.stop();
	match then {
		Then::Stay => {},
		Then::HandBack => hand_back(st, ui, id),
		Then::Fold => {
			hand_back(st, ui, id);
			fold(st, ui, id);
		},
		Then::Main => {
			back_to_main(st, ui, id, ev);
		},
	}
	asks
}

/// The keyboard leaves the row for the composer (Esc, ↓, Tab, an item
/// opened): back where it was before the row took it, else the host
/// focuses the composer. Cards the user opened then fold as the holds say
/// ([`tick`]), or at once ([`fold`]).
fn hand_back<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some(t) = tray_mut(st, id) else { return };
	t.on_main = false;
	give_back(ui, t);
	if t.focused(ui) {
		ui.blur();
		st.out.push(Output::Compose);
	}
}

/// Cards the user opened fold at once (Esc), unless under the pointer.
fn fold<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some(t) = tray_mut(st, id) else { return };
	if t.opened && !t.hover.iter().any(|&h| h) {
		t.opened = false;
		t.close_at = None;
		if apply(ui, t) {
			st.refit.push(id.to_owned());
		}
	}
}

/// A click unfolding an item (`asks` has a `tray.thread`, or a jump
/// elsewhere), as ⏎ does: the thread omp reveals, or the pane jumped to,
/// takes the keyboard, which leaves the row.
fn threading<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, asks: &[Ask]) {
	let unfolds = asks
		.iter()
		.any(|a| matches!(a, Ask::Thread(_) | Ask::Fleet(_, FleetAct::Jump)));
	if unfolds && tray_mut(st, id).is_some_and(|t| t.focused(ui)) {
		hand_back(st, ui, id);
	}
}

/// Sends `asks` on tray `id` for a listening program, and the acts of the
/// cards from elsewhere to the host.
fn send(st: &mut State, id: &str, asks: Vec<Ask>) {
	for ask in asks {
		let ev = match ask {
			Ask::Fleet(origin, act) => {
				st.out.push(Output::Fleet { origin, act });
				continue;
			},
			_ if !st.host.listens => continue,
			// A button of omp's: its own click, on its node.
			Ask::Act(CardAct { node: Some(node), act, value }) => {
				crate::view::queue_act(
					st,
					&node,
					None,
					&format!("{act}={value}"),
					stencil_ui::Modifiers::default(),
				);
				continue;
			},
			Ask::Act(CardAct { node: None, act, value }) => {
				json!({"ev": "action", "id": id, "act": act, "value": value})
			},
			Ask::Peek(r) => json!({"ev": "action", "id": id, "act": "tray.peek", "value": r}),
			Ask::Open(r) => json!({"ev": "action", "id": id, "act": "tray.open", "value": r}),
			Ask::Thread(r) => json!({"ev": "action", "id": id, "act": "tray.thread", "value": r}),
			Ask::Tape => json!({"ev": "action", "id": id, "act": "fleet.tape", "value": "on"}),
		};
		st.event(ev);
	}
}

/// How [`select`] brings the card into view.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reveal {
	/// By the least movement, gliding.
	Nearest,
	/// By the least movement, at once: the keyboard's moves, which a glide
	/// would leave trailing under a held or fast-tapped arrow.
	Step,
	/// Centred in its page ([`centred`]), gliding.
	Center,
}

/// Selects card `i` and brings it into view.
fn select<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, i: usize, reveal: Reveal) {
	let Some(c) = t.cards.get(i) else { return };
	t.sel = Some(c.id.clone());
	draw(ui, t);
	let Some(strip) = t.dom.as_ref().map(|d| d.strip) else {
		return;
	};
	if !t.over || t.cw <= 0.0 {
		return;
	}
	let s = ui.node(strip).scroll[0];
	let w = ui.box_size(strip).w;
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	let to = match reveal {
		Reveal::Nearest | Reveal::Step => {
			let (l, r) = (i as f32 * t.cw, (i + 1) as f32 * t.cw);
			if l < s + 1.0 {
				l
			} else if r > s + w - 1.0 {
				r - w
			} else {
				return;
			}
		},
		Reveal::Center => centred(t, i) as f32 * t.cw,
	};
	if reveal == Reveal::Step {
		ui.scroll_to(strip, to, 0.0, ScrollBehavior::Instant);
	} else {
		scroll(ui, strip, to);
	}
}

/// The first card of the page centred on card `i`, as far as the row's
/// ends let it.
fn centred(t: &Tray, i: usize) -> usize {
	i.saturating_sub((t.per.max(1) - 1) / 2)
		.min(t.cards.len().saturating_sub(t.per))
}

/// Glides the row to `left` (window px).
fn scroll<A: 'static>(ui: &mut Ui<A>, strip: NodeId, left: f32) {
	ui.scroll_to(strip, left, 0.0, ScrollBehavior::Smooth);
}

/// Pages the row by `k` cards in `dir`.
fn page<A: 'static>(ui: &mut Ui<A>, t: &Tray, dir: i32) {
	let Some(strip) = t.dom.as_ref().map(|d| d.strip) else {
		return;
	};
	if t.cw <= 0.0 {
		return;
	}
	let first = first_shown(ui, t);
	let last = t.cards.len().saturating_sub(t.per);
	let to = if dir < 0 {
		first.saturating_sub(t.per)
	} else {
		(first + t.per).min(last)
	};
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	let left = to as f32 * t.cw;
	scroll(ui, strip, left);
}

/// The card at the row's left edge.
fn first_shown<A: 'static>(ui: &Ui<A>, t: &Tray) -> usize {
	let Some(strip) = t.dom.as_ref().map(|d| d.strip) else {
		return 0;
	};
	if t.cw <= 0.0 {
		return 0;
	}
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a card index")]
	let first = (ui.node(strip).scroll[0] / t.cw).round().max(0.0) as usize;
	first
}

/// A wheel over the cards: a vertical one moves the row sideways, a card a
/// [`WHEEL_STEP`]; a sideways one scrolls it natively.
fn wheel<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, ev: &mut Event) {
	let d = ev.delta;
	if t.tier == Tier::Row {
		roll(ui, t, ev, if d.x.abs() > d.y.abs() { d.x } else { d.y });
		return;
	}
	if !t.over || d.x.abs() > d.y.abs() || t.cw <= 0.0 {
		return;
	}
	ev.prevent();
	ev.stop();
	let now = ui.now;
	if now - t.wheel.2 > WHEEL_RUN_MS {
		t.wheel = (0.0, None, now);
	}
	t.wheel.2 = now;
	t.wheel.0 += if ev.precise { d.y } else { d.y * 33.0 };
	#[expect(clippy::cast_possible_truncation, reason = "whole steps")]
	let steps = (t.wheel.0 / WHEEL_STEP).trunc() as i64;
	if steps == 0 {
		return;
	}
	#[expect(clippy::cast_precision_loss, reason = "whole steps")]
	{
		t.wheel.0 -= steps as f32 * WHEEL_STEP;
	}
	let from = t.wheel.1.unwrap_or_else(|| first_shown(ui, t));
	let last = t.cards.len().saturating_sub(t.per);
	let to = from
		.saturating_add_signed(isize::try_from(steps).unwrap_or(0))
		.min(last);
	t.wheel.1 = Some(to);
	if let Some(strip) = t.dom.as_ref().map(|d| d.strip) {
		#[expect(clippy::cast_precision_loss, reason = "card counts")]
		let left = to as f32 * t.cw;
		scroll(ui, strip, left);
	}
}

/// A wheel over the row tier's line: it rolls through the cards, one per
/// [`WHEEL_STEP`] px.
fn roll<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, ev: &mut Event, d: f32) {
	if t.cards.is_empty() {
		return;
	}
	ev.prevent();
	ev.stop();
	let now = ui.now;
	if now - t.wheel.2 > WHEEL_RUN_MS {
		t.wheel = (0.0, None, now);
	}
	t.wheel.2 = now;
	t.wheel.0 += if ev.precise { d } else { d * 33.0 };
	#[expect(clippy::cast_possible_truncation, reason = "whole steps")]
	let steps = (t.wheel.0 / WHEEL_STEP).trunc() as i64;
	if steps == 0 {
		return;
	}
	#[expect(clippy::cast_precision_loss, reason = "whole steps")]
	{
		t.wheel.0 -= steps as f32 * WHEEL_STEP;
	}
	let at = t.sel_index().unwrap_or(0);
	let to = at
		.saturating_add_signed(isize::try_from(steps).unwrap_or(0))
		.min(t.cards.len() - 1);
	t.sel = Some(t.cards[to].id.clone());
	draw(ui, t);
}

/// The card of the dot `target` is in.
fn dot_at<A: 'static>(ui: &Ui<A>, t: &Tray, target: NodeId) -> Option<usize> {
	ui.inclusive_ancestors(target)
		.find_map(|n| t.dotted.iter().position(|&el| el == n))
}

/// Where window x `x` falls on the scrubber, in cards (`0..n`).
fn scrub_at<A: 'static>(ui: &Ui<A>, t: &Tray, x: f32) -> Option<f32> {
	let segs = t.dom.as_ref()?.segs;
	let r = ui.rect_now(segs);
	if r.w <= 0.0 || t.cards.is_empty() {
		return None;
	}
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	Some(((x - r.x) / r.w).clamp(0.0, 0.99999) * t.cards.len() as f32)
}

/// The card under scrubber x `x`.
fn scrub_index<A: 'static>(ui: &Ui<A>, t: &Tray, x: f32) -> Option<usize> {
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a card index")]
	scrub_at(ui, t, x).map(|p| p as usize)
}

/// Scrolls the row live to the scrubber's x `x`, centring what is there.
fn drag_to<A: 'static>(ui: &mut Ui<A>, t: &Tray, x: f32) {
	let (Some(p), Some(strip)) = (scrub_at(ui, t, x), t.dom.as_ref().map(|d| d.strip)) else {
		return;
	};
	let w = ui.box_size(strip).w;
	let max = ui.max_scroll(strip)[0];
	ui.scroll_to(strip, (p * t.cw - w / 2.0).clamp(0.0, max), 0.0, ScrollBehavior::Instant);
}

/// Names the card under scrubber x `x` in the label over it.
fn show_tip<A: 'static>(ui: &mut Ui<A>, t: &Tray, x: f32) {
	let Some(i) = scrub_index(ui, t, x) else {
		return;
	};
	let (Some(d), Some(c)) = (t.dom.as_ref(), t.cards.get(i)) else {
		return;
	};
	mark_status(ui, d.dot, c);
	fleet::shape(ui, d.dot, c.status);
	ui.set_text(d.name, &c.name);
	ui.set_text(d.word, &c.status.word());
	ui.set_text(d.index, &format!("{}/{}", i + 1, t.cards.len()));
	ui.add_class(d.tip, "on");
	for (k, &seg) in t.segs.iter().enumerate() {
		ui.toggle_class(seg, "hov", k == i);
	}
	let (Some(&seg), box_) = (t.segs.get(i), ui.rect_now(d.cards)) else {
		return;
	};
	let s = ui.rect_now(seg);
	let w = ui.box_size(d.tip).w;
	let left = (s.center().x - box_.x - w / 2.0).clamp(6.0, (box_.w - w - 6.0).max(6.0));
	let zoom = ui.zoom_of(d.tip);
	ui.style(d.tip)
		.var("--sf-tray-tip-x", Length::Px(zoom.local(left)));
}

/// Hides the scrubber's label.
fn hide_tip<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	ui.remove_class(d.tip, "on");
	for &seg in &t.segs {
		ui.remove_class(seg, "hov");
	}
}

/// One scrubber segment per card, in display order, in its state.
fn sync_segs<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some(segs) = t.dom.as_ref().map(|d| d.segs) else {
		return;
	};
	while t.segs.len() > t.cards.len() {
		if let Some(s) = t.segs.pop() {
			ui.remove(s);
		}
	}
	while t.segs.len() < t.cards.len() {
		let s = ui.create(Tag::I);
		// Its state's shape over it (CSS shows those that ask for the user).
		fleet::glyph(ui, s, Status::Running);
		ui.append(segs, s);
		t.segs.push(s);
	}
	for (seg, c) in t.segs.iter().zip(&t.cards) {
		mark_status(ui, *seg, c);
		if let Some(&g) = ui.children(*seg).first() {
			fleet::shape(ui, g, c.status);
		}
	}
}

/// Gives `el` (the card, its segment, dot or closer look) card `c`'s state:
/// `data-status`, and `data-waiting` while it only waits.
fn mark_status<A: 'static>(ui: &mut Ui<A>, el: NodeId, c: &Card) {
	ui.set_attr(el, "data-status", c.status.name());
	if c.waiting {
		ui.set_attr(el, "data-waiting", "");
	} else {
		ui.remove_attr(el, "data-waiting");
	}
}

/// Draws the selection, the panel and the row's state (see the module
/// docs).
fn draw<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	let on_main = t.on_main;
	let sel = t.sel_index().filter(|_| !on_main);
	let viewed = t.viewed_card();
	main_bar(ui, t, d.main, on_main);
	for (i, c) in t.cards.iter().enumerate() {
		ui.set_attr(c.el, "aria-selected", if Some(i) == sel { "true" } else { "false" });
		ui.toggle_class(c.el, "line", Some(i) == t.sel_index());
		ui.toggle_class(c.el, "viewed", Some(i) == viewed);
	}
	match sel {
		Some(i) => ui.set_attr(d.strip, "aria-activedescendant", card_dom_id(&t.cards[i].id)),
		None if on_main => {
			let main = ui
				.attr(d.main, "id")
				.and_then(|v| v.text())
				.map(|v| v.into_owned());
			if let Some(main) = main {
				ui.set_attr(d.strip, "aria-activedescendant", main);
			}
		},
		None => ui.remove_attr(d.strip, "aria-activedescendant"),
	}
	ui.toggle_class(d.root, "peek", t.open.is_some());
	ui.toggle_class(d.root, "over", t.over);
	ui.toggle_class(d.root, "free", t.drag);
	ui.toggle_class(d.root, "empty", t.cards.is_empty());
	for (i, &seg) in t.segs.iter().enumerate() {
		ui.toggle_class(seg, "sel", Some(i) == sel);
		ui.toggle_class(seg, "viewed", Some(i) == viewed);
	}
	seat(ui, t, sel);
	window(ui, t);
}

/// The MAIN bar `main` (see the module docs): the way back while the user
/// views a subagent (`.live`, titled; `.sel` while the keyboard is on it,
/// `on_main`), else where they are (`aria-current`, disabled).
fn main_bar<A: 'static>(ui: &mut Ui<A>, t: &Tray, main: NodeId, on_main: bool) {
	let back = t.backable();
	ui.toggle_class(main, "live", back);
	ui.toggle_class(main, "sel", on_main);
	if back {
		ui.set_attr(main, "title", tr!("tray.back_to_main_esc"));
		ui.remove_attr(main, "aria-disabled");
		ui.remove_attr(main, "aria-current");
	} else {
		ui.remove_attr(main, "title");
		ui.set_attr(main, "aria-disabled", "true");
		ui.set_attr(main, "aria-current", "true");
	}
}

/// Goes back to the main session from the subagent the user views, as the
/// viewing header's exit does: its own click action, run on it (`ev` the
/// press). Nothing on the main session. The keyboard stays in the row (a
/// click brings it there), on the MAIN bar, to switch on from there.
fn back_to_main<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, ev: &Event) -> bool {
	let Some(t) = tray_mut(st, id) else {
		return false;
	};
	let Some((node, act)) = t.exit.clone().filter(|_| t.backable()) else {
		return false;
	};
	t.on_main = true;
	take_focus(ui, t);
	draw(ui, t);
	crate::view::run_action(st, ui, &node, &act, ev);
	true
}

/// The dots tier's floating card: while the pointer rests on a dot, or the
/// row holds the keyboard, the selected card sits in it over its dot (the
/// dot ringed); else every card is back in the strip.
fn seat<A: 'static>(ui: &mut Ui<A>, t: &Tray, sel: Option<usize>) {
	let Some(d) = t.dom.as_ref() else { return };
	let open = t.tier == Tier::Dots && (t.float_open || t.focused(ui));
	let dot = sel.and_then(|i| t.dotted.get(i).copied());
	let open = open && dot.is_some();
	ui.toggle_class(d.root, "float-open", open);
	for &el in &t.dotted {
		ui.toggle_class(el, "on", open && Some(el) == dot);
	}
	let seated: Vec<NodeId> = ui
		.children(d.float)
		.iter()
		.copied()
		.filter(|&c| ui.has_class(c, "sf-tray-card"))
		.collect();
	match sel.zip(dot).filter(|_| open) {
		Some((i, dot)) => {
			let el = t.cards[i].el;
			if seated != [el] {
				for c in seated {
					ui.lift(c);
				}
				ui.lift(el);
				let hint = ui.children(d.float).first().copied();
				ui.insert_before(d.float, el, hint);
				let els: Vec<NodeId> = t.cards.iter().map(|c| c.el).filter(|&e| e != el).collect();
				place(ui, d.strip, &els);
			}
			// Over its dot, inside the pane: the card's bottom 8px over the
			// dot's top, centred on it as far as the tray's width lets it.
			let (root, at) = (ui.rect(d.root), ui.rect(dot));
			let w = ui.box_size(d.float).w;
			let left = (at.center().x - root.x - w / 2.0).clamp(0.0, (root.w - w).max(0.0));
			let bottom = root.bottom() - at.y + 8.0;
			let zoom = ui.zoom_of(d.float);
			ui.style(d.float)
				.var("--sf-tray-float-x", Length::Px(zoom.local(left)))
				.var("--sf-tray-float-b", Length::Px(zoom.local(bottom)));
		},
		None if !seated.is_empty() => {
			let els: Vec<NodeId> = t.cards.iter().map(|c| c.el).collect();
			place(ui, d.strip, &els);
		},
		None => {},
	}
}

/// The dots tier's dots: one per card, in the cards' order (the program's,
/// as the cards and the scrubber show them), so dot `i` is card `i`'s. At
/// most [`MAX_DOTS`], then `+N` naming how many more. Nothing at all without
/// cards, or in another tier.
fn sync_dots<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some((root, dots, more)) = t.dom.as_ref().map(|d| (d.root, d.dots, d.more)) else {
		return;
	};
	let shown = t.tier == Tier::Dots && !t.phone && !ui.has_class(root, "sf-hidden");
	let total = if shown { t.cards.len() } else { 0 };
	let wanted = MAX_DOTS.min(total);
	while t.dotted.len() > wanted {
		if let Some(el) = t.dotted.pop() {
			ui.remove(el);
		}
	}
	while t.dotted.len() < wanted {
		let el = ui.create(Tag::I);
		ui.add_class(el, "sf-tray-pip");
		fleet::glyph(ui, el, Status::Running);
		#[expect(clippy::cast_precision_loss, reason = "a dot index")]
		ui.style(el).var("--i", t.dotted.len() as f32);
		ui.insert_before(dots, el, Some(more));
		t.dotted.push(el);
	}
	for (&el, c) in t.dotted.iter().zip(&t.cards) {
		mark_status(ui, el, c);
		if let Some(&g) = ui.children(el).first() {
			fleet::shape(ui, g, c.status);
		}
		ui.set_attr(el, "role", "button");
		let state = if c.waiting {
			"waiting"
		} else {
			c.status.name()
		};
		ui.set_attr(el, "aria-label", tr!("tray.card_status", name = &c.name, status = state));
		// Its hover opens the floating card, which names it: an empty
		// `title` keeps the label from doubling as a second tooltip.
		ui.set_attr(el, "title", "");
	}
	t.hidden = total - wanted;
	ui.toggle_class(more, "sf-hidden", t.hidden == 0);
	ui.set_text(more, &format!("+{}", t.hidden));
	ui.set_attr(more, "title", tr!("tray.more_cards", count = t.hidden));
	ui.set_attr(more, "aria-label", tr!("tray.show_more_cards", count = t.hidden));
	ui.toggle_class(dots, "sf-hidden", total == 0);
}

/// Follows the row's scroll: the fades and chevrons on the sides that have
/// more, the scrubber's window.
fn window<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	let s = ui.node(d.strip).scroll[0];
	let max = ui.max_scroll(d.strip)[0];
	ui.toggle_class(d.root, "more-l", t.over && s > 1.0);
	ui.toggle_class(d.root, "more-r", t.over && s < max - 1.0);
	let n = t.cards.len();
	if n == 0 || t.cw <= 0.0 {
		return;
	}
	let w = ui.box_size(d.strip).w;
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	let nf = n as f32;
	let a = s / t.cw;
	let b = (s + w) / t.cw;
	ui.style(d.win)
		.var("--sf-tray-win-l", Length::Percent(a / nf * 100.0))
		.var("--sf-tray-win-w", Length::Percent((b.min(nf) - a) / nf * 100.0));
	for (i, &seg) in t.segs.iter().enumerate() {
		#[expect(clippy::cast_precision_loss, reason = "card counts")]
		let i = i as f32;
		ui.toggle_class(seg, "out", i + 1.0 <= a + 0.05 || i >= b - 0.05);
	}
}

/// The keyboard comes into the row (←←, omp's `focus` bump, the dots'
/// `+N`): on the viewed agent's card, else the first, in every tier (the
/// dots tier's first dot when that card has none). A row that has the
/// keyboard already keeps its place.
fn enter<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	if !t.focused(ui) {
		t.on_main = false;
		t.sel = t.rest_card();
	}
	take_focus(ui, t);
	draw(ui, t);
}

/// Moves keyboard focus into the row on the selection, remembering where
/// it was.
fn take_focus<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	let (root, strip) = (d.root, d.strip);
	let was = ui.focused();
	if was.is_none_or(|f| !ui.inclusive_ancestors(f).any(|a| a == root)) {
		t.restore = was;
	}
	if ui.focused() != Some(strip) {
		ui.focus(strip);
	}
	// In the dots tier the keyboard starts on the first dot.
	if t.tier == Tier::Dots
		&& !t.dotted.is_empty()
		&& t.sel_index().is_none_or(|i| i >= t.dotted.len())
	{
		t.sel = Some(t.cards[0].id.clone());
	}
	if let Some(i) = t.sel_index() {
		select(ui, t, i, Reveal::Nearest);
	}
}

/// Gives focus back where it was before the row took it, if it is still
/// there.
fn give_back<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	if let Some(back) = t.restore.take()
		&& ui.contains(back)
		&& ui.is_attached(back)
	{
		ui.focus(back);
	}
}

/// Fits the row to its width (see the module docs): cards a page, the
/// cards' width and the overflow, the tier the pane has room for, and how
/// much the cards' first lines give up for their names ([`clocks`]).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	size(cx, m);
	clocks(cx, m);
}

/// [`fit`]'s measures: cards a page, their width, the overflow, the tier and
/// the [`Squeeze`] their width asks for.
fn size<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	let regions = cx.st.regions;
	let editor = crate::view::composer(cx);
	let ui = &mut *cx.ui;
	let Some(t) = m.state.as_mut().and_then(|s| s.downcast_mut::<Tray>()) else {
		return;
	};
	let Some((root, strip)) = t.dom.as_ref().map(|d| (d.root, d.strip)) else {
		return;
	};
	let floor = editor.and_then(|el| {
		ui.inclusive_ancestors(el)
			.find(|&a| ui.parent(a) == Some(regions[1]))
	});
	t.room = if t.phone {
		Tier::Full
	} else {
		tier(ui, regions, root, floor)
	};
	apply(ui, t);
	ride(ui, t, regions[1], editor);
	let zoom = ui.zoom_of(strip).at_least(0.01);
	let w = ui.box_size(strip).w;
	let local = zoom.local(w);
	let n = t.cards.len();
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "cards a page")]
	let per = if local < NARROW {
		1
	} else {
		((local / MIN_CARD).floor() as usize).max(1)
	};
	let over = n > per;
	#[expect(clippy::cast_precision_loss, reason = "card counts")]
	let cw = if over {
		w / per as f32
	} else if n <= 1 {
		w.min(LONE * zoom.factor())
	} else {
		w / n as f32
	};
	// The status row gives way by the tray's width: the todo's label under
	// 640px.
	if let Some(head) = t.head.filter(|&h| ui.contains(h)) {
		let width = zoom.local(ui.box_size(head).w);
		ui.toggle_class(head, "sf-tray-n640", width < 640.0);
	}
	// Decided once for the row by the cards' width, so neighbours read alike
	// whatever their names; the one-line tier and the floating card have room.
	let squeeze = if t.tier == Tier::Full {
		Squeeze::of(zoom.local(cw))
	} else {
		Squeeze::Roomy
	};
	t.squeeze = squeeze;
	if (t.per, t.over, t.cw) == (per, over, cw) {
		return;
	}
	t.per = per;
	t.over = over;
	t.cw = cw;
	ui.style(strip)
		.var("--sf-tray-cw", Length::Px(zoom.local(cw)));
	draw(ui, t);
}

/// The cards' clocks in the form the row's [`Squeeze`] allows: one unit
/// ([`Format::Brief`]) on every card's `omp.tray.time` while squeezed, as
/// omp sent them otherwise.
fn clocks<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	let doc = cx.doc();
	let Some(t) = m.state.as_mut().and_then(|s| s.downcast_mut::<Tray>()) else {
		return;
	};
	let brief = t.squeeze != Squeeze::Roomy;
	if !brief && t.briefed.is_empty() {
		return;
	}
	let times = t
		.cards
		.iter()
		.filter(|_| brief)
		.filter_map(|c| doc.get(&c.id))
		.filter_map(|card| find_role(doc, card, "omp.tray.time"))
		.map(Node::id);
	if times.clone().eq(t.briefed.iter().map(String::as_str)) {
		return;
	}
	let want: Vec<String> = times.map(str::to_owned).collect();
	for id in &t.briefed {
		if !want.contains(id) {
			reformat(cx, id, None);
		}
	}
	for id in &want {
		reformat(cx, id, Some(Format::Brief));
	}
	t.briefed = want;
}

/// The composer's context line rides the tray while it shows: it lies along
/// the tray's top edge, inside its corners, its labels in the clear band
/// above (`.under`), instead of the composer's top edge, which the tray
/// covers. In the dots tier there is no tray to top: it stays on the
/// composer, but while the cards still fold it keeps to their top, or its
/// labels would lie over them. The meter stays omp's node in the composer;
/// the dock carries `.sf-tray-ctx` and where to draw it, from the
/// composer's box: `--sf-tray-lift` (up to the tray's top), `--sf-tray-ctx-l`
/// and `--sf-tray-ctx-r` (the insets).
/// Read on every fit, so the line follows the tray's height as it animates
/// (a tier change, the closer look).
fn ride<A: 'static>(ui: &mut Ui<A>, t: &Tray, dock: NodeId, editor: Option<NodeId>) {
	let Some(d) = t.dom.as_ref() else { return };
	let folding = t.tier == Tier::Dots && ui.rect_now(d.root).h > 0.5;
	let shows = !t.phone
		&& (t.tier != Tier::Dots || folding)
		&& !t.cards.is_empty()
		&& !ui.has_class(d.root, "sf-hidden")
		&& ui.node(d.root).layout().has_box;
	let top = d.root;
	let Some(editor) = editor.filter(|_| shows) else {
		unride(ui, dock);
		return;
	};
	// The meter is placed against its containing block: the composer's
	// card in the Reader, the column around it where a skin leaves the card
	// static (Spine).
	let meter = ui.children(editor).iter().copied().find(|&c| {
		ui.attr(c, "data-role")
			.and_then(|v| v.text())
			.is_some_and(|r| r == "omp.composer.context")
	});
	let Some(meter) = meter else {
		unride(ui, dock);
		return;
	};
	let block = ui
		.ancestors(meter)
		.find(|&a| {
			!ui.node(a)
				.style()
				.computed
				.is(Property::Position, Keyword::Static)
		})
		.unwrap_or(editor);
	let (e, h) = (ui.rect_now(block), ui.rect_now(top));
	let zoom = ui.zoom_of(editor).at_least(0.01);
	let lift = zoom.local(e.y - h.y);
	let left = zoom.local(h.x - e.x) + CTX_INSET;
	let right = zoom.local(e.x + e.w - (h.x + h.w)) + CTX_INSET;
	ui.add_class(dock, "sf-tray-ctx");
	ui.style(dock)
		.var("--sf-tray-lift", Length::Px(lift))
		.var("--sf-tray-ctx-l", Length::Px(left))
		.var("--sf-tray-ctx-r", Length::Px(right));
}

/// Takes what a tray that is gone left in the dock: the dock order its
/// tray and composer took, its dots in the status row. Whether any was
/// there.
fn unhook<A: 'static>(ui: &mut Ui<A>, dock: NodeId) -> bool {
	let mut changed = if ui.has_class(dock, "sf-tray-viewed") {
		ui.remove_class(dock, "sf-tray-viewed");
		true
	} else {
		false
	};
	for k in ui.children(dock).to_vec() {
		if ui.has_class(k, "sf-tray-low") {
			ui.remove_class(k, "sf-tray-low");
			changed = true;
		}
		for c in ui.children(k).to_vec() {
			if ui.has_class(c, "sf-tray-dots") {
				ui.remove(c);
				changed = true;
			}
		}
		if ui.has_class(k, "sf-tray-dotted") {
			ui.remove_class(k, "sf-tray-dotted");
			changed = true;
		}
	}
	changed
}

/// Puts the context line back on the composer's edge ([`ride`]); whether it
/// was riding the tray.
fn unride<A: 'static>(ui: &mut Ui<A>, dock: NodeId) -> bool {
	if !ui.has_class(dock, "sf-tray-ctx") {
		return false;
	}
	ui.remove_class(dock, "sf-tray-ctx");
	ui.style(dock)
		.clear_var("--sf-tray-lift")
		.clear_var("--sf-tray-ctx-l")
		.clear_var("--sf-tray-ctx-r");
	true
}

/// The tier the pane has room for (see [`Tier`]): the pane is what the
/// layer covers; the composer's dock child (`floor`) and what follows it
/// take it from the composer's top to the pane's bottom, and what omp docks
/// between the tray and the composer (its queue), which shows above the
/// tray's header ([`sync`]), takes its own height and the dock's gap too.
fn tier<A: 'static>(
	ui: &mut Ui<A>,
	regions: [NodeId; 3],
	root: NodeId,
	floor: Option<NodeId>,
) -> Tier {
	let pane = ui.box_size(regions[2]).h;
	let (Some(parent), Some(after), true) = (ui.parent(root), floor, pane > 0.0) else {
		return Tier::Full;
	};
	let kids = ui.children(parent).to_vec();
	let between: f32 = kids
		.iter()
		.skip_while(|&&k| k != root)
		.skip(1)
		.take_while(|&&k| k != after)
		.map(|&k| ui.rect_now(k).h)
		.filter(|&h| h > 0.0)
		.map(|h| h + DOCK_GAP)
		.sum();
	// What follows the tray takes the dock from the composer's top to its
	// bottom, whatever the tray's own tier. A host that pins the dock over
	// the pane's bottom (an absolutely positioned parent, as termview's)
	// keeps the pane's padding under it, and the same at the top (the layer
	// covers the pane, padding included); a dock in the flow has none. A
	// dock seated higher (the composer's slot in an empty chat) is not at
	// the padding.
	let l = ui.rect_now(regions[2]);
	let d = ui.rect_now(regions[1]);
	let pinned = ui.parent(regions[1]).is_some_and(|host| {
		ui.node(host)
			.style()
			.computed
			.is(Property::Position, Keyword::Absolute)
	});
	let under = l.y + l.h - (d.y + d.h);
	let inset = if pinned && (0.0..=d.h).contains(&under) {
		under
	} else {
		0.0
	};
	let rest = d.y + d.h - ui.rect_now(after).y + 2.0 * inset + between;
	let zoom = ui.zoom_of(root).at_least(0.01);
	Tier::of(zoom.local(pane - rest) - TRANSCRIPT)
}

/// The cards come in for the user (←←, the dots' `+N` or a dot) and take
/// the keyboard, item `sel` selected (else where the selection rests);
/// without room for cards the keyboard goes to the dots.
fn open_cards<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, sel: Option<usize>) -> bool {
	if !t.phone && !t.wants && !t.opened {
		t.opened = true;
		t.close_at = None;
	}
	let changed = apply(ui, t);
	match sel.filter(|&i| i < t.cards.len()) {
		Some(i) => {
			t.on_main = false;
			t.sel = Some(t.cards[i].id.clone());
			take_focus(ui, t);
		},
		None => enter(ui, t),
	}
	draw(ui, t);
	changed
}

/// Shows the tier the room and the main agent ask for ([`Tray::shown_tier`])
/// and marks the viewed agent's card ([`mark`]). True when the tier changed.
fn apply<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) -> bool {
	let tier = t.shown_tier();
	let changed = tier != t.tier;
	if changed {
		set_tier(ui, t, tier);
	}
	mark(ui, t);
	changed
}

/// The status row before the tray carries the dots tier's dots
/// (`.sf-tray-dotted`); it is never part of the tray. [`sync`] sets it on
/// every pass; this keeps it with a tier the clock changes.
fn style_head<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let (Some(d), Some(head)) = (t.dom.as_ref(), t.head.filter(|&h| ui.contains(h))) else {
		return;
	};
	let joined = ui.parent(d.root).is_some_and(|p| {
		let kids = ui.children(p);
		kids
			.iter()
			.position(|&k| k == d.root)
			.and_then(|i| i.checked_sub(1))
			.is_some_and(|i| kids[i] == head)
	});
	let ours = joined && !t.phone && !t.cards.is_empty() && !ui.has_class(d.root, "sf-hidden");
	ui.toggle_class(head, "sf-tray-dotted", ours && t.tier == Tier::Dots);
}

/// Moves the tray to tier `tier`: the header joins it but in the dots tier,
/// which draws its dots in the header instead; the floating card ends.
fn set_tier<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, tier: Tier) {
	let now = ui.now;
	t.tier = tier;
	t.float_open = false;
	t.float_close = None;
	t.rested = false;
	if let Some(root) = t.dom.as_ref().map(|d| d.root) {
		for each in [Tier::Full, Tier::Row, Tier::Dots] {
			ui.toggle_class(root, each.class(), each == tier);
		}
	}
	style_head(ui, t);
	sync_dots(ui, t);
	draw(ui, t);
	ui.wake_at(now);
}

/// After the regions drew: joins the status row before a showing tray to
/// it as its header.
///
/// Hooks the header's hover too, and marks a tray that something other
/// than the composer follows. True when the DOM changed.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let doc = cx.doc();
	let tray = doc
		.get("dock")
		.and_then(|dock| doc.children(dock).find(|n| is_tray(n)));
	let Some(tray) = tray else {
		cx.st.chrome.tray = None;
		let dock = cx.st.regions[1];
		return unride(cx.ui, dock) | unhook(cx.ui, dock);
	};
	let id = tray.id().to_owned();
	let floor = crate::view::composer(cx).and_then(|el| {
		let dock = cx.st.regions[1];
		cx.ui
			.inclusive_ancestors(el)
			.find(|&a| cx.ui.parent(a) == Some(dock))
	});
	let Some(el) = cx.st.nodes.get(&id).map(|m| m.el) else {
		return false;
	};
	cx.st.chrome.tray = Some(id.clone());
	// What needs the user elsewhere: cards at the head of the row.
	let fleet = cx.env.fleet;
	let mut changed = false;
	if sync_away(cx, &id, fleet)
		&& let Some(t) = tray_mut(cx.st, &id)
		&& let Some(strip) = t.dom.as_ref().map(|d| d.strip)
	{
		changed = true;
		merge(cx.ui, t);
		arrange(cx.ui, t, strip);
		let now = cx.ui.now;
		if t.sel_index().is_none() || !t.interacting(cx.ui, now) {
			t.sel = t.rest_card();
		}
		apply(cx.ui, t);
		draw(cx.ui, t);
		cx.st.refit.push(id.clone());
	}
	if !cx.st.chrome.tray_hooked {
		cx.st.chrome.tray_hooked = true;
		// A press outside the tray ends a finger's hold on the order at once.
		for region in cx.st.regions {
			cx.on_capture(region, EventKind::PointerDown, |st, ui, ev| {
				let Some(id) = st.chrome.tray.clone() else {
					return;
				};
				let Some(t) = tray_mut(st, &id) else { return };
				let inside = t
					.dom
					.as_ref()
					.is_some_and(|d| ui.inclusive_ancestors(ev.target).any(|a| a == d.root));
				if !inside {
					t.touches = 0;
					t.touch_at = 0.0;
					let now = ui.now;
					ui.wake_at(now);
				}
			});
		}
	}
	let dock = cx.st.regions[1];
	// The agent omp shows: viewing it holds the cards open (opening them
	// when it starts) and marks its card ([`mark`]).
	let Header { agent, nested, exit } = viewing(doc, crate::view::composer_node(cx.st, doc));
	let hid = cx.ui.has_class(dock, "sf-tray-viewed");
	let now = cx.ui.now;
	if let Some(t) = tray_mut(cx.st, &id) {
		t.dock = Some(dock);
		if agent.is_some() != t.viewing.is_some() {
			cx.ui.wake_at(now);
		}
		if agent.is_some() && t.viewing.is_none() && !t.phone && !t.wants && !t.opened {
			t.opened = true;
			t.close_at = None;
		}
		// Its hold ends with it, as the pointer's when it leaves.
		if agent.is_none() && t.viewing.is_some() && t.opened {
			t.close_at = Some(now + HOLD_MS);
			cx.ui.wake_at(now + HOLD_MS);
		}
		let was = t.backable();
		t.viewing = agent;
		t.nested = nested;
		t.exit = exit;
		// Back on the main session the keyboard stays on the MAIN bar if
		// it went back from there.
		if !t.backable() && !t.focused(cx.ui) {
			t.on_main = false;
		}
		if t.backable() != was {
			draw(cx.ui, t);
		}
		if apply(cx.ui, t) {
			cx.st.refit.push(id.clone());
		}
	}
	changed |= hid != cx.ui.has_class(dock, "sf-tray-viewed");
	let shown = !cx.ui.has_class(el, "sf-hidden") && !cx.ui.has_class(el, "empty");
	// A tray that stops showing has no box to fit: the line comes back here.
	if !shown || cx.env.phone {
		changed |= unride(cx.ui, dock);
	}
	let kids = cx.ui.children(dock).to_vec();
	let at = kids.iter().position(|&k| k == el);
	let before = at.and_then(|i| i.checked_sub(1)).map(|i| kids[i]);
	let head = before.filter(|&b| {
		cx.ui
			.attr(b, "data-role")
			.and_then(|v| v.text())
			.is_some_and(|r| r == HEAD)
	});
	let (tier, phone) = tray_mut(cx.st, &id).map_or((Tier::Full, false), |t| (t.tier, t.phone));
	// The status row floats above the tray as with no tray; in the dots
	// tier it carries the dots.
	for &k in &kids {
		let dotted = shown && !phone && Some(k) == head && tier == Tier::Dots;
		if cx.ui.has_class(k, "sf-tray-dotted") != dotted {
			cx.ui.toggle_class(k, "sf-tray-dotted", dotted);
			changed = true;
		}
	}
	// The tray always joins the composer: what omp docks between them (its
	// queue) shows above the tray instead, under the status row. The tray,
	// and the composer's child and what follows it, take `order: 1`; the
	// ones in between keep their place before.
	let floor_at = floor.and_then(|f| kids.iter().position(|&k| k == f));
	let lift = shown && !phone && floor_at.is_some();
	for (i, &k) in kids.iter().enumerate() {
		let low = lift && (at == Some(i) || floor_at.is_some_and(|f| i >= f));
		if cx.ui.has_class(k, "sf-tray-low") != low {
			cx.ui.toggle_class(k, "sf-tray-low", low);
			changed = true;
		}
	}
	// Something showing right above the tray (the status row, a queue):
	// the tray keeps the context line's labels clear of it (`.under`).
	let under = lift
		&& tier != Tier::Dots
		&& kids.iter().any(|&k| {
			k != el
				&& !cx.ui.has_class(k, "sf-tray-low")
				&& !cx.ui.has_class(k, "sf-hidden")
				&& !cx.ui.has_class(k, "sf-void")
				&& !cx.ui.children(k).is_empty()
		});
	if cx.ui.has_class(el, "under") != under {
		cx.ui.toggle_class(el, "under", under);
		changed = true;
	}
	// Without a composer under it the tray closes on its own bottom.
	let closed = floor.is_none();
	if cx.ui.has_class(el, "closed") != closed {
		cx.ui.toggle_class(el, "closed", closed);
		changed = true;
	}
	// The dots live in the status row, before its todo.
	if let Some(dots) = live_dots(cx, &id) {
		match head {
			Some(h) => {
				let todo = cx.ui.children(h).iter().copied().find(|&c| {
					cx.ui
						.attr(c, "data-role")
						.and_then(|v| v.text())
						.is_some_and(|r| r == "omp.hud.todo")
				});
				let placed = cx.ui.parent(dots) == Some(h)
					&& todo.is_none_or(|t| {
						let row = cx.ui.children(h);
						row.iter().position(|&c| c == dots).map(|p| p + 1)
							== row.iter().position(|&c| c == t)
					});
				if !placed {
					cx.ui.lift(dots);
					cx.ui.insert_before(h, dots, todo);
					changed = true;
				}
			},
			None if cx.ui.parent(dots).is_some() => {
				cx.ui.lift(dots);
				changed = true;
			},
			None => {},
		}
	}
	// The status row's hover counts as the tray's: the pointer on its way
	// from the cards to the dots or the todo keeps them.
	let hooked = tray_mut(cx.st, &id).and_then(|t| t.head);
	if let Some(h) = head
		&& hooked != Some(h)
	{
		for on in [true, false] {
			let key = id.clone();
			let kind = if on {
				EventKind::PointerEnter
			} else {
				EventKind::PointerLeave
			};
			cx.on(h, kind, move |st, ui, ev| hover(st, ui, &key, 1, ev, on));
		}
		if let Some(t) = tray_mut(cx.st, &id) {
			t.head = Some(h);
		}
	}
	changed
}

/// Places the cards in the strip in display order, numbers them for
/// assistive technology and gives the scrubber's segments their states, in
/// the same order.
fn arrange<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, strip: NodeId) {
	let els: Vec<NodeId> = t.cards.iter().map(|c| c.el).collect();
	place(ui, strip, &els);
	let n = t.cards.len().to_string();
	for (i, c) in t.cards.iter().enumerate() {
		ui.set_attr(c.el, "aria-posinset", (i + 1).to_string());
		ui.set_attr(c.el, "aria-setsize", n.clone());
		// The tray's own cards from elsewhere take what render gives omp's.
		if c.origin.is_some() {
			ui.add_class(c.el, "sf-tray-card");
			ui.set_attr(c.el, "role", "option");
			ui.set_attr(c.el, "id", card_dom_id(&c.id));
			ui.set_attr(c.el, "data-look", "false");
			mark_status(ui, c.el, c);
			decorate(ui, c);
		}
	}
	sync_segs(ui, t);
	sync_dots(ui, t);
	counts(ui, t);
}

/// The row at rest: it glides home ([`Tray::home`]) once the user left it.
/// Returns when it next needs a call.
fn rest<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, now: f64) -> Option<f64> {
	let strip = t.dom.as_ref()?.strip;
	let home = t.home().min(ui.max_scroll(strip)[0]);
	if (ui.node(strip).scroll[0] - home).abs() > 0.5 {
		if !t.gliding {
			t.gliding = true;
			scroll(ui, strip, home);
		}
		return Some(now + GLIDE_POLL_MS);
	}
	t.gliding = false;
	None
}

/// Follows the clock.
///
/// The cards come and fold with the main agent, the holds end, and when the
/// interaction ends the selection goes back to where it rests
/// ([`Tray::rest_card`]) and the row home. Returns when it next needs a call.
pub fn tick<A: 'static>(ui: &mut Ui<A>, st: &mut State, now: f64) -> Option<f64> {
	let id = st.chrome.tray.clone()?;
	let t = tray_mut(st, &id)?;
	let mut next: Option<f64> = None;
	let mut due = |at: Option<f64>| {
		if let Some(at) = at {
			next = Some(next.map_or(at, |n: f64| n.min(at)));
		}
	};
	if let Some(at) = t.float_close {
		if now >= at {
			t.float_close = None;
			t.float_open = false;
			draw(ui, t);
		} else {
			due(Some(at));
		}
	}
	// Kill… no longer waits for its second press.
	if let Some(until) = t.kill.as_ref().map(|k| k.until) {
		if now >= until {
			disarm(ui, t);
		} else {
			due(Some(until));
		}
	}
	if t.phone {
		return next;
	}
	// The cards follow the main agent and what is live once they settled.
	let want = t.want();
	let mut tier_changed = false;
	if want != t.wants {
		let at = t.want_since + if want { CARDS_IN_MS } else { CARDS_OUT_MS };
		if now >= at {
			t.wants = want;
			// Folding under the user waits until they leave.
			if !want && t.user_in(ui) {
				t.opened = true;
				t.close_at = None;
			}
			tier_changed |= apply(ui, t);
		} else {
			due(Some(at));
		}
	}
	// Cards the user holds stay while they are in them, and fold a moment
	// after they left.
	if t.opened {
		if t.user_in(ui) {
			t.close_at = None;
		} else {
			let at = *t.close_at.get_or_insert(now + HOLD_MS);
			if now >= at {
				t.opened = false;
				t.close_at = None;
				tier_changed |= apply(ui, t);
			} else {
				due(Some(at));
			}
		}
	}
	if t.interacting(ui, now) {
		t.rested = false;
		if t.gliding {
			// The user took the row over: the glide home stops where it is.
			t.gliding = false;
			if let Some(strip) = t.dom.as_ref().map(|d| d.strip) {
				let left = ui.node(strip).scroll[0];
				ui.scroll_to(strip, left, 0.0, ScrollBehavior::Instant);
			}
		}
		due(t.rest_at(now));
		if tier_changed {
			st.refit.push(id);
		}
		return next;
	}
	if !t.rested {
		t.rested = true;
		t.sel = t.rest_card();
		draw(ui, t);
	}
	due(rest(ui, t, now));
	if tier_changed {
		st.refit.push(id);
	}
	next
}

/// The drawn tray of the view, if it has one.
fn tray_of(st: &State) -> Option<&Tray> {
	st.nodes.get(st.chrome.tray.as_deref()?)?.get::<Tray>()
}

/// Whether ←← (or omp's `focus` bump) can bring the keyboard into the
/// view's tray: it has cards, shown as cards, as dots or quiet out of
/// sight, and the host is no phone.
pub fn enterable<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	tray_of(st).is_some_and(|t| {
		!t.phone
			&& !t.cards.is_empty()
			&& t
				.dom
				.as_ref()
				.is_some_and(|d| !ui.has_class(d.root, "sf-hidden"))
	})
}

/// ←← from the host: the cards come in as omp's `focus` bump brings them,
/// with the keyboard on the viewed agent's card, else the first; whether
/// the tray took it ([`enterable`]).
pub fn enter_keys<A: 'static>(st: &mut State, ui: &mut Ui<A>) -> bool {
	if !enterable(st, ui) {
		return false;
	}
	let Some(id) = st.chrome.tray.clone() else {
		return false;
	};
	let Some(t) = tray_mut(st, &id) else {
		return false;
	};
	if !t.wants && !t.opened {
		t.opened = true;
		t.close_at = None;
	}
	let changed = apply(ui, t);
	enter(ui, t);
	if changed {
		st.refit.push(id);
	}
	true
}

/// Whether the tray shows a closer look, which a plain Escape closes
/// wherever the keyboard is ([`close_look`]).
pub fn look_open(st: &State) -> bool {
	tray_of(st).is_some_and(|t| t.open.is_some())
}

/// Closes the tray's closer look (Escape from outside the tray), `now` the
/// Escape's time; whether one was open.
pub fn close_look(st: &mut State, now: f64) -> bool {
	let Some(id) = st.chrome.tray.clone() else {
		return false;
	};
	let Some(t) = tray_mut(st, &id).filter(|t| t.open.is_some()) else {
		return false;
	};
	t.esc_at = Some(now);
	send(st, &id, vec![Ask::Peek(String::new())]);
	true
}

/// Whether a plain Escape at `time` follows one the tray took (closing a
/// look, leaving the row) within [`ESC_ECHO_MS`]: the host drops it rather
/// than let it reach the program, where it would interrupt a turn.
pub fn echoes_escape(st: &State, time: f64) -> bool {
	tray_of(st)
		.and_then(|t| t.esc_at)
		.is_some_and(|at| (0.0..ESC_ECHO_MS).contains(&(time - at)))
}

/// Whether keyboard focus is in tray `id`'s row.
pub fn focused<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	st.chrome
		.tray
		.as_deref()
		.and_then(|id| st.nodes.get(id))
		.and_then(|m| m.get::<Tray>())
		.is_some_and(|t| t.focused(ui))
}
