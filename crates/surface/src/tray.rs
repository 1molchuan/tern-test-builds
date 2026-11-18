//! The tray (host feature `tray`, `docs/src/protocol/surfaces.md#tray`):
//! omp's running subagents and background jobs as a row of live cards
//! joined to the top of the composer, one `omp.tray.card` each, under the
//! dock's status row (`omp.hud.activity`), which becomes its header.
//!
//! The program sends the data and the words; the tray owns how they show:
//! the cards' widths and paging, scrolling, the selection and keyboard
//! movement, and their display order. `omp.tray` (a `col`) draws its own
//! children ([`crate::kinds::Children::Own`]): the document's reconciler,
//! which puts a slot's children back in document order on every sync, never
//! touches them, and the tray places the cards in its own order
//! ([`Tray::order`]: the document's, each new card after its document
//! predecessor), so a local order survives every sync and the DOM (what
//! assistive technology reads) runs in the order shown.
//!
//! DOM: `div.sf-col.sf-tray[data-role=omp.tray][.over][.more-l][.more-r]
//! [.peek][.free][.closed][.off] > [div.sf-tray-peek (the `omp.tray.peek`
//! child), div.sf-tray-cards > [div.sf-tray-strip[role=listbox] (the cards,
//! each `.sf-tray-card[role=option][aria-selected][data-item][data-status]
//! [.viewed]`), button.sf-tray-chev.prev, button.sf-tray-chev.next,
//! div.sf-tray-scrub[aria-hidden] > [div.sf-tray-segs > i[data-status]
//! (.sel, .out, .hov, .viewed)…, div.sf-tray-win], div.sf-tray-tip[.on] >
//! [span.sf-tray-dot, b, span]]]`. The status row right before it carries
//! `.sf-tray-head` while the tray shows ([`sync`]): the two read as one
//! surface. The tray with its header always joins the composer: what omp
//! docks between the tray and the composer (its queue) shows above the
//! header instead (the header, the tray, the composer's dock child and what
//! follows it carry `.sf-tray-low`, `order: 1` in the dock's flex column).
//! `.closed` only without a composer: the tray then closes with its own
//! bottom radius instead of tucking behind it.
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
//! card's `omp.tray.time`, [`clocks`]), under [`BARE_W`] the tool count
//! also drops its gear (`.bare`); only then does the name truncate.
//!
//! Selection: one card, `aria-selected` (an accent bar on top, a tint). At
//! rest it is the first card (the viewed agent's while the user views one)
//! and the row is scrolled home ([`Tray::home`]: its start, or that card's
//! page); while
//! the user interacts ([`Tray::interacting`]: the pointer over the tray or
//! its header and [`REST_MS`] after it leaves, a finger on it and
//! [`TOUCH_MS`] after (a press elsewhere ends that at once), keyboard focus
//! in the row, the closer look open, a scrubber drag) it is theirs. A click
//! selects.
//!
//! Looking closer: a click on a card, or Space on the selection, sends
//! `tray.peek=<ref>` on the tray node (on the selected card while its
//! panel shows, `tray.peek=` closes it); when the program answers with an
//! `omp.tray.peek` child (prop `peek` naming its card) the panel opens
//! between the header and the cards (`.peek`, the tray growing upward) and
//! that card is selected. Without [`PEEK_H`] of room above [`ROOM`] px of
//! transcript the panel stays shut, and a click sends `tray.open` instead.
//! A double click or ⏎ sends `tray.open=<ref>`. A card with `look: false`
//! has nothing more to show: nothing expands for it, a click selects and
//! opens it (closing another card's look), Space only selects it, and the
//! selection moving onto it closes an open look (`tray.peek=`); cards with
//! a look show a chevron-up (`span.sf-deco.sf-tray-cue`) at their top right
//! while hovered or selected. A card's menu (a secondary press,
//! [`Output::Menu`] on the tray node) offers Open, then Stop or Cancel while
//! it is queued or runs, or Dismiss once it settled (`tray.open`,
//! `tray.stop`, `tray.dismiss` with its `ref`); the done card has none.
//!
//! Reorder at rest ([`Tray::note`], [`tick`]): the agent that acted last
//! comes first. A card's `acted` changing (or a new agent's arriving) is
//! buffered on the document clock; once [`BUFFER_MS`] passed since the
//! first buffered change and [`FLOOR_MS`] since the last reorder, every
//! agent that acted in the last buffered second comes to the front, most
//! recent first, the rest keeping their order (the done card and the jobs
//! never move: the agents trade the slots agents hold). Nothing slides:
//! in each visible slot that changes hands the card's lines fade out where
//! they stand ([`OUT_MS`]), the order changes, and the new card's lines fade
//! in ([`IN_MS`]; an agent that just acted settles from [`RISE_PX`] above
//! over [`ACTOR_MS`]), slots staggered [`STAGGER_MS`] left to right. Only the
//! lines animate, only opacity and a vertical translate: the cards' boxes,
//! hairlines and the selection's tint and bar stay put (`.deal` holds their
//! transitions for the landing). At rest the row is scrolled home; after
//! an interaction it glides home first. Interacting freezes the
//! order; a reorder caught mid-fade by one is dropped, its lines restored
//! and its actors buffered for the next. Under reduced motion the order
//! changes at once.
//!
//! When it shows cards: while omp's main agent waits on its agents or jobs
//! or has yielded (the tray's `main` prop: `waiting`, `idle`, absent), or
//! while the user holds them (below); while it works (`working`) the tray
//! is dots. The main agent's state settles first ([`CARDS_IN_MS`] before
//! cards come in, [`CARDS_OUT_MS`] before they fold), so a gap between two
//! tool calls never flaps them. ←← (a `focus` bump), the dots' `+N` or a
//! click on a dot brings the cards in at once for the user, with the
//! keyboard; they stay while the keyboard or the pointer is in them, and
//! fold [`HOLD_MS`] after both left, or at once on Esc away from the
//! pointer. Cards the main agent stops wanting while the user is in them
//! are held the same way, and so is the tray while the user views a
//! subagent (omp's composer shows its viewing header, `omp.composer.focus`):
//! viewing opens the cards when it starts, without the keyboard, and holds
//! them until it ends. The room then caps what shows.
//!
//! Quiet (the tray's `quiet` prop: nothing queued, running or failed, only
//! finished cards): no cards are wanted, and a quiet tray nobody opened
//! shows nothing at all (`.off`, [`Tray::off`]): no surface, no dots, the
//! status row on its own and the context line on the composer, as without
//! a tray. Becoming quiet folds the cards as `working` does
//! ([`CARDS_OUT_MS`], held while the user is in them). ←← and viewing a
//! subagent open it as above, at least as the one-line tier (it has no
//! dots to show).
//!
//! The viewed agent ([`mark`]): while omp's viewing header names an agent
//! (`omp.composer.agent`, its id) that has a card, that card and its
//! scrubber segment carry `.viewed` (the header's amber, an eye before the
//! name, a title saying what that means), the selection rests on it and
//! the row rests on its page; viewing starting or moving selects it and
//! centres it, and the one-line tier shows it instead of following the
//! latest agent. While it shows as a card (the full or the one-line tier)
//! and the header names no levels between it and the main session (no
//! `omp.composer.crumb`, the only place a nested agent's lineage shows) the
//! dock carries `.sf-tray-viewed`, which hides the header: the card says
//! it instead.
//!
//! The room caps what shows:
//!
//! Tiers ([`Tier`], [`fit`] on every pass): from the pane's own height,
//! `room = pane − what the dock holds from the tray down − 200` (the
//! transcript keeps 200px). `full` (`.tier-full`, `room ≥ 102`) is the
//! above; `row` (`room ≥ 54`) one 28px line under the header showing the
//! selected card's dot, name, `tool · text`, elapsed and its index
//! (`.sf-tray-idx`), following the agent that acted last (at most every
//! [`FLOOR_MS`]) until the user touches it, the wheel and ←/→ rolling
//! through the cards, a click or ⏎ opening; `dots` no tray surface: the
//! composer and its context line as without a tray, and in the status row
//! (`.sf-tray-dotted`), before its todo,
//! `span.sf-deco.sf-tray-dots > [i.sf-tray-pip[data-status]…,
//! button.sf-tray-more]`: a dot per card that runs, waits or failed (failed
//! first, then in display order; none for finished ones), at most
//! [`MAX_DOTS`] then a `+N` pill (its title how many more); resting on a dot
//! seats its card in `div.sf-tray-float` over it (`.float-open`, the dot
//! ringed); a click on a dot or the pill brings the cards in (the dot's item
//! selected), or, without room for cards, a dot's click sends `tray.open`;
//! the keyboard moves along the dots. A tier change animates the tray's height
//! (CSS).
//!
//! Phone ([`crate::view::Env::phone`], `.phone`): the tray is the agents
//! chip (`button.sf-tray-chip.ag-chip[.ag-live]`): violet `N running ›`
//! while agents run, gray `Agents ›` while only finished ones remain,
//! nothing without agents; a tap sends `agents.open` on the tray node, and
//! [`crate::agents`] wires its hold and the Main chip as for omp's pill.
//!
//! Keyboard: a change of the tray's `focus` prop (never its first value)
//! moves focus into the row. ←/→ select (Home/End the ends), the row
//! scrolling to the selection at once ([`Reveal::Step`]: a glide would trail
//! a held arrow), re-asking for
//! the closer look while it shows; Space looks closer, ⏎ opens, Esc closes
//! the closer look, then gives focus back to the composer. omp's ←← bumps
//! `focus`: it brings the keyboard here, and again while here changes
//! nothing (← on the first card stays there). Nothing in the tray opens
//! omp's agents hub but the phone's chip. Every other key goes on to the
//! program as from its composer, focus going back there
//! ([`crate::View::tray_focused`]).

