//! The Notification Center: what panes did out of sight and what works now.
//!
//! ⇧⌘I, the bell badge and the palette ("Show needs-attention inbox") open a
//! full-height column of platters at the window's right edge, over the stage
//! (it never pushes it; the column itself paints nothing), listing what panes
//! did out of sight ([`crate::inbox`]) and what works now, across every tab
//! and session.
//!
//! The badge sits at the end of the `#tabbar` tools ([`badge`]); it
//! carries the count in
//! a pen-orange pip and toggles the column. Rail's column draws it as a
//! row like New tab and Files above it: the bell, Inbox, the count and the
//! shortcut. Studio with vertical tabs, whose bar is the column's head row,
//! keeps a second badge at the column's foot ([`foot_badge`]) and shows that
//! one.
//!
//! The column has three sections, top to bottom, each shown only while it
//! has something:
//! - **Needs you** ("stays until answered"): every live needs-you item, put off
//!   and snoozed ones included, as the stage's stacks show them: the needs-you
//!   surface mounts them into [`needs_host`] ([`super::needs`]).
//! - **Working**, like Live Activities: one compact row per pane whose program
//!   works (it says so, or reports progress, or works on Carly's prompt): its
//!   app icon, tab, current step and a progress bar (indeterminate without a
//!   percentage). Enter or a click goes there.
//! - **Notification Center**, with × to clear it: a tab that rang the bell
//!   [`crate::inbox::CHATTY`] times gets a card asking to Keep it or Mute this
//!   tab; then the history: the inbox entries that are not needs-you items
//!   (finishes, bells), grouped per tab as stacks, newest first. A stack shows
//!   its newest card with up to two edges behind it and a count; a click (or
//!   Space, →) unfolds it under a header with Show less and ×.
//!
//! The footer opens Settings › Agents (its notifications) and closes the
//! column. Esc, × or a press outside closes it too, giving the keyboard back.
//!
//! ⇧⌘I first moves the keyboard to the stage's stacks when they show; there,
//! it opens the column keeping their selection; open, it closes it
//! ([`shortcut`]).
//!
//! Keys, while the list has focus: in Needs you the needs-you surface takes
//! them ([`super::needs::key`]) until they leave it above or below; elsewhere
//! ↑↓ (j/k, ⌃P/⌃N) move the selection
//! across rows and sections, a folded stack being one stop, Home/End; Space
//! or → unfolds a stack, Space or ← on an unfolded group's card folds it;
//! Enter picks (goes to the pane, or Keep on a chatty tab); ⌫ dismisses the
//! selected card (or a folded stack's every card), ⌘⌫ its whole group; Esc
//! folds an unfolded group, then closes. Nothing is modal: the terminals keep
//! running underneath and the column follows the log while open. Every row is
//! a stable element keyed by what it shows (cards by pane and kind of entry,
//! groups by tab), so a change moves and fills rows instead of rebuilding
//! them.
//!
//! On the desktop a banner announces only completed work
//! ([`super::banners`]); the badge counts an entry once its banner has
//! landed in the bell ([`land`]), and opening the column puts every banner
//! away. The phone keeps its Attention sheet ([`super::attention`]).
//!
//! The needs-you ladder runs here too ([`sync_ladder`]): a wait that turns
//! [`RING_MS`] old rings its pane (`stage.rs`), and one that turns
//! [`BUMP_AT_MS`] bumps the bell once.
//!
//! Motion: the column slides in from the window's edge and back out, its
//! sections setting off one after another (`inbox.css`; closed, it stays
//! drawn for its exit, [`needs_host`] included). A change of what it lists
//! is carried from where rows showed ([`settle`]): a stack unfolds and folds
//! card by card on the needs-you stacks' spring ([`SPRING`], staggered
//! [`STAGGER_MS`]), rows glide as others come and go, new ones arrive from
//! the right ([`arrive`]), dismissed ones slide away to the right one after
//! another and what went by itself fades ([`depart`]); the sections under
//! Needs you follow its height ([`shift_sections`]). The keys' selection is
//! one hairline gliding from row to row ([`sync_ring`]). Every travel starts
//! from where things show, on the document's clock, and no key waits for one.
//!
//! A pane counts as read once it has stayed in sight (focused, its window in
//! front) for [`READ_MS`] ([`sync_sight`]): tabs and sessions passed through
//! on the way elsewhere (⇧⌘], a session switch) keep their alerts and
//! entries.

use std::time::Duration;

use stencil_effects::glyph::DocumentGlyphEffects as _;
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_kit::{
	Kbds, Popover, PopoverAnchor, PopoverDismiss, PopoverFocus, PopoverHandle,
	motion::{self, Frame, fling::SpringParams, frames, spring_frames, timing},
};
use stencil_term::{ProgressState, status::State};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, TimerId, Ui,
	anim::{AnimId, Fill, Timing},
	css::{Length, Property as P, TimingFunction},
	gfx::Rect,
	ui,
};
use stencil_window::grammar::Grammar;

use super::{
	Tern, banners,
	commands::Command,
	deck::Card,
	menus,
	needs::{self, At, Edge},
	palette, picker, prefs, stage, summon, vtabs,
};
use crate::{
	inbox::{Entry, Kind, done_detail, exited_detail, line, needs_you, phrase},
	needs::{Key as NeedKey, Shelf},
	session::{Alert, Session},
	settings::Layout,
};

/// How long the bell swings when a banner lands in it (ms).
const SWING_MS: f64 = 720.0;
/// How long the count pip bumps when a banner lands (ms).
const BUMP_MS: f64 = 360.0;
/// How long a pane stays in sight before what it did counts as read (ms).
const READ_MS: f64 = 1_000.0;
/// Most edges a folded stack shows behind its front card.
const EDGES: usize = 2;
/// How long a pane waits on you before it wears the attention ring while it
/// shows unfocused (ms; stage.css `.attn-waiting`).
pub(super) const RING_MS: f64 = 30_000.0;
/// How long a pane waits on you before the bell bumps once (ms).
const BUMP_AT_MS: f64 = 120_000.0;
/// The spring the column's rows travel on, the needs-you stacks' own: its
/// perceptual duration (s) and bounce. `inbox.css` spells it
/// `spring(420ms, 0.12)`.
const SPRING: (f64, f64) = (0.42, 0.12);
/// How long after the card before it a stack's card sets off as the stack
/// unfolds or folds, and a swept row after the one above it (ms).
const STAGGER_MS: f64 = 30.0;
/// Most stagger steps: the tail of a long stack sets off together.
const STAGGER_MAX: usize = 6;
/// How far under the card before it a folded stack's edge rests, a level
/// (px; `inbox.css` `.e1`, `.e2`).
const EDGE_PX: f64 = 8.0;
/// How dim a folded stack's edges rest, by level (`inbox.css` `.e1`, `.e2`).
const EDGE_DIM: [f64; EDGES] = [0.84, 0.62];
/// How far right of its place a new row sets off (px).
const ARRIVE_PX: f64 = 28.0;
/// How far right a dismissed row slides as it fades (px).
const SWEEP_PX: f64 = 44.0;
/// How long a dismissed row takes to slide away (ms).
const SWEEP_MS: f64 = 220.0;
/// How long a row that went by itself (seen, closed, done working) fades
/// (ms).
const FADE_MS: f64 = 160.0;
/// How much a folded stack's count swells as a card joins the stack.
const COUNT_BUMP: f64 = 1.18;
/// The house curve for what leaves (`--ease`).
const EASE: TimingFunction = TimingFunction::CubicBezier(0.2, 0.7, 0.2, 1.0);

/// A mounted count badge.
#[derive(Clone, Copy, Debug, Default)]
struct Badge {
	/// The button.
	button: NodeId,
	/// The count pip (`[hidden]` while nothing needs attention).
	pip:    NodeId,
}

/// One entry as the Notification Center and its banner
/// ([`super::banners`]) show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
	/// The entry's sequence number.
	pub(super) seq:    u64,
	/// Its pane.
	pub(super) pane:   u64,
	/// What happened.
	pub(super) alert:  Alert,
	/// What the pane is called: the name you gave its tab when it is alone
	/// there, else its own label (never another pane's title through its
	/// tab's).
	pub(super) label:  String,
	/// One line of detail.
	pub(super) detail: String,
	/// Repeats since the pane was seen.
	pub(super) count:  u32,
	/// How long ago (live sessions only).
	pub(super) ago:    Option<String>,
	/// Its pane waits in a session's parked deck, out of every tab: the
	/// row says so and going there deals the pane out.
	pub(super) parked: bool,
}

impl Row {
	/// Entry `e` as shown; `None` once its pane is gone.
	pub(super) fn of(s: &Session, e: &Entry) -> Option<Self> {
		Some(Self {
			seq:    e.seq,
			pane:   e.pane,
			alert:  e.alert,
			label:  label(s, e.pane)?,
			detail: e.detail.clone(),
			count:  e.count,
			parked: s.parked(e.pane),
			ago:    e.at.map(|at| {
				stencil_time::ago(
					i64::try_from(at.elapsed().as_secs()).unwrap_or(i64::MAX),
					0,
					stencil_time::Format {
						max: stencil_time::Unit::Day,
						..stencil_time::Format::COMPACT
					},
				)
			}),
		})
	}

	/// The line beside the label and whether it is a machine string
	/// ([`crate::inbox::line`]).
	pub(super) fn line(&self) -> (String, bool) {
		line(self.alert, &self.label, &self.detail)
	}

	/// Its card's key.
	const fn key(&self) -> CardKey {
		(self.pane, Kind::of(self.alert))
	}
}

/// What pane `pane` is called: the name you gave its tab when it is alone
/// there, else its own label; `None` once it is gone.
fn label(s: &Session, pane: u64) -> Option<String> {
	let own = s.pane(pane)?.label();
	Some(
		s.pane_tab(pane)
			.filter(|tab| tab.root.leaves().len() == 1)
			.and_then(|tab| tab.name.clone())
			.unwrap_or(own),
	)
}

/// Where history cards group: their pane's tab, or the pane alone while it
/// is parked out of every tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Owner {
	/// A tab.
	Tab(u64),
	/// A parked pane.
	Parked(u64),
}

/// A history card's key: its pane and the kind of its entry (a repeat takes
/// the entry's place and keeps the card).
type CardKey = (u64, Kind);

/// One history card as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// The entry.
	row:     Row,
	/// The pane's session's name when it is not the current one, else empty.
	session: String,
	/// The pane's app icon.
	face:    Option<Card>,
}

/// One tab's history stack.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Group {
	/// Its tab (or parked pane).
	owner:   Owner,
	/// The tab's title.
	title:   String,
	/// The tab's session's name when it is not the current one, else empty.
	session: String,
	/// Its cards, newest first.
	cards:   Vec<Shown>,
	/// Unfolded.
	open:    bool,
}

impl Group {
	/// Whether it shows as one folded stack.
	const fn folded(&self) -> bool {
		self.cards.len() > 1 && !self.open
	}
}

/// One working pane's row as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Work {
	/// The pane.
	pane:     u64,
	/// What the pane is called ([`label`]).
	label:    String,
	/// What it is doing now (its status message), or empty.
	step:     String,
	/// How far it got (%); `None`: indeterminate.
	progress: Option<u8>,
	/// Its app icon.
	face:     Card,
}

/// A chatty tab's prompt as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chat {
	/// The tab.
	tab:   u64,
	/// Its title.
	label: String,
	/// The bells it rang.
	bells: u32,
	/// Its focused pane's app icon.
	face:  Option<Card>,
}

/// What the column shows besides the needs-you section.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct View {
	/// Working panes, in tab order.
	working: Vec<Work>,
	/// Chatty tabs.
	chatty:  Vec<Chat>,
	/// The history, newest group first.
	groups:  Vec<Group>,
}

impl View {
	/// The group card `key` is in.
	fn group_of(&self, key: CardKey) -> Option<&Group> {
		self
			.groups
			.iter()
			.find(|g| g.cards.iter().any(|c| c.row.key() == key))
	}

	/// The group of `owner`.
	fn group(&self, owner: Owner) -> Option<&Group> {
		self.groups.iter().find(|g| g.owner == owner)
	}

	/// What lays the column out: every row in order, a folded stack marked
	/// before its cards. Two views of one shape differ only in what their
	/// rows say, which moves nothing.
	fn shape(&self) -> Vec<Stop> {
		let mut rows: Vec<Stop> = self.working.iter().map(|w| Stop::Working(w.pane)).collect();
		rows.extend(self.chatty.iter().map(|c| Stop::Chatty(c.tab)));
		for g in &self.groups {
			if g.folded() {
				rows.push(Stop::Stack(g.owner));
			}
			rows.extend(g.cards.iter().map(|c| Stop::Card(c.row.key())));
		}
		rows
	}

	/// Its keyboard stops in order: working rows, chatty prompts, then each
	/// group's folded stack or its cards.
	fn stops(&self) -> Vec<Stop> {
		let mut stops: Vec<Stop> = self.working.iter().map(|w| Stop::Working(w.pane)).collect();
		stops.extend(self.chatty.iter().map(|c| Stop::Chatty(c.tab)));
		for g in &self.groups {
			if g.folded() {
				stops.push(Stop::Stack(g.owner));
			} else {
				stops.extend(g.cards.iter().map(|c| Stop::Card(c.row.key())));
			}
		}
		stops
	}
}

