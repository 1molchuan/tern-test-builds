//! A finger on the page's rows: tap, swipe and long press.
//!
//! - **Tap** opens what the row stands for ([`activate`]): a folder pushes its
//!   page, a file opens (files-open's page), a changed file its diff, a branch
//!   its commits. While selecting it toggles the row's check.
//! - **Swipe** (files-browse-08, -04, -05): a sideways drag past the slop moves
//!   the row's content 1:1 over the actions under it (rows are `touch-action:
//!   pan-y`, so vertical drags still scroll). Let go past half its actions it
//!   rests open on them; past [`FULL`] of the row's width the outermost action
//!   stretches to fill and runs on release (a rigid impact as the threshold is
//!   crossed, either way). Each swipe action is also in the long-press menu. A
//!   tap elsewhere closes an open row.
//! - **Long press** (a secondary press, what a held finger sends) lifts the row
//!   into its preview and menu ([`super::acts::lift`]).

use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton,
	css::{Property as P, TransformFn},
	ui,
};

use super::{Over, acts};
use crate::view::{
	Tern,
	touch::{self, Haptic},
};

/// How far a finger travels sideways before the row follows it (px).
const SLOP: f32 = 10.0;
/// Past this share of the row's width a release runs the outermost action.
const FULL: f32 = 0.6;
/// One action's width under the row (px).
const ACT_W: f32 = 88.0;

/// What a row stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
	/// An entry of the folder (root-relative).
	Entry {
		/// Its path.
		rel: Vec<u8>,
		/// A folder.
		dir: bool,
	},
	/// A changed file of the Changed scope (repository-relative).
	Change {
		/// Its path.
		path:   String,
		/// The staged side (else the worktree's).
		staged: bool,
	},
	/// A local branch.
	Branch {
		/// Its name.
		name:    String,
		/// Checked out.
		current: bool,
	},
	/// A remote-tracking branch.
	Remote(String),
	/// A remote (its branches push).
	RemoteList(String),
	/// A stash entry.
	Stash(usize),
	/// A tag.
	Tag(String),
}

/// What a swipe reveals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
	/// Insert the path at the prompt.
	Insert,
	/// Move it (the folder picker).
	Move,
	/// Move it to the Trash.
	Delete,
	/// Stage it.
	Stage,
	/// Unstage it.
	Unstage,
	/// Discard its changes (asks).
	Discard,
	/// The long-press menu.
	More,
	/// Check the branch out.
	Checkout,
	/// Delete the branch or tag (asks).
	Remove,
	/// Apply the stash.
	Apply,
}

impl Act {
	/// Its label.
	fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Insert => stencil_i18n::tr!("files_carly.files_phone_gesture.insert_path"),
			Self::Move => stencil_i18n::tr!("files_carly.files_phone_gesture.move"),
			Self::Delete => stencil_i18n::tr!("files_carly.files_phone_gesture.delete"),
			Self::Stage => stencil_i18n::tr!("files_carly.files_phone_gesture.stage"),
			Self::Unstage => stencil_i18n::tr!("files_carly.files_phone_gesture.unstage"),
			Self::Discard => stencil_i18n::tr!("files_carly.files_phone_gesture.discard"),
			Self::More => stencil_i18n::tr!("files_carly.files_phone_gesture.more"),
			Self::Checkout => stencil_i18n::tr!("files_carly.files_phone_gesture.check_out"),
			Self::Remove => stencil_i18n::tr!("files_carly.files_phone_gesture.delete"),
			Self::Apply => stencil_i18n::tr!("files_carly.files_phone_gesture.apply"),
		}
	}

	/// Its icon.
	const fn icon(self) -> Icon {
		match self {
			Self::Insert => Icon::PathInsert,
			Self::Move => Icon::FolderGo,
			Self::Delete | Self::Remove => Icon::Trash,
			Self::Stage => Icon::Plus,
			Self::Unstage => Icon::Minus,
			Self::Discard => Icon::Undo,
			Self::More => Icon::More,
			Self::Checkout => Icon::Branch,
			Self::Apply => Icon::Stash,
		}
	}

	/// Its tone class (`.sw-*`, `files.css`).
	const fn tone(self) -> &'static str {
		match self {
			Self::Insert | Self::Checkout | Self::Apply => "sw-acc",
			Self::Move | Self::More | Self::Unstage => "sw-neu",
			Self::Delete | Self::Remove | Self::Discard => "sw-bad",
			Self::Stage => "sw-ok",
		}
	}
}

