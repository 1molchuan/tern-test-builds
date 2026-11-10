//! Dragging a card: a press on a card selects it and arms the drag; past a
//! few px it lifts — the card floats in the block's ghost layer under the
//! pointer and a slot opens where it would land (the lane nearest the
//! pointer, between the shown cards around it) — and the release moves it
//! there, the card gliding from where it was let go into its place. Esc or
//! a lost pointer puts it back. Near an edge of the lanes (or of a lane's
//! cards) the area scrolls along.

use stencil_board::CardId;
use stencil_ui::{
	Event, Key, NodeId, Tag,
	css::{Property, TransformFn},
	gfx::Rect,
};

use super::{io, ops, phone, render};
use crate::view::Tern;

/// How far a press moves before it lifts the card (window px).
const THRESHOLD: f32 = 4.0;

/// How close to an edge the pointer scrolls the area along (the board's
/// px).
const EDGE: f32 = 36.0;

/// The fastest edge scroll per pointer move (the board's px).
const SCROLL_MAX: f32 = 14.0;

/// A card being dragged.
pub(super) struct Drag {
	/// The card.
	card:    CardId,
	/// Its `.bd-card`.
	node:    NodeId,
	/// Where the press was (window px).
	press:   (f32, f32),
	/// Where the pointer is (window px).
	pointer: (f32, f32),
	/// The card left its lane and follows the pointer.
	lifted:  bool,
	/// Where in the card it was grabbed (window px).
	grab:    (f32, f32),
	/// The slot open where it would land.
	slot:    Option<NodeId>,
	/// Where it would land: lane and slot among its shown cards.
	target:  Option<(usize, usize)>,
}

impl Drag {
	/// Whether the card left its lane.
	pub(super) const fn lifted(&self) -> bool {
		self.lifted
	}

	/// The card.
	pub(super) const fn card(&self) -> CardId {
		self.card
	}
}

/// A press in the lanes: a card takes the selection (its menu on the
/// secondary button) and, off its circle and fields, arms a drag.
pub(super) fn press(app: &mut Tern, id: u64, ev: &mut Event) {
	if phone::press(app, id, ev) {
		return;
	}
	let Some(card) = ops::press_card(app, id, ev) else {
		return;
	};
	if app.ui.closest(ev.target, "input,textarea,button").is_none() {
		grab(app, id, card, (ev.x, ev.y));
	}
}

/// Holds `card` of block `id` at window point `at` (a press, or a world
/// command's): it lifts once the pointer moves past the threshold.
pub(super) fn grab(app: &mut Tern, id: u64, card: stencil_board::CardId, at: (f32, f32)) {
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	let Some(node) = view.cards.get(&card).map(|n| n.root) else {
		return;
	};
	view.drag = Some(Drag {
		card,
		node,
		press: at,
		pointer: at,
		lifted: false,
		grab: (0.0, 0.0),
		slot: None,
		target: None,
	});
	app.ui.set_pointer_capture(node);
}

/// The pointer moved: past the threshold the card lifts, then follows it
/// and the slot moves to where it would land.
pub(super) fn follow(app: &mut Tern, id: u64, ev: &mut Event) {
	if phone::follow(app, id, ev) {
		return;
	}
	if hover(app, id, (ev.x, ev.y)) {
		ev.prevent();
	}
}

/// Moves the held card's pointer to window point `at`; whether the card is
/// lifted (a drag, not a click).
pub(super) fn hover(app: &mut Tern, id: u64, at: (f32, f32)) -> bool {
	let Some(drag) = app.stage.board_mut(id).and_then(|v| v.drag.as_mut()) else {
		return false;
	};
	drag.pointer = at;
	if !drag.lifted {
		let (dx, dy) = (at.0 - drag.press.0, at.1 - drag.press.1);
		if dx.hypot(dy) < THRESHOLD {
			return false;
		}
		// On the phone a long press opened the card's menu: dragging on
		// takes the card instead.
		phone::lifted(app);
		lift(app, id);
	}
	edge_scroll(app, id);
	place(app, id);
	true
}