/// A place the selection can rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
	/// The Needs you section: the needs-you surface holds the selection.
	Needs,
	/// A working pane's row.
	Working(u64),
	/// A chatty tab's prompt.
	Chatty(u64),
	/// A folded history stack.
	Stack(Owner),
	/// A history card (alone, or in an unfolded group).
	Card(CardKey),
}

/// Where the selection starts as the column opens ([`open`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
	/// The first row.
	First,
	/// The needs-you section, keeping the selection the stage's stacks had.
	Needs,
}

/// A mounted working row.
#[derive(Debug)]
struct WorkNodes {
	/// The row.
	root:  NodeId,
	/// Its app icon.
	icon:  NodeId,
	/// The pane's label.
	label: NodeId,
	/// Its step.
	step:  NodeId,
	/// The percentage.
	pct:   NodeId,
	/// The progress bar's fill.
	fill:  NodeId,
	/// What it shows.
	shown: Option<Work>,
}

/// A mounted chatty prompt.
#[derive(Debug)]
struct ChatNodes {
	/// The card.
	root:  NodeId,
	/// Its app icon.
	icon:  NodeId,
	/// The tab's title.
	title: NodeId,
	/// What it says.
	body:  NodeId,
	/// What it shows.
	shown: Option<Chat>,
}

/// A mounted history group.
#[derive(Debug)]
struct GroupNodes {
	/// The group.
	root:    NodeId,
	/// Its header (shown while it is unfolded).
	head:    NodeId,
	/// Its header's title.
	title:   NodeId,
	/// Its header's session.
	session: NodeId,
	/// Its cards' container.
	cards:   NodeId,
	/// What its header shows.
	shown:   Option<(String, String)>,
}

/// A mounted history card.
#[derive(Debug)]
struct CardNodes {
	/// The card.
	root:  NodeId,
	/// Its app icon.
	icon:  NodeId,
	/// The count a folded stack's front card wears.
	count: NodeId,
	/// The pane's label.
	title: NodeId,
	/// The pane's session.
	sub:   NodeId,
	/// The repeat count, parked mark and age.
	meta:  NodeId,
	/// What happened.
	body:  NodeId,
	/// What it shows.
	shown: Option<Shown>,
}

/// The mounted badges and Notification Center, and their state.
#[derive(Debug, Default)]
pub struct Inbox {
	/// The open column.
	popover:   Option<PopoverHandle>,
	/// The column.
	root:      NodeId,
	/// The scrolling list holding the sections (the keyboard's home).
	list:      NodeId,
	/// The selection's hairline: one element laid over the selected row
	/// ([`sync_ring`]).
	ring:      NodeId,
	/// The hairline shows a row: its next move glides.
	ringed:    bool,
	/// The needs-you section.
	needs_sec: NodeId,
	/// What the needs-you surface mounts into ([`needs_host`]).
	needs:     NodeId,
	/// The Working section.
	work_sec:  NodeId,
	/// Its rows.
	work:      NodeId,
	/// The history section.
	hist_sec:  NodeId,
	/// Its chatty prompts.
	chats:     NodeId,
	/// Its groups.
	hist:      NodeId,
	/// The empty state.
	empty:     NodeId,
	/// The tab bar badge.
	bar:       Option<Badge>,
	/// The vertical tab column's badge ([`foot_badge`]).
	foot:      Option<Badge>,
	/// Showing.
	open:      bool,
	/// The selection.
	sel:       Option<Stop>,
	/// Its index in `stops`, kept for when it goes.
	at:        usize,
	/// The last selection came from the keys: it wears the ring.
	keyed:     bool,
	/// The keyboard stops in order, with their nodes.
	stops:     Vec<(Stop, NodeId)>,
	/// The node marked selected.
	marked:    Option<NodeId>,
	/// The unfolded history groups.
	unfolded:  HashSet<Owner>,
	/// Working rows by pane.
	works:     HashMap<u64, WorkNodes>,
	/// Chatty prompts by tab.
	chatting:  HashMap<u64, ChatNodes>,
	/// History groups by owner.
	groups:    HashMap<Owner, GroupNodes>,
	/// History cards by key.
	cards:     HashMap<CardKey, CardNodes>,
	/// What the column last showed.
	shown:     Option<View>,
	/// The count the badges last showed.
	badged:    Option<usize>,
	/// The pane in sight and, until it has stayed [`READ_MS`], the timer
	/// that marks it read ([`sync_sight`]).
	sight:     Option<(u64, Option<TimerId>)>,
	/// The pane Peek next waiting went to last.
	peeked:    Option<u64>,
	/// The Needs you section holds anything.
	needy:     bool,
	/// Waits past [`BUMP_AT_MS`] that bumped the bell.
	overdue:   Vec<NeedKey>,
	/// The timer for the ladder's next step, with its document time.
	ladder:    Option<(f64, TimerId)>,
	/// The rows' running travels ([`glide`], [`arrive`], [`shift_sections`]).
	glides:    HashMap<NodeId, AnimId>,
	/// What this sync took out of the list, to leave ([`depart`]).
	leavers:   Vec<Leaver>,
	/// What leaves next was dismissed by hand: it slides away to the right.
	swept:     bool,
	/// How tall Needs you stood when the sections under it last settled
	/// (window px; 0 while hidden).
	needs_h:   f32,
	/// The glide the sections under Needs you ride since its height last
	/// changed: when it set off (document ms) and from how far (px).
	shift:     Option<(f64, f64)>,
}

/// A row taken out of the list, on its way out ([`depart`]).
#[derive(Debug)]
struct Leaver {
	/// What was lifted out of the flow.
	root:  NodeId,
	/// Where it showed ([`Places`]).
	at:    Rect,
	/// What fades of it, each from how dim it showed: itself, or a group's
	/// header and cards (a platter under a fading parent loses its backdrop).
	parts: Vec<(NodeId, f64)>,
	/// Its parts go one after another (an unfolded group's cards) rather
	/// than as one (a row, a folded stack).
	apart: bool,
}

/// Where rows showed before a change, by node: window px with the list's
/// scroll taken out, so a scroll in between moves nothing.
type Places = HashMap<NodeId, Rect>;

/// How a new row comes in ([`arrive`]).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arrival {
	/// It just shows (a group's header, a stack's unseen cards).
	None,
	/// From the right.
	Slide,
	/// Out from under the front card of the folded stack it joins, down to
	/// its level.
	Tuck,
}

/// Mounts the tab bar's count badge into `parent` (before `before`, else
/// last).
pub fn badge(app: &mut Tern, parent: NodeId, before: Option<NodeId>) {
	let badge = build(app, parent);
	if before.is_some() {
		app.ui.insert_before(parent, badge.button, before);
	}
	app.inbox.bar = Some(badge);
}

/// Mounts the count badge at the foot of the vertical tab column
/// (`#sidebar`), which Studio shows in place of the tab bar's while its
/// tabs are vertical (`studio.css`).
pub fn foot_badge(app: &mut Tern, sidebar: NodeId) {
	let badge = build(app, sidebar);
	app.ui.add_class(badge.button, "tn-ib-foot");
	app.inbox.foot = Some(badge);
}

/// Builds a count badge as `parent`'s last child.
fn build(app: &mut Tern, parent: NodeId) -> Badge {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<button class="icon-btn tb-row tn-ib-badge" aria-label={tr!("phone.inbox.inbox")} aria-haspopup="dialog"
			aria-expanded="false" title={Command::Inbox.title()}
			on:click={|app: &mut Tern, _| pressed(app)} on:pointerdown={bell_hold}>
			<i:bell/>
			<span class="lbl">{tr!("phone.inbox.inbox")}</span>
			<span ref=pip class="tn-ib-pip" aria-hidden="true" hidden/>
			<Kbds keys={&Command::Inbox.keys()}/>
		</button>
	);
	app.inbox.badged = None;
	Badge { button: r.root, pip: r.pip }
}

/// A press on a badge toggles the Notification Center; opened so, its
/// selection wears no ring until the keys move it.
fn pressed(app: &mut Tern) {
	toggle(app);
	if app.inbox.open && app.inbox.keyed {
		app.inbox.keyed = false;
		select(app);
	}
}

/// The tab bar's badge, once mounted (the update pill sits before it).
pub fn badge_button(app: &Tern) -> Option<NodeId> {
	app.inbox.bar.map(|badge| badge.button)
}

/// The badge the chrome shows: the column's foot in Studio with vertical
/// tabs (`studio.css`), else the tab bar's.
fn current(app: &Tern) -> Option<Badge> {
	let foot = super::shell::layout(app) == Some(Layout::Studio) && vtabs::vertical(app);
	app.inbox.foot.filter(|_| foot).or(app.inbox.bar)
}

/// The shown badge's bell, once mounted: banners fly into it and it swings
/// as they land ([`land`]), wherever the badge's label puts it.
pub(super) fn bell(app: &Tern) -> Option<NodeId> {
	current(app).and_then(|badge| app.ui.children(badge.button).first().copied())
}

/// A long press on the bell (the phone): the Attention sheet with Carly's
/// field focused.
fn bell_hold(app: &mut Tern, ev: &mut Event) {
	if ev.button == PointerButton::Secondary && super::phone::on(app) {
		ev.prevent();
		ev.stop();
		super::attention::hold(app);
	}
}

/// How many entries need you: the bell's count (what banners still announce
/// joins it once they land).
pub fn needs(app: &Tern) -> usize {
	app.session.inbox.len().saturating_sub(banners::held(app))
}

/// Whether the Notification Center shows.
pub const fn is_open(app: &Tern) -> bool {
	app.inbox.open
}

/// The node the needs-you surface mounts its stacks into.
///
/// It is the Notification Center's "Needs you" section (shown while it holds
/// anything) while the column shows, its exit included: a column sliding out
/// keeps its cards. `None` once it is gone.
pub fn needs_host(app: &Tern) -> Option<NodeId> {
	let inbox = &app.inbox;
	let shows = inbox.open || (app.ui.contains(inbox.root) && motion::leaving(&app.ui, inbox.root));
	shows.then_some(inbox.needs)
}

/// Opens the Notification Center, or closes it when open; on the phone, the
/// Attention sheet ([`super::attention`]).
pub fn toggle(app: &mut Tern) {
	if super::phone::on(app) {
		super::attention::toggle(app);
		return;
	}
	if app.inbox.open {
		close(app);
	} else {
		open(app, Select::First);
	}
}

/// ⇧⌘I (palette "Show needs-attention inbox"): steps the keys toward the
/// Center.
///
/// Open, the Notification Center closes, the keyboard going back where it
/// was; with the keys in the stage's needs-you stacks, it opens keeping their
/// selection; else the keys move to the stacks when they show, and the Center
/// opens when they don't. On the phone, the Attention sheet.
pub fn shortcut(app: &mut Tern) {
	if super::phone::on(app) {
		super::attention::toggle(app);
	} else if app.inbox.open {
		close(app);
	} else if needs::focused(app) {
		open(app, Select::Needs);
	} else if !needs::focus(app) {
		open(app, Select::First);
	}
}

/// Opens the Notification Center with the keyboard in it.
///
/// The selection lands where `from` says; on the phone, the Attention sheet
/// opens instead. Input outside it and its badge (whose click toggles it)
/// closes it, and closing gives the keyboard back to what had it.
pub fn open(app: &mut Tern, from: Select) {
	if super::phone::on(app) {
		super::attention::open(app, false);
		return;
	}
	// The stage's selection, before the keys leave the stacks.
	let carried = match from {
		Select::Needs => needs::selected(app, Shelf::Stage),
		Select::First => None,
	};
	if app.inbox.open {
		close(app);
	}
	menus::close(app);
	palette::close(app);
	if picker::is_open(app) {
		picker::cancel(app);
	}
	// The history shows what the banners announce.
	banners::stow(app);
	let badge = current(app).map(|badge| badge.button);
	let popover = Popover::new()
		.anchor(PopoverAnchor::Point(stencil_math::Vec2::ZERO))
		.dismiss(PopoverDismiss::Light { invoker: badge })
		.focus(PopoverFocus::Restore)
		.role("dialog", tr!("phone.inbox.notification_center"))
		.on_close(closed)
		.open(&mut app.ui);
	let root = popover.root;
	mount(app, root);
	app.inbox.popover = Some(popover);
	app.inbox.open = true;
	app.inbox.sel = None;
	app.inbox.at = 0;
	app.inbox.keyed = true;
	app.inbox.marked = None;
	app.inbox.stops.clear();
	app.inbox.unfolded.clear();
	app.inbox.shown = None;
	app.inbox.needy = false;
	sync(app);
	place(app);
	let list = app.inbox.list;
	app.ui.focus(list);
	// The first row is Needs you's first card while it shows.
	let at = carried.map_or(At::First, At::Key);
	if (from == Select::Needs || app.inbox.needy) && needs::enter(app, Shelf::Center, at) {
		enter_needs(app);
	} else {
		// Opened from the keys, the first row wears the selection at once,
		// laid out where the column now stands.
		select(app);
	}
	// The stage's stacks leave for the column (they would show through it).
	app.render();
}

