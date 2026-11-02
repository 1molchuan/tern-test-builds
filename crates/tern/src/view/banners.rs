//! Notification banners: what calls for you out of sight, announced in the
//! window's top right corner on its way into the needs-attention inbox
//! ([`super::inbox`]).
//!
//! An inbox entry that calls for you ([`Alert::is_calling`]: an agent waiting
//! on you or done with its turn, a long command that finished, a program
//! that failed; never a bell) slides in from the right as a glass card under
//! the layout's bar (under Carly while she shows), newest on top: the pane's
//! app icon wearing the alert's badge, the pane's label (and its session when
//! it is another one) and what happened. A newer entry for a pane whose card
//! is up shows on that card, which nudges. A card is never wider than the
//! stack: long labels ellipsize. A card over a web page cuts through it
//! (a native-view hole, `Document::set_native_hole`): the native page draws
//! above the document.
//!
//! A card leaves one of four ways:
//! - **Seen**: its entries went (a click on it goes to the pane, focusing it
//!   clears them; or the pane closed, or the inbox dismissed them): it fades
//!   where it is.
//! - **Swiped**: two or three fingers swiping right over it, or a press
//!   dragging it right, take it along; let go past half the swipe and it slides
//!   off and its entries are dismissed, short of that it springs back. Its ×
//!   does the same at once.
//! - **Landed**: after [`STAY_MS`] ([`WAITING_MS`] for a program waiting on
//!   you) it flies into the bell, whose count takes its entries in then
//!   ([`inbox::land`]). The clock waits while the pointer rests on the card and
//!   while the window is in the background; more than [`MAX`] cards send the
//!   oldest early.
//! - **Stowed**: opening the inbox puts every card away, its list shows them.
//!
//! Its slot in the stack opens as a card arrives and closes once it left, so
//! the cards below glide. A pane's toasts give way to its card ([`shows`]).
//! Entries already in the inbox when the window opens are never announced.

use stencil_kit::{
	banners::{self, Banner, BannerHost, BannerTimes, Stack},
	motion::{Frame, OUT, center, frames, timing},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, NodeId,
	anim::Fill,
	css::{Property as P, TimingFunction},
	ui,
};

use super::{
	Tern,
	deck::{self, Card, Deck},
	inbox::{self, Row},
};
use crate::{
	inbox::Entry,
	session::{Alert, Session},
};

/// Most cards up at once; another sends the oldest into the bell early.
const MAX: usize = 3;
/// How long a card stays before it flies into the bell (ms).
const STAY_MS: f64 = 8_000.0;
/// How long a card about a program waiting on you stays (ms).
const WAITING_MS: f64 = 15_000.0;
/// The flight into the bell (ms).
const FLY_MS: f64 = 640.0;
/// When in its flight a card's slot starts closing (ms).
const FLY_CLOSE_MS: f64 = 200.0;
/// How small a card gets as it reaches the bell.
const LANDED: f64 = 0.06;
/// The cards' transitions (ms; `.out`, `.go`, `.back`, `.gone` in
/// banners.css).
const TIMES: BannerTimes = BannerTimes { fade: 200.0, go: 240.0, back: 320.0, close: 300.0 };
/// A card nudging as it takes a newer entry (ms).
const NUDGE_MS: f64 = 340.0;
/// Space between Carly and the stack under her (px).
const GAP: f32 = 10.0;

/// The mounted stack and its cards.
#[derive(Debug, Default)]
pub struct Banners {
	/// `#banners` and its cards, the newest (top) first.
	stack: Stack<Note>,
	/// Inbox entries numbered below it were offered already.
	next:  u64,
}

/// What a card announces and shows.
#[derive(Debug)]
pub struct Note {
	/// The pane it is about.
	pane:   u64,
	/// The inbox entries it announced, oldest first.
	seqs:   Vec<u64>,
	/// The newest one's alert (it sets the stay).
	alert:  Alert,
	/// Flying into the bell: the badge counts its entries once it lands.
	flying: bool,
	/// The app icon and its badge.
	icon:   NodeId,
	/// The pane's label.
	title:  NodeId,
	/// The pane's session, when it is another one.
	sub:    NodeId,
	/// What happened.
	body:   NodeId,
	/// What it shows.
	shown:  Option<Shown>,
}

/// What a card shows: its newest entry still listed, the pane's session
/// when it is another one and the pane's app icon.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// The entry.
	row:     Row,
	/// The pane's session's name when it is not the current one, else empty.
	session: String,
	/// The pane's program alone (the card is about the pane, not its state).
	face:    Option<Card>,
}