use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, Key, NodeId, PointerType, ScrollBehavior, ScrollBlock, Tag, Ui,
	anim::{AnimId, Fill, KeyframeSpec, Timing},
	css::{Keyword, Length, Property, TimingFunction},
};

use crate::{
	clock::Format,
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
/// Under this card width the tool count also drops its gear (`/236`): the
/// same name beside a 3-cell clock needs 183 with the gear.
pub const BARE_W: f32 = 188.0;

/// The narrowest card (CSS px).
pub const MIN_CARD: f32 = 176.0;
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
/// How long (ms) the agents' operations are gathered before a reorder.
pub const BUFFER_MS: f64 = 1000.0;
/// The least time (ms) between two reorders.
pub const FLOOR_MS: f64 = 3000.0;
/// A reorder's old lines fading out (ms).
pub const OUT_MS: f64 = 110.0;
/// A reorder's new lines fading in (ms).
pub const IN_MS: f64 = 220.0;
/// An agent that just acted settling in (ms).
pub const ACTOR_MS: f64 = 280.0;
/// How far above (px) an agent that just acted settles from.
pub const RISE_PX: f32 = 5.0;
/// The delay (ms) between slots rolling in, left to right.
pub const STAGGER_MS: f64 = 30.0;
/// How often (ms) the glide home is checked on.
const GLIDE_POLL_MS: f64 = 50.0;
/// How far inside the tray's sides (CSS px) the context line runs: clear of
/// its corners.
const CTX_INSET: f32 = 16.0;
/// The dock's gap between its children (CSS px, `surface.css`).
const DOCK_GAP: f32 = 4.0;
/// How long (ms) omp's main agent must have been waiting or idle before
/// the cards come in: long enough to skip the gap between two tool calls.
pub const CARDS_IN_MS: f64 = 250.0;
/// How long (ms) it must have been working again before the cards fold to
/// dots: a quick wait and resume never flaps them.
pub const CARDS_OUT_MS: f64 = 900.0;
/// How long (ms) cards the user holds (opened with ←←, or under the
/// pointer or keyboard when omp went back to work) stay after both left.
pub const HOLD_MS: f64 = 600.0;
/// What the transcript keeps under the tray (CSS px).
pub const TRANSCRIPT: f32 = 200.0;
/// The most the full tray takes with its header: its cards and, when they
/// overflow, the scrubber's lane (CSS px).
pub const FULL_H: f32 = 102.0;
/// The row tier's height with its header (CSS px).
pub const ROW_H: f32 = 54.0;
/// How long (ms) the dots tier's card stays after the pointer left.
const FLOAT_GRACE_MS: f64 = 280.0;
/// The most dots the dots tier draws before its `…`.
pub const MAX_DOTS: usize = 8;

/// How much a full-tier card's first line gives up so the name shows whole
/// ([`size`], by the cards' width): the clock first, then the gear, only
/// then does the name truncate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Squeeze {
	/// The clock as omp sent it (`2h 10m`) and the count with its gear.
	#[default]
	Roomy,
	/// The clock in one unit (`2h/236` and the gear).
	Brief,
	/// One unit and the count alone (`2h/236`, `.bare`).
	Bare,
}

impl Squeeze {
	/// What a card `cw` CSS px wide gives up.
	fn of(cw: f32) -> Self {
		if cw < BARE_W {
			Self::Bare
		} else if cw < BRIEF_W {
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
	root:  NodeId,
	/// The closer look's panel.
	peek:  NodeId,
	/// The cards row: strip, chevrons, scrubber, label.
	cards: NodeId,
	/// The scrolling listbox of cards.
	strip: NodeId,
	/// The scrubber's segments' row and its window mark.
	segs:  NodeId,
	win:   NodeId,
	/// The scrubber's label: dot, name, index.
	tip:   NodeId,
	dot:   NodeId,
	name:  NodeId,
	index: NodeId,
	/// The row tier's index (`8/67`).
	idx:   NodeId,
	/// The dots tier's dots (`.sf-deco` in the status row) and its `…`.
	dots:  NodeId,
	more:  NodeId,
	/// The dots tier's floating card: the hovered dot's card is seated in it.
	float: NodeId,
	/// The phone's chip and its label.
	chip:  NodeId,
	label: NodeId,
}

/// How much of the tray a pane has room for ([`fit`]): `room = pane −
/// what the dock holds from the tray down − 200` (CSS px; the transcript
/// keeps 200).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tier {
	/// The cards row under the header (`room ≥ 102`).
	#[default]
	Full,
	/// One 28px line under the header (`room ≥ 54`).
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
	id:     String,
	/// Its `ref`: what the events carry.
	r#ref:  String,
	/// Its `status`.
	status: String,
	/// What the scrubber's label names it.
	name:   String,
	/// Its element.
	el:     NodeId,
	/// An agent (`item: agent`): only agents move.
	agent:  bool,
	/// It has a closer look (not `look: false`): else nothing expands for
	/// it and a click opens it.
	look:   bool,
}

/// A reorder whose old lines are fading out.
struct Deal {
	/// The cards' node ids in the order it lands in.
	order:    Vec<String>,
	/// The agents it brings to the front.
	promoted: Vec<String>,
	/// When the order changes (ms).
	at:       f64,
	/// The fades out, ended when it lands or is dropped.
	outs:     Vec<AnimId>,
}

/// A drawn tray (see the module docs).
#[derive(Default)]
pub struct Tray {
	/// What [`build`] made.
	dom:         Option<Dom>,
	/// The cards' node ids in display order.
	order:       Vec<String>,
	/// The cards, in display order.
	cards:       Vec<Card>,
	/// The scrubber's segments, one per card.
	segs:        Vec<NodeId>,
	/// The selected card's node.
	sel:         Option<String>,
	/// The card whose closer look the panel shows.
	open:        Option<String>,
	/// The `focus` prop last seen.
	focus:       Option<Option<f64>>,
	/// Where focus was before the row took it.
	restore:     Option<NodeId>,
	/// Cards a page.
	per:         usize,
	/// A card's width (window px).
	cw:          f32,
	/// The cards overflow the row.
	over:        bool,
	/// The pointer is over the tray, over its header.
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
	/// The header element hooked for hover.
	head:        Option<NodeId>,
	/// The selection and the row went back to rest since the last
	/// interaction.
	rested:      bool,
	/// Each card's `acted` as last seen.
	acted:       FxHashMap<String, f64>,
	/// The agents whose operations wait for a reorder, with when each
	/// arrived (ms).
	buffer:      FxHashMap<String, f64>,
	/// When the first buffered operation arrived (ms).
	buffered:    Option<f64>,
	/// When the latest one did (ms).
	latest:      f64,
	/// When the order last changed (ms).
	reflowed:    Option<f64>,
	/// The reorder under way.
	dealing:     Option<Deal>,
	/// Until when a landed reorder's lines roll in (ms): `.deal` holds the
	/// cards' transitions meanwhile.
	deal_until:  Option<f64>,
	/// The row glides home.
	gliding:     bool,
	/// The tier the pane has room for ([`fit`]).
	tier:        Tier,
	/// The row tier follows the agent that acted last, until the user
	/// touches it; when it last moved (ms).
	follow:      bool,
	followed:    Option<f64>,
	/// The dots tier's dots, each with its card's index.
	dotted:      Vec<(NodeId, usize)>,
	/// Cards past [`MAX_DOTS`] that the `…` stands for.
	hidden:      usize,
	/// The dots tier's card shows; when it goes once the pointer left (ms).
	float_open:  bool,
	float_close: Option<f64>,
	/// The host is a phone: the tray is its agents chip.
	phone:       bool,
	/// What omp's main agent does (`main`).
	main:        Main,
	/// Nothing is queued, running or failed (`quiet`).
	quiet:       bool,
	/// When [`Tray::want`] last changed (ms).
	want_since:  f64,
	/// The cards are wanted: the main agent has been waiting or idle, and
	/// the tray not quiet, long enough ([`CARDS_IN_MS`], [`CARDS_OUT_MS`]).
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
	/// What the cards' first lines give up ([`Squeeze`]), and the clocks
	/// shown in one unit for it ([`clocks`]).
	squeeze:     Squeeze,
	briefed:     Vec<String>,
}

/// What omp's main agent does, as the tray's `main` prop says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Main {
	/// A turn runs: the tray is dots.
	Working,
	/// It waits on its agents or jobs: cards.
	Waiting,
	/// It yielded (or omp does not say): cards.
	#[default]
	Idle,
}