/// The actions a target's row reveals: those under its leading edge (a
/// swipe right), then those under its trailing edge (a swipe left),
/// outermost first.
fn acts(target: &Target) -> (Vec<Act>, Vec<Act>) {
	match target {
		Target::Entry { .. } => (vec![Act::Insert], vec![Act::Delete, Act::Move]),
		Target::Change { staged: false, .. } => (vec![Act::Stage], vec![Act::Discard, Act::More]),
		Target::Change { staged: true, .. } => (vec![Act::Unstage], vec![Act::More]),
		Target::Branch { current: false, .. } => (Vec::new(), vec![Act::Remove, Act::Checkout]),
		Target::Stash(_) => (Vec::new(), vec![Act::Remove, Act::Apply]),
		Target::Branch { current: true, .. }
		| Target::Remote(_)
		| Target::RemoteList(_)
		| Target::Tag(_) => (Vec::new(), Vec::new()),
	}
}

/// A press on a row.
#[derive(Clone, Debug)]
struct Press {
	/// The row.
	row:     NodeId,
	/// Where the finger landed.
	x0:      f32,
	/// Where the finger landed.
	y0:      f32,
	/// The row's offset when the press began (an open row moves on).
	from:    f32,
	/// It became a swipe.
	swiping: bool,
	/// The offset now.
	dx:      f32,
	/// Past [`FULL`].
	full:    bool,
}

/// The rows' gesture state ([`super::Page::gesture`]).
#[derive(Default)]
pub struct State {
	/// A press in progress.
	press: Option<Press>,
	/// A row resting open on its actions, and its offset.
	open:  Option<(NodeId, f32)>,
	/// A swipe just ended: the click that follows its release is not a tap.
	ate:   bool,
}

/// Listens on the page for taps that close an open row.
pub fn attach(app: &mut Tern) {
	let body = app.tree.phone.dom.body;
	app.ui
		.on_capture(body, EventKind::PointerDown, |app: &mut Tern, ev: &mut Event| {
			if let Some((row, _)) = app.tree.phone.gesture.open
				&& !app.ui.ancestors(ev.target).any(|a| a == row)
				&& ev.target != row
			{
				close_open(app);
				ev.stop();
				ev.prevent();
				app.tree.phone.gesture.ate = true;
			}
		});
}

/// Binds row `row`'s gestures (its [`Target`] is looked up at the press).
pub fn bind(app: &mut Tern, row: NodeId) {
	let ui = &mut app.ui;
	ui.on(row, EventKind::PointerDown, down);
	ui.on(row, EventKind::PointerMove, moved);
	ui.on(row, EventKind::PointerUp, up);
	ui.on(row, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| {
		cancel(app);
	});
	ui.on(row, EventKind::Click, click);
	ui.on(row, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(stencil_ui::Key::Enter) && ev.target == ev.current {
			ev.prevent();
			let row = ev.current;
			tap(app, row);
		}
	});
}

/// Drops every press and open row (a navigation, the page closing).
pub fn reset(app: &mut Tern) {
	let g = &mut app.tree.phone.gesture;
	g.press = None;
	g.ate = false;
	if let Some((row, _)) = g.open.take() {
		settle(app, row, 0.0);
	}
}

/// The row's sliding content.
fn slide(app: &Tern, row: NodeId) -> Option<NodeId> {
	app.ui
		.children(row)
		.iter()
		.copied()
		.find(|&c| app.ui.has_class(c, "fb-slide"))
}

/// A press on a row: a secondary one (a held finger) lifts it.
fn down(app: &mut Tern, ev: &mut Event) {
	let row = ev.current;
	if ev.button == PointerButton::Secondary {
		ev.prevent();
		ev.stop();
		if app.tree.phone.picked.is_none()
			&& app.tree.phone.rename.is_none()
			&& let Some(target) = app.tree.phone.targets.get(&row).cloned()
		{
			close_open(app);
			acts::lift(app, row, target);
		}
		return;
	}
	if ev.button != PointerButton::Primary || app.tree.phone.rename.is_some() {
		return;
	}
	let from = match app.tree.phone.gesture.open {
		Some((open, dx)) if open == row => dx,
		_ => 0.0,
	};
	app.tree.phone.gesture.ate = false;
	app.tree.phone.gesture.press =
		Some(Press { row, x0: ev.x, y0: ev.y, from, swiping: false, dx: from, full: false });
}