impl Shown {
	/// What card `b` should show; `None` once none of its entries is listed.
	fn of(s: &Session, b: &Note) -> Option<Self> {
		let e = b
			.seqs
			.iter()
			.rev()
			.find_map(|&seq| s.inbox.entries().iter().find(|e| e.seq == seq))?;
		let row = Row::of(s, e)?;
		let session = s
			.pane_tab(row.pane)
			.map(|t| t.space)
			.filter(|&id| id != s.space)
			.and_then(|id| s.space_of(id))
			.map_or_default(|sp| sp.name.clone());
		let face = s
			.pane(row.pane)
			.map(|p| Card { mark: None, ..Card::of(s, p) });
		Some(Self { row, session, face })
	}
}

/// Mounts the empty stack into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let root = ui!(ui, body =>
		<div id="banners" class="tn-bn-stack" role="region" aria-label="Notifications" aria-live="polite"/>
	)
	.root;
	app.banners.stack = Stack::new(root, TIMES);
	app.banners.next = app.session.inbox.next();
}

/// Brings the cards up to date with the inbox.
///
/// Announces its new calling entries (none while the popover lists them),
/// fades the cards whose entries went, sends the oldest past [`MAX`] into
/// the bell and keeps the stack under Carly. Runs before [`inbox::sync`],
/// which leaves what the cards hold out of its count ([`held`]).
pub fn sync(app: &mut Tern) {
	let next = app.session.inbox.next();
	if app.banners.stack.cards().is_empty() && app.banners.next == next {
		return;
	}
	let _span = tracing::trace_span!("banners_sync").entered();
	let from = std::mem::replace(&mut app.banners.next, next);
	// Before the cards whose entries went fade: a repeat replaces its
	// pane's entry, and the card showing it takes the new one.
	if !inbox::is_open(app) {
		let news: Vec<Entry> = app
			.session
			.inbox
			.entries()
			.iter()
			.rev()
			.filter(|e| e.seq >= from && e.alert.is_calling())
			.cloned()
			.collect();
		for e in &news {
			announce(app, e);
		}
	}
	let seen: Vec<NodeId> = app
		.banners
		.stack
		.cards()
		.iter()
		.filter(|b| b.is_up() && !b.data.seqs.iter().any(|&seq| listed(&app.session, seq)))
		.map(Banner::slot)
		.collect();
	for slot in seen {
		banners::fade(app, slot);
	}
	for slot in up(app).into_iter().skip(MAX) {
		fly(app, slot);
	}
	// Tabs renamed, sessions switched since.
	for slot in up(app) {
		fill(app, slot);
	}
	place(app);
}

/// How many inbox entries cards still hold (up, or on their way into the
/// bell): the badge counts them once they land.
pub fn held(app: &Tern) -> usize {
	app.banners
		.stack
		.cards()
		.iter()
		.filter(|b| b.is_up() || b.data.flying)
		.flat_map(|b| &b.data.seqs)
		.filter(|&&seq| listed(&app.session, seq))
		.count()
}

/// Whether a card about pane `pane` is up: its toasts would only repeat it.
pub fn shows(app: &Tern, pane: u64) -> bool {
	app.banners
		.stack
		.cards()
		.iter()
		.any(|b| b.data.pane == pane && b.is_up())
}

/// Puts every card away: the inbox popover opens and lists their entries.
pub fn stow(app: &mut Tern) {
	for slot in up(app) {
		banners::fade(app, slot);
	}
	app.banners.next = app.session.inbox.next();
}

/// Starts the cards' clocks over as the window comes to the front, stops
/// them while it is in the background.
pub fn rearm(app: &mut Tern) {
	for slot in up(app) {
		banners::arm(app, slot);
	}
}

/// The cards for `state`, top first: the pane, the entries announced, where
/// the card is (`up`, `flying`, `gone`) and whether a hand holds it (a
/// press or a swipe on it not yet let go).
pub fn state(app: &Tern) -> serde_json::Value {
	app.banners
		.stack
		.cards()
		.iter()
		.map(|b| {
			let phase = if b.is_up() {
				"up"
			} else if b.data.flying {
				"flying"
			} else {
				"gone"
			};
			serde_json::json!({
				"pane": b.data.pane,
				"entries": b.data.seqs,
				"phase": phase,
				"held": b.is_held(),
			})
		})
		.collect()
}

/// Whether the inbox still lists entry `seq`.
fn listed(s: &Session, seq: u64) -> bool {
	s.inbox.entries().iter().any(|e| e.seq == seq)
}

/// The slots of the cards up, top first.
fn up(app: &Tern) -> Vec<NodeId> {
	app.banners
		.stack
		.cards()
		.iter()
		.filter(|b| b.is_up())
		.map(Banner::slot)
		.collect()
}

