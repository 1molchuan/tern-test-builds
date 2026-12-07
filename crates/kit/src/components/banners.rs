//! Stacked banners: cards announced in a corner, newest on top, each up
//! until its clock runs out, a hand swipes it off or the app takes it down.
//!
//! The app builds each card's DOM under the stack's root (a slot holding
//! the card) and its content; [`push`] puts the slot on top and wires the
//! mechanics, reaching the app through [`BannerHost`]:
//! - **Hold while hovered**: a card's clock ([`BannerHost::stay`], started by
//!   [`arm`]) waits while the pointer rests on it or a hand holds it;
//!   [`BannerHost::expire`] runs once it runs out.
//! - **Swipe to dismiss**: two or three fingers swiping right over it
//!   ([`SwipeFollow`]), or a press dragging it sideways past [`SLOP`] (up or
//!   down is the app's: [`sideways`]), take it along (`.held`), fading as it
//!   goes; let go past the swipe's commit threshold
//!   ([`SwipeTuning`](stencil_ui::SwipeTuning)) and it slides off ([`dismiss`]:
//!   `.go`, [`BannerHost::dismissed`]), short of that it springs back
//!   (`.back`). Its close button and a discrete three-finger swipe right
//!   dismiss it at once.
//! - **Leaving**: dismissed, faded ([`fade`]: `.out`) or taken down by the app
//!   ([`take_down`]), its slot closes ([`close`]: `.gone`) so the cards below
//!   glide, and it is dropped ([`remove`]).
//! - A click on it that was no drag is [`BannerHost::activate`].
//!
//! The app's sheet styles the stack and the state classes; [`BannerTimes`]
//! says how long its transitions take.

use stencil_ui::{
	Event, EventKind, HasUi, NodeId, PointerButton, SwipeDirection, SwipeKind, TimerId,
	css::{Property as P, TransformFn},
};

use crate::gesture::{SwipeFollow, SwipeStep};

/// Pointer travel (px) before a press on a card drags it.
pub const SLOP: f32 = 6.0;

/// How far past its own width a dismissed card slides off (px).
const GO_PAST: f32 = 48.0;

/// How long the app's sheet takes for each of a card's transitions (ms).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BannerTimes {
	/// A card fading where it is (`.out`).
	pub fade:  f64,
	/// A dismissed card sliding off (`.go`).
	pub go:    f64,
	/// A card springing back to its place (`.back`).
	pub back:  f64,
	/// A slot closing once its card left (`.gone`).
	pub close: f64,
}

/// A stack of banners: its root and cards, the newest (top) first, each
/// carrying the app's `T`.
#[derive(Debug)]
pub struct Stack<T> {
	/// The stack's element, holding the slots.
	root:  NodeId,
	/// The sheet's transition times.
	times: BannerTimes,
	/// The cards, top first.
	cards: Vec<Banner<T>>,
}

impl<T> Default for Stack<T> {
	fn default() -> Self {
		Self { root: NodeId::default(), times: BannerTimes::default(), cards: Vec::new() }
	}
}

impl<T> Stack<T> {
	/// An empty stack in `root`, whose sheet takes `times`.
	pub const fn new(root: NodeId, times: BannerTimes) -> Self {
		Self { root, times, cards: Vec::new() }
	}

	/// The stack's element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// The sheet's transition times.
	pub const fn times(&self) -> BannerTimes {
		self.times
	}

	/// The cards, top first (up or leaving).
	pub fn cards(&self) -> &[Banner<T>] {
		&self.cards
	}

	/// The cards, top first, to change their data.
	pub fn cards_mut(&mut self) -> &mut [Banner<T>] {
		&mut self.cards
	}

	/// The card in slot `slot`.
	pub fn get(&self, slot: NodeId) -> Option<&Banner<T>> {
		self.cards.iter().find(|b| b.slot == slot)
	}

	/// The card in slot `slot`, to change.
	pub fn get_mut(&mut self, slot: NodeId) -> Option<&mut Banner<T>> {
		self.cards.iter_mut().find(|b| b.slot == slot)
	}
}

/// One card of a [`Stack`] and the app's data for it.
#[derive(Debug)]
pub struct Banner<T> {
	/// The app's data.
	pub data: T,
	/// Its slot in the stack.
	slot:     NodeId,
	/// The card in the slot: what moves, fades and takes the hand.
	card:     NodeId,
	/// Its close button.
	close:    Option<NodeId>,
	/// Up, not leaving.
	up:       bool,
	/// Its clock.
	timer:    Option<TimerId>,
	/// The pointer rests on it.
	hover:    bool,
	/// A two- or three-finger swipe it claimed.
	swipe:    SwipeFollow<()>,
	/// A press on it.
	press:    Option<Press>,
	/// A drag just let go of it: the click its release makes is no click.
	dragged:  bool,
}