impl Main {
	/// The `main` prop's value; absent or unknown is idle.
	fn of(value: Option<&str>) -> Self {
		match value {
			Some("working") => Self::Working,
			Some("waiting") => Self::Waiting,
			_ => Self::Idle,
		}
	}

	/// Whether it wants the cards.
	const fn cards(self) -> bool {
		!matches!(self, Self::Working)
	}
}

/// What a user's move asks the program for.
enum Ask {
	/// `tray.peek` with a ref, or empty.
	Peek(String),
	/// `tray.open`.
	Open(String),
	/// `agents.open`.
	Hub,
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

	/// Whether the cards are asked for on their own: the main agent waits
	/// or yielded and something is still queued, running or failed.
	const fn want(&self) -> bool {
		self.main.cards() && !self.quiet
	}

	/// A quiet tray nobody opened: nothing of it shows (see the module
	/// docs).
	const fn off(&self) -> bool {
		!self.phone && self.quiet && !self.wants && !self.opened
	}

	/// The tier shown: the room's while cards are wanted or held open (a
	/// quiet tray held open at least one line: it has no dots), else dots.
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

	/// Takes the cards' `acted` (`(node id, acted)` for the agents): one
	/// that changed, or a new agent's, waits for a reorder from `now`; the
	/// first time (`first`) only records them.
	fn note(&mut self, acted: &[(String, f64)], now: f64, first: bool) {
		self
			.acted
			.retain(|id, _| acted.iter().any(|(a, _)| a == id));
		self
			.buffer
			.retain(|id, _| acted.iter().any(|(a, _)| a == id));
		for (id, at) in acted {
			if self.acted.get(id) == Some(at) {
				continue;
			}
			self.acted.insert(id.clone(), *at);
			if first {
				continue;
			}
			self.buffered.get_or_insert(now);
			self.latest = now;
			self.buffer.insert(id.clone(), now);
		}
		if self.buffer.is_empty() {
			self.buffered = None;
		}
	}

	/// When the buffered operations may reorder the cards (ms).
	fn ready(&self) -> Option<f64> {
		let at = self.buffered? + BUFFER_MS;
		Some(self.reflowed.map_or(at, |r| at.max(r + FLOOR_MS)))
	}

	/// The order the buffered operations ask for: every agent that acted in
	/// the last buffered second at the front, most recent first, the rest
	/// keeping theirs; the agents trade the slots agents hold. Also the
	/// agents brought forward.
	fn reordered(&self) -> (Vec<String>, Vec<String>) {
		let cutoff = self.latest - BUFFER_MS;
		let agents: Vec<&String> = self
			.order
			.iter()
			.filter(|id| self.cards.iter().any(|c| c.agent && c.id == **id))
			.collect();
		let mut front: Vec<String> = agents
			.iter()
			.filter(|id| self.buffer.get(**id).is_some_and(|&t| t > cutoff))
			.map(|id| (*id).clone())
			.collect();
		let acted = |id: &String| self.acted.get(id).copied().unwrap_or(f64::MIN);
		front.sort_by(|a, b| acted(b).total_cmp(&acted(a)));
		let mut agent_order = front.clone();
		agent_order.extend(agents.into_iter().filter(|id| !front.contains(id)).cloned());
		let mut next = agent_order.into_iter();
		let order = self
			.order
			.iter()
			.map(|id| {
				if self.cards.iter().any(|c| c.agent && c.id == *id) {
					next.next().unwrap_or_else(|| id.clone())
				} else {
					id.clone()
				}
			})
			.collect();
		(order, front)
	}