/// The card in slot `slot`.
fn banner(app: &Tern, slot: NodeId) -> Option<&Banner<Note>> {
	app.banners.stack.get(slot)
}

/// Shows entry `e`: on its pane's card when one is up (which nudges), else
/// on a new card on top; either way the card's clock starts over.
fn announce(app: &mut Tern, e: &Entry) {
	if app.session.pane(e.pane).is_none() {
		return;
	}
	let shown = app
		.banners
		.stack
		.cards_mut()
		.iter_mut()
		.find(|b| b.data.pane == e.pane && b.is_up())
		.map(|b| {
			b.data.seqs.push(e.seq);
			b.data.alert = e.alert;
			b.slot()
		});
	let slot = shown.unwrap_or_else(|| create(app, e));
	fill(app, slot);
	if shown.is_some() {
		nudge(app, slot);
	}
	banners::arm(app, slot);
}

/// Mounts an empty card for entry `e` on top of the stack; it slides in.
fn create(app: &mut Tern, e: &Entry) -> NodeId {
	let stack = app.banners.stack.root();
	let ui = &mut app.ui;
	let r = ui!(ui, stack =>
		<div class="tn-bn">
			<div class="tn-bn-in">
				<div ref=card class="tn-bn-card" role="group">
					<span ref=icon class="tn-bn-ic" aria-hidden="true"/>
					<div class="tn-bn-tx">
						<div class="tn-bn-hd">
							<span ref=title class="tn-bn-t"/>
							<span ref=sub class="tn-bn-s"/>
						</div>
						<div ref=body class="tn-bn-b"/>
					</div>
					<button ref=x class="tn-bn-x" tabindex="-1" aria-label="Dismiss" title="Dismiss"><i:x/></button>
				</div>
			</div>
		</div>
	);
	ui.set_native_hole(r.card, true);
	let note = Note {
		pane:   e.pane,
		seqs:   vec![e.seq],
		alert:  e.alert,
		flying: false,
		icon:   r.icon,
		title:  r.title,
		sub:    r.sub,
		body:   r.body,
		shown:  None,
	};
	banners::push(app, r.root, r.card, Some(r.x), note);
	r.root
}

/// Shows card `slot`'s newest entry when it changed ([`Shown`]): the
/// pane's app icon wearing the alert's badge, the pane's label (its session
/// when it is another one) and the line.
fn fill(app: &mut Tern, slot: NodeId) {
	let Some(b) = banner(app, slot) else {
		return;
	};
	let Some(want) = Shown::of(&app.session, &b.data).filter(|w| b.data.shown.as_ref() != Some(w))
	else {
		return;
	};
	let card = b.card();
	let Note { icon, title, sub, body, .. } = b.data;
	let row = &want.row;
	let (line, mono) = row.line();
	let (kind, tone) = inbox::look(row.alert);
	// The icon wears the session's glyph (`🧪 FLAKY: …`): the title leaves it
	// out.
	let label = want
		.face
		.map_or_else(|| row.label.clone(), |f| f.beside(row.label.clone()));
	let ui = &mut app.ui;
	ui.clear_children(icon);
	if let Some(face) = want.face {
		deck::mount(ui, icon, &Deck { cards: vec![face], ..Deck::default() }, None);
	}
	let badge = ui!(ui, icon => <span class="tn-bn-k"/>).root;
	ui.add_class(badge, tone);
	Component::<Tern>::mount(kind, ui, badge);
	ui.set_text(title, &label);
	ui.set_text(sub, &want.session);
	ui.set_text(body, &line);
	ui.toggle_class(body, "mono", mono);
	ui.set_attr(card, "aria-label", format!("{label}: {line}"));
	if let Some(b) = app.banners.stack.get_mut(slot) {
		b.data.shown = Some(want);
	}
}

/// Card `slot` took a newer entry: it nudges (not while a hand holds it).
fn nudge(app: &mut Tern, slot: NodeId) {
	let Some(card) = banner(app, slot).filter(|b| !b.is_held()).map(Banner::card) else {
		return;
	};
	if app.ui.reduced_motion {
		return;
	}
	let keys = frames([1.0, 1.035, 1.0].map(|s| {
		Frame::new()
			.set(P::Transform, format!("scale({s})"))
			.ease(OUT)
	}));
	app.ui
		.animate(card, keys, timing(NUDGE_MS, TimingFunction::Linear, Fill::None));
}

/// How long a card showing `alert` stays.
const fn stay(alert: Alert) -> f64 {
	match alert {
		Alert::Waiting => WAITING_MS,
		_ => STAY_MS,
	}
}

