//! The board on the phone shell (`styles/board-phone.css`).
//!
//! - **Lane sections**: the board reads top to bottom (the desktop's List view)
//!   under a row of lane chips that jump to a lane (a selection tick) and
//!   follow the scroll. Lane headers always show + (a card at the top) and ⋯
//!   (Rename, Fold, Move lane left / right, Done lane, Delete lane…).
//! - **Cards**: the 44pt circle marks a card done (a success notification; it
//!   slides into the done lane). A swipe right does the same; a swipe left
//!   reveals Move and Delete (a full swipe deletes). The long press opens the
//!   card's menu with all of them plus Move to top / bottom and Copy; dragging
//!   on from there lifts the card, the desktop's drag.
//! - **The card page**, pushed over the board in place of the details sheet:
//!   the title, wrapping, its text alone (plain; its Markdown while edited,
//!   [`title_focus`], saved with the card's tags and due date, [`retitle`]);
//!   lane, tag and due-date chips (the lane chip opens Move); subtasks with
//!   checks, ≡ handles to reorder and a swipe to delete; the notes. Its pill:
//!   Move, Delete, white Mark done. The shell's Back (and the left-edge swipe)
//!   pops it ([`crumbs`], [`pop`]).
//! - **The Move sheet**: the lanes with their counts and To the top / To the
//!   bottom; a lane sends the card flying there on the bouncy spring, with a
//!   medium impact and an Undo toast.
//! - **The action pill** (`block_pill`): filter, hide done, white + Card (a
//!   card at the top of the lane on screen).

use stencil_board::{CardId, Date, Meta, Span};
use stencil_i18n::tr;
use stencil_kit::{MenuItem, Segmented};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, NodeId, PointerButton, PointerType, ScrollBehavior, Ui,
	css::{Length, Property, TransformFn},
	gfx::Vec2,
	ui,
};

use super::{BoardView, drag, ops, render};
use crate::{
	session::{Pane, board::BoardBlock},
	view::{
		Tern,
		block_pill::{self, Act},
		keymap::BoardChord,
		menus,
		phone_nav::Crumb,
		phone_sheet::{self, Detent, Dismiss, Row, Spec},
		touch::{self, Haptic},
	},
};

/// One swipe action's width (px): a swipe this far reveals the actions,
/// and its threshold plays the light impact.
const REVEAL: f32 = 72.0;

/// How far a finger moves before a press becomes a swipe (px).
const SLOP: f32 = 8.0;

/// The share of a row's width past which a swipe commits its leading
/// action on release (done to the right, delete to the left).
const FULL: f32 = 0.5;

/// How long the card page takes to leave when it pops (ms;
/// `.bd-sheet.ph-leave` in `board-phone.css`).
const LEAVE_MS: f64 = 250.0;

/// Where a lane's section reads as on screen: under the chips' row, by
/// this much (px).
const SECTION_SLACK: f32 = 24.0;

/// The nodes [`mount`] fills.
pub(super) struct Slots {
	/// `.tn-board`, the pill's parent.
	pub root:   NodeId,
	/// `.bd-lanes`, the sections' scroller.
	pub lanes:  NodeId,
	/// `.bd-ph-chips`, the lane chips' row.
	pub chips:  NodeId,
	/// The card page's Subtasks label.
	pub subs_l: NodeId,
	/// The card page's subtasks.
	pub subs:   NodeId,
	/// The card page's Add subtask row.
	pub add:    NodeId,
}

/// A row a swipe moves: a card on the board or a subtask on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
	/// A card.
	Card(CardId),
	/// The page card's `n`th subtask.
	Sub(usize),
}

/// A press that may become a swipe, or one under way.
struct Swipe {
	/// What it moves.
	target: Target,
	/// The row.
	node:   NodeId,
	/// Where the finger touched down (window px).
	start:  Vec2,
	/// The row's offset when it started (an open row's).
	base:   f32,
	/// Its offset now (px; right is positive).
	dx:     f32,
	/// Past the slop: the row follows the finger.
	on:     bool,
	/// Past [`REVEAL`]: the light impact played.
	past:   bool,
	/// The row's width (px).
	width:  f32,
}

/// A subtask held by its ≡ handle.
struct Grip {
	/// Which subtask.
	n:     usize,
	/// Its row.
	node:  NodeId,
	/// Where the finger touched down (window y).
	start: f32,
	/// The rows' middles (window y), in order.
	mids:  Vec<f32>,
	/// Where it would land.
	to:    usize,
}

/// What the pill last showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PillKey {
	/// The card page is open: its card's done state.
	page:    Option<bool>,
	/// Done cards hidden.
	hide:    bool,
	/// The filter shows.
	finding: bool,
}

/// The phone's nodes and state of one board block.
pub(super) struct Ph {
	/// `.bd-ph-chips`.
	chips:     NodeId,
	/// One chip per lane.
	chip_list: Vec<NodeId>,
	/// What the chips last showed: each lane's title and count.
	chip_key:  Vec<(String, usize)>,
	/// The lane on screen (its chip is tinted).
	at:        usize,
	/// The action pill.
	pill:      block_pill::Pill,
	/// What it last showed.
	pill_key:  Option<PillKey>,
	/// The card page's Subtasks label.
	subs_l:    NodeId,
	/// The Add subtask field.
	add:       NodeId,
	/// A press that may become a swipe.
	swipe:     Option<Swipe>,
	/// The row whose actions stay revealed.
	open:      Option<(Target, NodeId)>,
	/// The next click only closes the open row.
	swallow:   bool,
	/// A subtask held by its handle.
	grip:      Option<Grip>,
	/// The Move sheet's placement: the top of the lane (else its bottom).
	top:       bool,
	/// The filter shows.
	finding:   bool,
}

/// Mounts the phone's parts of board block `id` (hidden off the phone by
/// `board-phone.css`).
pub(super) fn mount(ui: &mut Ui<Tern>, id: u64, slots: Slots) -> Ph {
	ui.on(slots.lanes, EventKind::Scroll, move |app: &mut Tern, _| scrolled(app, id));
	let pill = block_pill::mount(ui, slots.root);
	let r = ui!(ui, slots.add =>
		<label class="bd-ph-addrow tp-press">
			<i:plus/>
			<input ref=input type="text" spellcheck="true" placeholder={tr!("blocks.board.add_subtask")}
				aria-label={tr!("blocks.board.add_subtask")} enterkeyhint="done"/>
		</label>
	);
	ui.on(r.input, EventKind::KeyDown, move |app: &mut Tern, ev| {
		if ev.key == Some(stencil_ui::Key::Enter) {
			ev.prevent();
			ev.stop();
			add_subtask(app, id);
		}
	});
	let subs = slots.subs;
	ui.on(subs, EventKind::PointerDown, move |app: &mut Tern, ev| sub_down(app, id, ev));
	ui.on(subs, EventKind::PointerMove, move |app: &mut Tern, ev| sub_move(app, id, ev));
	ui.on(subs, EventKind::PointerUp, move |app: &mut Tern, ev| sub_up(app, id, ev));
	ui.on(subs, EventKind::PointerCancel, move |app: &mut Tern, _| cancel(app, id));
	Ph {
		chips: slots.chips,
		chip_list: Vec::new(),
		chip_key: Vec::new(),
		at: 0,
		pill,
		pill_key: None,
		subs_l: slots.subs_l,
		add: r.input,
		swipe: None,
		open: None,
		swallow: false,
		grip: None,
		top: true,
		finding: false,
	}
}