	/// Puts the cards in display order: the ones it knows keep theirs, a new
	/// one goes after its predecessor in `doc` (first when it has none).
	fn merge(&mut self, doc: &[String]) {
		self.order.retain(|id| doc.contains(id));
		for (i, id) in doc.iter().enumerate() {
			if self.order.contains(id) {
				continue;
			}
			let at = doc[..i]
				.iter()
				.rev()
				.find_map(|prev| self.order.iter().position(|o| o == prev))
				.map_or(0, |p| p + 1);
			self.order.insert(at, id.clone());
		}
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
/// display order and its closer look in the panel, keeps the selection
/// and moves focus into the row on a new `focus`.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let id = node.id().to_owned();
	if pass.first {
		let dom = build(cx, m.el, &id);
		let t = m.state::<Tray>();
		*t = Tray { dom: Some(dom), ..Tray::default() };
	}
	// Every pass: the tier follows the pane's height and the composer's.
	m.fit = Some(FitWhen { box_size: true, resize: true, always: true, ..FitWhen::default() });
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
	t.merge(&cards);
	let Some((strip, panel)) = t.dom.as_ref().map(|d| (d.strip, d.peek)) else {
		return;
	};
	let order = t.order.clone();
	let mut kids = Vec::with_capacity(order.len() + 1);
	let mut drawn = Vec::with_capacity(order.len());
	let mut acted = Vec::new();
	for cid in &order {
		let Some(el) = cx.child(cid) else { continue };
		let Some(card) = doc.get(cid) else { continue };
		let cp = Props(card.props());
		let agent = cp.str("item").unwrap_or("agent") == "agent";
		if agent && let Some(at) = cp.num("acted") {
			acted.push((cid.clone(), at));
		}
		drawn.push(Card {
			id: cid.clone(),
			r#ref: cp.str("ref").unwrap_or(cid).to_owned(),
			status: cp.str("status").unwrap_or("running").to_owned(),
			name: card_name(doc, card),
			el,
			agent,
			look: cp.bool("look") != Some(false),
		});
		kids.push(cid.clone());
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
		ui.set_attr(c.el, "role", "option");
		ui.set_attr(c.el, "id", card_dom_id(&c.id));
		ui.set_attr(c.el, "data-status", c.status.clone());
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
	}
	t.cards = drawn;
	t.phone = phone;
	arrange(ui, t, strip);
	chip(ui, t);
	t.note(&acted, now, pass.first);
	if let Some(at) = t.ready() {
		ui.wake_at(at);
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
		let status = t
			.open
			.as_deref()
			.and_then(|o| t.cards.iter().find(|c| c.id == o))
			.map_or_else(|| "running".to_owned(), |c| c.status.clone());
		ui.set_attr(*el, "data-status", status);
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
	// What the main agent does and whether anything is still live: the
	// cards follow them once settled ([`tick`]); on first sight at once.
	let main = Main::of(p.str("main"));
	let quiet = p.flag("quiet");
	if pass.first {
		t.main = main;
		t.quiet = quiet;
		t.wants = t.want();
	}
	if (main, quiet) != (t.main, t.quiet) {
		let was = t.want();
		t.main = main;
		t.quiet = quiet;
		if t.want() != was {
			t.want_since = now;
		}
		ui.wake_at(now);
	}
	// A new `focus` asks for the keyboard (omp's ←←); its first value does
	// not. While the main agent works it also brings the cards in.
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
		take_focus(ui, t);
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

/// The agent omp shows while the user views a subagent: the text of the
/// viewing header's (`omp.composer.focus`) `omp.composer.agent` in
/// `composer`, and whether the header names levels between it and the
/// main session (`omp.composer.crumb`).
fn viewing(doc: &Document, composer: Option<&Node>) -> (Option<String>, bool) {
	let Some(header) = composer.and_then(|c| find_role(doc, c, "omp.composer.focus")) else {
		return (None, false);
	};
	let agent = find_role(doc, header, "omp.composer.agent")
		.map(|a| crate::text::plain(&Props(a.props()).spans_or_text()))
		.filter(|a| !a.is_empty());
	(agent, find_role(doc, header, "omp.composer.crumb").is_some())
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
			let title = format!("Viewing {name}: what you send goes to it · Esc goes back to Main");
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
	let carded = shown && !t.phone && !t.off() && matches!(t.tier, Tier::Full | Tier::Row);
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
	let strip = div(ui, cards, "sf-tray-strip", Tag::Div);
	ui.set_attr(strip, "role", "listbox");
	ui.set_attr(strip, "tabindex", "0");
	ui.set_attr(strip, "aria-label", "Agents and jobs");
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
	let prev = chev(ui, "prev", "Previous cards");
	let next = chev(ui, "next", "Next cards");
	let scrub = div(ui, cards, "sf-tray-scrub", Tag::Div);
	ui.set_attr(scrub, "aria-hidden", "true");
	let segs = div(ui, scrub, "sf-tray-segs", Tag::Div);
	let win = div(ui, scrub, "sf-tray-win", Tag::Div);
	let tip = div(ui, cards, "sf-tray-tip", Tag::Div);
	ui.set_attr(tip, "aria-hidden", "true");
	let dot = div(ui, tip, "sf-tray-dot", Tag::Span);
	let name = div(ui, tip, "sf-tray-tip-name", Tag::B);
	let index = div(ui, tip, "sf-tray-tip-index", Tag::Span);
	let idx = div(ui, cards, "sf-tray-idx", Tag::Span);
	ui.set_attr(idx, "aria-hidden", "true");
	// Drawn into the status row by [`sync`].
	let dots = ui.create(Tag::Span);
	ui.add_class(dots, "sf-deco");
	ui.add_class(dots, "sf-tray-dots");
	ui.add_class(dots, "sf-hidden");
	ui.set_attr(dots, "role", "group");
	ui.set_attr(dots, "aria-label", "Agents and jobs");
	let more = ui.create(Tag::Button);
	ui.add_class(more, "sf-tray-more");
	ui.append(dots, more);
	let float = div(ui, el, "sf-tray-float", Tag::Div);
	let hint = div(ui, float, "sf-tray-hint", Tag::Div);
	ui.append_text(hint, "Click to open · ←/→ to move");
	let chip = div(ui, el, "sf-tray-chip", Tag::Button);
	ui.add_class(chip, "ag-chip");
	ui.add_class(chip, "tp-press");
	chips::append_icon(ui, chip, Icon::Users);
	let label = div(ui, chip, "sf-tray-chip-label", Tag::Span);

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
		let asks = click(st, ui, &key, card);
		send(st, &key, asks);
	});
	// A card's menu (a secondary press, a finger's long press): its actions,
	// with or without a closer look.
	for part in [strip, float] {
		let key = id.to_owned();
		cx.on(part, EventKind::PointerDown, move |st, ui, ev| {
			if ev.button != stencil_ui::PointerButton::Secondary {
				return;
			}
			let Some(card) = card_at(ui, ev.target) else {
				return;
			};
			let Some(items) = tray_mut(st, &key).and_then(|t| card_menu(t, card)) else {
				return;
			};
			ev.stop();
			ev.keep_focus();
			st.out
				.push(Output::Menu { node: key.clone(), item: None, x: ev.x, y: ev.y, items });
		});
	}
	let key = id.to_owned();
	cx.on(strip, EventKind::DblClick, move |st, ui, ev| {
		let Some(card) = card_at(ui, ev.target) else {
			return;
		};
		ev.stop();
		let r = tray_mut(st, &key).and_then(|t| {
			let c = t.cards.iter().find(|c| c.el == card)?;
			Some(c.r#ref.clone())
		});
		if let Some(r) = r {
			send(st, &key, vec![Ask::Open(r)]);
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
	// The dots tier: resting on a dot floats its card over the status row,
	// a click brings the cards in (or opens it without room for them).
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
	for part in [dots, float] {
		let key = id.to_owned();
		cx.on(part, EventKind::PointerLeave, move |st, ui, _ev| {
			let now = ui.now;
			if let Some(t) = tray_mut(st, &key)
				&& t.float_open
			{
				t.float_close = Some(now + FLOAT_GRACE_MS);
				ui.wake_at(now + FLOAT_GRACE_MS);
			}
		});
	}
	let key = id.to_owned();
	cx.on(float, EventKind::PointerEnter, move |st, _ui, _ev| {
		if let Some(t) = tray_mut(st, &key) {
			t.float_close = None;
		}
	});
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
		// selected); without room for cards a dot opens its item.
		if t.room == Tier::Dots && !more {
			let r = dot.map(|i| t.cards[i].r#ref.clone());
			send(st, &key, r.map(Ask::Open).into_iter().collect());
			return;
		}
		open_cards(ui, t, dot);
	});
	let key = id.to_owned();
	cx.on(float, EventKind::Click, move |st, _ui, ev| {
		ev.stop();
		let r = tray_mut(st, &key).and_then(|t| t.sel_index().map(|i| t.cards[i].r#ref.clone()));
		if let Some(r) = r {
			send(st, &key, vec![Ask::Open(r)]);
		}
	});
	// The phone's chip opens the agents hub.
	let key = id.to_owned();
	cx.on(chip, EventKind::Click, move |st, _ui, ev| {
		ev.stop();
		send(st, &key, vec![Ask::Hub]);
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
		index,
		idx,
		dots,
		more,
		float,
		chip,
		label,
	}
}

/// The pointer entered (`on`) or left the tray (`which` 0) or its header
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
	if on && t.tier == Tier::Row {
		t.follow = false;
	}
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

/// Card element `card`'s menu, run as the tray node's actions: Open, then
/// Stop (an agent) or Cancel (a job) while it is queued or runs, Dismiss
/// once it settled. The done card has none: its closer look lists and opens
/// its agents.
fn card_menu(t: &Tray, card: NodeId) -> Option<Vec<MenuItem>> {
	let c = t.cards.iter().find(|c| c.el == card)?;
	if c.r#ref == "done" {
		return None;
	}
	let r = &c.r#ref;
	let open = MenuItem {
		icon: Some("open".into()),
		..MenuItem::new(format!("tray.open={r}"), "Open")
	};
	let end = if matches!(c.status.as_str(), "running" | "queued") {
		let label = if c.agent { "Stop" } else { "Cancel" };
		MenuItem {
			icon: Some("stop".into()),
			danger: true,
			..MenuItem::new(format!("tray.stop={r}"), label)
		}
	} else {
		MenuItem {
			icon: Some("x".into()),
			..MenuItem::new(format!("tray.dismiss={r}"), "Dismiss")
		}
	};
	Some(vec![open, end])
}

/// The card element `target` is in.
fn card_at<A: 'static>(ui: &Ui<A>, target: NodeId) -> Option<NodeId> {
	ui.inclusive_ancestors(target)
		.find(|&n| ui.has_class(n, "sf-tray-card"))
}

/// A click on card element `card`: selects it and asks for its closer
/// look, or closes the look it shows; without room for the panel, or for a
/// card without a look (closing another's), opens it.
fn click<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, card: NodeId) -> Vec<Ask> {
	let regions = st.regions;
	let Some(t) = tray_mut(st, id) else {
		return Vec::new();
	};
	let Some(i) = t.cards.iter().position(|c| c.el == card) else {
		return Vec::new();
	};
	let c = t.cards[i].clone();
	if t.tier != Tier::Full {
		return vec![Ask::Open(c.r#ref)];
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
		asks.push(Ask::Open(c.r#ref));
		return asks;
	}
	let panel = t.dom.as_ref().map(|d| d.peek);
	if panel.is_none_or(|p| fits(ui, regions, p)) {
		vec![Ask::Peek(c.r#ref)]
	} else {
		vec![Ask::Open(c.r#ref)]
	}
}

/// The row's keys (see the module docs); the rest go on unhandled.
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
	let line = t.tier != Tier::Full;
	t.follow = false;
	// The user is picking: a reorder under way must not move the cards
	// under the selection, even for the frame until the next tick.
	let now = ui.now;
	drop_deal(ui, t, now);
	let key = match press.key {
		Key::Up if line => Key::Left,
		Key::Down if line => Key::Right,
		k => k,
	};
	let rows = t.done_rows.len();
	let asks = match key {
		// The done card's closer look: ↑/↓ move along its finished agents,
		// ⏎ opens the one the keyboard is on.
		Key::Up | Key::Down if !line && rows > 0 => {
			let to = match (key, t.done_at) {
				(Key::Down, Some(i)) => (i + 1).min(rows - 1),
				(Key::Up, Some(i)) => i.saturating_sub(1),
				(Key::Down, None) => 0,
				_ => rows - 1,
			};
			t.done_at = Some(to);
			mark_done(ui, t);
			ui.scroll_into_view(t.done_rows[to].0, ScrollBlock::Nearest);
			Vec::new()
		},
		Key::Enter if rows > 0 && t.done_at.is_some() => {
			vec![Ask::Open(t.done_rows[t.done_at.unwrap_or(0)].1.clone())]
		},
		Key::Space if line && n > 0 => vec![Ask::Open(t.cards[at.unwrap_or(0)].r#ref.clone())],
		// The dots tier moves along its dots, the card floating over each.
		Key::Left | Key::Right | Key::Home | Key::End if t.tier == Tier::Dots => {
			let path: Vec<usize> = t.dotted.iter().map(|&(_, i)| i).collect();
			if let Some(last) = path.len().checked_sub(1) {
				let pos = at.and_then(|a| path.iter().position(|&i| i == a));
				let to = match (key, pos) {
					(Key::Left, Some(p)) => p.saturating_sub(1),
					(Key::Right, Some(p)) => (p + 1).min(last),
					(Key::End, _) => last,
					_ => 0,
				};
				t.sel = Some(t.cards[path[to]].id.clone());
				draw(ui, t);
			}
			Vec::new()
		},
		Key::Left | Key::Right | Key::Home | Key::End if n > 0 => {
			let at = at.unwrap_or(0);
			let to = match key {
				Key::Left => at.saturating_sub(1),
				Key::Right => (at + 1).min(n - 1),
				Key::Home => 0,
				_ => n - 1,
			};
			select(ui, t, to, Reveal::Step);
			// The open look follows the selection; onto a card without one,
			// it closes.
			let c = &t.cards[to];
			match &t.open {
				Some(open) if *open != c.id && c.look => vec![Ask::Peek(c.r#ref.clone())],
				Some(open) if *open != c.id => vec![Ask::Peek(String::new())],
				_ => Vec::new(),
			}
		},
		Key::Space if n > 0 => {
			let c = t.cards[at.unwrap_or(0)].clone();
			if !c.look {
				// Nothing to look closer at: the card stays selected.
				Vec::new()
			} else if t.open.as_deref() == Some(&c.id) {
				vec![Ask::Peek(String::new())]
			} else if t.dom.as_ref().is_none_or(|d| fits(ui, regions, d.peek)) {
				vec![Ask::Peek(c.r#ref)]
			} else {
				vec![Ask::Open(c.r#ref)]
			}
		},
		// The done card has no agent to open: ⏎ looks closer, as a click.
		Key::Enter if n > 0 && t.cards[at.unwrap_or(0)].r#ref == "done" => {
			vec![Ask::Peek(String::from("done"))]
		},
		Key::Enter if n > 0 => vec![Ask::Open(t.cards[at.unwrap_or(0)].r#ref.clone())],
		Key::Escape => {
			if t.open.is_some() {
				vec![Ask::Peek(String::new())]
			} else {
				give_back(ui, t);
				// Cards the user opened fold at once, unless under the pointer.
				if t.opened && !t.hover.iter().any(|&h| h) {
					t.opened = false;
					t.close_at = None;
					apply(ui, t);
				}
				if t.focused(ui) {
					// Nowhere to go back to: the host focuses the composer.
					ui.blur();
					st.out.push(Output::Compose);
				}
				Vec::new()
			}
		},
		_ => return Vec::new(),
	};
	ev.prevent();
	ev.stop();
	asks
}

/// Sends `asks` on tray `id` for a listening program.
fn send(st: &mut State, id: &str, asks: Vec<Ask>) {
	if !st.listens {
		return;
	}
	for ask in asks {
		let ev = match ask {
			Ask::Peek(r) => json!({"ev": "action", "id": id, "act": "tray.peek", "value": r}),
			Ask::Open(r) => json!({"ev": "action", "id": id, "act": "tray.open", "value": r}),
			Ask::Hub => json!({"ev": "action", "id": id, "act": "agents.open"}),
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

/// Scrolls the row to `left` (window px), gliding unless motion is reduced.
fn scroll<A: 'static>(ui: &mut Ui<A>, strip: NodeId, left: f32) {
	let still = ui.reduced_motion || ui.ancestors(strip).any(|a| ui.has_class(a, "sf-still"));
	let how = if still {
		ScrollBehavior::Instant
	} else {
		ScrollBehavior::Smooth
	};
	ui.scroll_to(strip, left, 0.0, how);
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
	let [dx, dy] = ev.delta;
	if t.tier == Tier::Row {
		roll(ui, t, ev, if dx.abs() > dy.abs() { dx } else { dy });
		return;
	}
	if !t.over || dx.abs() > dy.abs() || t.cw <= 0.0 {
		return;
	}
	ev.prevent();
	ev.stop();
	let now = ui.now;
	if now - t.wheel.2 > WHEEL_RUN_MS {
		t.wheel = (0.0, None, now);
	}
	t.wheel.2 = now;
	t.wheel.0 += if ev.precise { dy } else { dy * 33.0 };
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
/// [`WHEEL_STEP`] px, and stops following the latest.
fn roll<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, ev: &mut Event, d: f32) {
	if t.cards.is_empty() {
		return;
	}
	ev.prevent();
	ev.stop();
	t.follow = false;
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
		.find_map(|n| t.dotted.iter().find(|(el, _)| *el == n).map(|&(_, i)| i))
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
	ui.set_attr(d.dot, "data-status", c.status.clone());
	ui.set_text(d.name, &c.name);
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
	let left = (s.x + s.w / 2.0 - box_.x - w / 2.0).clamp(6.0, (box_.w - w - 6.0).max(6.0));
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
		ui.append(segs, s);
		t.segs.push(s);
	}
	for (seg, c) in t.segs.iter().zip(&t.cards) {
		ui.set_attr(*seg, "data-status", c.status.clone());
	}
}

/// Draws the selection, the panel and the row's state (see the module
/// docs).
fn draw<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	let sel = t.sel_index();
	let viewed = t.viewed_card();
	for (i, c) in t.cards.iter().enumerate() {
		ui.set_attr(c.el, "aria-selected", if Some(i) == sel { "true" } else { "false" });
		ui.toggle_class(c.el, "viewed", Some(i) == viewed);
	}
	match sel {
		Some(i) => ui.set_attr(d.strip, "aria-activedescendant", card_dom_id(&t.cards[i].id)),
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
	match sel {
		Some(i) if t.tier == Tier::Row => ui.set_text(d.idx, &format!("{}/{}", i + 1, t.cards.len())),
		_ => ui.set_text(d.idx, ""),
	}
	seat(ui, t, sel);
	window(ui, t);
}

/// The dots tier's floating card: while the pointer rests on a dot, or the
/// row holds the keyboard, the selected card sits in it over its dot (the
/// dot ringed); else every card is back in the strip.
fn seat<A: 'static>(ui: &mut Ui<A>, t: &Tray, sel: Option<usize>) {
	let Some(d) = t.dom.as_ref() else { return };
	let open = t.tier == Tier::Dots && (t.float_open || t.focused(ui));
	let dot = sel.and_then(|i| t.dotted.iter().find(|&&(_, c)| c == i).map(|&(el, _)| el));
	let open = open && dot.is_some();
	ui.toggle_class(d.root, "float-open", open);
	for &(el, _) in &t.dotted {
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
			let left = (at.x + at.w / 2.0 - root.x - w / 2.0).clamp(0.0, (root.w - w).max(0.0));
			let bottom = root.y + root.h - at.y + 8.0;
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

/// The dots tier's dots: one per card that runs, waits or failed, failed
/// first, then in display order; finished and stopped ones none. At most
/// [`MAX_DOTS`], then `…` naming how many more. Nothing at all without a
/// dot to draw, or in another tier.
fn sync_dots<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let Some((root, dots, more)) = t.dom.as_ref().map(|d| (d.root, d.dots, d.more)) else {
		return;
	};
	let mut wanted: Vec<usize> = (0..t.cards.len())
		.filter(|&i| t.cards[i].status == "failed")
		.collect();
	wanted.extend(
		(0..t.cards.len()).filter(|&i| matches!(t.cards[i].status.as_str(), "running" | "queued")),
	);
	let shown = t.tier == Tier::Dots && !t.phone && !t.off() && !ui.has_class(root, "sf-hidden");
	let total = if shown { wanted.len() } else { 0 };
	wanted.truncate(MAX_DOTS.min(total));
	while t.dotted.len() > wanted.len() {
		if let Some((el, _)) = t.dotted.pop() {
			ui.remove(el);
		}
	}
	while t.dotted.len() < wanted.len() {
		let el = ui.create(Tag::I);
		ui.add_class(el, "sf-tray-pip");
		#[expect(clippy::cast_precision_loss, reason = "a dot index")]
		ui.style(el).var("--i", t.dotted.len() as f32);
		ui.insert_before(dots, el, Some(more));
		t.dotted.push((el, 0));
	}
	for (slot, &i) in t.dotted.iter_mut().zip(&wanted) {
		slot.1 = i;
		let c = &t.cards[i];
		ui.set_attr(slot.0, "data-status", c.status.clone());
		ui.set_attr(slot.0, "role", "button");
		ui.set_attr(slot.0, "aria-label", format!("{}, {}", c.name, c.status));
	}
	t.hidden = total - wanted.len();
	ui.toggle_class(more, "sf-hidden", t.hidden == 0);
	ui.set_text(more, &format!("+{}", t.hidden));
	ui.set_attr(more, "title", format!("{} more", t.hidden));
	ui.set_attr(more, "aria-label", format!("{} more: show the cards", t.hidden));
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

/// Moves keyboard focus into the row, remembering where it was.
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
		&& let Some(&(_, first)) = t.dotted.first()
		&& !t.dotted.iter().any(|&(_, i)| Some(i) == t.sel_index())
	{
		t.sel = Some(t.cards[first].id.clone());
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
	// The header gives way by the tray's width: the todo's label under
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
	if squeeze != t.squeeze {
		t.squeeze = squeeze;
		ui.toggle_class(root, "bare", squeeze == Squeeze::Bare);
	}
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
/// the top of the tray's header (the tray's top without one), inside its
/// corners, instead of the composer's top edge, which the tray covers. In
/// the dots tier there is no tray to top: it stays on the composer, but
/// while the cards still fold it keeps to their top, or its labels would
/// lie over them. The
/// meter stays omp's node in the composer; the dock carries `.sf-tray-ctx`
/// and where to draw it, from the composer's box: `--sf-tray-lift` (up to
/// the header's top), `--sf-tray-ctx-l` and `--sf-tray-ctx-r` (the insets).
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
	let top = t
		.head
		.filter(|&h| ui.contains(h) && ui.has_class(h, "sf-tray-head"))
		.unwrap_or(d.root);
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
/// header and composer took, its dots in the status row. Whether any was
/// there.
fn unhook<A: 'static>(ui: &mut Ui<A>, dock: NodeId) -> bool {
	let mut changed = false;
	if ui.has_class(dock, "sf-tray-viewed") {
		ui.remove_class(dock, "sf-tray-viewed");
		changed = true;
	}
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
		for class in ["sf-tray-head", "sf-tray-dotted", "sf-tray-under"] {
			if ui.has_class(k, class) {
				ui.remove_class(k, class);
				changed = true;
			}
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
fn open_cards<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, sel: Option<usize>) {
	if !t.phone && !t.wants && !t.opened {
		t.opened = true;
		t.close_at = None;
	}
	apply(ui, t);
	if let Some(i) = sel.filter(|&i| i < t.cards.len()) {
		t.sel = Some(t.cards[i].id.clone());
	}
	take_focus(ui, t);
	draw(ui, t);
}

/// Shows the tier the room and the main agent ask for ([`Tray::shown_tier`]),
/// or nothing for a quiet tray nobody opened (`.off`), and marks the viewed
/// agent's card ([`mark`]).
fn apply<A: 'static>(ui: &mut Ui<A>, t: &mut Tray) {
	let tier = t.shown_tier();
	if tier != t.tier {
		set_tier(ui, t, tier);
	}
	let off = t.off();
	if let Some(root) = t.dom.as_ref().map(|d| d.root)
		&& ui.has_class(root, "off") != off
	{
		ui.toggle_class(root, "off", off);
		style_head(ui, t);
		sync_dots(ui, t);
	}
	mark(ui, t);
}

/// The status row before the tray as its header: joined (`.sf-tray-head`)
/// but in the dots tier, which draws its dots in it (`.sf-tray-dotted`);
/// neither while the tray shows nothing. [`sync`] sets them on every pass;
/// this keeps them with a tier the clock changes.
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
	let ours =
		joined && !t.phone && !t.off() && !t.cards.is_empty() && !ui.has_class(d.root, "sf-hidden");
	ui.toggle_class(head, "sf-tray-head", ours && t.tier != Tier::Dots);
	ui.toggle_class(head, "sf-tray-dotted", ours && t.tier == Tier::Dots);
}

/// Moves the tray to tier `tier`: the header joins it but in the dots tier,
/// which draws its dots in the header instead; the row tier starts
/// following the latest agent; a reorder under way and the floating card
/// end.
fn set_tier<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, tier: Tier) {
	let now = ui.now;
	drop_deal(ui, t, now);
	t.tier = tier;
	t.follow = tier == Tier::Row;
	t.followed = None;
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
/// it as its header, hooks the header's hover, and marks a tray that
/// something other than the composer follows. True when the DOM changed.
pub fn sync<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let doc = cx.doc();
	let tray = doc
		.get("dock")
		.and_then(|dock| doc.children(dock).find(|n| is_tray(n)));
	let Some(tray) = tray else {
		cx.st.tray = None;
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
	cx.st.tray = Some(id.clone());
	if !cx.st.tray_hooked {
		cx.st.tray_hooked = true;
		// A press outside the tray ends a finger's hold on the order at once.
		for region in cx.st.regions {
			cx.on_capture(region, EventKind::PointerDown, |st, ui, ev| {
				let Some(id) = st.tray.clone() else { return };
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
	let mut changed = false;
	// The agent omp shows: viewing it holds the cards open (opening them
	// when it starts) and marks its card ([`mark`]).
	let (agent, nested) = viewing(doc, crate::view::composer_node(cx.st, doc));
	let hid = cx.ui.has_class(dock, "sf-tray-viewed");
	let now = cx.ui.now;
	let mut off = false;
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
		t.viewing = agent;
		t.nested = nested;
		apply(cx.ui, t);
		off = t.off();
	}
	changed |= hid != cx.ui.has_class(dock, "sf-tray-viewed");
	let shown = !off && !cx.ui.has_class(el, "sf-hidden") && !cx.ui.has_class(el, "empty");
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
	for &k in &kids {
		let ours = shown && !phone && Some(k) == head;
		let on = ours && tier != Tier::Dots;
		if cx.ui.has_class(k, "sf-tray-head") != on {
			cx.ui.toggle_class(k, "sf-tray-head", on);
			changed = true;
		}
		// The dots tier leaves the header on its own, its dots in it; it
		// joins again when the pane grows.
		cx.ui.toggle_class(k, "sf-tray-dotted", ours && !on);
	}
	// The tray with its header always joins the composer: what omp docks
	// between them (its queue) shows above the header instead. The header
	// (or the tray), the tray, and the composer's child and what follows
	// it take `order: 1`; the ones in between keep their place before.
	let low_from = head
		.or(Some(el))
		.and_then(|h| kids.iter().position(|&k| k == h));
	let floor_at = floor.and_then(|f| kids.iter().position(|&k| k == f));
	let lift = shown && !phone && floor_at.is_some();
	for (i, &k) in kids.iter().enumerate() {
		let low = lift
			&& low_from.is_some_and(|from| i >= from)
			&& (at.is_some_and(|a| i <= a) || floor_at.is_some_and(|f| i >= f));
		if cx.ui.has_class(k, "sf-tray-low") != low {
			cx.ui.toggle_class(k, "sf-tray-low", low);
			changed = true;
		}
	}
	// Something docked right above the joined header (a queue): the header
	// keeps the context line's labels clear of it.
	if let Some(h) = head {
		let above = lift
			&& kids.iter().any(|&k| {
				!cx.ui.has_class(k, "sf-tray-low")
					&& !cx.ui.has_class(k, "sf-hidden")
					&& !cx.ui.has_class(k, "sf-void")
					&& !cx.ui.children(k).is_empty()
			});
		if cx.ui.has_class(h, "sf-tray-under") != above {
			cx.ui.toggle_class(h, "sf-tray-under", above);
			changed = true;
		}
	}
	// Without a composer under it the tray closes on its own bottom.
	let closed = floor.is_none();
	if cx.ui.has_class(el, "closed") != closed {
		cx.ui.toggle_class(el, "closed", closed);
		changed = true;
	}
	// The dots live in the status row, before its todo.
	if let Some(dots) = tray_mut(cx.st, &id)
		.and_then(|t| t.dom.as_ref())
		.map(|d| d.dots)
	{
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
	cx.ui.toggle_class(el, "headed", shown && head.is_some());
	// The header's hover counts as the tray's.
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

/// The phone's chip (see the module docs): violet `N running ›` while
/// agents run, gray `Agents ›` while only finished ones remain, nothing
/// without agents.
fn chip<A: 'static>(ui: &mut Ui<A>, t: &Tray) {
	let Some(d) = t.dom.as_ref() else { return };
	ui.toggle_class(d.root, "phone", t.phone);
	let live = t
		.cards
		.iter()
		.filter(|c| c.agent && matches!(c.status.as_str(), "running" | "queued"))
		.count();
	let any = t.cards.iter().any(|c| c.agent || c.r#ref == "done");
	let (label, aria) = if live > 0 {
		(format!("{live} running ›"), "Agents running, open the agent hub")
	} else {
		(String::from("Agents ›"), "Open the agent hub")
	};
	ui.set_text(d.label, &label);
	ui.set_attr(d.chip, "aria-label", aria);
	ui.toggle_class(d.chip, "ag-live", live > 0);
	ui.toggle_class(d.chip, "sf-hidden", !t.phone || !any);
}

/// The phone's chip of tray node `id`, while it shows: the agents hub's way
/// in ([`crate::agents`]).
pub(crate) fn chip_el<A: 'static>(st: &State, ui: &Ui<A>, id: &str) -> Option<NodeId> {
	let t = st.nodes.get(id)?.get::<Tray>()?;
	let chip = t.dom.as_ref()?.chip;
	(t.phone && !ui.has_class(chip, "sf-hidden")).then_some(chip)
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
	}
	sync_segs(ui, t);
	sync_dots(ui, t);
}

/// Whether motion is reduced for the tray's element `el`.
fn still<A: 'static>(ui: &Ui<A>, el: NodeId) -> bool {
	ui.reduced_motion || ui.ancestors(el).any(|a| ui.has_class(a, "sf-still"))
}

/// The slots the row shows at rest ([`Tray::home`]): a page, or every card
/// that fits.
fn shown_slots(t: &Tray) -> std::ops::Range<usize> {
	if !t.over {
		return 0..t.cards.len();
	}
	let first = t.viewed_card().map_or(0, |i| centred(t, i));
	first..(first + t.per.max(1)).min(t.cards.len())
}

/// A card's lines (the element's children: head, doing, meta…).
fn lines<A: 'static>(ui: &Ui<A>, el: NodeId) -> Vec<NodeId> {
	ui.children(el).to_vec()
}

/// One keyframe of `props`.
fn frame(props: &[(Property, &str)]) -> KeyframeSpec {
	KeyframeSpec {
		offset: None,
		easing: None,
		props:  props.iter().map(|(p, v)| (*p, (*v).to_owned())).collect(),
	}
}

/// The first half of a reorder to `order`: in every shown slot about to
/// hold another card, that card's lines fade out where they stand.
fn roll_out<A: 'static>(ui: &mut Ui<A>, t: &Tray, order: &[String]) -> Vec<AnimId> {
	let mut outs = Vec::new();
	let ease_out = TimingFunction::CubicBezier(0.0, 0.0, 0.58, 1.0);
	for slot in shown_slots(t) {
		let c = &t.cards[slot];
		if order.get(slot) == Some(&c.id) {
			continue;
		}
		for line in lines(ui, c.el) {
			outs.push(ui.animate(
				line,
				vec![frame(&[(Property::Opacity, "1")]), frame(&[(Property::Opacity, "0")])],
				Timing {
					duration: OUT_MS,
					easing: ease_out,
					fill: Fill::Forwards,
					..Timing::default()
				},
			));
		}
	}
	outs
}

/// The second half: the order changes in place, and in every shown slot
/// that changed hands the new card's lines come in, left to right; an
/// agent that just acted settles from just above. Returns when the last
/// line has landed (ms).
fn roll_in<A: 'static>(
	ui: &mut Ui<A>,
	t: &Tray,
	before: &[String],
	promoted: &[String],
	now: f64,
) -> f64 {
	let mut end = now;
	let mut n = 0.0;
	for slot in shown_slots(t) {
		let c = &t.cards[slot];
		if before.get(slot) == Some(&c.id) {
			continue;
		}
		let actor = promoted.contains(&c.id);
		let (from, duration) = if actor {
			(format!("translateY(-{RISE_PX}px)"), ACTOR_MS)
		} else {
			(String::from("none"), IN_MS)
		};
		let delay = STAGGER_MS * n;
		n += 1.0;
		for line in lines(ui, c.el) {
			ui.animate(
				line,
				vec![
					frame(&[(Property::Opacity, "0"), (Property::Transform, &from)]),
					frame(&[(Property::Opacity, "1"), (Property::Transform, "none")]),
				],
				Timing {
					duration,
					delay,
					easing: stencil_kit::motion::OUT,
					fill: Fill::Backwards,
					..Timing::default()
				},
			);
		}
		end = end.max(now + delay + duration);
	}
	end
}

/// Drops the reorder under way (the user arrived): its lines come back and
/// its agents wait for the next one.
fn drop_deal<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, now: f64) {
	let Some(deal) = t.dealing.take() else { return };
	for id in deal.outs {
		ui.anim_cancel(id);
	}
	for agent in deal.promoted {
		t.buffer.insert(agent, t.latest);
	}
	t.buffered.get_or_insert(now);
}

/// Lands the reorder under way: the cards take its order where they stand.
fn land<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, now: f64) {
	let Some(deal) = t.dealing.take() else { return };
	for id in deal.outs {
		ui.anim_cancel(id);
	}
	let before: Vec<String> = t.cards.iter().map(|c| c.id.clone()).collect();
	reorder(ui, t, deal.order);
	t.reflowed = Some(now);
	if still(ui, t.dom.as_ref().map_or(ui.body(), |d| d.root)) {
		return;
	}
	let end = roll_in(ui, t, &before, &deal.promoted, now);
	if let Some(root) = t.dom.as_ref().map(|d| d.root) {
		ui.add_class(root, "deal");
	}
	t.deal_until = Some(end);
}

/// Puts the cards in `order` (node ids; any it misses keep theirs, after).
fn reorder<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, order: Vec<String>) {
	let mut cards = std::mem::take(&mut t.cards);
	let mut sorted = Vec::with_capacity(cards.len());
	for id in &order {
		if let Some(i) = cards.iter().position(|c| c.id == *id) {
			sorted.push(cards.remove(i));
		}
	}
	sorted.append(&mut cards);
	t.order = sorted.iter().map(|c| c.id.clone()).collect();
	t.cards = sorted;
	t.sel = t.rest_card();
	if let Some(strip) = t.dom.as_ref().map(|d| d.strip) {
		arrange(ui, t, strip);
	}
	draw(ui, t);
}

/// The order at rest (see the module docs): lands or starts a reorder the
/// buffered operations ask for once the row is home. Returns when it next
/// needs a call.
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
	if let Some(deal) = &t.dealing {
		if now < deal.at {
			return Some(deal.at);
		}
		land(ui, t, now);
		return t.deal_until;
	}
	let ready = t.ready()?;
	if now < ready {
		return Some(ready);
	}
	let (order, promoted) = t.reordered();
	t.buffer.clear();
	t.buffered = None;
	if order == t.order {
		return None;
	}
	if still(ui, strip) || t.tier != Tier::Full {
		reorder(ui, t, order);
		t.reflowed = Some(now);
		return None;
	}
	let outs = roll_out(ui, t, &order);
	let at = now + OUT_MS;
	t.dealing = Some(Deal { order, promoted, at, outs });
	Some(at)
}

/// Follows the clock: when the interaction ends the selection goes back to
/// the first card and the row to its start. Returns when it next needs a
/// call.
pub fn tick<A: 'static>(ui: &mut Ui<A>, st: &mut State, now: f64) -> Option<f64> {
	let id = st.tray.clone()?;
	let t = tray_mut(st, &id)?;
	let mut next: Option<f64> = None;
	let mut due = |at: Option<f64>| {
		if let Some(at) = at {
			next = Some(next.map_or(at, |n: f64| n.min(at)));
		}
	};
	if let Some(until) = t.deal_until {
		if now >= until {
			t.deal_until = None;
			if let Some(root) = t.dom.as_ref().map(|d| d.root) {
				ui.remove_class(root, "deal");
			}
		} else {
			due(Some(until));
		}
	}
	if let Some(at) = t.float_close {
		if now >= at {
			t.float_close = None;
			t.float_open = false;
			draw(ui, t);
		} else {
			due(Some(at));
		}
	}
	if t.phone {
		return next;
	}
	// The cards follow the main agent and what is live once they settled.
	let want = t.want();
	if want != t.wants {
		let at = t.want_since + if want { CARDS_IN_MS } else { CARDS_OUT_MS };
		if now >= at {
			t.wants = want;
			// Folding under the user waits until they leave.
			if !want && t.user_in(ui) {
				t.opened = true;
				t.close_at = None;
			}
			apply(ui, t);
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
				apply(ui, t);
			} else {
				due(Some(at));
			}
		}
	}
	if t.interacting(ui, now) {
		t.rested = false;
		drop_deal(ui, t, now);
		if t.gliding {
			// The user took the row over: the glide home stops where it is.
			t.gliding = false;
			if let Some(strip) = t.dom.as_ref().map(|d| d.strip) {
				let left = ui.node(strip).scroll[0];
				ui.scroll_to(strip, left, 0.0, ScrollBehavior::Instant);
			}
		}
		due(t.rest_at(now));
		return next;
	}
	if t.tier == Tier::Row {
		// One line follows the latest agent instead of reordering.
		t.buffer.clear();
		t.buffered = None;
		due(follow(ui, t, now));
		return next;
	}
	if !t.rested {
		t.rested = true;
		t.sel = t.rest_card();
		draw(ui, t);
	}
	due(rest(ui, t, now));
	next
}

/// The row tier at rest: its line shows the viewed agent's card while the
/// user views one, else the agent that acted last, moving at most every
/// [`FLOOR_MS`], until the user touches it (then the line stays where they
/// left it). Returns when it next needs a call.
fn follow<A: 'static>(ui: &mut Ui<A>, t: &mut Tray, now: f64) -> Option<f64> {
	if !t.follow {
		if t.sel_index().is_none() {
			t.sel = t.rest_card();
			draw(ui, t);
		}
		return None;
	}
	if let Some(i) = t.viewed_card() {
		if t.sel_index() != Some(i) {
			t.sel = Some(t.cards[i].id.clone());
			draw(ui, t);
		}
		return None;
	}
	let latest = t
		.cards
		.iter()
		.filter(|c| c.agent)
		.max_by(|a, b| {
			let at = |c: &Card| t.acted.get(&c.id).copied().unwrap_or(f64::MIN);
			at(a).total_cmp(&at(b))
		})
		.or_else(|| t.cards.first())
		.map(|c| c.id.clone());
	if latest.is_none() || latest == t.sel {
		return None;
	}
	if let Some(at) = t.followed.map(|f| f + FLOOR_MS).filter(|&at| now < at) {
		return Some(at);
	}
	let first = t.followed.is_none();
	t.followed = Some(now);
	t.sel = latest;
	draw(ui, t);
	// The new line comes in where the old one was, from just below.
	if !first
		&& let Some(i) = t.sel_index()
		&& !still(ui, t.cards[i].el)
	{
		for line in lines(ui, t.cards[i].el) {
			ui.animate(
				line,
				vec![
					frame(&[(Property::Opacity, "0"), (Property::Transform, "translateY(4px)")]),
					frame(&[(Property::Opacity, "1"), (Property::Transform, "none")]),
				],
				Timing { duration: 200.0, easing: stencil_kit::motion::OUT, ..Timing::default() },
			);
		}
	}
	None
}

/// Whether keyboard focus is in tray `id`'s row.
pub fn focused<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	st.tray
		.as_deref()
		.and_then(|id| st.nodes.get(id))
		.and_then(|m| m.get::<Tray>())
		.is_some_and(|t| t.focused(ui))
}