/// The finger moving: past the slop sideways, the row follows it.
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some(mut press) = app.tree.phone.gesture.press.clone() else {
		return;
	};
	if press.row != ev.current {
		return;
	}
	let (dx, dy) = (ev.x - press.x0, ev.y - press.y0);
	if !press.swiping {
		if dx.abs() < SLOP || dx.abs() < dy.abs() || app.tree.phone.picked.is_some() {
			return;
		}
		let Some(target) = app.tree.phone.targets.get(&press.row).cloned() else {
			return;
		};
		let (lead, trail) = acts(&target);
		if (dx > 0.0 && lead.is_empty() && press.from >= 0.0)
			|| (dx < 0.0 && trail.is_empty() && press.from <= 0.0)
		{
			return;
		}
		press.swiping = true;
		if app
			.tree
			.phone
			.gesture
			.open
			.is_some_and(|(r, _)| r != press.row)
		{
			close_open(app);
		}
		under(app, press.row, &target);
		app.ui.set_pointer_capture(press.row);
		app.ui.add_class(press.row, "swiping");
	}
	ev.prevent();
	let width = app.ui.rect(press.row).w.max(1.0);
	let Some(target) = app.tree.phone.targets.get(&press.row).cloned() else {
		return;
	};
	let (lead, trail) = acts(&target);
	let mut at = press.from + dx;
	// No side without actions; past the actions, rubber-banded.
	if lead.is_empty() {
		at = at.min(0.0);
	}
	if trail.is_empty() {
		at = at.max(0.0);
	}
	let full = at.abs() > width * FULL;
	if full != press.full {
		// Staging lifts the row into another group: a medium impact; every
		// other full swipe is a rigid one.
		let feel = if matches!(target, Target::Change { .. }) && at > 0.0 {
			Haptic::Medium
		} else {
			Haptic::Rigid
		};
		touch::haptic(app, feel);
		let ui = &mut app.ui;
		ui.toggle_class(press.row, "full", full);
		// The outer action's fill springs over the strip (files.css
		// `.fb-act.outer`).
		ui.style(press.row)
			.var("--v", if full { 1.0f32 } else { 0.0 });
	}
	press.full = full;
	press.dx = at;
	if let Some(s) = slide(app, press.row) {
		app.ui
			.style(s)
			.set(P::Transform, TransformFn::translate_x(at));
	}
	app.ui
		.style(press.row)
		.var("--fb-dx", stencil_ui::css::Length::Px(at.abs()));
	app.tree.phone.gesture.press = Some(press);
}

/// The finger lifted: a swipe rests open, closes or runs its outermost
/// action.
fn up(app: &mut Tern, ev: &mut Event) {
	let Some(press) = app.tree.phone.gesture.press.take() else {
		return;
	};
	if !press.swiping || press.row != ev.current {
		return;
	}
	app.tree.phone.gesture.ate = true;
	let row = press.row;
	let Some(target) = app.tree.phone.targets.get(&row).cloned() else {
		settle(app, row, 0.0);
		return;
	};
	let (lead, trail) = acts(&target);
	let side = if press.dx > 0.0 { &lead } else { &trail };
	if press.full {
		let act = side[0];
		settle(app, row, 0.0);
		app.tree.phone.gesture.open = None;
		run(app, row, &target, act, true);
		return;
	}
	let room = ACT_W * side.len() as f32;
	if press.dx.abs() > room * 0.5 {
		let at = room.copysign(press.dx);
		settle(app, row, at);
		app.tree.phone.gesture.open = Some((row, at));
	} else {
		settle(app, row, 0.0);
		app.tree.phone.gesture.open = None;
	}
}

/// The system took the finger: the row goes back where it was.
fn cancel(app: &mut Tern) {
	if let Some(press) = app.tree.phone.gesture.press.take()
		&& press.swiping
	{
		settle(app, press.row, press.from);
	}
}

/// A click on a row: a tap, unless a swipe ended in it.
fn click(app: &mut Tern, ev: &mut Event) {
	if std::mem::take(&mut app.tree.phone.gesture.ate) {
		return;
	}
	if app
		.ui
		.ancestors(ev.target)
		.any(|a| app.ui.has_class(a, "fb-acts"))
	{
		return;
	}
	let row = ev.current;
	tap(app, row);
}

/// A tap on row `row`.
fn tap(app: &mut Tern, row: NodeId) {
	let Some(target) = app.tree.phone.targets.get(&row).cloned() else {
		return;
	};
	if app.tree.phone.rename.is_some() {
		return;
	}
	if let (Some(_), Target::Entry { rel, .. }) = (&app.tree.phone.picked, &target) {
		acts::toggle_pick(app, rel.clone());
		return;
	}
	activate(app, &target);
}

/// Opens what `target` stands for.
pub fn activate(app: &mut Tern, target: &Target) {
	match target {
		Target::Entry { rel, dir: true } => super::push(app, rel.clone()),
		Target::Entry { rel, dir: false } => acts::open_file(app, rel),
		Target::Change { path, staged } => super::changed::show_diff(app, path, *staged),
		Target::Branch { name, .. } | Target::Remote(name) | Target::Tag(name) => {
			super::branches::show_commits(app, name);
		},
		Target::Stash(i) => super::branches::show_stash(app, *i),
		Target::RemoteList(remote) => super::push_over(app, Over::Branches(Some(remote.clone()))),
	}
}