/// Brings the chips and the pill up to date (on the phone).
pub(super) fn sync(ui: &mut Ui<Tern>, view: &mut BoardView, block: &BoardBlock) {
	let id = view.id;
	let key: Vec<(String, usize)> = view
		.board
		.lanes
		.iter()
		.enumerate()
		.map(|(l, lane)| {
			let title = lane
				.title
				.clone()
				.unwrap_or_else(|| render::untitled().into_owned());
			(title, view.visible.get(l).map_or_default(Vec::len))
		})
		.collect();
	if key != view.ph.chip_key {
		ui.clear_children(view.ph.chips);
		view.ph.chip_list.clear();
		for (l, (title, count)) in key.iter().enumerate() {
			let r = ui!(ui, view.ph.chips =>
				<button class="bd-ph-chip tp-press tp-btn" role="tab" type="button"
					on:click={move |app: &mut Tern, _| jump(app, id, l)}>
					<span ref=t class="t"/>
					<span ref=n class="n"/>
				</button>
			);
			ui.set_text(r.t, title);
			ui.set_text(r.n, count.format_into(&mut std::fmt::NumBuffer::new()));
			view.ph.chip_list.push(r.root);
		}
		view.ph.chip_key = key;
	}
	// A plain checklist (one lane, no heading) needs no chips.
	let solo = view.board.lanes.len() < 2;
	ui.toggle_class(view.ph.chips, "solo", solo);
	view.ph.at = view.ph.at.min(view.board.lanes.len().saturating_sub(1));
	mark(ui, &view.ph);
	ui.toggle_class(view.root, "ph-find", view.ph.finding);
	ui.toggle_class(view.root, "ph-page", view.details.is_some());
	let page = view
		.details
		.and_then(|c| view.board.card(c))
		.map(stencil_board::Card::done);
	let key = PillKey { page, hide: block.hide_done, finding: view.ph.finding };
	if view.ph.pill_key == Some(key) {
		return;
	}
	view.ph.pill_key = Some(key);
	let acts = match page {
		Some(done) => vec![
			Act::new(tr!("blocks.board.move"))
				.icon(Icon::ArrowRight)
				.key("move")
				.on_click(move |app| {
					if let Some(card) = app.stage.board(id).and_then(|v| v.details) {
						open_move(app, id, card);
					}
				}),
			Act::new(tr!("blocks.board.delete"))
				.icon(Icon::Trash)
				.bare()
				.key("delete")
				.on_click(move |app| {
					if let Some(card) = app.stage.board(id).and_then(|v| v.details) {
						delete_card(app, id, card);
					}
				}),
			Act::new(if done {
				tr!("blocks.board.mark_open")
			} else {
				tr!("blocks.board.mark_done")
			})
			.icon(Icon::Check)
			.primary()
			.key("done")
			.on_click(move |app| {
				if let Some(card) = app.stage.board(id).and_then(|v| v.details) {
					finish(app, id, card);
				}
			}),
		],
		None => vec![
			Act::new(if view.ph.finding {
				tr!("blocks.board.hide_filter")
			} else {
				tr!("blocks.board.filter")
			})
			.icon(Icon::Funnel)
			.bare()
			.key("filter")
			.on_click(move |app| find(app, id)),
			Act::new(if block.hide_done {
				tr!("blocks.board.show_done")
			} else {
				tr!("blocks.board.hide_done")
			})
			.icon(if block.hide_done {
				Icon::Eye
			} else {
				Icon::EyeOff
			})
			.bare()
			.key("hide-done")
			.on_click(move |app| super::chord_in(app, id, BoardChord::HideDone)),
			Act::new(tr!("blocks.board.card"))
				.icon(Icon::Plus)
				.primary()
				.key("card")
				.on_click(move |app| new_card(app, id)),
		],
	};
	block_pill::set(ui, view.ph.pill, acts);
}

/// Tints the chip of the lane on screen.
fn mark(ui: &mut Ui<Tern>, ph: &Ph) {
	for (l, &chip) in ph.chip_list.iter().enumerate() {
		let on = l == ph.at;
		ui.toggle_class(chip, "on", on);
		ui.set_attr(chip, "aria-selected", if on { "true" } else { "false" });
	}
}

/// Keeps chip `at` of block `id` in its row's view (the row scrolls
/// sideways).
fn reveal_chip(app: &mut Tern, id: u64) {
	let Some((row, chip)) = app
		.stage
		.board(id)
		.and_then(|v| Some((v.ph.chips, *v.ph.chip_list.get(v.ph.at)?)))
	else {
		return;
	};
	let (r, c) = (app.ui.local_rect(row), app.ui.local_rect(chip));
	let left = app.ui.node(row).scroll[0];
	let x = c.x - r.x + left;
	let target = if x < left + 16.0 {
		x - 16.0
	} else if x + c.w > left + r.w - 16.0 {
		x + c.w - r.w + 16.0
	} else {
		return;
	};
	app.ui
		.scroll_to(row, target.max(0.0), 0.0, ScrollBehavior::Smooth);
}

/// A lane chip: scrolls lane `lane`'s section smoothly to the top with a
/// selection tick.
pub(super) fn jump(app: &mut Tern, id: u64, lane: usize) {
	let Some((scroller, section)) = app
		.stage
		.board(id)
		.and_then(|v| Some((v.lanes_el, v.lanes.get(lane)?.root)))
	else {
		return;
	};
	let top = app.ui.local_rect(section).y - app.ui.local_rect(scroller).y
		+ app.ui.node(scroller).scroll[1];
	app.ui
		.scroll_to(scroller, 0.0, top.max(0.0), ScrollBehavior::Smooth);
	touch::haptic(app, Haptic::Selection);
	if let Some(view) = app.stage.board_mut(id) {
		view.ph.at = lane;
		view.lane = lane;
		mark(&mut app.ui, &view.ph);
	}
	reveal_chip(app, id);
}

/// The sections scrolled: the chip of the lane now at the top takes the
/// tint (the last one's once the scroll reached the end).
fn scrolled(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	if !view.phone || view.lanes.is_empty() {
		return;
	}
	let scroller = view.lanes_el;
	let sections: Vec<NodeId> = view.lanes.iter().map(|l| l.root).collect();
	let top = app.ui.local_rect(scroller).y + SECTION_SLACK;
	let scroll = app.ui.node(scroller).scroll[1];
	let end = scroll >= app.ui.max_scroll(scroller)[1] - 1.0 && scroll > 0.0;
	let at = if end {
		sections.len() - 1
	} else {
		sections
			.iter()
			.rposition(|&s| app.ui.local_rect(s).y <= top)
			.unwrap_or(0)
	};
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	if view.ph.at == at {
		return;
	}
	view.ph.at = at;
	mark(&mut app.ui, &view.ph);
	reveal_chip(app, id);
}

/// The pill's filter: shows the filter field (focused) or hides it,
/// cleared.
fn find(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	view.ph.finding = !view.ph.finding;
	view.touch();
	if view.ph.finding {
		ops::focus_filter(app, id);
	} else {
		ops::clear_filter(app, id);
	}
	app.render();
}

/// The pill's + Card: a new card's editor at the top of the lane on
/// screen.
fn new_card(app: &mut Tern, id: u64) {
	let Some(lane) = app.stage.board(id).map(|v| v.ph.at) else {
		return;
	};
	ops::add_card(app, id, lane, 0);
}

/// Mounts a card's swipe actions under it: Done to its left, Move and
/// Delete to its right.
pub(super) fn dress(ui: &mut Ui<Tern>, card: NodeId) {
	ui!(ui, card =>
		<div class="bd-sw bd-sw-l" aria-hidden="true"><i:check/><span>{tr!("blocks.board.done")}</span></div>
	);
	ui!(ui, card =>
		<div class="bd-sw bd-sw-r">
			<button class="bd-sw-move" type="button" tabindex="-1"><i:arrow-right/><span>{tr!("blocks.board.move")}</span></button>
			<button class="bd-sw-del" type="button" tabindex="-1"><i:trash/><span>{tr!("blocks.board.delete")}</span></button>
		</div>
	);
}

/// Whether `ev` is a secondary press (a long press on touch).
fn secondary(ev: &Event) -> bool {
	ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary)
}