impl<T> Banner<T> {
	/// Its slot in the stack (the card's key).
	pub const fn slot(&self) -> NodeId {
		self.slot
	}

	/// The card in the slot.
	pub const fn card(&self) -> NodeId {
		self.card
	}

	/// Whether it is up (not leaving).
	pub const fn is_up(&self) -> bool {
		self.up
	}

	/// Whether a hand holds it: a press or a swipe on it not yet let go.
	pub const fn is_held(&self) -> bool {
		self.swipe.is_held() || self.press.is_some()
	}
}

/// A press on a card.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
	/// Where it went down (window px).
	x0:       f32,
	/// Where it went down (window px).
	y0:       f32,
	/// Past [`SLOP`]: whether it went sideways (the card follows it) or up
	/// or down ([`sideways`]).
	sideways: Option<bool>,
}

/// Which way a press that traveled (`dx`, `dy`) window px went.
///
/// Past [`SLOP`]: `Some(true)` sideways, where the card follows it,
/// `Some(false)` up or down, left to the app (a phone's card swiped up);
/// `None` within it. The first answer holds for the rest of the press.
pub fn sideways(dx: f32, dy: f32) -> Option<bool> {
	(dx.abs().max(dy.abs()) >= SLOP).then_some(dx.abs() >= dy.abs())
}

/// An app showing a [`Stack`]: where it keeps it and what its cards do.
pub trait BannerHost: HasUi {
	/// What each card carries.
	type Data;

	/// The stack.
	fn stack(&self) -> &Stack<Self::Data>;

	/// The stack, to change.
	fn stack_mut(&mut self) -> &mut Stack<Self::Data>;

	/// How long card `slot` stays up from now; `None` stops its clock (the
	/// window in the background).
	fn stay(&self, slot: NodeId) -> Option<f64>;

	/// Card `slot`'s clock ran out.
	fn expire(&mut self, slot: NodeId);

	/// A click on card `slot` that was no drag.
	fn activate(&mut self, slot: NodeId);

	/// Card `slot` was dismissed (swiped off, its close button): it slides
	/// off.
	fn dismissed(&mut self, slot: NodeId);
}

/// Puts `slot` (mounted under the stack's root, holding `card`, with an
/// optional `close` button inside) on top of the stack with `data` and
/// wires its mechanics. Its clock waits for [`arm`].
pub fn push<A: BannerHost>(
	app: &mut A,
	slot: NodeId,
	card: NodeId,
	close: Option<NodeId>,
	data: A::Data,
) {
	let root = app.stack().root;
	let ui = app.ui();
	if let Some(top) = ui.children(root).first().copied()
		&& top != slot
	{
		ui.insert_before(root, slot, Some(top));
	}
	ui.on(card, EventKind::Click, move |app: &mut A, _| click(app, slot));
	if let Some(x) = close {
		ui.on(x, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			ev.stop();
			dismiss(app, slot);
		});
	}
	ui.on(card, EventKind::PointerEnter, move |app: &mut A, _| hover(app, slot, true));
	ui.on(card, EventKind::PointerLeave, move |app: &mut A, _| hover(app, slot, false));
	ui.on(card, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| press(app, slot, ev));
	ui.on(card, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| drag(app, slot, ev));
	ui.on(card, EventKind::PointerUp, move |app: &mut A, ev: &mut Event| release(app, slot, ev));
	ui.on(card, EventKind::PointerCancel, move |app: &mut A, _| let_go(app, slot));
	ui.on(card, EventKind::Swipe, move |app: &mut A, ev: &mut Event| swipe(app, slot, ev));
	app.stack_mut().cards.insert(0, Banner {
		data,
		slot,
		card,
		close,
		up: true,
		timer: None,
		hover: false,
		swipe: SwipeFollow::new(),
		press: None,
		dragged: false,
	});
}

/// Starts card `slot`'s clock over ([`BannerHost::stay`]), unless the
/// pointer rests on it or a hand holds it.
pub fn arm<A: BannerHost>(app: &mut A, slot: NodeId) {
	disarm(app, slot);
	let Some(ms) = app
		.stack()
		.get(slot)
		.filter(|b| b.up && !b.hover && !b.is_held())
		.and_then(|_| app.stay(slot))
	else {
		return;
	};
	let timer = app.ui().after(ms, move |app: &mut A| {
		if let Some(b) = app.stack_mut().get_mut(slot) {
			b.timer = None;
		}
		app.expire(slot);
	});
	if let Some(b) = app.stack_mut().get_mut(slot) {
		b.timer = Some(timer);
	}
}