/// The selection moved into Needs you: the needs-you surface holds it.
fn enter_needs(app: &mut Tern) {
	app.inbox.sel = Some(Stop::Needs);
	app.inbox.keyed = true;
	select(app);
}

/// Where a key that reached the edge of Needs you takes the selection.
///
/// Past its foot to the next section's first row (above it there is
/// nothing: it stays on the first card), or out, closing the column; handled
/// there, the list takes the keys back, the selection staying in Needs you.
/// The needs-you surface calls it for keys that reach a card's button or
/// field.
pub fn needs_edge(app: &mut Tern, edge: Edge) {
	match edge {
		Edge::Handled => {
			if app.inbox.sel != Some(Stop::Needs) {
				enter_needs(app);
			}
			focus_list(app);
		},
		Edge::Above => {
			if needs::enter(app, Shelf::Center, At::First) {
				enter_needs(app);
			}
		},
		Edge::Below => {
			let next = app
				.inbox
				.stops
				.iter()
				.position(|&(s, _)| s == Stop::Needs)
				.map_or(0, |i| i + 1);
			if next < app.inbox.stops.len() {
				to_stop(app, next);
			} else if needs::enter(app, Shelf::Center, At::Last) {
				enter_needs(app);
			}
			focus_list(app);
		},
		Edge::Out => close(app),
		Edge::Ignored => {},
	}
}

/// Mounts the column's frame into the popover's `root`: the list with its
/// three sections and the empty state, then the footer.
fn mount(app: &mut Tern, root: NodeId) {
	let ui = &mut app.ui;
	ui.set_attr(root, "id", "inbox");
	ui.add_class(root, "tn-ib");
	let list = ui!(ui, root =>
		<div class="tn-ib-list" role="listbox" aria-label={tr!("phone.inbox.notification_center")} tabindex="0"/>
	)
	.root;
	ui.on(list, EventKind::KeyDown, keydown);
	let needs = ui!(ui, list =>
		<div class="tn-ib-sec needs" role="group" aria-label={tr!("phone.inbox.needs_you")} hidden>
			<div class="tn-ib-sh">
				<span class="tn-ib-st">{tr!("phone.inbox.needs_you")}</span>
				<span class="tn-ib-sn">{tr!("phone.inbox.stays_until_answered")}</span>
			</div>
			<div ref=host class="tn-ib-needs"/>
		</div>
	);
	let work = ui!(ui, list =>
		<div class="tn-ib-sec working" role="group" aria-label={tr!("phone.inbox.working")} hidden>
			<div class="tn-ib-sh">
				<span class="tn-ib-st">{tr!("phone.inbox.working")}</span>
				<span class="tn-ib-sn">{tr!("phone.inbox.live")}</span>
			</div>
			<div ref=rows class="tn-ib-work"/>
		</div>
	);
	let hist = ui!(ui, list =>
		<div class="tn-ib-sec history" role="group" aria-label={tr!("phone.inbox.notification_center")} hidden>
			<div class="tn-ib-sh">
				<span class="tn-ib-st">{tr!("phone.inbox.notification_center")}</span>
				<button class="tn-ib-clr" tabindex="-1" aria-label={tr!("phone.inbox.clear_notifications")}
					title={tr!("phone.inbox.clear_notifications")}
					on:click={|app: &mut Tern, _| clear_history(app)}><i:x/></button>
			</div>
			<div ref=chats class="tn-ib-chats"/>
			<div ref=groups class="tn-ib-hist"/>
		</div>
	);
	let empty = ui!(ui, list => <div class="tn-ib-none" hidden/>).root;
	let ring = ui!(ui, list => <div class="tn-ib-ring" aria-hidden="true"/>).root;
	Component::mount(
		stencil_kit::Empty::default()
			.kind(stencil_kit::EmptyKind::Presentation)
			.icon(Icon::Check)
			.title(tr!("phone.inbox.nothing_needs_you"))
			.body(tr!("phone.inbox.bells_long_commands_failed_exits_and_agents_waiting"))
			.skin(stencil_kit::EmptySkin {
				root: "tn-ib-empty",
				icon: "tn-ib-empty-ic",
				title: "tn-ib-empty-t",
				body: "tn-ib-empty-s",
				..Default::default()
			}),
		ui,
		empty,
	);
	ui!(ui, root =>
		<div class="tn-ib-ft">
			<button class="tn-ib-set" on:click={|app: &mut Tern, _| settings(app)}>{tr!("phone.inbox.notification_settings")}</button>
			<button class="tn-ib-close" aria-label={tr!("phone.inbox.close_center")} title={tr!("phone.inbox.close_center")}
				on:click={|app: &mut Tern, _| close(app)}><i:x/></button>
		</div>
	);
	stencil_kit::focus::contain(ui, root);
	// What grows Needs you over frames (a card opening on its grid row)
	// moves the sections under it by layout: only a height that changed at
	// once is a glide's to carry ([`shift_sections`]).
	ui.observe_size(needs.root, |app: &mut Tern, _, size| {
		if app.inbox.needy {
			app.inbox.needs_h = size.h;
		}
	});
	let inbox = &mut app.inbox;
	inbox.root = root;
	inbox.list = list;
	inbox.ring = ring;
	inbox.ringed = false;
	inbox.glides.clear();
	inbox.leavers.clear();
	inbox.swept = false;
	inbox.needs_h = 0.0;
	inbox.shift = None;
	inbox.needs_sec = needs.root;
	inbox.needs = needs.host;
	inbox.work_sec = work.root;
	inbox.work = work.rows;
	inbox.hist_sec = hist.root;
	inbox.chats = hist.chats;
	inbox.hist = hist.groups;
	inbox.empty = empty;
	inbox.works.clear();
	inbox.chatting.clear();
	inbox.groups.clear();
	inbox.cards.clear();
}

/// Closes the Notification Center and gives the keyboard back to what had
/// it before.
pub fn close(app: &mut Tern) {
	if let Some(popover) = app.inbox.popover.take() {
		popover.close(&mut app.ui);
		closed(app);
	}
}

/// Updates the inbox after the column is dismissed. The column stays drawn
/// for its exit (`inbox.css` `--leave`), no longer `#inbox`: one opened
/// meanwhile is.
fn closed(app: &mut Tern) {
	app.inbox.popover = None;
	app.inbox.open = false;
	let root = app.inbox.root;
	if app.ui.contains(root) {
		app.ui.remove_attr(root, "id");
	}
	app.render();
}

/// Opens Settings › Agents, where the notifications are set, in place of
/// the column.
fn settings(app: &mut Tern) {
	close(app);
	prefs::open(app, Some(prefs::Page::Agents));
}

/// Syncs the badge's count and, while open, the column.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("inbox_sync").entered();
	sync_sight(app);
	// An entry a banner still announces joins the count when it lands.
	let count = needs(app);
	if app.inbox.badged != Some(count) {
		let grew = app.inbox.badged.is_some_and(|n| count > n);
		app.inbox.badged = Some(count);
		sync_badges(app, count, grew);
	}
	let open = app.inbox.open || super::attention::is_open(app);
	for badge in [app.inbox.bar, app.inbox.foot].into_iter().flatten() {
		app.ui.toggle_class(badge.button, "on", open);
		app.ui
			.set_attr(badge.button, "aria-expanded", if open { "true" } else { "false" });
	}
	sync_ladder(app);
	if !app.inbox.open {
		return;
	}
	let swept = std::mem::take(&mut app.inbox.swept);
	let view = view(&app.session, &app.inbox.unfolded);
	// Rows travel only when the column lays out anew, never as it first
	// shows: where they show now, before anything changes.
	let first = app.inbox.shown.is_none();
	let reshaped = app
		.inbox
		.shown
		.as_ref()
		.is_some_and(|was| was.shape() != view.shape());
	let before = if reshaped {
		let rows = rows(app);
		places(app, rows)
	} else {
		Places::default()
	};
	needs::sync_center(app);
	let needs = app.needs.model.items().iter().any(|i| i.on(Shelf::Center));
	app.ui.set_attr(app.inbox.needs_sec, "hidden", !needs);
	let quiet = !needs && view == View::default();
	app.ui.set_attr(app.inbox.empty, "hidden", !quiet);
	// A card of Needs you the pointer selected there takes the selection.
	let held = needs && needs::selected(app, Shelf::Center).is_some();
	if held && app.inbox.sel != Some(Stop::Needs) {
		app.inbox.sel = Some(Stop::Needs);
		app.inbox.keyed = false;
		select(app);
	}
	if app.inbox.shown.as_ref() == Some(&view) && app.inbox.needy == needs {
		shift_sections(app, first);
		return;
	}
	app.inbox.needy = needs;
	sync_working(app, &view.working, &before);
	sync_chatty(app, &view.chatty, &before);
	sync_history(app, &view.groups, &before);
	let hist = view.chatty.is_empty() && view.groups.is_empty();
	app.ui.set_attr(app.inbox.hist_sec, "hidden", hist);
	let was = app.inbox.shown.replace(view);
	sync_stops(app);
	place(app);
	if let Some(was) = was.filter(|_| reshaped) {
		settle(app, &before, &was, swept);
	}
	shift_sections(app, first);
}

/// Follows the pane in sight (focused, its window in front): one that came
/// into sight is read once it stays [`READ_MS`] on the document clock, so a
/// hop through it on the way elsewhere leaves its alert and entries be.
/// Renders and app frames call it, and the window as its focus changes.
pub(super) fn sync_sight(app: &mut Tern) {
	let now = in_sight(app);
	if app.inbox.sight.map(|(pane, _)| pane) == now {
		return;
	}
	if let Some((_, Some(timer))) = app.inbox.sight.take() {
		app.ui.cancel_timer(timer);
	}
	app.inbox.sight = now.map(|pane| {
		let timer = app.ui.after(READ_MS, move |app: &mut Tern| read(app, pane));
		(pane, Some(timer))
	});
}

/// The pane in sight: the focused one, while its window has focus (as the
/// window heard it, and as its document did: a headless one hears it there
/// alone). A summoned pane is not read by being in sight: put off, its
/// entries stay; answered, they go ([`super::summon`]).
fn in_sight(app: &Tern) -> Option<u64> {
	let s = &app.session;
	(s.window_focused && app.ui.window_focused())
		.then(|| s.focus_id())
		.flatten()
		.filter(|&id| !s.is_summoned(id))
}

/// Pane `pane` stayed in sight [`READ_MS`]: its alert and entries go.
fn read(app: &mut Tern, pane: u64) {
	if app.inbox.sight.map(|(p, _)| p) != Some(pane) {
		return;
	}
	if in_sight(app) == Some(pane) {
		if let Some(sight) = app.inbox.sight.as_mut() {
			sight.1 = None;
		}
		app.session.seen();
		app.render();
	} else {
		// Out of sight since, with no render to notice: the next one starts
		// the wait for whatever is in sight then.
		app.inbox.sight = None;
	}
}

/// What the `alert` world command records on the focused pane happened out
/// of sight: the wait for the pane in sight to be read ends unread.
fn settle_sight(app: &mut Tern) {
	if let Some((_, timer)) = app.inbox.sight.as_mut()
		&& let Some(timer) = timer.take()
	{
		app.ui.cancel_timer(timer);
	}
}

/// Shows `count` on both badges. The pip pops in when it appears because the
/// count `grew` (shown at once otherwise), then rolls its digits as the
/// count changes.
fn sync_badges(app: &mut Tern, count: usize, grew: bool) {
	let keys = Command::Inbox.shortcut();
	let (title, label) = match count {
		0 => (
			tr!("phone.inbox.nothing_needs_you_shortcut", keys = &keys),
			tr!("phone.inbox.inbox").into_owned(),
		),
		n => (
			tr!("phone.inbox.need_attention_shortcut", count = n, keys = &keys,),
			tr!("phone.inbox.inbox_attention", count = n),
		),
	};
	let text = if count > 99 {
		String::from("99+")
	} else {
		count.to_string()
	};
	for badge in [app.inbox.bar, app.inbox.foot].into_iter().flatten() {
		let ui = &mut app.ui;
		ui.toggle_class(badge.button, "has", count > 0);
		ui.set_attr(badge.button, "title", title.clone());
		ui.set_attr(badge.button, "aria-label", label.clone());
		let appears = ui.attr(badge.pip, "hidden").is_some();
		ui.set_attr(badge.pip, "hidden", count == 0);
		if count == 0 {
			ui.remove_class(badge.pip, "pop");
			continue;
		}
		ui.set_text(badge.pip, &text);
		if appears {
			ui.clear_glyph_effects(badge.pip);
			ui.toggle_class(badge.pip, "pop", grew);
		}
	}
}

/// Takes in what a banner announced as it lands in the bell
/// ([`super::banners`]): the count grows (its pip pops in, or rolls its
/// digits and bumps) and the bell swings.
pub(super) fn land(app: &mut Tern) {
	let shown = current(app).is_some_and(|b| app.ui.attr(b.pip, "hidden").is_none());
	sync(app);
	ring(app, shown);
}