/// Shows row `node` `dx` px off its place (right positive), its actions
/// revealed under it; `settle` springs it there.
fn offset(ui: &mut Ui<Tern>, node: NodeId, dx: f32, settle: bool) {
	ui.toggle_class(node, "bd-sw-settle", settle);
	ui.toggle_class(node, "swiped", dx != 0.0);
	ui.style(node)
		.var("--sw", Length::Px(dx))
		.var("--swl", Length::Px(dx.max(0.0)))
		.var("--swr", Length::Px((-dx).max(0.0)));
}

/// Springs the open row of block `id` back.
fn close_open(app: &mut Tern, id: u64) {
	let Some((_, node)) = app.stage.board_mut(id).and_then(|v| v.ph.open.take()) else {
		return;
	};
	if app.ui.contains(node) {
		offset(&mut app.ui, node, 0.0, true);
	}
}

/// Arms a swipe of `target`'s row `node` from window point `at`.
fn arm(app: &mut Tern, id: u64, target: Target, node: NodeId, at: Vec2) {
	let width = app.ui.local_rect(node).w;
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	let base = match view.ph.open {
		Some((open, _)) if open == target => match target {
			Target::Card(_) => -2.0 * REVEAL,
			Target::Sub(_) => -REVEAL,
		},
		_ => 0.0,
	};
	view.ph.swipe =
		Some(Swipe { target, node, start: at, base, dx: base, on: false, past: base != 0.0, width });
}

/// A press in the lanes on the phone (a finger's): arms a card's swipe;
/// a long press opens its menu (the lane's on a header) and arms the
/// drag. Whether it took the press.
pub(super) fn press(app: &mut Tern, id: u64, ev: &mut Event) -> bool {
	if !crate::view::phone::on(app) || ev.pointer.kind != PointerType::Touch {
		return false;
	}
	let card = ops::card_of(app, id, ev.target);
	if secondary(ev) {
		close_open(app, id);
		// the lift, or the lane header's menu
		if card.is_some() || app.ui.closest(ev.target, ".bd-lh").is_some() {
			touch::haptic(app, Haptic::Medium);
		}
		ops::press_card(app, id, ev);
		if let Some(card) = card
			&& app.ui.closest(ev.target, "input,textarea,button").is_none()
		{
			drag::grab(app, id, card, Vec2::new(ev.x, ev.y));
		}
		return true;
	}
	if ev.button != PointerButton::Primary {
		return true;
	}
	if app.ui.closest(ev.target, ".bd-sw-r").is_some() {
		return true;
	}
	let open = app.stage.board(id).and_then(|v| v.ph.open);
	if let Some((target, _)) = open
		&& card.is_none_or(|c| target != Target::Card(c))
	{
		// A press off the open row only closes it.
		close_open(app, id);
		if let Some(view) = app.stage.board_mut(id) {
			view.ph.swallow = true;
		}
		return true;
	}
	if let Some(card) = card
		&& app.ui.closest(ev.target, ".bd-ck,input,textarea").is_none()
		&& let Some(node) = app
			.stage
			.board(id)
			.and_then(|v| v.cards.get(&card))
			.map(|n| n.root)
	{
		arm(app, id, Target::Card(card), node, Vec2::new(ev.x, ev.y));
	}
	true
}

/// The finger moved: past the slop sideways the row follows it (an
/// upward or downward move leaves it to the scroll). Whether a swipe took
/// the move.
pub(super) fn follow(app: &mut Tern, id: u64, ev: &mut Event) -> bool {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board_mut(id) else {
		return false;
	};
	let Some(s) = view.ph.swipe.as_mut() else {
		return false;
	};
	let d = Vec2::new(ev.x, ev.y) - s.start;
	if !s.on {
		if d.x.abs() < SLOP && d.y.abs() < SLOP {
			return true;
		}
		if d.y.abs() > d.x.abs() {
			view.ph.swipe = None;
			return false;
		}
		s.on = true;
		ui.set_pointer_capture(s.node);
		ui.add_class(s.node, "swiping");
	}
	// Subtasks only swipe left (Delete); no rubber band past the row.
	let most = s.width * 0.9;
	let least = -most;
	let right = match s.target {
		Target::Card(_) => most,
		Target::Sub(_) => 0.0,
	};
	s.dx = (s.base + d.x).clamp(least, right);
	offset(ui, s.node, s.dx, false);
	let past = s.dx.abs() >= REVEAL;
	let crossed = past && !s.past;
	s.past = past;
	ev.prevent();
	if crossed {
		touch::haptic(app, Haptic::Light);
	}
	true
}

/// The finger lifted: a swipe settles (commits, stays open or springs
/// back); the long press's own release keeps the drag armed. Whether it
/// took the release.
pub(super) fn release(app: &mut Tern, id: u64, ev: &mut Event) -> bool {
	if !crate::view::phone::on(app) || ev.pointer.kind != PointerType::Touch {
		return false;
	}
	if secondary(ev) {
		return true;
	}
	let Some(s) = app.stage.board_mut(id).and_then(|v| v.ph.swipe.take()) else {
		return false;
	};
	if !s.on {
		return false;
	}
	ev.prevent();
	settle(app, id, &s);
	true
}

/// Swipes `card` of block `id` as a finger would: left far enough to reveal
/// its actions, or right far enough to mark it done (`board swipe`).
#[cfg(native)]
pub(super) fn swipe(app: &mut Tern, id: u64, card: CardId, left: bool) {
	let Some(node) = app
		.stage
		.board(id)
		.and_then(|v| v.cards.get(&card))
		.map(|n| n.root)
	else {
		return;
	};
	let width = app.ui.local_rect(node).w;
	let dx = if left { -REVEAL * 1.25 } else { width * 0.6 };
	let s = Swipe {
		target: Target::Card(card),
		node,
		start: Vec2::ZERO,
		base: 0.0,
		dx,
		on: true,
		past: true,
		width,
	};
	offset(&mut app.ui, node, dx, false);
	settle(app, id, &s);
}

/// Lets swipe `s` go where it stands.
fn settle(app: &mut Tern, id: u64, s: &Swipe) {
	app.ui.remove_class(s.node, "swiping");
	let full = s.width * FULL;
	match s.target {
		Target::Card(card) if s.dx >= full.min(REVEAL * 1.5) => {
			offset(&mut app.ui, s.node, 0.0, true);
			set_open(app, id, None);
			touch::haptic(app, Haptic::Medium);
			ops::toggle(app, id, card);
			app.render();
		},
		Target::Card(card) if s.dx <= -full.max(REVEAL * 2.5) => {
			offset(&mut app.ui, s.node, 0.0, true);
			set_open(app, id, None);
			touch::haptic(app, Haptic::Medium);
			delete_card(app, id, card);
		},
		Target::Sub(n) if s.dx <= -full.max(REVEAL * 1.5) => {
			offset(&mut app.ui, s.node, 0.0, true);
			set_open(app, id, None);
			touch::haptic(app, Haptic::Medium);
			drop_subtask(app, id, n);
		},
		target if s.dx <= -REVEAL * 0.75 => {
			let open = match target {
				Target::Card(_) => -2.0 * REVEAL,
				Target::Sub(_) => -REVEAL,
			};
			offset(&mut app.ui, s.node, open, true);
			set_open(app, id, Some((target, s.node)));
		},
		_ => {
			offset(&mut app.ui, s.node, 0.0, true);
			set_open(app, id, None);
		},
	}
}

/// Sets block `id`'s open row.
fn set_open(app: &mut Tern, id: u64, open: Option<(Target, NodeId)>) {
	if let Some(view) = app.stage.board_mut(id) {
		view.ph.open = open;
	}
}