/// Stops card `slot`'s clock.
fn disarm<A: BannerHost>(app: &mut A, slot: NodeId) {
	if let Some(timer) = app.stack_mut().get_mut(slot).and_then(|b| b.timer.take()) {
		app.ui().cancel_timer(timer);
	}
}

/// Takes card `slot` down: its clock stops, a hand on it lets go and it is
/// no longer up. Returns its card; `None` when it was not up.
pub fn take_down<A: BannerHost>(app: &mut A, slot: NodeId) -> Option<NodeId> {
	disarm(app, slot);
	let b = app.stack_mut().get_mut(slot).filter(|b| b.up)?;
	b.up = false;
	b.swipe.take();
	b.press = None;
	Some(b.card)
}

/// Card `slot` goes where it is: it fades (`.out`), then its slot closes.
pub fn fade<A: BannerHost>(app: &mut A, slot: NodeId) {
	let Some(card) = take_down(app, slot) else {
		return;
	};
	app.ui().add_class(card, "out");
	let ms = app.stack().times.fade;
	leave(app, slot, ms);
}

/// Card `slot` is dismissed: it slides out to the right from wherever the
/// hand left it (`.go`), its slot closes and [`BannerHost::dismissed`]
/// runs.
pub fn dismiss<A: BannerHost>(app: &mut A, slot: NodeId) {
	if slide_off(app, slot).is_some() {
		app.dismissed(slot);
	}
}

/// Card `slot` slides out to the right from wherever it is (`.go`) and its
/// slot closes, without dismissing its contents. Returns its card; `None`
/// when it was not up.
pub fn slide_off<A: BannerHost>(app: &mut A, slot: NodeId) -> Option<NodeId> {
	let card = take_down(app, slot)?;
	let ui = app.ui();
	let w = ui.local_rect(card).w;
	ui.remove_class(card, "held");
	ui.add_class(card, "go");
	ui.style(card)
		.set(P::Transform, TransformFn::translate_x(w + GO_PAST))
		.set(P::Opacity, 0.0);
	let ms = app.stack().times.go;
	leave(app, slot, ms);
	Some(card)
}

/// Closes card `slot`'s slot `after` ms (its card gone by then) and drops
/// the card once it closed.
pub fn leave<A: BannerHost>(app: &mut A, slot: NodeId, after: f64) {
	close(app, slot, after);
	let ms = after + app.stack().times.close;
	app.ui().after(ms, move |app: &mut A| remove(app, slot));
}

/// Closes slot `slot` in `after` ms (`.gone`): the cards below glide.
pub fn close<A: BannerHost>(app: &mut A, slot: NodeId, after: f64) {
	app.ui().after(after, move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(slot) {
			ui.add_class(slot, "gone");
		}
	});
}

/// Drops card `slot` and its slot.
pub fn remove<A: BannerHost>(app: &mut A, slot: NodeId) {
	app.stack_mut().cards.retain(|b| b.slot != slot);
	let ui = app.ui();
	if ui.contains(slot) {
		ui.remove(slot);
	}
}

/// A click on card `slot`: the click a drag's release makes goes nowhere.
fn click<A: BannerHost>(app: &mut A, slot: NodeId) {
	let Some(b) = app.stack_mut().get_mut(slot) else {
		return;
	};
	if std::mem::take(&mut b.dragged) || !b.up {
		return;
	}
	app.activate(slot);
}

/// The pointer came to rest on card `slot` (`on`), stopping its clock, or
/// left it, starting it over.
fn hover<A: BannerHost>(app: &mut A, slot: NodeId, on: bool) {
	if let Some(b) = app.stack_mut().get_mut(slot) {
		b.hover = on;
	}
	if on {
		disarm(app, slot);
	} else {
		arm(app, slot);
	}
}

/// A hand took card `slot`: it follows without easing, its clock stopped.
fn hold<A: BannerHost>(app: &mut A, slot: NodeId) {
	disarm(app, slot);
	let Some(card) = app.stack().get(slot).map(|b| b.card) else {
		return;
	};
	let ui = app.ui();
	ui.remove_class(card, "back");
	ui.add_class(card, "held");
}

/// Moves card `slot` `dx` window px right of its place (left only a
/// little, resisting), fading as it goes.
fn follow<A: BannerHost>(app: &mut A, slot: NodeId, dx: f32) {
	let Some(card) = app.stack().get(slot).map(|b| b.card) else {
		return;
	};
	let ui = app.ui();
	let (w, zoom) = (ui.rect(card).w.max(1.0), ui.current_zoom(card));
	let x = if dx < 0.0 { dx * 0.2 } else { dx };
	let gone = (x / w).clamp(0.0, 1.0);
	ui.style(card)
		.set(P::Transform, TransformFn::translate_x(x / zoom))
		.set(P::Opacity, gone.mul_add(-0.7, 1.0));
}