/// Takes the held card out of its lane into the ghost layer, a slot of its
/// height left where it was.
fn lift(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board_mut(id) else {
		return;
	};
	let Some(drag) = view.drag.as_mut() else {
		return;
	};
	let _span = tracing::debug_span!("board_drag", id).entered();
	let r = ui.rect(drag.node);
	let z = ui.zoom_of(view.root);
	drag.grab = (drag.press.0 - r.x, drag.press.1 - r.y);
	drag.lifted = true;
	ui.deny_click();
	let slot = ui.create(Tag::Div);
	ui.add_class(slot, "bd-slot");
	ui.style(slot).set(Property::Height, z.local(r.h));
	if let Some(parent) = ui.parent(drag.node) {
		ui.insert_before(parent, slot, Some(drag.node));
	}
	drag.slot = Some(slot);
	ui.append(view.ghosts, drag.node);
	ui.add_class(drag.node, "lifted");
	ui.style(drag.node).set(Property::Width, z.local(r.w));
	ui.add_class(view.root, "dragging");
}

/// Puts the lifted card under the pointer and the slot where it would land.
fn place(app: &mut Tern, id: u64) {
	let target = target(app, id);
	let Tern { ui, stage, .. } = &mut *app;
	let Some(view) = stage.board_mut(id) else {
		return;
	};
	let Some(drag) = view.drag.as_mut() else {
		return;
	};
	let frame = ui.rect(view.root);
	let z = ui.zoom_of(view.root);
	let x = z.local(drag.pointer.0 - drag.grab.0 - frame.x);
	let y = z.local(drag.pointer.1 - drag.grab.1 - frame.y);
	ui.style(drag.node)
		.set(Property::Transform, TransformFn::translate(x, y));
	if target == drag.target {
		return;
	}
	drag.target = target;
	let (Some((lane, slot)), Some(hole)) = (target, drag.slot) else {
		return;
	};
	let Some(cards) = view.lanes.get(lane).map(|l| l.cards) else {
		return;
	};
	let before = view
		.visible
		.get(lane)
		.into_iter()
		.flatten()
		.filter(|&&c| c != drag.card)
		.nth(slot)
		.and_then(|c| view.cards.get(c))
		.map(|n| n.root);
	let held = drag.card;
	render::fly(app, id, render::Flight::around(held), move |app| {
		app.ui.insert_before(cards, hole, before);
	});
}

/// Where the lifted card would land under the pointer: the lane nearest it
/// (by its box), the slot before the first shown card whose middle is
/// below the pointer (a folded section: its end).
fn target(app: &mut Tern, id: u64) -> Option<(usize, usize)> {
	let Tern { ui, stage, .. } = app;
	let view = stage.board(id)?;
	let drag = view.drag.as_ref()?;
	let (x, y) = drag.pointer;
	let away = |r: Rect| {
		let dx = (r.x - x).max(x - (r.x + r.w)).max(0.0);
		let dy = (r.y - y).max(y - (r.y + r.h)).max(0.0);
		dx.hypot(dy)
	};
	let lane = view
		.lanes
		.iter()
		.enumerate()
		.map(|(l, n)| (l, away(ui.rect(n.root))))
		.min_by(|a, b| a.1.total_cmp(&b.1))?
		.0;
	let shown: Vec<NodeId> = view.visible[lane]
		.iter()
		.filter(|&&c| c != drag.card)
		.filter_map(|c| view.cards.get(c).map(|n| n.root))
		.collect();
	if view.folded.contains(&view.board.lanes[lane].id) {
		return Some((lane, shown.len()));
	}
	let slot = shown
		.iter()
		.position(|&n| {
			let r = ui.rect(n);
			y < r.y + r.h / 2.0
		})
		.unwrap_or(shown.len());
	Some((lane, slot))
}