/// The needs-you ladder: a wait turning [`BUMP_AT_MS`] old bumps the bell
/// once; one timer renders at the next step any wait reaches (its pane's
/// ring at [`RING_MS`], the bump), none while nothing waits.
fn sync_ladder(app: &mut Tern) {
	let now = app.ui.now;
	let model = &app.needs.model;
	let waits: Vec<(NeedKey, f64)> = model
		.items()
		.iter()
		.filter(|i| matches!(i.key, NeedKey::Waits(pane) if model.waits(pane)))
		.map(|i| (i.key, i.since))
		.collect();
	app.inbox
		.overdue
		.retain(|k| waits.iter().any(|(w, _)| w == k));
	let mut crossed = false;
	let mut next: Option<f64> = None;
	for &(key, since) in &waits {
		for at in [since + RING_MS, since + BUMP_AT_MS] {
			if at > now {
				next = Some(next.map_or(at, |n| n.min(at)));
			}
		}
		if now - since >= BUMP_AT_MS && !app.inbox.overdue.contains(&key) {
			app.inbox.overdue.push(key);
			crossed = true;
		}
	}
	if app.inbox.ladder.map(|(at, _)| at) != next {
		if let Some((_, timer)) = app.inbox.ladder.take() {
			app.ui.cancel_timer(timer);
		}
		app.inbox.ladder = next.map(|at| {
			let timer = app.ui.after(at - now, |app: &mut Tern| {
				app.inbox.ladder = None;
				app.render();
			});
			(at, timer)
		});
	}
	if crossed {
		let shown = current(app).is_some_and(|b| app.ui.attr(b.pip, "hidden").is_none());
		ring(app, shown);
	}
}

/// Swings the shown badge's bell and, when its pip was `shown` already,
/// bumps the pip (a pip appearing pops in by itself).
fn ring(app: &mut Tern, shown: bool) {
	let Some(badge) = current(app) else {
		return;
	};
	let sway = TimingFunction::CubicBezier(0.37, 0.0, 0.63, 1.0);
	let tilt = |deg: f32| {
		Frame::new()
			.set(P::Transform, format!("rotate({deg}deg)"))
			.ease(sway)
	};
	if let Some(bell) = bell(app) {
		let keys = frames([0.0, 16.0, -13.0, 8.0, -4.0, 1.5, 0.0].map(tilt));
		app.ui
			.animate(bell, keys, timing(SWING_MS, TimingFunction::Linear, Fill::None));
	}
	// A pip appearing pops in by itself (`.pop`).
	if shown {
		let keys = frames([1.0, 1.32, 1.0].map(|s| {
			Frame::new()
				.set(P::Transform, format!("scale({s})"))
				.ease(sway)
		}));
		app.ui
			.animate(badge.pip, keys, timing(BUMP_MS, TimingFunction::Linear, Fill::None));
	}
}

/// What the column shows of session `s`, `unfolded` naming the open groups.
fn view(s: &Session, unfolded: &HashSet<Owner>) -> View {
	View { working: working(s), chatty: chatty(s), groups: history(s, unfolded) }
}

/// The panes whose program works, in tab order: it says it works, reports
/// progress, or works on the prompt Carly handed it.
fn working(s: &Session) -> Vec<Work> {
	let mut rows = Vec::new();
	for tab in &s.tabs {
		for id in tab.root.leaves() {
			let Some(p) = s.pane(id) else {
				continue;
			};
			let progress = p.progress();
			let busy = p.state() == Some(State::Working)
				|| p.carly_working()
				|| matches!(progress, Some((ProgressState::Set | ProgressState::Indeterminate, _)));
			if !busy {
				continue;
			}
			let step = p
				.status()
				.and_then(|r| r.msg.clone().or_else(|| r.title.clone()))
				.unwrap_or_default();
			rows.push(Work {
				pane: id,
				label: label(s, id).unwrap_or_default(),
				step,
				progress: match progress {
					Some((ProgressState::Set, pct)) => Some(pct.min(100)),
					_ => None,
				},
				face: Card { mark: None, ..Card::of(s, p) },
			});
		}
	}
	rows
}

/// The chatty tabs' prompts ([`crate::inbox::Inbox::chatty`]).
fn chatty(s: &Session) -> Vec<Chat> {
	s.inbox
		.chatty()
		.filter_map(|(id, bells)| {
			let tab = s.tabs.iter().find(|t| t.id == id)?;
			let face = s
				.pane(tab.focus)
				.map(|p| Card { mark: None, ..Card::of(s, p) });
			Some(Chat { tab: id, label: s.tab_title(tab), bells, face })
		})
		.collect()
}

/// The history: inbox entries that are no needs-you items (finishes,
/// bells), grouped per tab (a parked pane alone), the group with the newest
/// entry first, newest first within each.
fn history(s: &Session, unfolded: &HashSet<Owner>) -> Vec<Group> {
	let mut groups: Vec<Group> = Vec::new();
	for e in s.inbox.entries().iter().filter(|e| !needs_you(e.alert)) {
		let tab = s.pane_tab(e.pane);
		let owner = tab.map_or(Owner::Parked(e.pane), |t| Owner::Tab(t.id));
		let Some(row) = Row::of(s, e) else {
			continue;
		};
		let session = tab
			.map(|t| t.space)
			.or_else(|| s.parked_in(e.pane))
			.filter(|&id| id != s.space)
			.and_then(|id| s.space_of(id))
			.map_or_default(|sp| sp.name.clone());
		let face = s
			.pane(e.pane)
			.map(|p| Card { mark: None, ..Card::of(s, p) });
		let shown = Shown { row, session, face };
		match groups.iter_mut().find(|g| g.owner == owner) {
			Some(g) => g.cards.push(shown),
			None => groups.push(Group {
				owner,
				title: tab.map_or_else(|| shown.row.label.clone(), |t| s.tab_title(t)),
				session: shown.session.clone(),
				open: unfolded.contains(&owner),
				cards: vec![shown],
			}),
		}
	}
	groups
}

/// Puts `nodes` in `parent` in this order, moving only what is out of place.
fn order(ui: &mut Ui<Tern>, parent: NodeId, nodes: &[NodeId]) {
	for (i, &node) in nodes.iter().enumerate() {
		let at = ui.children(parent).get(i).copied();
		if at != Some(node) {
			ui.insert_before(parent, node, at);
		}
	}
}

/// The rows the column lays out, for [`places`]: section titles, working
/// rows, chatty prompts, and each group with its header and cards.
fn rows(app: &Tern) -> Vec<NodeId> {
	let (inbox, ui) = (&app.inbox, &app.ui);
	let mut nodes = Vec::new();
	for sec in [inbox.work_sec, inbox.hist_sec] {
		nodes.extend(ui.children(sec).first().copied());
	}
	nodes.extend(inbox.works.values().map(|n| n.root));
	nodes.extend(inbox.chatting.values().map(|n| n.root));
	for g in inbox.groups.values() {
		nodes.push(g.root);
		nodes.push(g.head);
	}
	nodes.extend(inbox.cards.values().map(|n| n.root));
	nodes
}

/// Where `node` shows now ([`Places`]), a travel under way included; `None`
/// while it shows nothing (hidden, or laid out at no size).
fn shown_at(app: &mut Tern, node: NodeId) -> Option<Rect> {
	let scroll = app.ui.node(app.inbox.list).scroll;
	let r = app.ui.rect(node);
	(r.w > 0.0 && r.h > 0.0).then(|| Rect::new(r.x + scroll[0], r.y + scroll[1], r.w, r.h))
}

/// Where `nodes` show now.
fn places(app: &mut Tern, nodes: Vec<NodeId>) -> Places {
	nodes
		.into_iter()
		.filter_map(|node| shown_at(app, node).map(|at| (node, at)))
		.collect()
}

/// The spring the rows travel on ([`SPRING`]).
fn spring() -> SpringParams {
	SpringParams::from_duration(SPRING.0, SPRING.1)
}

/// Stops `node`'s travel where it rests.
fn halt(app: &mut Tern, node: NodeId) {
	if let Some(anim) = app.inbox.glides.remove(&node) {
		app.ui.anim_cancel(anim);
	}
}

/// Has `node`, which showed at `from` and now rests at `to` ([`Places`]),
/// travel there on the rows' spring after `delay` ms, growing or shrinking
/// from the size it showed at when it is a `card` (one turning into a folded
/// stack's edge, or back; other rows only move). It rides `translate` and
/// `scale`, which stand before the row's own `transform`: a folded stack's
/// edge, `depth` levels under its front card (0: a row laid out in the
/// flow), keeps its pose, and the point a card turns about (its foot,
/// `inbox.css`) lands where it rests. Nothing starts for a row that shows
/// where it rests.
fn glide(app: &mut Tern, node: NodeId, from: Rect, to: Rect, card: bool, depth: usize, delay: f64) {
	let zoom = f64::from(app.ui.zoom_of(app.inbox.list).factor()).max(f64::EPSILON);
	// A card by its foot, where it turns; any other row by its corner.
	let hold = |r: Rect| {
		if card {
			(f64::from(r.x) + f64::from(r.w) * 0.5, f64::from(r.y) + f64::from(r.h))
		} else {
			(f64::from(r.x), f64::from(r.y))
		}
	};
	let (a, b) = (hold(from), hold(to));
	let d = ((a.0 - b.0) / zoom, (a.1 - b.1) / zoom);
	let grow = (f64::from(from.w / to.w) - 1.0, f64::from(from.h / to.h) - 1.0);
	let scales = card && (grow.0.abs() >= 0.002 || grow.1.abs() >= 0.002);
	if !scales && d.0.abs() < 0.5 && d.1.abs() < 0.5 {
		return;
	}
	// A scale about the row's foot scales its pose's drop too: that comes
	// back out of the travel.
	let pose = EDGE_PX * depth as f64;
	let p = spring();
	let (keys, ms) = spring_frames(p.k, p.c, |x, _, _| {
		let m = 1.0 - x;
		let (sx, sy) = (1.0 + grow.0 * m, 1.0 + grow.1 * m);
		let frame = Frame::new()
			.set(P::Translate, format!("{:.2}px {:.2}px", d.0 * m, d.1 * m + (1.0 - sy) * pose));
		if scales {
			frame.set(P::Scale, format!("{sx:.4} {sy:.4}"))
		} else {
			frame
		}
	});
	let run = Timing { delay, ..timing(ms, TimingFunction::Linear, Fill::Backwards) };
	let anim = app.ui.animate(node, keys, run);
	app.inbox.glides.insert(node, anim);
}

/// Brings new row `node` in on the rows' spring, fading in over the first
/// part of it to how dim it rests (`depth` levels under a folded stack's
/// front; 0: a row in the flow): from the right, or (a card joining a folded
/// stack behind its front) out from under the card before it.
fn arrive(app: &mut Tern, node: NodeId, how: Arrival, depth: usize) {
	let from = match how {
		Arrival::None => return,
		Arrival::Slide => (ARRIVE_PX, 0.0),
		Arrival::Tuck => (0.0, -EDGE_PX * depth as f64),
	};
	let dim = match depth {
		0 => 1.0,
		depth => EDGE_DIM[depth.min(EDGES) - 1],
	};
	let p = spring();
	let (keys, ms) = spring_frames(p.k, p.c, |x, _, _| {
		let m = 1.0 - x;
		Frame::new()
			.set(P::Translate, format!("{:.2}px {:.2}px", from.0 * m, from.1 * m))
			.set(P::Opacity, format!("{:.3}", dim * (x * 1.8).clamp(0.0, 1.0)))
	});
	let anim = app
		.ui
		.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::None));
	app.inbox.glides.insert(node, anim);
}

/// Takes `root`, which showed at `before`, out of its place to leave: lifted
/// out of the flow at once, so the rows after it close the gap while its
/// `parts` (each with how dim it showed) go, one after another when `apart`
/// ([`settle`] plays the exit and removes it). What showed nothing is
/// removed at once.
fn depart(app: &mut Tern, root: NodeId, parts: Vec<(NodeId, f64)>, apart: bool, before: &Places) {
	let Some(&at) = before.get(&root) else {
		app.ui.remove(root);
		return;
	};
	let list = app.inbox.list;
	let ui = &mut app.ui;
	ui.insert_before(list, root, None);
	ui.add_class(root, "gone");
	ui.set_attr(root, "inert", true);
	ui.set_attr(root, "aria-hidden", true);
	ui.remove_attr(root, "id");
	app.inbox.leavers.push(Leaver { root, at, parts, apart });
}