/// The press was lost (the finger panned the list instead): a swipe under
/// way springs back.
pub(super) fn cancel(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	if let Some(grip) = view.ph.grip.take() {
		app.ui.remove_class(grip.node, "lifted");
		app.ui.style(grip.node).clear(Property::Transform);
	}
	let Some(s) = app.stage.board_mut(id).and_then(|v| v.ph.swipe.take()) else {
		return;
	};
	if s.on {
		app.ui.remove_class(s.node, "swiping");
		offset(&mut app.ui, s.node, s.base, true);
	}
}

/// A card lifted after its long press: the menu the press opened goes and
/// the lift plays a medium impact (on the phone).
pub(super) fn lifted(app: &mut Tern) {
	if crate::view::phone::on(app) {
		menus::close(app);
		touch::haptic(app, Haptic::Medium);
	}
}

/// A click in the lanes on the phone: the swipe actions, the circle (a
/// success notification as the card is done), a card (its page). Whether
/// it took the click.
pub(super) fn click(app: &mut Tern, id: u64, ev: &mut Event) -> bool {
	if !crate::view::phone::on(app) {
		return false;
	}
	if app
		.stage
		.board_mut(id)
		.is_some_and(|v| std::mem::take(&mut v.ph.swallow))
	{
		ev.stop();
		return true;
	}
	let t = ev.target;
	let card = ops::card_of(app, id, t);
	if let Some(card) = card {
		if app.ui.closest(t, ".bd-sw-move").is_some() {
			close_open(app, id);
			open_move(app, id, card);
		} else if app.ui.closest(t, ".bd-sw-del").is_some() {
			close_open(app, id);
			delete_card(app, id, card);
		} else if app.ui.closest(t, ".bd-ck").is_some() {
			finish(app, id, card);
		} else if app.ui.closest(t, "input,textarea").is_some() {
			return false;
		} else {
			open_page(app, id, card);
		}
		ev.stop();
		return true;
	}
	close_open(app, id);
	false
}

/// Marks `card` done (a success notification) or open again.
fn finish(app: &mut Tern, id: u64, card: CardId) {
	let Some(done) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(card))
		.map(stencil_board::Card::done)
	else {
		return;
	};
	ops::toggle(app, id, card);
	if !done {
		touch::haptic(app, Haptic::Success);
	}
	app.render();
}

/// Selects `card` and deletes it (the Undo toast rises over the pill).
fn delete_card(app: &mut Tern, id: u64, card: CardId) {
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	let Some((lane, _)) = view.board.find(card) else {
		return;
	};
	view.cursor = Some(card);
	view.lane = lane;
	super::chord_in(app, id, BoardChord::Delete);
}

/// A card or lane was deleted: the Undo toast over the pill, a light
/// impact.
pub(super) fn deleted(app: &mut Tern, id: u64, text: &str) {
	touch::haptic(app, Haptic::Light);
	phone_sheet::undo_toast(app, text, move |app: &mut Tern| {
		super::chord_in(app, id, BoardChord::Undo);
	});
}

/// A card's title as plain text (tags and due date left out).
pub(super) fn plain(card: &stencil_board::Card) -> String {
	let mut out = String::new();
	for span in card.meta().spans {
		match span {
			Span::Text(t) | Span::Code(t) | Span::Link { text: t, .. } => out.push_str(&t),
		}
	}
	out
}

/// The card page's title: card text `text` without its tags and due date
/// (they show as chips), inline Markdown kept, whitespace collapsed.
pub(super) fn title_text(text: &str) -> String {
	let bare = Meta::replace(text, Some(&[]), Some(None));
	bare.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Card `card`'s text with its title made `typed` (the card page's title
/// field): the tags and due date it had stay, joined by any `typed` adds
/// (a typed due date wins); `None` when the title is unchanged.
pub(super) fn retitle(card: &stencil_board::Card, typed: &str) -> Option<String> {
	let typed = typed.replace(['\n', '\r'], " ");
	if typed.trim() == title_text(&card.text) {
		return None;
	}
	let had = card.meta();
	let mut probe = card.clone();
	probe.text.clone_from(&typed);
	let added = probe.meta();
	let mut tags = added.tags;
	for tag in had.tags {
		if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
			tags.push(tag);
		}
	}
	Some(Meta::replace(typed.trim(), Some(&tags), Some(added.due.or(had.due))))
}

/// The card page's title took the keys: it shows its Markdown to edit
/// (`.src`; [`title_text`]) in place of the plain text.
pub(super) fn title_focus(app: &mut Tern, id: u64) {
	let Some((field, text)) = app.stage.board(id).and_then(|v| {
		let card = v.board.card(v.details?)?;
		Some((v.sheet.title_field(true), title_text(&card.text)))
	}) else {
		return;
	};
	app.ui.add_class(field, "src");
	app.ui.set_input_value(field, &text);
}

/// The card page's title let the keys go: what was typed is kept, and it
/// shows the plain text again.
pub(super) fn title_blur(app: &mut Tern, id: u64) {
	ops::commit_sheet_title(app, id);
	let Some((field, text)) = app.stage.board(id).and_then(|v| {
		let card = v.board.card(v.details?)?;
		Some((v.sheet.title_field(true), plain(card)))
	}) else {
		return;
	};
	app.ui.remove_class(field, "src");
	app.ui.set_input_value(field, &text);
}

// ------------------------------------------------------------- card menu

/// The long press's menu of `card` at (`x`, `y`): open, done, Move…, to
/// the top / bottom of its lane, copy, delete.
pub(super) fn card_menu(app: &mut Tern, id: u64, card: CardId, x: f32, y: f32) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(done) = view.board.card(card).map(stencil_board::Card::done) else {
		return;
	};
	let Some((lane, _)) = view.board.find(card) else {
		return;
	};
	let shown = view
		.visible
		.get(lane)
		.map_or_default(|v| v.iter().filter(|&&c| c != card).count());
	let place = view.shown_at(card).map(|(_, i)| i);
	let items = vec![
		MenuItem::new(tr!("blocks.board.open"))
			.lead(Icon::Note)
			.on_click(move |app: &mut Tern| open_page(app, id, card)),
		MenuItem::new(if done {
			tr!("blocks.board.mark_open")
		} else {
			tr!("blocks.board.mark_done")
		})
		.lead(Icon::Check)
		.on_click(move |app: &mut Tern| finish(app, id, card)),
		MenuItem::new(tr!("blocks.board.move_2"))
			.lead(Icon::ArrowRight)
			.on_click(move |app: &mut Tern| open_move(app, id, card)),
		MenuItem::new(tr!("blocks.board.move_to_top"))
			.lead(Icon::ArrowUp)
			.disabled(place == Some(0))
			.on_click(move |app: &mut Tern| shift(app, id, card, lane, 0)),
		MenuItem::new(tr!("blocks.board.move_to_bottom"))
			.lead(Icon::ArrowDown)
			.disabled(place == Some(shown))
			.on_click(move |app: &mut Tern| shift(app, id, card, lane, shown)),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.board.copy"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| {
				if let Some(view) = app.stage.board_mut(id) {
					view.cursor = Some(card);
				}
				super::copy(app, id);
			}),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.board.delete"))
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| delete_card(app, id, card)),
	];
	menus::open_at(app, x, y, items);
}

/// Moves `card` to slot `slot` of lane `lane`, gliding.
fn shift(app: &mut Tern, id: u64, card: CardId, lane: usize, slot: usize) {
	render::glide(app, id, None, |app| {
		ops::move_to(app, id, card, lane, slot);
		render::sync_view(app, id);
	});
	app.render();
}