/// The cards' clocks run while the window is in front; a click goes to the
/// card's pane; a dismissed card's entries are dismissed; the × cuts
/// through a web page only while the pointer rests on its card.
impl BannerHost for Tern {
	type Data = Note;

	fn stack(&self) -> &Stack<Note> {
		&self.banners.stack
	}

	fn stack_mut(&mut self) -> &mut Stack<Note> {
		&mut self.banners.stack
	}

	fn stay(&self, slot: NodeId) -> Option<f64> {
		let front = self.session.window_focused;
		self
			.banners
			.stack
			.get(slot)
			.filter(|_| front)
			.map(|b| stay(b.data.alert))
	}

	fn expire(&mut self, slot: NodeId) {
		fly(self, slot);
	}

	/// Goes to the card's pane, switching tab and session; seeing it clears
	/// its entries, and the card fades.
	fn activate(&mut self, slot: NodeId) {
		let Some(pane) = banner(self, slot).map(|b| b.data.pane) else {
			return;
		};
		self.session.focus(pane);
		self.render();
	}

	fn dismissed(&mut self, slot: NodeId) {
		let seqs = banner(self, slot).map_or_default(|b| b.data.seqs.clone());
		for seq in seqs {
			self.session.dismiss_entry(seq);
		}
		self.render();
	}

	/// The × overhangs the card while it shows; a hole ignores opacity, so
	/// it cuts through a page only then.
	fn hovered(&mut self, slot: NodeId, on: bool) {
		if let Some(x) = banner(self, slot).and_then(Banner::close) {
			self.ui.set_native_hole(x, on);
		}
	}
}

/// Sends card `slot` into the bell: it gathers itself, leaning away, then
/// is drawn into the badge, shrinking and fading as it arrives, while its
/// slot closes; the badge takes its entries in when it lands. With no
/// bell in sight it fades where it is; with reduced motion it lands at
/// once.
fn fly(app: &mut Tern, slot: NodeId) {
	let Some(card) = banners::take_down(app, slot) else {
		return;
	};
	if let Some(b) = app.banners.stack.get_mut(slot) {
		b.data.flying = true;
	}
	if app.ui.reduced_motion {
		land(app, slot);
		return;
	}
	app.ui.add_class(card, "fly");
	let bell = inbox::bell(app)
		.map(|n| app.ui.rect(n))
		.filter(|r| r.w > 0.0 && r.h > 0.0);
	let Some(bell) = bell else {
		app.ui.add_class(card, "out");
		banners::close(app, slot, TIMES.fade);
		app.ui
			.after(TIMES.fade + TIMES.close, move |app: &mut Tern| land(app, slot));
		return;
	};
	let ((fx, fy), (tx, ty)) = (center(app.ui.rect(card)), center(bell));
	// The card's px are at its zoom.
	let zoom = f64::from(app.ui.current_zoom(card));
	let (dx, dy) = ((tx - fx) / zoom, (ty - fy) / zoom);
	let at =
		|t: f64, scale: f64| format!("translate({:.2}px,{:.2}px) scale({scale})", dx * t, dy * t);
	let keys = frames([
		Frame::new()
			.set(P::Transform, at(0.0, 1.0))
			.set(P::Opacity, "1")
			.ease(OUT),
		Frame::new()
			.at(0.22)
			.set(P::Transform, at(-0.04, 0.95))
			.ease(TimingFunction::CubicBezier(0.55, 0.0, 0.35, 1.0)),
		Frame::new().at(0.62).set(P::Opacity, "1"),
		Frame::new()
			.at(1.0)
			.set(P::Transform, at(1.0, LANDED))
			.set(P::Opacity, "0"),
	]);
	app.ui
		.animate(card, keys, timing(FLY_MS, TimingFunction::Linear, Fill::Forwards));
	banners::close(app, slot, FLY_CLOSE_MS);
	app.ui.after(FLY_MS, move |app: &mut Tern| land(app, slot));
}

/// Card `slot` reached the bell: it goes, and the badge takes its entries
/// in ([`inbox::land`]).
fn land(app: &mut Tern, slot: NodeId) {
	banners::remove(app, slot);
	inbox::land(app);
}

/// Keeps the stack under Carly while she shows (she takes the same
/// corner); under the layout's bar otherwise (banners.css).
fn place(app: &mut Tern) {
	let below = super::carly::bottom(app);
	let stack = app.banners.stack.root();
	match below {
		Some(y) => {
			// The stack's px are at its zoom.
			let zoom = app.ui.current_zoom(stack);
			app.ui.style(stack).set(P::Top, (y + GAP) / zoom);
		},
		None => {
			app.ui.style(stack).clear(P::Top);
		},
	}
}