/// Plays the column's new layout from where its rows showed (`before`,
/// under the view `was`): every row that stays glides to where it rests now,
/// a stack that folded or unfolded card by card (unfolding front to back,
/// folding back to front, [`STAGGER_MS`] apart, the front card with the
/// first of them so the selection's hairline keeps to it); new rows arrive;
/// a folded stack a card joined bumps its count; what left goes
/// ([`depart`]): `swept` (dismissed by hand), sliding away to the right one
/// after another from the top, else fading where it stood.
fn settle(app: &mut Tern, before: &Places, was: &View, swept: bool) {
	// What still rode an earlier change stops: `before` saw where it showed.
	for &node in before.keys() {
		halt(app, node);
	}
	let list = app.inbox.list;
	let zoom = f64::from(app.ui.zoom_of(list).factor()).max(f64::EPSILON);
	// What left first, so nothing measures it in the flow.
	let mut leavers = std::mem::take(&mut app.inbox.leavers);
	leavers.sort_by(|a, b| a.at.y.total_cmp(&b.at.y));
	let origin = app.ui.rect(list);
	// Under reduced motion nothing slides: it fades where it stood.
	let slide = if swept && !app.ui.media_env().reduced_motion {
		SWEEP_PX
	} else {
		0.0
	};
	let ms = if swept { SWEEP_MS } else { FADE_MS };
	let mut nth = 0_usize;
	for Leaver { root, at, parts, apart } in leavers {
		app.ui
			.style(root)
			.set(P::Left, (f64::from(at.x - origin.x) / zoom) as f32)
			.set(P::Top, (f64::from(at.y - origin.y) / zoom) as f32)
			.set(P::Width, (f64::from(at.w) / zoom) as f32);
		let mut last = None;
		for (part, dim) in parts {
			let keys = frames([
				Frame::new()
					.set(P::Translate, "0px 0px")
					.set(P::Opacity, format!("{dim:.2}")),
				Frame::new()
					.set(P::Translate, format!("{slide}px 0px"))
					.set(P::Opacity, "0"),
			]);
			let delay = if swept {
				nth.min(STAGGER_MAX) as f64 * STAGGER_MS
			} else {
				0.0
			};
			let run = Timing { delay, ..timing(ms, EASE, Fill::Both) };
			last = Some(app.ui.animate(part, keys, run));
			nth += usize::from(apart);
		}
		nth += usize::from(!apart);
		match last {
			// The last part to set off is the last to go.
			Some(anim) => {
				app.ui.on_finish(anim, move |app: &mut Tern| {
					if app.ui.contains(root) {
						app.ui.remove(root);
					}
				});
			},
			None => {
				app.ui.remove(root);
			},
		}
	}
	// Then every row in order, with how it rests and comes in.
	// Each: the row, whether it is a card, its depth, its delay, its arrival.
	let mut steps: Vec<(NodeId, bool, usize, f64, Arrival)> = Vec::new();
	let mut bumps: Vec<NodeId> = Vec::new();
	{
		let inbox = &app.inbox;
		let Some(view) = inbox.shown.as_ref() else {
			return;
		};
		for sec in [inbox.work_sec, inbox.hist_sec] {
			if let Some(&title) = app.ui.children(sec).first() {
				steps.push((title, false, 0, 0.0, Arrival::None));
			}
		}
		let work = view
			.working
			.iter()
			.filter_map(|w| inbox.works.get(&w.pane))
			.map(|n| n.root);
		let chats = view
			.chatty
			.iter()
			.filter_map(|c| inbox.chatting.get(&c.tab))
			.map(|n| n.root);
		steps.extend(
			work
				.chain(chats)
				.map(|row| (row, false, 0, 0.0, Arrival::Slide)),
		);
		for g in &view.groups {
			let Some(nodes) = inbox.groups.get(&g.owner) else {
				continue;
			};
			steps.push((nodes.head, false, 0, 0.0, Arrival::None));
			let folded = g.folded();
			let old = was.group(g.owner);
			let turned = old.is_some_and(|old| old.folded() != folded);
			let last = (g.cards.len() - 1).min(STAGGER_MAX);
			for (i, c) in g.cards.iter().enumerate() {
				let Some(card) = inbox.cards.get(&c.row.key()) else {
					continue;
				};
				let depth = if folded { i.min(EDGES) } else { 0 };
				let step = i.min(STAGGER_MAX);
				let delay = match (turned && i > 0, folded) {
					(false, _) => 0.0,
					(true, false) => step as f64 * STAGGER_MS,
					(true, true) => (last - step) as f64 * STAGGER_MS,
				};
				let arrival = match depth {
					_ if i > EDGES && folded => Arrival::None,
					0 => Arrival::Slide,
					// A stack that is new comes in whole.
					_ if old.is_none() => Arrival::Slide,
					_ => Arrival::Tuck,
				};
				steps.push((card.root, true, depth, delay, arrival));
				if i == 0 && folded && old.is_some_and(|old| old.cards.len() < g.cards.len()) {
					bumps.push(card.count);
				}
			}
		}
	}
	for (node, card, depth, delay, arrival) in steps {
		match (before.get(&node).copied(), shown_at(app, node)) {
			(Some(from), Some(to)) => glide(app, node, from, to, card, depth, delay),
			(None, Some(_)) => arrive(app, node, arrival, depth),
			_ => {},
		}
	}
	for count in bumps {
		let keys = frames([1.0, COUNT_BUMP, 1.0].map(|s| {
			Frame::new()
				.set(P::Scale, format!("{s}"))
				.ease(TimingFunction::CubicBezier(0.37, 0.0, 0.63, 1.0))
		}));
		app.ui
			.animate(count, keys, timing(BUMP_MS, TimingFunction::Linear, Fill::None));
	}
}

/// Glides the sections under Needs you to where its new height puts them,
/// on the rows' spring from where they show. Needs you lays itself out at
/// once as its stacks fold, unfold, come and go (they travel inside it), so
/// the sections would jump; a card that opens grows it over frames, which
/// its size's observer follows ([`mount`]) and no glide answers. `first`:
/// the column just opened, nothing moves.
fn shift_sections(app: &mut Tern, first: bool) {
	app.ui.flush_layout();
	let h = if app.inbox.needy {
		app.ui.box_size(app.inbox.needs_sec).h
	} else {
		0.0
	};
	let was = std::mem::replace(&mut app.inbox.needs_h, h);
	if first || (h - was).abs() < 0.5 {
		return;
	}
	let zoom = f64::from(app.ui.zoom_of(app.inbox.list).factor()).max(f64::EPSILON);
	let p = spring();
	let now = app.ui.now;
	// What is left of the glide under way carries on.
	let left = app
		.inbox
		.shift
		.map_or(0.0, |(at, d)| -d * p.eval(-1.0, 0.0, (now - at) / 1000.0).0);
	let d = left + f64::from(was - h) / zoom;
	app.inbox.shift = Some((now, d));
	let (keys, ms) = spring_frames(p.k, p.c, |x, _, _| {
		Frame::new().set(P::Translate, format!("0px {:.2}px", d * (1.0 - x)))
	});
	for sec in [app.inbox.work_sec, app.inbox.hist_sec, app.inbox.empty] {
		halt(app, sec);
		let anim = app
			.ui
			.animate(sec, keys.clone(), timing(ms, TimingFunction::Linear, Fill::None));
		app.inbox.glides.insert(sec, anim);
	}
	// The selection's hairline goes with the row it is on.
	sync_ring(app);
}

/// Brings the Working rows to `rows`: new ones mount, gone ones leave from
/// where they showed (`before`), the rest fill and move.
fn sync_working(app: &mut Tern, rows: &[Work], before: &Places) {
	let keep: HashSet<u64> = rows.iter().map(|w| w.pane).collect();
	let gone: Vec<u64> = app
		.inbox
		.works
		.keys()
		.copied()
		.filter(|k| !keep.contains(k))
		.collect();
	for pane in gone {
		if let Some(n) = app.inbox.works.remove(&pane) {
			depart(app, n.root, vec![(n.root, 1.0)], false, before);
		}
	}
	let mut nodes = Vec::with_capacity(rows.len());
	for w in rows {
		if !app.inbox.works.contains_key(&w.pane) {
			mount_work(app, w.pane);
		}
		fill_work(app, w);
		nodes.extend(app.inbox.works.get(&w.pane).map(|n| n.root));
	}
	order(&mut app.ui, app.inbox.work, &nodes);
	app.ui
		.set_attr(app.inbox.work_sec, "hidden", rows.is_empty());
}

/// Mounts pane `pane`'s Working row: icon · label · step · percentage over
/// a progress bar. A click goes there.
fn mount_work(app: &mut Tern, pane: u64) {
	let host = app.inbox.work;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-wr" role="option" aria-selected="false">
			<span ref=icon class="tn-ib-wic" aria-hidden="true"/>
			<div class="tn-ib-wtx">
				<div class="tn-ib-wl">
					<span ref=label class="tn-ib-wn"/>
					<span ref=step class="tn-ib-ws"/>
					<span ref=pct class="tn-ib-wp"/>
				</div>
				<div class="tn-ib-bar" aria-hidden="true"><span ref=fill class="tn-ib-fill"/></div>
			</div>
		</div>
	);
	ui.set_attr(r.root, "id", format!("tn-ib-w-{pane}"));
	let stop = Stop::Working(pane);
	ui.on(r.root, EventKind::PointerMove, move |app: &mut Tern, _| hover(app, stop));
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| pick(app, stop));
	app.inbox.works.insert(pane, WorkNodes {
		root:  r.root,
		icon:  r.icon,
		label: r.label,
		step:  r.step,
		pct:   r.pct,
		fill:  r.fill,
		shown: None,
	});
}

/// Fills a Working row with `w` when it changed.
fn fill_work(app: &mut Tern, w: &Work) {
	let Some(n) = app.inbox.works.get(&w.pane) else {
		return;
	};
	let was = n.shown.as_ref();
	if was == Some(w) {
		return;
	}
	let ui = &mut app.ui;
	if was.is_none_or(|was| was.face != w.face) {
		ui.clear_children(n.icon);
		super::deck::mount(
			ui,
			n.icon,
			&super::deck::Deck { cards: vec![w.face], ..Default::default() },
			None,
		);
	}
	let label = w.face.beside(w.label.clone());
	ui.set_text(n.label, &label);
	let step = if w.step.is_empty() {
		tr!("phone.inbox.working_now").into_owned()
	} else {
		w.step.clone()
	};
	ui.set_text(n.step, &step);
	ui.set_text(n.pct, &w.progress.map_or_default(|p| format!("{p}%")));
	ui.toggle_class(n.root, "ind", w.progress.is_none());
	// The fill eases to its new share by itself (`inbox.css` `--v`).
	ui.style(n.fill)
		.var("--v", w.progress.map_or(0.0, f32::from) / 100.0);
	ui.set_attr(n.root, "aria-label", format!("{label} · {step}"));
	if let Some(n) = app.inbox.works.get_mut(&w.pane) {
		n.shown = Some(w.clone());
	}
}

/// Brings the chatty prompts to `chats`, a prompt that went leaving from
/// where it showed (`before`).
fn sync_chatty(app: &mut Tern, chats: &[Chat], before: &Places) {
	let keep: HashSet<u64> = chats.iter().map(|c| c.tab).collect();
	let gone: Vec<u64> = app
		.inbox
		.chatting
		.keys()
		.copied()
		.filter(|k| !keep.contains(k))
		.collect();
	for tab in gone {
		if let Some(n) = app.inbox.chatting.remove(&tab) {
			depart(app, n.root, vec![(n.root, 1.0)], false, before);
		}
	}
	let mut nodes = Vec::with_capacity(chats.len());
	for c in chats {
		if !app.inbox.chatting.contains_key(&c.tab) {
			mount_chat(app, c.tab);
		}
		fill_chat(app, c);
		nodes.extend(app.inbox.chatting.get(&c.tab).map(|n| n.root));
	}
	order(&mut app.ui, app.inbox.chats, &nodes);
}

/// Mounts tab `tab`'s chatty prompt: its icon, title and bell count, with
/// Keep and Mute this tab.
fn mount_chat(app: &mut Tern, tab: u64) {
	let host = app.inbox.chats;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-card tn-ib-chat" role="option" aria-selected="false">
			<span class="tn-ib-icw" aria-hidden="true"><span ref=icon class="tn-bn-ic tn-ib-ic"/></span>
			<div class="tn-ib-tx">
				<div class="tn-ib-hd"><span ref=title class="tn-ib-t"/></div>
				<div ref=body class="tn-ib-b"/>
				<div class="tn-ib-acts">
					<button class="tn-ib-act" tabindex="-1"
						on:click={move |app: &mut Tern, _| keep(app, tab)}>{tr!("phone.inbox.keep")}</button>
					<button class="tn-ib-act" tabindex="-1"
						on:click={move |app: &mut Tern, _| mute(app, tab)}>{tr!("phone.banners.mute_this_tab")}</button>
				</div>
			</div>
		</div>
	);
	ui.set_attr(r.root, "id", format!("tn-ib-k-{tab}"));
	let stop = Stop::Chatty(tab);
	ui.on(r.root, EventKind::PointerMove, move |app: &mut Tern, _| hover(app, stop));
	app.inbox.chatting.insert(tab, ChatNodes {
		root:  r.root,
		icon:  r.icon,
		title: r.title,
		body:  r.body,
		shown: None,
	});
}