/// The ⋯ menu of lane `lane` on the phone (its header's ⋯, or a long press
/// on the header): rename, fold, move, done lane, delete…
pub(super) fn lane_menu(
	app: &mut Tern,
	id: u64,
	lane: usize,
	invoker: Option<NodeId>,
	x: f32,
	y: f32,
) {
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	let Some((complete, key)) = view.board.lanes.get(lane).map(|l| (l.complete, l.id)) else {
		return;
	};
	if view
		.cursor
		.and_then(|c| view.board.find(c))
		.is_none_or(|(l, _)| l != lane)
	{
		view.cursor = None;
	}
	view.lane = lane;
	view.touch();
	let lanes = view.board.lanes.len();
	let folded = view.folded.contains(&key);
	let by_name = !complete && view.board.done_lane() == Some(lane);
	let item = |chord: BoardChord, icon: Icon, enabled: bool| {
		super::chord_item(id, chord, Some(icon), !enabled)
	};
	let items = vec![
		item(BoardChord::RenameLane, Icon::Pen, true),
		MenuItem::new(if folded {
			tr!("blocks.board.unfold")
		} else {
			tr!("blocks.board.fold")
		})
		.lead(Icon::Chev)
		.on_click(move |app: &mut Tern| {
			ops::fold(app, id, lane);
			app.render();
		}),
		item(BoardChord::MoveLaneLeft, Icon::ArrowUp, lane > 0),
		item(BoardChord::MoveLaneRight, Icon::ArrowDown, lane + 1 < lanes),
		MenuItem::new(BoardChord::DoneLane.label())
			.checked(complete || by_name)
			.disabled(by_name)
			.on_click(move |app: &mut Tern| super::chord_in(app, id, BoardChord::DoneLane)),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.board.delete_lane"))
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| confirm_delete_lane(app, id, lane)),
	];
	app.render();
	match invoker.filter(|&i| app.ui.contains(i)) {
		Some(invoker) => {
			menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			menus::open_at(app, x, y, items);
		},
	}
}

/// Delete lane…: the action sheet naming what goes.
fn confirm_delete_lane(app: &mut Tern, id: u64, lane: usize) {
	let Some((title, cards)) = app.stage.board(id).and_then(|v| {
		let l = v.board.lanes.get(lane)?;
		Some((
			l.title
				.clone()
				.unwrap_or_else(|| render::untitled().into_owned()),
			l.cards.len(),
		))
	}) else {
		return;
	};
	let what = tr!("blocks.board.count_plural_0_delete_lane_one_delete_lane_and", count = cards);
	let spec =
		Spec::new(tr!("blocks.board.delete_title", title = stencil_i18n::Arg::display(&title)))
			.sub(tr!("blocks.board.undo_brings_it_back"))
			.dismiss(Dismiss::Cancel)
			.at(Detent::Medium)
			.class("bd-ph-confirm");
	phone_sheet::open(app, spec, move |app, parts| {
		let group = phone_sheet::group(&mut app.ui, parts.page, &tr!("blocks.board.delete_lane_2"));
		Row::new(what)
			.icon(Icon::Trash)
			.destructive()
			.key("delete-lane")
			.on_click(move |app: &mut Tern| {
				phone_sheet::close(app);
				if let Some(view) = app.stage.board_mut(id) {
					view.lane = lane;
				}
				super::chord_in(app, id, BoardChord::DeleteLane);
				touch::haptic(app, Haptic::Success);
			})
			.mount(&mut app.ui, group);
	});
}

// ------------------------------------------------------------ Move sheet

/// The Move sheet of `card`: its lanes with their counts (its own
/// checked) and To the top / To the bottom.
pub(super) fn open_move(app: &mut Tern, id: u64, card: CardId) {
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let Some(text) = view.board.card(card).map(plain) else {
		return;
	};
	let here = view.board.find(card).map(|(l, _)| l);
	let lanes: Vec<(String, usize)> = view
		.board
		.lanes
		.iter()
		.enumerate()
		.map(|(l, lane)| {
			let title = lane
				.title
				.clone()
				.unwrap_or_else(|| render::untitled().into_owned());
			(title, view.visible.get(l).map_or_default(Vec::len))
		})
		.collect();
	let top = view.ph.top;
	let spec = Spec::new(tr!("blocks.board.move_card"))
		.sub(text)
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium)
		.class("bd-move");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, parts.page, &tr!("blocks.board.lanes"));
		for (l, (title, count)) in lanes.into_iter().enumerate() {
			let row = Row::new(title)
				.value(
					count
						.format_into(&mut std::fmt::NumBuffer::new())
						.to_owned(),
				)
				.on_click(move |app: &mut Tern| move_card(app, id, card, l))
				.mount(ui, group);
			if here == Some(l) {
				ui.add_class(row, "cur");
				ui.set_attr(row, "aria-current", "true");
				ui!(ui, row => <span class="bd-move-ck" aria-hidden="true"><i:check/></span>);
			}
		}
		let place = Segmented::default()
			.options(vec![
				(String::from("top"), tr!("blocks.board.to_the_top").into_owned()),
				(String::from("bottom"), tr!("blocks.board.to_the_bottom").into_owned()),
			])
			.value(if top { "top" } else { "bottom" })
			.on_change(move |app: &mut Tern, value| {
				if let Some(view) = app.stage.board_mut(id) {
					view.ph.top = value == "top";
				}
				touch::haptic(app, Haptic::Selection);
			})
			.mount(ui, parts.page);
		ui.add_class(place.root, "mode-seg");
		ui.add_class(place.root, "bd-move-place");
		ui.set_attr(place.root, "aria-label", tr!("blocks.board.place"));
	});
}

/// A lane in the Move sheet: the sheet drops and `card` flies to the top
/// (or bottom) of lane `lane` on the bouncy spring, with a medium impact
/// and an Undo toast.
fn move_card(app: &mut Tern, id: u64, card: CardId, lane: usize) {
	phone_sheet::close(app);
	let Some(view) = app.stage.board(id) else {
		return;
	};
	let slot = if view.ph.top {
		0
	} else {
		view
			.visible
			.get(lane)
			.map_or_default(|v| v.iter().filter(|&&c| c != card).count())
	};
	let title = view
		.board
		.lanes
		.get(lane)
		.and_then(|l| l.title.clone())
		.unwrap_or_else(|| render::untitled().into_owned());
	let before = view.board.find(card);
	render::fly(app, id, render::Flight::card(card), |app| {
		ops::move_to(app, id, card, lane, slot);
		render::sync_view(app, id);
	});
	let moved = app.stage.board(id).and_then(|v| v.board.find(card)) != before;
	app.render();
	if !moved {
		return;
	}
	touch::haptic(app, Haptic::Medium);
	phone_sheet::undo_toast(
		app,
		&tr!("blocks.board.moved_to_title", title = stencil_i18n::Arg::display(&title)),
		move |app: &mut Tern| {
			super::chord_in(app, id, BoardChord::Undo);
		},
	);
}

// ------------------------------------------------------------- card page

/// Opens `card`'s page, pushed over the board.
pub(super) fn open_page(app: &mut Tern, id: u64, card: CardId) {
	close_open(app, id);
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	if view.details.is_some() {
		ops::commit_notes(app, id);
	}
	let Some(view) = app.stage.board_mut(id) else {
		return;
	};
	let lane = view.board.find(card).map_or(view.lane, |(l, _)| l);
	view.details = Some(card);
	view.cursor = Some(card);
	view.lane = lane;
	view.touch();
	let body = view.sheet.root;
	app.ui.remove_class(body, "ph-leave");
	app.render();
}

/// The levels above block `id` on the phone: the board, under its card
/// page.
pub(super) fn crumbs(app: &Tern, id: u64) -> Vec<Crumb> {
	let open =
		crate::view::phone::on(app) && app.stage.board(id).is_some_and(|v| v.details.is_some());
	if !open {
		return Vec::new();
	}
	let name = app
		.session
		.pane(id)
		.and_then(Pane::board)
		.map_or_else(|| tr!("blocks.board.board").into_owned(), |b| b.name().to_owned());
	vec![Crumb { label: name }]
}

