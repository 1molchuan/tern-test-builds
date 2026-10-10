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
//! (`data-web-hole`): the native page draws above the document.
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

use stencil_kit::motion::{Frame, OUT, center, frames, timing};
use stencil_ui::{
	Component, Event, EventKind, NodeId, PointerButton, ScrollPhase, SwipeDirection, SwipeKind,
	TimerId,
	anim::Fill,
	css::{Property as P, TimingFunction, TransformFn},
	input::{SWIPE_COMMIT, SWIPE_DISTANCE},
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
/// A card fading where it is (ms; `.out` in banners.css).
const FADE_MS: f64 = 200.0;
/// A swiped card sliding off (ms; `.go`).
const GO_MS: f64 = 240.0;
/// A card springing back to its place (ms; `.back`).
const BACK_MS: f64 = 320.0;
/// A slot closing once its card left (ms; `.gone`).
const CLOSE_MS: f64 = 300.0;
/// A card nudging as it takes a newer entry (ms).
const NUDGE_MS: f64 = 340.0;
/// Pointer travel before a press on a card drags it (px).
const SLOP: f32 = 6.0;
/// Space between Carly and the stack under her (px).
const GAP: f32 = 10.0;

/// The mounted stack and its cards.
#[derive(Debug, Default)]
pub struct Banners {
	/// `#banners`.
	stack: NodeId,
	/// Cards, the newest (top) first.
	cards: Vec<Banner>,
	/// Inbox entries numbered below it were offered already.
	next:  u64,
}

/// Where a card is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
	/// Up, announcing its entries.
	Up,
	/// Flying into the bell: the badge counts its entries once it lands.
	Flying,
	/// Leaving without them: seen, swiped or stowed.
	Gone,
}

/// A hand moving a card.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
	/// A two- or three-finger swipe the card claimed.
	Swipe,
	/// A press at `x0, y0` (window px); `moved` once it passed [`SLOP`]
	/// sideways and the card follows it.
	Press {
		/// Where it went down.
		x0:    f32,
		/// Where it went down.
		y0:    f32,
		/// The card follows it.
		moved: bool,
	},
}

/// One card.
#[derive(Debug)]
struct Banner {
	/// The pane it is about.
	pane:    u64,
	/// The inbox entries it announced, oldest first.
	seqs:    Vec<u64>,
	/// The newest one's alert (it sets the stay).
	alert:   Alert,
	/// Where it is in its life.
	phase:   Phase,
	/// `.tn-bn`: its slot in the stack.
	slot:    NodeId,
	/// `.tn-bn-card`.
	card:    NodeId,
	/// The app icon and its badge.
	icon:    NodeId,
	/// The pane's label.
	title:   NodeId,
	/// The pane's session, when it is another one.
	sub:     NodeId,
	/// What happened.
	body:    NodeId,
	/// The timer sending it into the bell.
	timer:   Option<TimerId>,
	/// The pointer rests on it.
	hover:   bool,
	/// A hand moving it.
	grab:    Option<Grab>,
	/// A drag just let go of it: the click its release makes is no click.
	dragged: bool,
	/// What it shows.
	shown:   Option<Shown>,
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
	fn of(s: &Session, b: &Banner) -> Option<Self> {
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
		let face = s.pane(row.pane).map(|p| Card { mark: None, ..Card::of(p) });
		Some(Self { row, session, face })
	}
}