/// Fills a chatty prompt with `c` when it changed.
fn fill_chat(app: &mut Tern, c: &Chat) {
	let Some(n) = app.inbox.chatting.get(&c.tab) else {
		return;
	};
	if n.shown.as_ref() == Some(c) {
		return;
	}
	let ui = &mut app.ui;
	banners::icon(ui, n.icon, c.face, Alert::Bell);
	let title = c
		.face
		.map_or_else(|| c.label.clone(), |f| f.beside(c.label.clone()));
	ui.set_text(n.title, &title);
	let body = tr!("phone.inbox.rang_the_bell_times", count = c.bells);
	ui.set_text(n.body, &body);
	ui.set_attr(n.root, "aria-label", format!("{title} · {body}"));
	if let Some(n) = app.inbox.chatting.get_mut(&c.tab) {
		n.shown = Some(c.clone());
	}
}

/// Brings the history to `groups`: groups and cards mount, fill and move by
/// key, and what went leaves from where it showed (`before`): a group whole,
/// a card of a group that stays by itself. A folded group's cards after its
/// front one become its edges.
fn sync_history(app: &mut Tern, groups: &[Group], before: &Places) {
	let keep: HashSet<Owner> = groups.iter().map(|g| g.owner).collect();
	let gone: Vec<Owner> = app
		.inbox
		.groups
		.keys()
		.copied()
		.filter(|k| !keep.contains(k))
		.collect();
	// The cards of a group that goes go with it.
	let doomed: HashSet<NodeId> = gone
		.iter()
		.filter_map(|owner| app.inbox.groups.get(owner))
		.map(|n| n.cards)
		.collect();
	let cards: HashSet<CardKey> = groups
		.iter()
		.flat_map(|g| g.cards.iter().map(|c| c.row.key()))
		.collect();
	let stale: Vec<CardKey> = app
		.inbox
		.cards
		.keys()
		.copied()
		.filter(|k| !cards.contains(k))
		.collect();
	for key in stale {
		let Some(n) = app.inbox.cards.remove(&key) else {
			continue;
		};
		if app.ui.parent(n.root).is_some_and(|p| doomed.contains(&p)) {
			continue;
		}
		// Behind a folded front nothing shows it leave.
		let edge = ["e1", "e2", "far"]
			.iter()
			.any(|class| app.ui.has_class(n.root, class));
		if edge {
			app.ui.remove(n.root);
		} else {
			depart(app, n.root, vec![(n.root, 1.0)], false, before);
		}
	}
	for owner in gone {
		let Some(n) = app.inbox.groups.remove(&owner) else {
			continue;
		};
		// What fades of it: an unfolded group's header parts and cards one
		// after another, a stack's front and edges as one.
		let folded = app.ui.has_class(n.root, "folded");
		let mut parts: Vec<(NodeId, f64)> = Vec::new();
		if app.ui.attr(n.head, "hidden").is_none() {
			parts.extend(app.ui.children(n.head).iter().map(|&part| (part, 1.0)));
		}
		for (i, &card) in app.ui.children(n.cards).iter().enumerate() {
			match i {
				0 => parts.push((card, 1.0)),
				_ if !folded => parts.push((card, 1.0)),
				i if i <= EDGES => parts.push((card, EDGE_DIM[i - 1])),
				_ => {},
			}
		}
		depart(app, n.root, parts, !folded, before);
	}
	let mut nodes = Vec::with_capacity(groups.len());
	for g in groups {
		if !app.inbox.groups.contains_key(&g.owner) {
			mount_group(app, g.owner);
		}
		let Some(n) = app.inbox.groups.get(&g.owner) else {
			continue;
		};
		let (root, host, bar) = (n.root, n.cards, n.head);
		let head = (g.title.clone(), g.session.clone());
		if n.shown.as_ref() != Some(&head) {
			let (title, session) = (n.title, n.session);
			app.ui.set_text(title, &head.0);
			app.ui.set_text(session, &head.1);
			app.ui.set_attr(root, "aria-label", head.0.clone());
			if let Some(n) = app.inbox.groups.get_mut(&g.owner) {
				n.shown = Some(head);
			}
		}
		let folded = g.folded();
		let open = g.open && g.cards.len() > 1;
		let ui = &mut app.ui;
		ui.toggle_class(root, "folded", folded);
		// Its header comes with it unfolding (its parts fade in by
		// themselves) and fades where it stood as it folds.
		if open != ui.has_class(root, "open") {
			ui.toggle_class(root, "open", open);
			if open {
				motion::stay(ui, bar);
				ui.set_attr(bar, "hidden", false);
			} else {
				motion::leave(ui, bar, move |ui: &mut Ui<Tern>| {
					ui.set_attr(bar, "hidden", true);
				});
			}
		}
		ui.style(root)
			.var("--edges", (g.cards.len() - 1).min(EDGES) * usize::from(folded));
		let mut row = Vec::with_capacity(g.cards.len());
		for (i, c) in g.cards.iter().enumerate() {
			let key = c.row.key();
			if !app.inbox.cards.contains_key(&key) {
				mount_card(app, host, key);
			}
			fill_card(app, key, c);
			let Some(n) = app.inbox.cards.get(&key) else {
				continue;
			};
			let ui = &mut app.ui;
			let front = i == 0;
			let edge = folded && !front;
			ui.toggle_class(n.root, "e1", edge && i == 1);
			ui.toggle_class(n.root, "e2", edge && i == 2);
			ui.toggle_class(n.root, "far", edge && i > EDGES);
			ui.set_attr(n.root, "aria-hidden", edge);
			let count = front && folded;
			ui.set_attr(n.count, "hidden", !count);
			ui.toggle_class(n.root, "counted", count);
			if count {
				ui.set_text(n.count, &g.cards.len().to_string());
			}
			if front && g.cards.len() > 1 {
				ui.set_attr(n.root, "aria-expanded", if folded { "false" } else { "true" });
			} else {
				ui.remove_attr(n.root, "aria-expanded");
			}
			if folded && front {
				let label = tr!("phone.inbox.stack_label", label = &g.title, count = g.cards.len());
				ui.set_attr(n.root, "aria-label", label);
			} else {
				let shown = n
					.shown
					.as_ref()
					.map(|s| (s.row.label.clone(), s.row.line().0));
				if let Some((label, line)) = shown {
					ui.set_attr(n.root, "aria-label", format!("{label} · {line}"));
				}
			}
			row.push(n.root);
		}
		order(&mut app.ui, host, &row);
		nodes.push(root);
	}
	order(&mut app.ui, app.inbox.hist, &nodes);
}

/// Mounts the group of `owner`: a header (title, session, Show less, ×)
/// shown while it is unfolded, over its cards.
fn mount_group(app: &mut Tern, owner: Owner) {
	let host = app.inbox.hist;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-grp" role="group">
			<div ref=head class="tn-ib-gh" hidden>
				<span ref=title class="tn-ib-gt"/>
				<span ref=session class="tn-ib-gs"/>
				<button class="tn-ib-less" tabindex="-1"
					on:click={move |app: &mut Tern, _| fold(app, owner, false)}>{tr!("phone.inbox.show_less")}</button>
				<button class="tn-ib-gx" tabindex="-1" aria-label={tr!("phone.inbox.clear_group")}
					title={tr!("phone.inbox.clear_group")}
					on:click={move |app: &mut Tern, _| dismiss_group(app, owner)}><i:x/></button>
			</div>
			<div ref=cards class="tn-ib-cards"/>
		</div>
	);
	app.inbox.groups.insert(owner, GroupNodes {
		root:    r.root,
		head:    r.head,
		title:   r.title,
		session: r.session,
		cards:   r.cards,
		shown:   None,
	});
}

/// Mounts card `key` into `host`: icon (with the count a folded stack's
/// front wears) · label, session, repeats, age · what happened · ×.
fn mount_card(app: &mut Tern, host: NodeId, key: CardKey) {
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-ib-card" role="option" aria-selected="false">
			<span class="tn-ib-icw" aria-hidden="true">
				<span ref=icon class="tn-bn-ic tn-ib-ic"/>
				<span ref=count class="tn-ib-cnt" hidden/>
			</span>
			<div class="tn-ib-tx">
				<div class="tn-ib-hd">
					<span ref=title class="tn-ib-t"/>
					<span ref=sub class="tn-ib-s"/>
					<span ref=meta class="tn-ib-meta"/>
				</div>
				<div ref=body class="tn-ib-b"/>
			</div>
			<button ref=x class="tn-ib-x" tabindex="-1" aria-label={tr!("phone.inbox.dismiss_2")} title={tr!("phone.inbox.dismiss_3")}><i:x/></button>
		</div>
	);
	let (pane, kind) = key;
	ui.set_attr(r.root, "id", format!("tn-ib-c-{pane}-{kind:?}"));
	ui.on(r.root, EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(stop) = card_stop(app, key) {
			hover(app, stop);
		}
	});
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(stop) = card_stop(app, key) {
			pick(app, stop);
		}
	});
	ui.on(r.x, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(stop) = card_stop(app, key) {
			dismiss(app, stop);
		}
	});
	app.inbox.cards.insert(key, CardNodes {
		root:  r.root,
		icon:  r.icon,
		count: r.count,
		title: r.title,
		sub:   r.sub,
		meta:  r.meta,
		body:  r.body,
		shown: None,
	});
}

/// Fills card `key` with `c` when it changed: as its banner showed it.
fn fill_card(app: &mut Tern, key: CardKey, c: &Shown) {
	let Some(n) = app.inbox.cards.get(&key) else {
		return;
	};
	let was = n.shown.as_ref();
	if was == Some(c) {
		return;
	}
	let ui = &mut app.ui;
	let row = &c.row;
	if was.is_none_or(|was| (was.face, was.row.alert) != (c.face, row.alert)) {
		banners::icon(ui, n.icon, c.face, row.alert);
	}
	let label = c
		.face
		.map_or_else(|| row.label.clone(), |f| f.beside(row.label.clone()));
	ui.set_text(n.title, &label);
	ui.set_text(n.sub, &c.session);
	let (line, machine) = row.line();
	if machine {
		machine_line(ui, n.body, &line);
	} else {
		ui.set_text(n.body, &line);
	}
	ui.clear_children(n.meta);
	if row.count > 1 {
		ui!(ui, n.meta => <span class="tn-ib-rep" title={tr!("phone.inbox.repeat_hint")}>{tr!("phone.inbox.repeated", count = row.count)}</span>);
	}
	if row.parked {
		ui!(ui, n.meta => <span class="tn-ib-pk" title={tr!("phone.inbox.parked_hint")}><i:cards/>{tr!("phone.inbox.parked")}</span>);
	}
	if let Some(ago) = &row.ago {
		ui!(ui, n.meta => <span class="tn-ib-ago">{ago.clone()}</span>);
	}
	ui.set_attr(
		n.root,
		"title",
		tr!("phone.inbox.item_title", what = phrase(row.alert), label = &label, detail = &line,),
	);
	if let Some(n) = app.inbox.cards.get_mut(&key) {
		n.shown = Some(c.clone());
	}
}

/// Fills `host` with a machine line (`cargo test · exit 1 · 12.3s`) part by
/// part: cut short, it gives way in its longest part (the command, a path:
/// `.give`) and keeps the facts beside it whole.
pub(super) fn machine_line(ui: &mut Ui<Tern>, host: NodeId, line: &str) {
	ui.clear_children(host);
	let longest = line.split(" · ").map(str::len).max().unwrap_or(0);
	let mut gave = false;
	for (i, part) in line.split(" · ").enumerate() {
		let text = if i == 0 {
			part.to_owned()
		} else {
			format!(" · {part}")
		};
		let span = ui!(ui, host => <span>{text}</span>).root;
		if !gave && part.len() == longest {
			gave = true;
			ui.add_class(span, "give");
		}
	}
}

/// An alert's icon and tone class.
pub(super) const fn look(alert: Alert) -> (Icon, &'static str) {
	match alert {
		Alert::Bell => (Icon::Bell, "bell"),
		Alert::Done(0) => (Icon::Check, "done"),
		Alert::Done(_) => (Icon::Warn, "failed"),
		Alert::Exited(_) => (Icon::Stop, "failed"),
		Alert::Waiting => (Icon::Message, "waiting"),
		Alert::Finished => (Icon::Check, "done"),
		Alert::Failed => (Icon::Warn, "failed"),
	}
}

/// The stop card `key` stands for: its folded stack's while it is in one
/// (an edge included), else its own.
fn card_stop(app: &Tern, key: CardKey) -> Option<Stop> {
	let g = app.inbox.shown.as_ref()?.group_of(key)?;
	Some(if g.folded() {
		Stop::Stack(g.owner)
	} else {
		Stop::Card(key)
	})
}

/// The node `stop` is drawn by: a folded stack's front card.
fn node_of(app: &Tern, stop: Stop) -> Option<NodeId> {
	let inbox = &app.inbox;
	match stop {
		Stop::Needs => Some(inbox.needs),
		Stop::Working(pane) => inbox.works.get(&pane).map(|n| n.root),
		Stop::Chatty(tab) => inbox.chatting.get(&tab).map(|n| n.root),
		Stop::Stack(owner) => {
			let key = inbox.shown.as_ref()?.group(owner)?.cards.first()?.row.key();
			inbox.cards.get(&key).map(|n| n.root)
		},
		Stop::Card(key) => inbox.cards.get(&key).map(|n| n.root),
	}
}