/// Pops block `id`'s card page: it leaves to the right, the board as it
/// was under it.
pub(super) fn pop(app: &mut Tern, id: u64, levels: usize) {
	if levels == 0 {
		return;
	}
	let Some(sheet) = app
		.stage
		.board(id)
		.filter(|v| v.details.is_some())
		.map(|v| v.sheet.root)
	else {
		return;
	};
	if app.ui.has_class(sheet, "ph-leave") {
		return;
	}
	ops::commit_sheet_title(app, id);
	ops::commit_notes(app, id);
	app.ui.add_class(sheet, "ph-leave");
	app.ui.after(LEAVE_MS, move |app: &mut Tern| {
		let leaving = app
			.stage
			.board(id)
			.is_some_and(|v| app.ui.has_class(v.sheet.root, "ph-leave"));
		if leaving {
			app.ui.remove_class(sheet, "ph-leave");
			ops::close_details(app, id);
		}
	});
}

/// Fills the card page of `card` (lane titled `lane`): its chips, the
/// subtasks.
pub(super) fn fill_page(
	ui: &mut Ui<Tern>,
	view: &BoardView,
	card: CardId,
	lane: &str,
	today: Date,
) {
	let Some(c) = view.board.card(card) else {
		return;
	};
	let id = view.id;
	let chips = view.sheet.chips;
	ui.clear_children(chips);
	let r = ui!(ui, chips =>
		<button class="bd-ph-chip bd-ph-lane tp-press tp-btn" type="button" data-key="lane"
			aria-label={tr!("blocks.board.move_to_another_lane")}
			on:click={move |app: &mut Tern, _| open_move(app, id, card)}>
			<span ref=t class="t"/><i:chev/>
		</button>
	);
	ui.set_text(r.t, &tr!("blocks.board.in_lane", lane = stencil_i18n::Arg::display(&lane)));
	let meta = c.meta();
	for tag in &meta.tags {
		let r = ui!(ui, chips =>
			<button class="bd-ph-chip bd-tag tp-press tp-btn" type="button"
				on:click={move |app: &mut Tern, _| open_tags(app, id, card)}>
				<span ref=t class="t"/>
			</button>
		);
		ui.set_text(r.t, &tr!("blocks.board.tag_2", tag = stencil_i18n::Arg::display(&tag)));
	}
	ui!(ui, chips =>
		<button class="bd-ph-chip bd-ph-quiet tp-press tp-btn" type="button" data-key="tag"
			on:click={move |app: &mut Tern, _| open_tags(app, id, card)}>
			<i:tag/><span class="t">{tr!("blocks.board.tag")}</span>
		</button>
	);
	let r = ui!(ui, chips =>
		<button class="bd-ph-chip bd-ph-quiet tp-press tp-btn" type="button" data-key="due"
			on:click={move |app: &mut Tern, _| open_due(app, id, card)}>
			<i:calendar/><span ref=t class="t"/>
		</button>
	);
	match meta.due {
		Some(due) => {
			ui.set_text(r.t, &render::due_label(due, today));
			ui.add_class(r.root, "bd-due");
		},
		None => ui.set_text(r.t, &tr!("blocks.board.due_date")),
	}
	let subs = c.subtask_list();
	let done = subs.iter().filter(|(d, _)| *d).count();
	ui.clear_children(view.ph.subs_l);
	ui!(ui, view.ph.subs_l => <span>{tr!("blocks.board.subtasks")}</span>);
	if !subs.is_empty() {
		let r = ui!(ui, view.ph.subs_l => <span class="n"/>);
		ui.set_text(r.root, &format!("{done}/{}", subs.len()));
	}
	let list = view.sheet.subs;
	ui.clear_children(list);
	for (n, (done, text)) in subs.iter().enumerate() {
		let r = ui!(ui, list =>
			<div class="bd-ph-sub" role="listitem">
				<div class="bd-sw bd-sw-r">
					<button class="bd-sw-del" type="button" tabindex="-1"
						on:click={move |app: &mut Tern, _| drop_subtask(app, id, n)}><i:trash/><span>{tr!("blocks.board.delete")}</span></button>
				</div>
				<button ref=ck class="bd-ck" role="checkbox" type="button"
					on:click={move |app: &mut Tern, _| tick(app, id, n)}><i:check/></button>
				<span ref=lbl class="lbl"/>
				<span class="bd-ph-grip" role="button" aria-label={tr!("blocks.board.reorder")}><i:align-justify/></span>
			</div>
		);
		ui.set_text(r.lbl, text);
		ui.set_attr(r.ck, "aria-label", text.clone());
		ui.set_attr(r.ck, "aria-checked", if *done { "true" } else { "false" });
		ui.toggle_class(r.root, "done", *done);
	}
}

/// Ticks (or unticks) the page card's subtask `n` (a selection tick).
fn tick(app: &mut Tern, id: u64, n: usize) {
	touch::haptic(app, Haptic::Selection);
	ops::toggle_subtask(app, id, n);
}

/// The page card's notes, rewritten by `f` (`None`: no change).
fn rewrite(app: &mut Tern, id: u64, f: impl FnOnce(&str) -> Option<String>) -> bool {
	let Some((card, notes)) = app
		.stage
		.board(id)
		.and_then(|v| Some((v.details?, v.board.notes(v.details?))))
	else {
		return false;
	};
	let Some(next) = f(&notes) else {
		return false;
	};
	let changed = ops::change(app, id, |b| b.set_notes(card, &next)) == Some(true);
	app.render();
	changed
}

/// The Add subtask field's ⏎: a new open subtask after the others; the
/// field empties and keeps the keys for the next.
fn add_subtask(app: &mut Tern, id: u64) {
	let Some(field) = app.stage.board(id).map(|v| v.ph.add) else {
		return;
	};
	let text = app.ui.input_value(field).trim().to_owned();
	if text.is_empty() {
		return;
	}
	if rewrite(app, id, |notes| Some(add_task(notes, &text))) {
		app.ui.set_input_value(field, "");
	}
}

/// Deletes the page card's subtask `n` (a light impact, an Undo toast).
fn drop_subtask(app: &mut Tern, id: u64, n: usize) {
	set_open(app, id, None);
	if rewrite(app, id, |notes| drop_task(notes, n)) {
		deleted(app, id, &tr!("blocks.board.deleted_subtask"));
	}
}

/// A press on the subtasks: the ≡ handle holds its row; a finger's press
/// arms a swipe; a long press opens the subtask's menu.
fn sub_down(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(list) = app.stage.board(id).map(|v| v.sheet.subs) else {
		return;
	};
	let Some(row) = app.ui.closest(ev.target, ".bd-ph-sub") else {
		return;
	};
	let Some(n) = app.ui.children(list).iter().position(|&r| r == row) else {
		return;
	};
	if secondary(ev) {
		ev.prevent();
		ev.stop();
		close_open(app, id);
		sub_menu(app, id, n, ev.x, ev.y);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	if app.ui.closest(ev.target, ".bd-ph-grip").is_some() {
		ev.prevent();
		close_open(app, id);
		let mids = app
			.ui
			.children(list)
			.to_vec()
			.into_iter()
			.map(|r| {
				let b = app.ui.rect(r);
				b.center().y
			})
			.collect();
		app.ui.set_pointer_capture(row);
		app.ui.add_class(row, "lifted");
		touch::haptic(app, Haptic::Light);
		if let Some(view) = app.stage.board_mut(id) {
			view.ph.grip = Some(Grip { n, node: row, start: ev.y, mids, to: n });
		}
		return;
	}
	if ev.pointer.kind != PointerType::Touch || app.ui.closest(ev.target, ".bd-sw-r").is_some() {
		return;
	}
	let open = app.stage.board(id).and_then(|v| v.ph.open);
	if open.is_some_and(|(t, _)| t != Target::Sub(n)) {
		close_open(app, id);
	}
	if app.ui.closest(ev.target, ".bd-ck").is_none() {
		arm(app, id, Target::Sub(n), row, Vec2::new(ev.x, ev.y));
	}
}

/// The finger moved on the subtasks: a held row follows it, a swipe moves
/// its row.
fn sub_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.board_mut(id) else {
		return;
	};
	if let Some(grip) = view.ph.grip.as_mut() {
		let dy = ev.y - grip.start;
		ui.style(grip.node)
			.set(Property::Transform, TransformFn::translate(0.0, dy));
		let y = grip.mids.get(grip.n).copied().unwrap_or_default() + dy;
		let to = grip.mids.iter().filter(|&&m| m < y).count();
		let to = if to > grip.n { to - 1 } else { to }.min(grip.mids.len().saturating_sub(1));
		let stepped = to != grip.to;
		grip.to = to;
		ev.prevent();
		if stepped {
			touch::haptic(app, Haptic::Selection);
		}
		return;
	}
	follow(app, id, ev);
}