/// Scrolls the lanes (and the cards of the lane under the pointer) when it
/// nears their edges.
fn edge_scroll(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board(id) else {
		return;
	};
	let Some(drag) = view.drag.as_ref() else {
		return;
	};
	let z = ui.zoom_of(view.root);
	let speed = |at: f32, lo: f32, hi: f32| {
		let (near, far) = (z.local(at - lo), z.local(hi - at));
		if near < EDGE {
			-SCROLL_MAX * ((EDGE - near) / EDGE).min(1.0)
		} else if far < EDGE {
			SCROLL_MAX * ((EDGE - far) / EDGE).min(1.0)
		} else {
			0.0
		}
	};
	let (x, y) = drag.pointer;
	let mut scrolls = Vec::new();
	let area = ui.rect(view.lanes_el);
	scrolls.push((
		view.lanes_el,
		speed(x, area.x, area.x + area.w),
		speed(y, area.y, area.y + area.h),
	));
	let under = view.lanes.iter().map(|l| l.cards).find(|&c| {
		let r = ui.rect(c);
		x >= r.x && x <= r.x + r.w
	});
	if let Some(cards) = under {
		let r = ui.rect(cards);
		scrolls.push((cards, 0.0, speed(y, r.y, r.y + r.h)));
	}
	for (node, sx, sy) in scrolls {
		if sx == 0.0 && sy == 0.0 {
			continue;
		}
		let [left, top] = ui.node(node).scroll;
		ui.scroll_to(node, left + sx, top + sy, stencil_ui::ScrollBehavior::Auto);
	}
}

/// The release: a lifted card lands where its slot is (a press that never
/// lifted was a click: the press selected it).
pub(super) fn release(app: &mut Tern, id: u64, ev: &mut Event) {
	if phone::release(app, id, ev) {
		return;
	}
	if let_go(app, id) {
		ev.prevent();
	}
}

/// Lets the held card go: a lifted one lands where its slot is; whether one
/// was lifted.
pub(super) fn let_go(app: &mut Tern, id: u64) -> bool {
	let Some(drag) = app.stage.board_mut(id).and_then(|v| v.drag.take()) else {
		return false;
	};
	if drag.lifted {
		land(app, id, &drag, drag.target);
	}
	drag.lifted
}

/// Esc while a card is lifted puts it back.
pub(super) fn key(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.key == Some(Key::Escape)
		&& app
			.stage
			.board(id)
			.and_then(|v| v.drag.as_ref())
			.is_some_and(Drag::lifted)
	{
		ev.prevent();
		ev.stop();
		cancel(app, id);
	}
}

/// The drag ends without a move (Esc, a lost pointer).
pub(super) fn cancel(app: &mut Tern, id: u64) {
	let Some(drag) = app.stage.board_mut(id).and_then(|v| v.drag.take()) else {
		return;
	};
	if drag.lifted {
		land(app, id, &drag, None);
	}
}

/// Ends `drag`: the slot closes, the card leaves the ghost layer and moves
/// to `to` (lane, slot), then glides from where it floated into its place.
fn land(app: &mut Tern, id: u64, drag: &Drag, to: Option<(usize, usize)>) {
	let landed = render::glide(app, id, Some(drag.card), |app| {
		if let Some(slot) = drag.slot {
			app.ui.remove(slot);
		}
		app.ui.remove_class(drag.node, "lifted");
		app.ui
			.style(drag.node)
			.clear(Property::Transform)
			.clear(Property::Width);
		let Some(view) = app.stage.board_mut(id) else {
			return false;
		};
		let root = view.root;
		// The card goes back among the lanes at the next sync, moved or not.
		view.touch();
		app.ui.remove_class(root, "dragging");
		if let Some((lane, slot)) = to {
			ops::move_to(app, id, drag.card, lane, slot);
		}
		render::sync_view(app, id);
		true
	});
	if landed {
		io::catch_up(app, id);
		app.render();
	}
}