/// Takes the stops from what shows and keeps the selection on what it was
/// on: a stack that unfolded hands it to its front card, a card whose group
/// folded to the stack, one that went to whatever took its place.
fn sync_stops(app: &mut Tern) {
	let Some(view) = app.inbox.shown.as_ref() else {
		return;
	};
	let stops: Vec<Stop> = view.stops();
	let sel = app.inbox.sel.and_then(|sel| {
		if stops.contains(&sel) {
			return Some(sel);
		}
		match sel {
			Stop::Stack(owner) => view
				.group(owner)
				.and_then(|g| g.cards.first())
				.map(|c| Stop::Card(c.row.key())),
			Stop::Card(key) => view
				.group_of(key)
				.filter(|g| g.folded())
				.map(|g| Stop::Stack(g.owner)),
			Stop::Needs | Stop::Working(_) | Stop::Chatty(_) => None,
		}
	});
	let needy = app.inbox.needy;
	// Needs you is a stop only while it shows; the selection lands there by
	// entering it ([`enter_needs`]), never by falling back.
	let sel = sel
		.or_else(|| (needy && app.inbox.sel == Some(Stop::Needs)).then_some(Stop::Needs))
		.or_else(|| {
			stops
				.get(app.inbox.at.min(stops.len().saturating_sub(1)))
				.copied()
		});
	let needs = app.inbox.needs;
	app.inbox.stops = needy
		.then_some((Stop::Needs, needs))
		.into_iter()
		.chain(
			stops
				.into_iter()
				.filter_map(|s| node_of(app, s).map(|n| (s, n))),
		)
		.collect();
	if app.inbox.sel == Some(Stop::Needs) && sel != Some(Stop::Needs) {
		needs::leave(app, Shelf::Center);
	}
	app.inbox.sel = sel;
	select(app);
}

/// Marks the selected stop (its hairline shows while the keys moved it,
/// [`sync_ring`]) and, when the keys moved it, scrolls it into view.
fn select(app: &mut Tern) {
	let list = app.inbox.list;
	let at = app
		.inbox
		.sel
		.and_then(|sel| app.inbox.stops.iter().position(|&(s, _)| s == sel));
	// Needs you marks its own selection.
	let node = at
		.map(|i| app.inbox.stops[i])
		.filter(|&(s, _)| s != Stop::Needs)
		.map(|(_, n)| n);
	if let Some(i) = at {
		app.inbox.at = i;
	}
	let ui = &mut app.ui;
	if let Some(old) = app.inbox.marked.take()
		&& Some(old) != node
		&& ui.contains(old)
	{
		ui.set_attr(old, "aria-selected", "false");
	}
	ui.toggle_class(list, "kb", app.inbox.keyed);
	let Some(node) = node else {
		ui.remove_attr(list, "aria-activedescendant");
		sync_ring(app);
		return;
	};
	ui.set_attr(node, "aria-selected", "true");
	app.inbox.marked = Some(node);
	if let Some(id) = ui.attr(node, "id").and_then(|v| v.text().map(String::from)) {
		ui.set_attr(list, "aria-activedescendant", id);
	}
	if app.inbox.keyed {
		ui.scroll_into_view(node, ScrollBlock::Nearest);
	}
	sync_ring(app);
}

/// Lays the selection's hairline over the row the keys selected, where the
/// row rests: moving from another row it glides there (`inbox.css`
/// `.tn-ib-ring`), in step with a row traveling on the same spring
/// ([`glide`]); first shown, it lands in place. It fades while the pointer
/// leads or Needs you holds the selection (its cards draw their own).
fn sync_ring(app: &mut Tern) {
	let (ring, list) = (app.inbox.ring, app.inbox.list);
	let row = app
		.inbox
		.marked
		.filter(|&node| app.inbox.keyed && app.ui.contains(node));
	let Some(row) = row else {
		app.ui.remove_class(ring, "on");
		app.ui.remove_class(ring, "glide");
		app.inbox.ringed = false;
		return;
	};
	app.ui.flush_layout();
	let zoom = app.ui.zoom_of(list);
	let at = app.ui.offset_in(row, list);
	let size = app.ui.box_size(row);
	let ui = &mut app.ui;
	ui.style(ring)
		.var("--rx", Length::Px(zoom.local(at[0])))
		.var("--ry", Length::Px(zoom.local(at[1])))
		.var("--rw", Length::Px(zoom.local(size.w)))
		.var("--rh", Length::Px(zoom.local(size.h)));
	ui.add_class(ring, "on");
	if !app.inbox.ringed {
		// A style pass with it in place before it may travel.
		ui.flush_layout();
		ui.add_class(ring, "glide");
		app.inbox.ringed = true;
	}
}

/// The pointer rests on `stop`: it is selected, without the keys' ring.
fn hover(app: &mut Tern, stop: Stop) {
	if app.inbox.sel == Some(stop) && !app.inbox.keyed {
		return;
	}
	if app.inbox.sel == Some(Stop::Needs) {
		needs::leave(app, Shelf::Center);
	}
	app.inbox.sel = Some(stop);
	app.inbox.keyed = false;
	select(app);
}

/// Moves the selection `by` stops (negative: up), stopping at the ends.
fn step(app: &mut Tern, by: isize) {
	let n = app.inbox.stops.len();
	if n == 0 {
		return;
	}
	let at = app
		.inbox
		.sel
		.and_then(|sel| app.inbox.stops.iter().position(|&(s, _)| s == sel));
	let to = match at {
		Some(i) => i.saturating_add_signed(by).min(n - 1),
		None if by < 0 => n - 1,
		None => 0,
	};
	// Into Needs you from below: its last card.
	if app.inbox.stops.get(to).map(|&(s, _)| s) == Some(Stop::Needs) && by < 0 {
		if needs::enter(app, Shelf::Center, At::Last) {
			enter_needs(app);
		}
		return;
	}
	to_stop(app, to);
}

/// Selects stop number `i` from the keys (Needs you: its first card).
fn to_stop(app: &mut Tern, i: usize) {
	let stop = app.inbox.stops.get(i).map(|&(s, _)| s);
	if stop == Some(Stop::Needs) {
		if needs::enter(app, Shelf::Center, At::First) {
			enter_needs(app);
		}
		return;
	}
	if app.inbox.sel == Some(Stop::Needs) {
		needs::leave(app, Shelf::Center);
	}
	app.inbox.sel = stop;
	app.inbox.keyed = true;
	select(app);
}

/// Unfolds (`open`) or folds the group of `owner`, the selection following
/// it (to its front card, or to the stack).
fn fold(app: &mut Tern, owner: Owner, open: bool) {
	let front = app
		.inbox
		.shown
		.as_ref()
		.and_then(|v| v.group(owner))
		.and_then(|g| g.cards.first())
		.map(|c| c.row.key());
	if open {
		app.inbox.unfolded.insert(owner);
		app.inbox.sel = front.map(Stop::Card);
	} else {
		app.inbox.unfolded.remove(&owner);
		app.inbox.sel = Some(Stop::Stack(owner));
	}
	app.render();
	focus_list(app);
}

/// The group of the card `stop` is, while unfolded.
fn open_group(app: &Tern, stop: Stop) -> Option<Owner> {
	let Stop::Card(key) = stop else {
		return None;
	};
	app.inbox
		.shown
		.as_ref()?
		.group_of(key)
		.filter(|g| g.open && g.cards.len() > 1)
		.map(|g| g.owner)
}

/// Picks `stop` (Enter, a click): a folded stack unfolds, a card or working
/// row goes to its pane, a chatty prompt keeps its tab.
fn pick(app: &mut Tern, stop: Stop) {
	match stop {
		Stop::Needs => {},
		Stop::Working(pane) => peek(app, pane),
		Stop::Chatty(tab) => keep(app, tab),
		Stop::Stack(owner) => fold(app, owner, true),
		Stop::Card((pane, _)) => jump(app, pane),
	}
}

/// Dismisses `stop` (⌫, its ×): a card's entry, a folded stack's every
/// entry; a chatty prompt is kept.
fn dismiss(app: &mut Tern, stop: Stop) {
	match stop {
		Stop::Needs | Stop::Working(_) => return,
		Stop::Chatty(tab) => {
			keep(app, tab);
			return;
		},
		Stop::Stack(owner) => {
			dismiss_group(app, owner);
			return;
		},
		Stop::Card(key) => {
			let seq = app
				.inbox
				.cards
				.get(&key)
				.and_then(|n| n.shown.as_ref())
				.map(|s| s.row.seq);
			if let Some(seq) = seq {
				app.session.dismiss_entry(seq);
			}
		},
	}
	sweep(app);
}

/// Shows what a dismissal just took from the session: its rows slide away
/// to the right ([`settle`]), and the list keeps the keys.
fn sweep(app: &mut Tern) {
	app.inbox.swept = true;
	app.render();
	focus_list(app);
}

/// Dismisses every entry in the group of `owner`.
fn dismiss_group(app: &mut Tern, owner: Owner) {
	let seqs: Vec<u64> = app
		.inbox
		.shown
		.as_ref()
		.and_then(|v| v.group(owner))
		.map_or_default(|g| g.cards.iter().map(|c| c.row.seq).collect());
	app.session.take_entries(&seqs);
	app.inbox.unfolded.remove(&owner);
	sweep(app);
}

/// Clears the history (the section's ×): every entry that is no needs-you
/// item.
fn clear_history(app: &mut Tern) {
	let seqs: Vec<u64> = app
		.session
		.inbox
		.entries()
		.iter()
		.filter(|e| !needs_you(e.alert))
		.map(|e| e.seq)
		.collect();
	app.session.take_entries(&seqs);
	sweep(app);
}

/// Keeps hearing chatty tab `tab`: its prompt goes.
fn keep(app: &mut Tern, tab: u64) {
	app.session.inbox.keep(tab);
	sweep(app);
}

/// Mutes chatty tab `tab`: nothing it does is recorded, its entries go.
fn mute(app: &mut Tern, tab: u64) {
	app.session.mute_tab(tab, true);
	sweep(app);
}

/// Gives the list the keyboard back after a button in it took a press.
fn focus_list(app: &mut Tern) {
	if app.inbox.open {
		let list = app.inbox.list;
		app.ui.focus(list);
	}
}

/// Peeks at pane `pane` ([`summon::peek`]: over the stage, or focused in the
/// tab shown) and closes the column.
fn peek(app: &mut Tern, pane: u64) {
	close(app);
	summon::peek(app, pane);
}

/// Goes to pane `pane` (switching tab and session; seeing it clears its
/// entries) and closes the column.
fn jump(app: &mut Tern, pane: u64) {
	app.session.focus(pane);
	close(app);
	app.ui.blur();
	stage::focus_grid(app);
}

/// Clears every entry (Clear needs-attention inbox); the column stays open.
pub fn clear_all(app: &mut Tern) {
	app.session.clear_inbox();
	sweep(app);
}

/// Picks the selection, as ↵ does; false when the column is closed or has
/// no selection.
pub fn go(app: &mut Tern) -> bool {
	let Some(sel) = app.inbox.sel.filter(|_| app.inbox.open) else {
		return false;
	};
	pick(app, sel);
	true
}

/// The selected history entry's sequence number (a folded stack's front
/// one) while the column is open.
pub fn selected(app: &Tern) -> Option<u64> {
	let key = match app.inbox.sel.filter(|_| app.inbox.open)? {
		Stop::Card(key) => key,
		Stop::Stack(owner) => app
			.inbox
			.shown
			.as_ref()?
			.group(owner)?
			.cards
			.first()?
			.row
			.key(),
		Stop::Needs | Stop::Working(_) | Stop::Chatty(_) => return None,
	};
	app.inbox.cards.get(&key)?.shown.as_ref().map(|s| s.row.seq)
}

/// Peek next waiting (⇧⌘U): peeks at the pane that has waited on you
/// longest out of sight ([`summon::peek`]); again, at the next one, round.
pub fn peek_next_waiting(app: &mut Tern) {
	let model = &app.needs.model;
	let mut waiting: Vec<(f64, u64)> = model
		.items()
		.iter()
		.filter(|i| !i.in_sight)
		.filter_map(|i| match i.key {
			NeedKey::Waits(pane) if model.waits(pane) => Some((i.since, pane)),
			_ => None,
		})
		.collect();
	waiting.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
	let panes: Vec<u64> = waiting.into_iter().map(|(_, pane)| pane).collect();
	let next = app
		.inbox
		.peeked
		.and_then(|last| panes.iter().position(|&p| p == last))
		.map_or(0, |i| i + 1);
	let Some(&pane) = panes.get(next).or_else(|| panes.first()) else {
		return;
	};
	app.inbox.peeked = Some(pane);
	peek(app, pane);
}