/// The finger lifted from the subtasks: a held row lands, a swipe
/// settles.
fn sub_up(app: &mut Tern, id: u64, ev: &mut Event) {
	if let Some(grip) = app.stage.board_mut(id).and_then(|v| v.ph.grip.take()) {
		ev.prevent();
		app.ui.remove_class(grip.node, "lifted");
		app.ui.style(grip.node).clear(Property::Transform);
		if grip.to != grip.n {
			rewrite(app, id, |notes| move_task(notes, grip.n, grip.to));
		}
		return;
	}
	if let Some(s) = app.stage.board_mut(id).and_then(|v| v.ph.swipe.take())
		&& s.on
	{
		ev.prevent();
		settle(app, id, &s);
	}
}

/// The long press's menu of the page card's subtask `n`: done, up, down,
/// delete (the swipe's twin).
fn sub_menu(app: &mut Tern, id: u64, n: usize, x: f32, y: f32) {
	let Some((done, count)) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(v.details?))
		.map(|c| {
			let subs = c.subtask_list();
			(subs.get(n).is_some_and(|s| s.0), subs.len())
		})
	else {
		return;
	};
	touch::haptic(app, Haptic::Medium);
	let items = vec![
		MenuItem::new(if done {
			tr!("blocks.board.mark_open")
		} else {
			tr!("blocks.board.mark_done")
		})
		.lead(Icon::Check)
		.on_click(move |app: &mut Tern| tick(app, id, n)),
		MenuItem::new(tr!("blocks.board.move_up"))
			.lead(Icon::ArrowUp)
			.disabled(n == 0)
			.on_click(move |app: &mut Tern| {
				rewrite(app, id, |notes| move_task(notes, n, n - 1));
			}),
		MenuItem::new(tr!("blocks.board.move_down"))
			.lead(Icon::ArrowDown)
			.disabled(n + 1 >= count)
			.on_click(move |app: &mut Tern| {
				rewrite(app, id, |notes| move_task(notes, n, n + 1));
			}),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.board.delete"))
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| drop_subtask(app, id, n)),
	];
	menus::open_at(app, x, y, items);
}

// ------------------------------------------------------- tags, due date

/// The Tags sheet of `card`: its tags (a press removes one) and a field
/// adding one.
fn open_tags(app: &mut Tern, id: u64, card: CardId) {
	let Some((title, tags)) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(card))
		.map(|c| (plain(c), c.meta().tags))
	else {
		return;
	};
	let spec = Spec::new(tr!("blocks.board.tags"))
		.sub(title)
		.dismiss(Dismiss::Done)
		.at(Detent::Medium)
		.class("bd-tags");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		if !tags.is_empty() {
			let group = phone_sheet::group(ui, parts.page, &tr!("blocks.board.tags"));
			for tag in &tags {
				let gone = tag.clone();
				Row::new(tr!("blocks.board.tag_2", tag = stencil_i18n::Arg::display(&tag)))
					.icon(Icon::Hash)
					.value(tr!("blocks.board.remove"))
					.on_click(move |app: &mut Tern| {
						set_tags(app, id, card, |tags| tags.retain(|t| *t != gone));
						phone_sheet::close(app);
					})
					.mount(ui, group);
			}
		}
		phone_sheet::section(ui, parts.page, &tr!("blocks.board.new_tag"));
		let group = phone_sheet::group(ui, parts.page, &tr!("blocks.board.new_tag"));
		let row = phone_sheet::control_row(ui, group, "", Some(Icon::Tag));
		let r = ui!(ui, row =>
			<input class="bd-ph-tag" type="text" spellcheck="false" placeholder={tr!("blocks.board.docs")}
				aria-label={tr!("blocks.board.new_tag")} enterkeyhint="done"/>
		);
		let input = r.root;
		let add = move |app: &mut Tern| {
			let tag = app
				.ui
				.input_value(input)
				.trim()
				.trim_start_matches('#')
				.replace(char::is_whitespace, "-");
			if !tag.is_empty() {
				set_tags(app, id, card, |tags| {
					if !tags.contains(&tag) {
						tags.push(tag.clone());
					}
				});
			}
			phone_sheet::close(app);
		};
		ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev| {
			if ev.key == Some(stencil_ui::Key::Enter) {
				ev.prevent();
				add(app);
			}
		});
		phone_sheet::primary(ui, parts.foot, &tr!("blocks.board.add_tag"), add);
	});
}

/// Changes `card`'s tags with `f`.
fn set_tags(app: &mut Tern, id: u64, card: CardId, f: impl FnOnce(&mut Vec<String>)) {
	let Some((text, mut tags)) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(card))
		.map(|c| (c.text.clone(), c.meta().tags))
	else {
		return;
	};
	f(&mut tags);
	let next = Meta::replace(&text, Some(tags.as_slice()), None);
	if next != text {
		ops::change(app, id, |b| b.set_text(card, &next));
		app.render();
	}
}

/// The Due date sheet of `card`: today, tomorrow, next week; clear.
fn open_due(app: &mut Tern, id: u64, card: CardId) {
	let Some((title, due)) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(card))
		.map(|c| (plain(c), c.meta().due))
	else {
		return;
	};
	let today = render::today();
	let spec = Spec::new(tr!("blocks.board.due_date"))
		.sub(title)
		.dismiss(Dismiss::Done)
		.at(Detent::Medium)
		.class("bd-due-sheet");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, parts.page, &tr!("blocks.board.due_date"));
		for (label, days) in [
			(tr!("blocks.board.today"), 0),
			(tr!("blocks.board.tomorrow"), 1),
			(tr!("blocks.board.in_a_week"), 7),
		] {
			let date = add_days(today, days);
			Row::new(label)
				.icon(Icon::Calendar)
				.value(render::due_label(date, today))
				.on_click(move |app: &mut Tern| {
					set_due(app, id, card, Some(date));
					phone_sheet::close(app);
				})
				.mount(ui, group);
		}
		if due.is_some() {
			let group = phone_sheet::group(ui, parts.page, &tr!("blocks.board.clear"));
			Row::new(tr!("blocks.board.no_due_date"))
				.icon(Icon::X)
				.destructive()
				.on_click(move |app: &mut Tern| {
					set_due(app, id, card, None);
					phone_sheet::close(app);
				})
				.mount(ui, group);
		}
	});
}

/// Sets (or clears) `card`'s due date.
fn set_due(app: &mut Tern, id: u64, card: CardId, due: Option<Date>) {
	let Some(text) = app
		.stage
		.board(id)
		.and_then(|v| v.board.card(card))
		.map(|c| c.text.clone())
	else {
		return;
	};
	let next = Meta::replace(&text, None, Some(due));
	if next != text {
		ops::change(app, id, |b| b.set_text(card, &next));
		touch::haptic(app, Haptic::Selection);
		app.render();
	}
}