/// Builds the actions under row `row` for `target` (once per swipe).
fn under(app: &mut Tern, row: NodeId, target: &Target) {
	let (lead, trail) = acts(target);
	let old: Vec<NodeId> = app
		.ui
		.children(row)
		.iter()
		.copied()
		.filter(|&c| app.ui.has_class(c, "fb-acts"))
		.collect();
	for node in old {
		app.ui.remove(node);
	}
	let first = app.ui.children(row).first().copied();
	app.ui.add_class(row, "armed");
	for (side, list) in [("lead", lead), ("trail", trail)] {
		if list.is_empty() {
			continue;
		}
		let ui = &mut app.ui;
		let host = ui!(ui, row => <div class="fb-acts"/>).root;
		ui.add_class(host, side);
		ui.insert_before(row, host, first);
		// The outermost action sits at the row's edge.
		let ordered: Vec<Act> = if side == "lead" {
			list.clone()
		} else {
			list.iter().rev().copied().collect()
		};
		for act in ordered {
			let ui = &mut app.ui;
			let b = ui!(ui, host =>
				<button class="fb-act" type="button"><span class="fb-act-l">{act.label()}</span></button>
			)
			.root;
			ui.add_class(b, act.tone());
			if act == list[0] {
				ui.add_class(b, "outer");
			}
			let icon = ui!(ui, b => <span class="fb-act-i" aria-hidden="true"/>).root;
			stencil_ui::Component::<Tern>::mount(act.icon(), ui, icon);
			let first_label = ui.children(b).first().copied();
			ui.insert_before(b, icon, first_label);
			let target = target.clone();
			ui.on(b, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				app.tree.phone.gesture.ate = false;
				close_open(app);
				run(app, row, &target, act, false);
			});
		}
	}
}

/// Moves row `row`'s content to `at` on a snappy spring (0: closed).
fn settle(app: &mut Tern, row: NodeId, at: f32) {
	if !app.ui.contains(row) {
		return;
	}
	let Some(s) = slide(app, row) else {
		return;
	};
	let ui = &mut app.ui;
	ui.remove_class(row, "swiping");
	ui.remove_class(row, "full");
	ui.style(row).var("--v", 0.0f32);
	ui.add_class(s, "settle");
	if at == 0.0 {
		ui.style(s).clear(P::Transform);
	} else {
		ui.style(s).set(P::Transform, TransformFn::translate_x(at));
	}
	ui.style(row)
		.var("--fb-dx", stencil_ui::css::Length::Px(at.abs()));
	let closed = at == 0.0;
	app.ui.after(450.0, move |app: &mut Tern| {
		if app.ui.contains(s) {
			app.ui.remove_class(s, "settle");
		}
		if closed && app.tree.phone.gesture.open.is_none_or(|(r, _)| r != row) {
			let gone: Vec<NodeId> = app
				.ui
				.children(row)
				.iter()
				.copied()
				.filter(|&c| app.ui.has_class(c, "fb-acts"))
				.collect();
			for node in gone {
				app.ui.remove(node);
			}
			if app.ui.contains(row) {
				app.ui.remove_class(row, "armed");
			}
		}
	});
}

/// Closes the row resting open.
pub fn close_open(app: &mut Tern) {
	if let Some((row, _)) = app.tree.phone.gesture.open.take() {
		settle(app, row, 0.0);
	}
}

/// Runs swipe action `act` on `target` (row `row`); `full`: a full swipe
/// let go.
fn run(app: &mut Tern, row: NodeId, target: &Target, act: Act, full: bool) {
	match (act, target) {
		(Act::Insert, Target::Entry { rel, .. }) => {
			acts::insert(app, std::slice::from_ref(rel), !full);
		},
		(Act::Move, Target::Entry { rel, .. }) => acts::move_picker(app, vec![rel.clone()]),
		(Act::Delete, Target::Entry { rel, .. }) => acts::trash(app, vec![rel.clone()], Some(row)),
		(Act::Stage, Target::Change { path, .. }) => super::changed::stage(app, path, true),
		(Act::Unstage, Target::Change { path, .. }) => super::changed::stage(app, path, false),
		(Act::Discard, Target::Change { path, .. }) => super::changed::confirm_discard(app, path),
		(Act::More, _) => acts::lift(app, row, target.clone()),
		(Act::Checkout, Target::Branch { name, .. }) => super::branches::checkout(app, name),
		(Act::Remove, Target::Branch { name, .. }) => super::branches::confirm_delete(app, name),
		(Act::Remove, Target::Stash(i)) => super::branches::stash_drop(app, *i),
		(Act::Apply, Target::Stash(i)) => super::branches::stash_apply(app, *i),
		_ => {},
	}
}