/// The column's keys, while its list has focus (a button in it takes its
/// own): ↑↓ (j/k, ⌃P/⌃N), Home/End select; Space and →/← unfold and fold;
/// ↵ picks; ⌫ dismisses, ⌘⌫ the selection's whole group; Esc folds an
/// unfolded group before it closes the column.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	// A key on a card's button or field there is the surface's own.
	if app.inbox.sel == Some(Stop::Needs) && ev.target == app.inbox.list {
		match needs::key(app, Shelf::Center, ev) {
			Edge::Ignored => {},
			edge => {
				needs_edge(app, edge);
				ev.prevent();
				ev.stop();
				return;
			},
		}
	}
	let m = ev.mods;
	if ev.target != app.inbox.list || m.alt || (m.primary && key != Key::Backspace) {
		return;
	}
	let sel = app.inbox.sel;
	match key {
		Key::Down => step(app, 1),
		Key::Char('j') if !m.secondary => step(app, 1),
		Key::Char('n') if m.secondary => step(app, 1),
		Key::Up => step(app, -1),
		Key::Char('k') if !m.secondary => step(app, -1),
		Key::Char('p') if m.secondary => step(app, -1),
		Key::Home => to_stop(app, 0),
		Key::End => to_stop(app, app.inbox.stops.len().saturating_sub(1)),
		Key::Space | Key::Right | Key::Left => {
			let Some(sel) = sel else {
				return;
			};
			match (sel, key) {
				(Stop::Stack(owner), Key::Space | Key::Right) => fold(app, owner, true),
				(Stop::Card(_), Key::Space | Key::Left) => match open_group(app, sel) {
					Some(owner) => fold(app, owner, false),
					None => return,
				},
				_ => return,
			}
		},
		Key::Enter => match sel {
			Some(sel) => pick(app, sel),
			None => return,
		},
		Key::Backspace if m.primary => match sel {
			Some(Stop::Stack(owner)) => dismiss_group(app, owner),
			Some(stop @ Stop::Card(_)) => match open_group(app, stop) {
				Some(owner) => dismiss_group(app, owner),
				None => dismiss(app, stop),
			},
			_ => return,
		},
		Key::Backspace | Key::Delete => match sel {
			Some(sel) => dismiss(app, sel),
			None => return,
		},
		// Esc steps back one level: an unfolded group folds; else the
		// column's layer closes it.
		Key::Escape => match sel.and_then(|sel| open_group(app, sel)) {
			Some(owner) => fold(app, owner, false),
			None => return,
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Fits the column to the window: the stylesheet stands it at the right
/// edge from under the bar to the foot; the dock layout stands it on the
/// dock instead, rising out of the bell.
fn place(app: &mut Tern) {
	let root = app.inbox.root;
	// The popover's own placement: the stylesheet places the column.
	app.ui.style(root).clear(P::Left).clear(P::Top);
	let Some(dock) = super::dock::rect(app) else {
		app.ui.style(root).clear(P::Bottom);
		return;
	};
	// Its px are at its zoom (reading it lays the column out).
	let zoom = app.ui.zoom_of(root);
	let vh = app.ui.viewport.h;
	app.ui
		.style(root)
		.set(P::Bottom, zoom.local((vh - dock.y).max(0.0)));
	let bell = current(app)
		.map(|b| app.ui.rect(b.button))
		.filter(|r| r.w > 0.0 && r.h > 0.0);
	if let Some(bell) = bell {
		let column = app.ui.rect(root);
		let aim = super::dock::anchor(bell.x + bell.w * 0.5, column.x, column.w);
		app.ui
			.style(root)
			.var("--dock-anchor", aim)
			.var("--dock-control-width", Length::Px(zoom.local(bell.w)));
	}
}

/// The `alert` world command: an entry on the focused pane, as if it happened
/// out of sight (headless scenarios have no clocks or real agents).
///
/// The details are what the inbox would show: a bell's (none or empty: the
/// pane's label), a finished command's line with its status and duration, the
/// waiting message.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Seed {
	/// Records a bell rung on the focused pane, with its detail.
	#[op("alert bell [{detail}]")]
	Bell(Option<String>),
	/// Records a command on the focused pane finishing with a status, after
	/// running that many seconds.
	#[op("alert done {status} {command} [{seconds}]")]
	Done {
		/// Its exit status.
		status:  i32,
		/// Its command line.
		command: String,
		/// How long it ran (s).
		seconds: Option<u64>,
	},
	/// Records the focused pane's program exiting with a status.
	#[op("alert exited {status}")]
	Exited(i32),
	/// Records the focused pane waiting for you, with its message.
	#[op("alert waiting {message}")]
	Waiting(String),
	/// Records the focused pane's program saying it finished, with its
	/// message (none: the pane's label).
	#[op("alert finished [{message}]")]
	Finished(Option<String>),
	/// Records the focused pane's program saying it failed, with its message
	/// (none: the pane's label).
	#[op("alert failed [{message}]")]
	Failed(Option<String>),
}

impl Seed {
	/// Records the entry on the focused pane, out of sight: staying on the
	/// pane does not read it ([`settle_sight`]).
	pub fn apply(&self, app: &mut Tern) -> Result<(), String> {
		sync_sight(app);
		settle_sight(app);
		let s = &mut app.session;
		let pane = s
			.focused()
			.ok_or_else(|| tr!("phone.inbox.no_pane_has_focus").into_owned())?;
		let (alert, detail) = match self {
			Self::Bell(detail) => (
				Alert::Bell,
				detail
					.clone()
					.filter(|d| !d.is_empty())
					.unwrap_or_else(|| pane.label()),
			),
			Self::Done { status, command, seconds } => {
				(Alert::Done(*status), done_detail(command, *status, seconds.map(Duration::from_secs)))
			},
			Self::Exited(status) => {
				(Alert::Exited(*status), exited_detail(*status, &s.place(pane).label))
			},
			Self::Waiting(message) => (Alert::Waiting, message.clone()),
			Self::Finished(message) => {
				(Alert::Finished, message.clone().unwrap_or_else(|| pane.label()))
			},
			Self::Failed(message) => (Alert::Failed, message.clone().unwrap_or_else(|| pane.label())),
		};
		let id = pane.id;
		s.record(id, alert, detail);
		Ok(())
	}
}

/// The `inbox` world command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Op {
	/// Opens the Notification Center.
	#[op("inbox")]
	Open,
	/// Picks the Notification Center's selection, as Enter does.
	#[op("inbox go")]
	Go,
	/// Clears the inbox.
	#[op("inbox clear")]
	Clear,
	/// Closes the Notification Center.
	#[op("inbox close")]
	Close,
}

impl Op {
	/// Runs it; `inbox go` fails without an open column and a selection.
	pub fn run(self, app: &mut Tern) -> Result<(), String> {
		match self {
			Self::Open => {
				if !app.inbox.open {
					open(app, Select::First);
				}
			},
			Self::Go => {
				if !go(app) {
					return Err(tr!("phone.inbox.the_inbox_is_closed_or_empty").into_owned());
				}
			},
			Self::Clear => clear_all(app),
			Self::Close => close(app),
		}
		Ok(())
	}
}

/// What `stop` is, for `state`.
fn stop_state(stop: Stop) -> serde_json::Value {
	match stop {
		Stop::Needs => serde_json::json!("needs"),
		Stop::Working(pane) => serde_json::json!({ "working": pane }),
		Stop::Chatty(tab) => serde_json::json!({ "chatty": tab }),
		Stop::Stack(Owner::Tab(tab)) => serde_json::json!({ "stack": tab }),
		Stop::Stack(Owner::Parked(pane)) => serde_json::json!({ "stack_parked": pane }),
		Stop::Card((pane, kind)) => serde_json::json!({ "card": pane, "kind": format!("{kind:?}") }),
	}
}

/// The inbox for `state`, as JSON.
///
/// Open, the selected entry, every entry (newest first) with its session,
/// the banners announcing them, and while open the Notification Center's
/// sections (needs you shown, working rows, chatty tabs, history groups) and
/// selection.
pub fn state(app: &Tern) -> serde_json::Value {
	let s = &app.session;
	let entries: Vec<serde_json::Value> = s
		.inbox
		.entries()
		.iter()
		.map(|e| {
			let space = s.pane_tab(e.pane).map(|t| t.space);
			let (kind, status) = match e.alert {
				Alert::Bell => ("bell", None),
				Alert::Done(status) => ("done", Some(status)),
				Alert::Exited(status) => ("exited", Some(status)),
				Alert::Waiting => ("waiting", None),
				Alert::Finished => ("finished", None),
				Alert::Failed => ("failed", None),
			};
			serde_json::json!({
				"seq": e.seq,
				"pane": e.pane,
				"space": space,
				"session": space.and_then(|id| s.space_of(id)).map(|sp| sp.name.clone()),
				"kind": kind,
				"status": status,
				"detail": e.detail,
				"count": e.count,
			})
		})
		.collect();
	let center = app
		.inbox
		.shown
		.as_ref()
		.filter(|_| app.inbox.open)
		.map(|v| {
			serde_json::json!({
				"needs": app.ui.attr(app.inbox.needs_sec, "hidden").is_none(),
				"working": v.working.iter().map(|w| serde_json::json!({
					"pane": w.pane,
					"label": w.label,
					"step": w.step,
					"progress": w.progress,
				})).collect::<Vec<_>>(),
				"chatty": v.chatty.iter().map(|c| serde_json::json!({
					"tab": c.tab,
					"bells": c.bells,
				})).collect::<Vec<_>>(),
				"history": v.groups.iter().map(|g| serde_json::json!({
					"title": g.title,
					"folded": g.folded(),
					"entries": g.cards.iter().map(|c| c.row.seq).collect::<Vec<_>>(),
				})).collect::<Vec<_>>(),
				"selection": app.inbox.sel.map(stop_state),
			})
		});
	serde_json::json!({
		"open": app.inbox.open,
		"count": entries.len(),
		"selected": selected(app),
		"entries": entries,
		"center": center,
		"banners": banners::state(app),
		"summoned": s.summoned(),
	})
}

#[cfg(all(test, native))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::settings::{Settings, TabOrientation};

	fn app(layout: Layout, tabs: TabOrientation) -> Tern {
		let settings = Settings { layout, tabs, ..Settings::default() };
		Tern::new(Session::new(settings, PathBuf::from("/tmp"), true))
	}

	#[test]
	fn studio_with_vertical_tabs_keeps_the_bell_at_the_columns_foot() {
		let mut app = app(Layout::Studio, TabOrientation::Vertical);
		let foot = app.inbox.foot.expect("a foot badge");
		let bar = app.inbox.bar.expect("a bar badge");
		assert_eq!(app.ui.parent(foot.button), Some(app.regions.sidebar));
		assert_eq!(bell(&app), app.ui.children(foot.button).first().copied());
		assert_ne!(foot.button, bar.button);

		sync_badges(&mut app, 3, true);
		for badge in [foot, bar] {
			assert_eq!(app.ui.text_content(badge.pip), "3");
			assert!(app.ui.attr(badge.pip, "hidden").is_none());
			let label = app
				.ui
				.attr(badge.button, "aria-label")
				.and_then(|v| v.text());
			assert_eq!(label.as_deref(), Some("Inbox, 3 need attention"));
		}
	}

	#[test]
	fn other_chromes_keep_the_bell_in_the_tab_bar() {
		for (layout, tabs) in [
			(Layout::Studio, TabOrientation::Horizontal),
			(Layout::Rail, TabOrientation::Vertical),
			(Layout::Float, TabOrientation::Horizontal),
		] {
			let app = app(layout, tabs);
			let bar = app.inbox.bar.expect("a bar badge");
			assert!(
				app.ui
					.inclusive_ancestors(bar.button)
					.all(|n| n != app.regions.sidebar)
			);
			assert_eq!(
				bell(&app),
				app.ui.children(bar.button).first().copied(),
				"{layout:?} {tabs:?}"
			);
		}
	}

	#[test]
	fn the_history_folds_per_tab_and_keeps_needs_you_entries_out() {
		let mut app = app(Layout::Tiles, TabOrientation::Horizontal);
		let s = &mut app.session;
		let first = s.focus_id().expect("a pane");
		s.record(first, Alert::Bell, String::from("vim"));
		s.record(first, Alert::Done(0), String::from("make"));
		s.record(first, Alert::Waiting, String::from("allow?"));
		s.new_tab();
		let second = s.focus_id().expect("a pane");
		s.record(second, Alert::Done(1), String::from("cargo test · exit 1"));
		s.record(second, Alert::Finished, String::from("done"));

		let mut open = HashSet::default();
		let groups = history(&app.session, &open);
		let cards: Vec<Vec<CardKey>> = groups
			.iter()
			.map(|g| g.cards.iter().map(|c| c.row.key()).collect())
			.collect();
		assert_eq!(cards, [vec![(second, Kind::Finished)], vec![
			(first, Kind::Done),
			(first, Kind::Bell)
		]]);
		let view = View { groups, ..View::default() };
		let stack = Stop::Stack(view.groups[1].owner);
		assert_eq!(view.stops(), [Stop::Card((second, Kind::Finished)), stack]);

		open.insert(view.groups[1].owner);
		let view = View { groups: history(&app.session, &open), ..View::default() };
		assert_eq!(view.stops(), [
			Stop::Card((second, Kind::Finished)),
			Stop::Card((first, Kind::Done)),
			Stop::Card((first, Kind::Bell)),
		]);
	}
}