/// `date` `days` days on.
fn add_days(date: Date, days: i64) -> Date {
	let Ok(d) = jiff::civil::Date::new(
		i16::try_from(date.year).unwrap_or(2000),
		i8::try_from(date.month).unwrap_or(1),
		i8::try_from(date.day).unwrap_or(1),
	) else {
		return date;
	};
	let d = d.checked_add(jiff::Span::new().days(days)).unwrap_or(d);
	Date {
		year:  i32::from(d.year()),
		month: d.month().unsigned_abs(),
		day:   d.day().unsigned_abs(),
	}
}

// ---------------------------------------------------- subtasks as lines

/// Whether `line` is a task item (`- [ ] …`, `* [x] …`, `1. [ ] …`).
fn is_task(line: &str) -> bool {
	let rest = line.trim_start();
	let rest = if let Some(r) = rest.strip_prefix(['-', '*', '+']) {
		r
	} else {
		let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
		if digits == 0 || digits > 9 {
			return false;
		}
		match rest[digits..].strip_prefix(['.', ')']) {
			Some(r) => r,
			None => return false,
		}
	};
	if !rest.starts_with([' ', '\t']) {
		return false;
	}
	let rest = rest.trim_start_matches([' ', '\t']);
	let mut chars = rest.chars();
	if chars.next() != Some('[') {
		return false;
	}
	if chars.next().is_none_or(|c| c == ']') {
		return false;
	}
	let after = chars.as_str();
	after
		.strip_prefix(']')
		.is_some_and(|a| a.is_empty() || a.starts_with(' '))
}

/// The indexes of `notes`' task lines (outside fenced code), in order: the
/// card's subtasks.
fn task_lines(notes: &str) -> Vec<usize> {
	let mut fence: Option<&str> = None;
	let mut out = Vec::new();
	for (i, line) in notes.lines().enumerate() {
		let t = line.trim_start();
		if let Some(open) = fence {
			if t.starts_with(open) {
				fence = None;
			}
			continue;
		}
		if t.starts_with("```") {
			fence = Some("```");
			continue;
		}
		if t.starts_with("~~~") {
			fence = Some("~~~");
			continue;
		}
		if is_task(line) {
			out.push(i);
		}
	}
	out
}

/// `notes` without its subtasks: what the card page's notes field holds.
pub(super) fn prose(notes: &str) -> String {
	let tasks = task_lines(notes);
	let lines: Vec<&str> = notes
		.lines()
		.enumerate()
		.filter(|(i, _)| !tasks.contains(i))
		.map(|(_, l)| l)
		.collect();
	lines.join("\n").trim_matches('\n').to_owned()
}

/// `notes` with its prose replaced by `text` (the card page's notes field),
/// its subtasks first; `notes` itself when the prose didn't change.
pub(super) fn with_prose(notes: &str, text: &str) -> String {
	if prose(notes) == text.trim_matches('\n') {
		return notes.to_owned();
	}
	let tasks = task_lines(notes);
	let mut out: Vec<&str> = notes
		.lines()
		.enumerate()
		.filter(|(i, _)| tasks.contains(i))
		.map(|(_, l)| l)
		.collect();
	let text = text.trim_matches('\n');
	if !text.is_empty() {
		if !out.is_empty() {
			out.push("");
		}
		out.push(text);
	}
	out.join("\n")
}

/// `notes` with an open subtask saying `text` after the last one (first
/// when there are none).
fn add_task(notes: &str, text: &str) -> String {
	let mut lines: Vec<String> = notes.lines().map(str::to_owned).collect();
	let at = task_lines(notes).last().map_or(0, |&i| i + 1);
	lines.insert(at, format!("- [ ] {text}"));
	lines.join("\n")
}

/// `notes` without subtask `n`; `None` when there's no such subtask.
fn drop_task(notes: &str, n: usize) -> Option<String> {
	let at = *task_lines(notes).get(n)?;
	let lines: Vec<&str> = notes
		.lines()
		.enumerate()
		.filter(|&(i, _)| i != at)
		.map(|(_, l)| l)
		.collect();
	Some(lines.join("\n"))
}

/// `notes` with subtask `from` moved to be subtask `to`; `None` when
/// either isn't there or they're the same.
fn move_task(notes: &str, from: usize, to: usize) -> Option<String> {
	let tasks = task_lines(notes);
	if from == to || from >= tasks.len() || to >= tasks.len() {
		return None;
	}
	let mut lines: Vec<&str> = notes.lines().collect();
	let line = lines.remove(tasks[from]);
	let rest = task_lines(&lines.join("\n"));
	let at = if to < rest.len() {
		rest[to]
	} else {
		rest[rest.len() - 1] + 1
	};
	lines.insert(at, line);
	Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
	use super::*;

	const NOTES: &str = "- [x] Collect merged PRs\n- [ ] Group by area\n- [ ] Credit \
	                     contributors\n\nShip it on Friday.";

	#[test]
	fn the_page_title_edits_the_title_alone_and_keeps_the_tags_and_due_date() {
		let board = stencil_board::Board::parse(
			"## Todo\n\n- [ ] Write the changelog for `v1.0` #docs 📅 2099-10-04\n",
		);
		let card = &board.lanes[0].cards[0];
		assert_eq!(plain(card), "Write the changelog for v1.0");
		assert_eq!(title_text(&card.text), "Write the changelog for `v1.0`");
		assert_eq!(retitle(card, "Write the changelog for `v1.0`"), None, "unchanged");
		assert_eq!(
			retitle(card, "Write the notes for `v1.0`").as_deref(),
			Some("Write the notes for `v1.0` #docs due:2099-10-04")
		);
		assert_eq!(
			retitle(card, "Write the\nnotes #web").as_deref(),
			Some("Write the notes #web #docs due:2099-10-04"),
			"a typed tag joins the card's; a pasted line break is a space"
		);
		assert_eq!(
			retitle(card, "Ship due:2099-12-01").as_deref(),
			Some("Ship #docs due:2099-12-01"),
			"a typed due date wins"
		);
	}

	#[test]
	fn the_page_shows_the_notes_without_their_subtasks() {
		assert_eq!(prose(NOTES), "Ship it on Friday.");
		assert_eq!(prose("- [ ] a\n```\n- [ ] code\n```"), "```\n- [ ] code\n```");
		assert_eq!(task_lines("1. [x] one\n* [ ] two\n- plain\n- [] no"), [0, 1]);
	}

	#[test]
	fn unchanged_prose_keeps_the_notes_and_new_prose_follows_the_subtasks() {
		let notes = "Intro\n- [ ] a";
		assert_eq!(with_prose(notes, "Intro\n"), notes);
		assert_eq!(with_prose(notes, "Changed"), "- [ ] a\n\nChanged");
		assert_eq!(with_prose("- [ ] a", ""), "- [ ] a");
	}

	#[test]
	fn subtasks_add_after_the_last_and_drop_and_move_by_index() {
		assert_eq!(
			add_task(NOTES, "Tag it"),
			"- [x] Collect merged PRs\n- [ ] Group by area\n- [ ] Credit contributors\n- [ ] Tag \
			 it\n\nShip it on Friday."
		);
		assert_eq!(add_task("", "One"), "- [ ] One");
		assert_eq!(
			drop_task(NOTES, 1).as_deref(),
			Some("- [x] Collect merged PRs\n- [ ] Credit contributors\n\nShip it on Friday.")
		);
		assert_eq!(drop_task(NOTES, 3), None);
		assert_eq!(
			move_task(NOTES, 0, 2).as_deref(),
			Some(
				"- [ ] Group by area\n- [ ] Credit contributors\n- [x] Collect merged PRs\n\nShip it \
				 on Friday."
			)
		);
		assert_eq!(
			move_task(NOTES, 2, 0).as_deref(),
			Some(
				"- [ ] Credit contributors\n- [x] Collect merged PRs\n- [ ] Group by area\n\nShip it \
				 on Friday."
			)
		);
		assert_eq!(move_task(NOTES, 1, 1), None);
	}
}