/// Mounts the empty stack into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	app.banners.stack = ui!(ui, body =>
		<div id="banners" class="tn-bn-stack" role="region" aria-label="Notifications" aria-live="polite"/>
	)
	.root;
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
	if app.banners.cards.is_empty() && app.banners.next == next {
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
		.cards
		.iter()
		.filter(|b| b.phase == Phase::Up && !b.seqs.iter().any(|&seq| listed(&app.session, seq)))
		.map(|b| b.slot)
		.collect();
	for slot in seen {
		fade(app, slot);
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
		.cards
		.iter()
		.filter(|b| b.phase != Phase::Gone)
		.flat_map(|b| &b.seqs)
		.filter(|&&seq| listed(&app.session, seq))
		.count()
}

/// Whether a card about pane `pane` is up: its toasts would only repeat it.
pub fn shows(app: &Tern, pane: u64) -> bool {
	app.banners
		.cards
		.iter()
		.any(|b| b.pane == pane && b.phase == Phase::Up)
}

/// Puts every card away: the inbox popover opens and lists their entries.
pub fn stow(app: &mut Tern) {
	for slot in up(app) {
		fade(app, slot);
	}
	app.banners.next = app.session.inbox.next();
}

/// Starts the cards' clocks over as the window comes to the front, stops
/// them while it is in the background.
pub fn rearm(app: &mut Tern) {
	for slot in up(app) {
		arm(app, slot);
	}
}

/// The cards for `state`, top first: the pane, the entries announced, where
/// the card is (`up`, `flying`, `gone`) and whether a hand holds it (a
/// press or a swipe on it not yet let go).
pub fn state(app: &Tern) -> serde_json::Value {
	app.banners
		.cards
		.iter()
		.map(|b| {
			let phase = match b.phase {
				Phase::Up => "up",
				Phase::Flying => "flying",
				Phase::Gone => "gone",
			};
			serde_json::json!({
				"pane": b.pane,
				"entries": b.seqs,
				"phase": phase,
				"held": b.grab.is_some(),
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
		.cards
		.iter()
		.filter(|b| b.phase == Phase::Up)
		.map(|b| b.slot)
		.collect()
}

/// The card in slot `slot`.
fn banner(app: &Tern, slot: NodeId) -> Option<&Banner> {
	app.banners.cards.iter().find(|b| b.slot == slot)
}

/// The card in slot `slot`, to change.
fn banner_mut(app: &mut Tern, slot: NodeId) -> Option<&mut Banner> {
	app.banners.cards.iter_mut().find(|b| b.slot == slot)
}

/// Shows entry `e`: on its pane's card when one is up (which nudges), else
/// on a new card on top; either way the card's clock starts over.
fn announce(app: &mut Tern, e: &Entry) {
	if app.session.pane(e.pane).is_none() {
		return;
	}
	let shown = app
		.banners
		.cards
		.iter_mut()
		.find(|b| b.pane == e.pane && b.phase == Phase::Up)
		.map(|b| {
			b.seqs.push(e.seq);
			b.alert = e.alert;
			b.slot
		});
	let slot = shown.unwrap_or_else(|| create(app, e));
	fill(app, slot);
	if shown.is_some() {
		nudge(app, slot);
	}
	arm(app, slot);
}

/// Mounts an empty card for entry `e` on top of the stack; it slides in.
fn create(app: &mut Tern, e: &Entry) -> NodeId {
	let stack = app.banners.stack;
	let ui = &mut app.ui;
	let top = ui.children(stack).first().copied();
	let r = ui!(ui, stack =>
		<div class="tn-bn">
			<div class="tn-bn-in">
				<div ref=card class="tn-bn-card" role="group" data-web-hole>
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
	if top.is_some() {
		ui.insert_before(stack, r.root, top);
	}
	let (slot, card, x) = (r.root, r.card, r.x);
	ui.on(card, EventKind::Click, move |app: &mut Tern, _| click(app, slot));
	ui.on(x, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		dismiss(app, slot);
	});
	ui.on(card, EventKind::PointerEnter, move |app: &mut Tern, _| {
		if let Some(b) = banner_mut(app, slot) {
			b.hover = true;
		}
		// The × overhangs the card while it shows; a hole ignores opacity,
		// so it cuts through a page only then.
		app.ui.set_attr(x, "data-web-hole", true);
		disarm(app, slot);
	});
	ui.on(card, EventKind::PointerLeave, move |app: &mut Tern, _| {
		if let Some(b) = banner_mut(app, slot) {
			b.hover = false;
		}
		app.ui.set_attr(x, "data-web-hole", false);
		arm(app, slot);
	});
	ui.on(card, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| press(app, slot, ev));
	ui.on(card, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| drag(app, slot, ev));
	ui.on(card, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| release(app, slot, ev));
	ui.on(card, EventKind::PointerCancel, move |app: &mut Tern, _| let_go(app, slot));
	ui.on(card, EventKind::Swipe, move |app: &mut Tern, ev: &mut Event| swipe(app, slot, ev));
	app.banners.cards.insert(0, Banner {
		pane: e.pane,
		seqs: vec![e.seq],
		alert: e.alert,
		phase: Phase::Up,
		slot,
		card,
		icon: r.icon,
		title: r.title,
		sub: r.sub,
		body: r.body,
		timer: None,
		hover: false,
		grab: None,
		dragged: false,
		shown: None,
	});
	slot
}

/// Shows card `slot`'s newest entry when it changed ([`Shown`]): the
/// pane's app icon wearing the alert's badge, the pane's label (its session
/// when it is another one) and the line.
fn fill(app: &mut Tern, slot: NodeId) {
	let Some(b) = banner(app, slot) else {
		return;
	};
	let Some(want) = Shown::of(&app.session, b).filter(|w| b.shown.as_ref() != Some(w)) else {
		return;
	};
	let (card, icon, title, sub, body) = (b.card, b.icon, b.title, b.sub, b.body);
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
	if let Some(b) = banner_mut(app, slot) {
		b.shown = Some(want);
	}
}

/// Card `slot` took a newer entry: it nudges (not while a hand holds it).
fn nudge(app: &mut Tern, slot: NodeId) {
	let Some(card) = banner(app, slot)
		.filter(|b| b.grab.is_none())
		.map(|b| b.card)
	else {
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

/// Starts card `slot`'s clock toward the bell over, unless the pointer
/// rests on it, a hand holds it or the window is in the background.
fn arm(app: &mut Tern, slot: NodeId) {
	disarm(app, slot);
	let front = app.session.window_focused;
	let Some(alert) = banner(app, slot)
		.filter(|b| b.phase == Phase::Up && !b.hover && b.grab.is_none() && front)
		.map(|b| b.alert)
	else {
		return;
	};
	let timer = app.ui.after(stay(alert), move |app: &mut Tern| {
		if let Some(b) = banner_mut(app, slot) {
			b.timer = None;
		}
		fly(app, slot);
	});
	if let Some(b) = banner_mut(app, slot) {
		b.timer = Some(timer);
	}
}

/// Stops card `slot`'s clock.
fn disarm(app: &mut Tern, slot: NodeId) {
	if let Some(timer) = banner_mut(app, slot).and_then(|b| b.timer.take()) {
		app.ui.cancel_timer(timer);
	}
}

/// Sends card `slot` into the bell: it gathers itself, leaning away, then
/// is drawn into the badge, shrinking and fading as it arrives, while its
/// slot closes; the badge takes its entries in when it lands. With no
/// bell in sight it fades where it is; with reduced motion it lands at
/// once.
fn fly(app: &mut Tern, slot: NodeId) {
	disarm(app, slot);
	let Some(b) = banner_mut(app, slot).filter(|b| b.phase == Phase::Up) else {
		return;
	};
	b.phase = Phase::Flying;
	b.grab = None;
	let card = b.card;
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
		close(app, slot, FADE_MS);
		app.ui
			.after(FADE_MS + CLOSE_MS, move |app: &mut Tern| land(app, slot));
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
	close(app, slot, FLY_CLOSE_MS);
	app.ui.after(FLY_MS, move |app: &mut Tern| land(app, slot));
}

/// Card `slot` reached the bell: it goes, and the badge takes its entries
/// in ([`inbox::land`]).
fn land(app: &mut Tern, slot: NodeId) {
	remove(app, slot);
	inbox::land(app);
}

/// Card `slot` goes where it is (its entries went, or the popover lists
/// them): it fades, then its slot closes.
fn fade(app: &mut Tern, slot: NodeId) {
	disarm(app, slot);
	let Some(b) = banner_mut(app, slot).filter(|b| b.phase == Phase::Up) else {
		return;
	};
	b.phase = Phase::Gone;
	b.grab = None;
	let card = b.card;
	app.ui.add_class(card, "out");
	leave(app, slot, FADE_MS);
}

/// Card `slot` swiped off (or its × pressed): it slides out to the right
/// from wherever the hand left it, its entries are dismissed and its slot
/// closes.
fn dismiss(app: &mut Tern, slot: NodeId) {
	disarm(app, slot);
	let Some(b) = banner_mut(app, slot).filter(|b| b.phase == Phase::Up) else {
		return;
	};
	b.phase = Phase::Gone;
	b.grab = None;
	let (card, seqs) = (b.card, b.seqs.clone());
	let ui = &mut app.ui;
	let w = ui.rect(card).w / ui.current_zoom(card);
	ui.remove_class(card, "held");
	ui.add_class(card, "go");
	ui.style(card)
		.set(P::Transform, TransformFn::translate_x(w + 48.0))
		.set(P::Opacity, 0.0);
	leave(app, slot, GO_MS);
	for seq in seqs {
		app.session.dismiss_entry(seq);
	}
	app.render();
}

/// Closes card `slot`'s slot `after` ms (its card gone by then) and drops
/// the card once it closed.
fn leave(app: &mut Tern, slot: NodeId, after: f64) {
	close(app, slot, after);
	app.ui
		.after(after + CLOSE_MS, move |app: &mut Tern| remove(app, slot));
}

/// Closes slot `slot` in `after` ms: the cards below glide up.
fn close(app: &mut Tern, slot: NodeId, after: f64) {
	app.ui.after(after, move |app: &mut Tern| {
		if app.ui.contains(slot) {
			app.ui.add_class(slot, "gone");
		}
	});
}

/// Drops card `slot` and its slot.
fn remove(app: &mut Tern, slot: NodeId) {
	app.banners.cards.retain(|b| b.slot != slot);
	if app.ui.contains(slot) {
		app.ui.remove(slot);
	}
}

/// A click on card `slot` goes to its pane, switching tab and session;
/// seeing it clears its entries, and the card fades. The click a drag's
/// release makes goes nowhere.
fn click(app: &mut Tern, slot: NodeId) {
	let Some(b) = banner_mut(app, slot) else {
		return;
	};
	if std::mem::take(&mut b.dragged) || b.phase != Phase::Up {
		return;
	}
	let pane = b.pane;
	app.session.focus(pane);
	app.render();
}

/// A hand took card `slot`: it follows without easing, its clock stopped.
fn hold(app: &mut Tern, slot: NodeId, grab: Grab) {
	disarm(app, slot);
	let Some(b) = banner_mut(app, slot) else {
		return;
	};
	b.grab = Some(grab);
	let card = b.card;
	app.ui.remove_class(card, "back");
	app.ui.add_class(card, "held");
}

/// Moves card `slot` `dx` window px right of its place (left only a
/// little, resisting), fading as it goes.
fn follow(app: &mut Tern, slot: NodeId, dx: f32) {
	let Some(card) = banner(app, slot).map(|b| b.card) else {
		return;
	};
	let ui = &mut app.ui;
	let (w, zoom) = (ui.rect(card).w.max(1.0), ui.current_zoom(card));
	let x = if dx < 0.0 { dx * 0.2 } else { dx };
	let gone = (x / w).clamp(0.0, 1.0);
	ui.style(card)
		.set(P::Transform, TransformFn::translate_x(x / zoom))
		.set(P::Opacity, gone.mul_add(-0.7, 1.0));
}

/// The hand on card `slot` let go short of dismissing it: it springs back
/// and its clock starts over.
fn spring(app: &mut Tern, slot: NodeId) {
	let Some(b) = banner_mut(app, slot).filter(|b| b.phase == Phase::Up) else {
		return;
	};
	b.grab = None;
	let card = b.card;
	let ui = &mut app.ui;
	ui.remove_class(card, "held");
	ui.add_class(card, "back");
	ui.style(card).clear(P::Transform).clear(P::Opacity);
	ui.after(BACK_MS, move |app: &mut Tern| {
		if app.ui.contains(card) {
			app.ui.remove_class(card, "back");
		}
	});
	arm(app, slot);
}

/// Two or three fingers swiping right over card `slot` take it along; the
/// engine's verdict when they lift dismisses it or springs it back. A
/// discrete three-finger swipe right (a lone `Ended`) dismisses it at once.
fn swipe(app: &mut Tern, slot: NodeId, ev: &mut Event) {
	let Some(b) = banner(app, slot) else {
		return;
	};
	let (up, grab) = (b.phase == Phase::Up, b.grab);
	let right = ev.swipe == Some(SwipeDirection::Right);
	match (ev.phase, grab) {
		(ScrollPhase::Began, None) if up && right => hold(app, slot, Grab::Swipe),
		(ScrollPhase::Changed, Some(Grab::Swipe)) => {
			follow(app, slot, ev.progress * SWIPE_DISTANCE);
		},
		(ScrollPhase::Ended, Some(Grab::Swipe)) => dismiss(app, slot),
		(ScrollPhase::Canceled, Some(Grab::Swipe)) => spring(app, slot),
		(ScrollPhase::Ended, None) if up && right && ev.swipe_kind == SwipeKind::Fingers => {
			dismiss(app, slot);
		},
		_ => return,
	}
	// Claimed: the tabs' three-finger swipe and tab peek never see it.
	ev.prevent();
	ev.stop();
}

/// A primary press on card `slot` may become a drag; the keyboard stays
/// where it was.
fn press(app: &mut Tern, slot: NodeId, ev: &mut Event) {
	ev.keep_focus();
	if ev.button != PointerButton::Primary || app.ui.closest(ev.target, ".tn-bn-x").is_some() {
		return;
	}
	let Some(b) = banner_mut(app, slot) else {
		return;
	};
	b.dragged = false;
	if b.phase != Phase::Up || b.grab.is_some() {
		return;
	}
	b.grab = Some(Grab::Press { x0: ev.x, y0: ev.y, moved: false });
	let card = b.card;
	app.ui.set_pointer_capture(card);
}

/// The pointer moving with a press on card `slot`: once it went [`SLOP`]
/// sideways more than up or down, the card follows it.
fn drag(app: &mut Tern, slot: NodeId, ev: &Event) {
	let Some(Grab::Press { x0, y0, moved }) = banner(app, slot).and_then(|b| b.grab) else {
		return;
	};
	let (dx, dy) = (ev.x - x0, ev.y - y0);
	if !moved {
		if dx.abs() < SLOP || dx.abs() < dy.abs() {
			return;
		}
		hold(app, slot, Grab::Press { x0, y0, moved: true });
	}
	follow(app, slot, dx);
}

/// The press on card `slot` let go: dragged past half the swipe distance
/// it dismisses the card, shorter it springs back; unmoved, it stays a
/// click.
fn release(app: &mut Tern, slot: NodeId, ev: &Event) {
	let Some(b) = banner_mut(app, slot) else {
		return;
	};
	let Some(Grab::Press { x0, moved, .. }) = b.grab else {
		return;
	};
	b.grab = None;
	if !moved {
		return;
	}
	b.dragged = true;
	if ev.x - x0 >= SWIPE_COMMIT * SWIPE_DISTANCE {
		dismiss(app, slot);
	} else {
		spring(app, slot);
	}
}

/// The host took the press on card `slot` away: a dragged card springs
/// back.
fn let_go(app: &mut Tern, slot: NodeId) {
	let Some(b) = banner_mut(app, slot) else {
		return;
	};
	if let Some(Grab::Press { moved, .. }) = b.grab {
		b.grab = None;
		if moved {
			spring(app, slot);
		}
	}
}

/// Keeps the stack under Carly while she shows (she takes the same
/// corner); under the layout's bar otherwise (banners.css).
fn place(app: &mut Tern) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	let below = super::carly::bottom(app);
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	let below: Option<f32> = None;
	let stack = app.banners.stack;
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