/// The hand on card `slot` let go short of dismissing it: it springs back
/// (`.back`) and its clock starts over.
pub fn spring<A: BannerHost>(app: &mut A, slot: NodeId) {
	let Some(b) = app.stack_mut().get_mut(slot).filter(|b| b.up) else {
		return;
	};
	b.swipe.take();
	b.press = None;
	let card = b.card;
	let ms = app.stack().times.back;
	let ui = app.ui();
	ui.remove_class(card, "held");
	ui.add_class(card, "back");
	ui.style(card).clear(P::Transform).clear(P::Opacity);
	ui.after(ms, move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(card) {
			ui.remove_class(card, "back");
		}
	});
	arm(app, slot);
}

/// Two or three fingers swiping right over card `slot` take it along; the
/// engine's verdict when they lift dismisses it or springs it back. A
/// discrete three-finger swipe right (a lone `Ended`) dismisses it at once.
/// A swipe the card claims goes no further.
fn swipe<A: BannerHost>(app: &mut A, slot: NodeId, ev: &mut Event) {
	let tuning = app.ui().host_config().tuning.swipe;
	let right = ev.swipe == Some(SwipeDirection::Right);
	let Some(b) = app.stack_mut().get_mut(slot) else {
		return;
	};
	let (up, free) = (b.up, !b.is_held());
	match b.swipe.step(ev, tuning) {
		SwipeStep::Begin if up && free && right => {
			b.swipe.claim(());
			hold(app, slot);
		},
		SwipeStep::Follow((), reach) => follow(app, slot, reach.travel),
		SwipeStep::Commit(()) => dismiss(app, slot),
		SwipeStep::Cancel(()) => spring(app, slot),
		SwipeStep::Discrete if up && free && right && ev.swipe_kind == SwipeKind::Fingers => {
			dismiss(app, slot);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// A primary press on card `slot` (not on its close button) may become a
/// drag; its clock waits while it is down (a finger never hovers) and the
/// keyboard stays where it was.
fn press<A: BannerHost>(app: &mut A, slot: NodeId, ev: &mut Event) {
	ev.keep_focus();
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(close) = app.stack().get(slot).map(|b| b.close) else {
		return;
	};
	if let Some(x) = close {
		let ui = app.ui();
		if ev.target == x || ui.ancestors(ev.target).any(|n| n == x) {
			return;
		}
	}
	let Some(b) = app.stack_mut().get_mut(slot) else {
		return;
	};
	b.dragged = false;
	if !b.up || b.is_held() {
		return;
	}
	b.press = Some(Press { x0: ev.x, y0: ev.y, sideways: None });
	let card = b.card;
	disarm(app, slot);
	app.ui().set_pointer_capture(card);
}

/// The pointer moving with a press on card `slot`: once it went past
/// [`SLOP`] sideways ([`sideways`]), the card follows it.
fn drag<A: BannerHost>(app: &mut A, slot: NodeId, ev: &Event) {
	let Some(Press { x0, y0, sideways: locked }) = app.stack().get(slot).and_then(|b| b.press)
	else {
		return;
	};
	let dx = ev.x - x0;
	let way = locked.or_else(|| sideways(dx, ev.y - y0));
	if locked.is_none()
		&& let Some(way) = way
	{
		if let Some(b) = app.stack_mut().get_mut(slot) {
			b.press = Some(Press { x0, y0, sideways: Some(way) });
		}
		if way {
			hold(app, slot);
		}
	}
	if way == Some(true) {
		follow(app, slot, dx);
	}
}

/// The press on card `slot` let go: dragged past the swipe's commit
/// threshold it dismisses the card, shorter it springs back; otherwise its
/// clock starts over and it stays a click (unmoved) or the app's swipe.
fn release<A: BannerHost>(app: &mut A, slot: NodeId, ev: &Event) {
	// A touch's long press dispatches a secondary press and release of its
	// own: the finger is still down.
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(b) = app.stack_mut().get_mut(slot) else {
		return;
	};
	let Some(Press { x0, sideways, .. }) = b.press.take() else {
		return;
	};
	if sideways != Some(true) {
		arm(app, slot);
		return;
	}
	b.dragged = true;
	let swipe = app.ui().host_config().tuning.swipe;
	if ev.x - x0 >= swipe.commit * swipe.distance {
		dismiss(app, slot);
	} else {
		spring(app, slot);
	}
}

/// The host took the press on card `slot` away: a dragged card springs
/// back, any other's clock starts over.
fn let_go<A: BannerHost>(app: &mut A, slot: NodeId) {
	let Some(b) = app.stack_mut().get_mut(slot) else {
		return;
	};
	match b.press.take() {
		Some(Press { sideways: Some(true), .. }) => spring(app, slot),
		Some(_) => arm(app, slot),
		None => {},
	}
}
