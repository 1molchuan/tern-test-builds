//! The Files pane's hover card.
//!
//! The pointer resting [`DELAY_MS`] on a file
//! row (the tree's `.ft-row`, the Changes tab's `.ki-file`) flies the file
//! out of it in a read-only peek ([`quicklook::open_row`]), timed like a
//! tooltip:
//! - while a card shows, moving to another file row shows that file at once,
//!   and for [`WARM_MS`] after one hid the next rests no time;
//! - it stays while the pointer is on its row or on the card, and goes
//!   [`GRACE_MS`] after it left both, so the pointer can cross into the card
//!   and scroll it;
//! - a press anywhere but on the card or its row, a key (Esc included, the
//!   card's own text keeping its keys), the wheel over the pane or a drag
//!   starting hides it, and that row shows none again until the pointer leaves
//!   it;
//! - a click on its row ([`promote`]) glimpses the file, the glimpse growing
//!   out of the card ([`super::super::glimpse::grow_from`]).
//!
//! No card shows while a glimpse does (it follows the tree instead), while
//! a pane is dragged, while another peek is open, or for touch, which has
//! no hover. Everything the card shows is a click away, so nothing needs
//! it.

use stencil_ui::{
	Event, EventKind, Key, NodeId, PointerButton, PointerType,
	gfx::Rect,
	input::{HoverTiming, HoverWatch},
};

use super::FileRef;
use crate::view::{Tern, glimpse, quicklook};

/// How long (ms) the pointer rests on a file row before its card shows.
/// Matches the surface hovercard's 350/200/150 ms timing.
pub const DELAY_MS: f64 = 350.0;
/// How long (ms) after a card hid the next one shows without a rest.
pub const WARM_MS: f64 = 200.0;
/// How long (ms) a card waits for the pointer to come back to its row or
/// onto it.
pub const GRACE_MS: f64 = 150.0;

/// The hover card's timing (see the module docs).
#[derive(Debug, Default)]
pub struct Flyout {
	/// What the pointer does.
	watch:   HoverWatch<FileRef>,
	/// Row whose tooltip is suppressed while its card is open.
	host:    Option<NodeId>,
	/// A primary press is down: nothing changes until it lifts.
	pressed: bool,
	/// The last pointer was a finger.
	touch:   bool,
}

/// What the pointer is over.
enum Under {
	/// The card.
	Card,
	/// A file row: its file and viewport box.
	Row(FileRef, Rect, NodeId),
	/// Anything else.
	Away,
}

/// Attaches the pane's and the document's listeners.
pub fn attach(app: &mut Tern) {
	let (root, body) = (app.tree.root, app.ui.body());
	app.ui.on(root, EventKind::PointerMove, moved);
	app.ui
		.on(root, EventKind::PointerLeave, |app: &mut Tern, _: &mut Event| follow(app));
	app.ui
		.on(root, EventKind::Wheel, |app: &mut Tern, _: &mut Event| dismiss(app));
	app.ui.on_capture(body, EventKind::PointerDown, press);
	app.ui
		.on_capture(body, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| {
			app.tree.flyout.pressed = false;
		});
	app.ui
		.on(body, EventKind::DragEnd, |app: &mut Tern, _: &mut Event| {
			app.tree.flyout.pressed = false;
		});
	app.ui.on_capture(body, EventKind::KeyDown, key);
}

/// Whether no card may show now: a glimpse shows, a pane is dragged, a
/// menu or another peek is open, or the pointer is a finger.
pub fn blocked(app: &Tern) -> bool {
	app.tree.flyout.touch
		|| app.session.glimpse().is_some()
		|| app.pane_drag.dragging().is_some()
		|| crate::view::menus::is_open(app)
		|| (quicklook::is_open(app) && quicklook::row_card(app).is_none())
}

/// A pointer move over the pane or the card.
fn moved(app: &mut Tern, ev: &mut Event) {
	app.tree.flyout.touch = ev.pointer.kind == PointerType::Touch;
	follow(app);
}

/// Follows the pointer (see the module docs); timers call it again when a
/// rest or the grace runs out.
pub fn follow(app: &mut Tern) {
	if app.tree.flyout.pressed {
		return;
	}
	let now = app.ui.now;
	let card = quicklook::row_card(app).map(|(_, f)| f.clone());
	if blocked(app) {
		if card.is_some() {
			hide(app);
		}
		app.tree.flyout.watch.clear();
		return;
	}
	let under = under(app);
	let host = match &under {
		Under::Card => card.clone(),
		Under::Row(file, ..) => Some(file.clone()),
		Under::Away => None,
	};
	let watch = &mut app.tree.flyout.watch;
	if card.is_none() && watch.shown().is_some() {
		watch.dismiss(None, now, WARM_MS);
	}
	let previous_due = watch.due();
	watch.follow(
		host,
		now,
		HoverTiming { delay: DELAY_MS, warm: WARM_MS, grace: GRACE_MS },
		true,
		false,
	);
	let shown = watch.shown().cloned();
	let due = watch.due();
	if shown != card {
		match (shown, under) {
			(Some(file), Under::Row(_, at, host)) => show(app, &file, at, host, card.is_some()),
			(None, _) if card.is_some() => {
				quicklook::close(app);
			},
			_ => {},
		}
	}
	if let Some(due) = due.filter(|due| Some(*due) != previous_due) {
		app.ui.after((due - now).max(0.0), follow);
	}
}

/// What the pointer is over: the card, a file row of the pane (a folder is
/// none), or anything else.
fn under(app: &mut Tern) -> Under {
	let Some(hovered) = app.ui.input().hovered().filter(|&n| app.ui.contains(n)) else {
		return Under::Away;
	};
	if let Some((card, _)) = quicklook::row_card(app)
		&& app.ui.inclusive_ancestors(hovered).any(|a| a == card)
	{
		return Under::Card;
	}
	let root = app.tree.root;
	if !app.ui.inclusive_ancestors(hovered).any(|a| a == root) {
		return Under::Away;
	}
	let tree_row = app.ui.closest(hovered, ".ft-row").and_then(|row| {
		let i = app.ui.item_index(app.tree.items?, row)?;
		match super::row_path(app, i)? {
			(host, path, false) => Some((row, FileRef { host, path })),
			(_, _, true) => None,
		}
	});
	let row = tree_row.or_else(|| {
		let row = app.ui.closest(hovered, ".ki-row.ki-file")?;
		Some((row, crate::view::git::changes::files::hover_file(app, row)?))
	});
	match row {
		Some((row, file)) => Under::Row(file, app.ui.rect(row), row),
		None => Under::Away,
	}
}

/// Shows `file`'s card out of its row at `at` (`warm`: in place of
/// another row's).
fn show(app: &mut Tern, file: &FileRef, at: Rect, host: NodeId, warm: bool) {
	let side = app.ui.rect(app.tree.root);
	if !quicklook::open_row(app, file, at, side, warm) {
		app.tree.flyout.watch.clear();
		return;
	}
	app.tree.flyout.host = Some(host);
	HoverWatch::<FileRef>::suppress_tooltip(&mut app.ui, host, true);
	if let Some((card, _)) = quicklook::row_card(app) {
		HoverWatch::<FileRef>::suppress_tooltip(&mut app.ui, card, true);
		app.ui
			.on(card, EventKind::PointerMove, |app: &mut Tern, _: &mut Event| follow(app));
		app.ui
			.on(card, EventKind::PointerLeave, |app: &mut Tern, _: &mut Event| follow(app));
	}
}

/// Releases the row's tooltip when a row card closes.
pub(crate) fn release_host(app: &mut Tern) {
	if let Some(host) = app.tree.flyout.host.take() {
		HoverWatch::<FileRef>::suppress_tooltip(&mut app.ui, host, false);
	}
}

/// Hides the card; the next one comes without a rest for a moment.
fn hide(app: &mut Tern) {
	if quicklook::row_card(app).is_some() {
		quicklook::close(app);
	}
	app.tree.flyout.watch.dismiss(None, app.ui.now, WARM_MS);
}

/// Hides the card and calls off a rest, silencing the row under the
/// pointer until it leaves it (a press, a key, the wheel, a drag).
pub fn dismiss(app: &mut Tern) {
	let fly = &app.tree.flyout;
	if fly.watch.shown().is_none()
		&& fly.watch.pending().is_none()
		&& quicklook::row_card(app).is_none()
	{
		return;
	}
	let silenced = match under(app) {
		Under::Row(file, ..) => Some(file),
		Under::Card | Under::Away => None,
	};
	hide(app);
	app.tree.flyout.watch.dismiss(silenced, app.ui.now, WARM_MS);
}

/// A press anywhere: on the card or its row it stays (the row's click
/// glimpses it, [`promote`]); anywhere else it hides.
fn press(app: &mut Tern, ev: &mut Event) {
	app.tree.flyout.touch = ev.pointer.kind == PointerType::Touch;
	app.tree.flyout.pressed = ev.button == PointerButton::Primary;
	let Some((card, file)) = quicklook::row_card(app).map(|(n, f)| (n, f.clone())) else {
		dismiss(app);
		return;
	};
	if app.ui.inclusive_ancestors(ev.target).any(|a| a == card) {
		return;
	}
	if matches!(under(app), Under::Row(f, _, _) if f == file) {
		return;
	}
	dismiss(app);
}

/// A key: hides the card, unless its own text has focus and the key is
/// not Esc.
fn key(app: &mut Tern, ev: &mut Event) {
	if let Some((card, _)) = quicklook::row_card(app)
		&& ev.key != Some(Key::Escape)
		&& app
			.ui
			.focused()
			.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|a| a == card))
	{
		return;
	}
	dismiss(app);
}

/// A click on `file`'s row glimpses it: when its card shows, the card goes
/// and the glimpse grows out of it. Whether a card showed.
pub fn promote(app: &mut Tern, file: &FileRef) -> bool {
	let Some(card) = quicklook::row_card(app)
		.filter(|(_, f)| *f == file)
		.map(|(n, _)| n)
	else {
		dismiss(app);
		return false;
	};
	let from = app.ui.rect(card);
	glimpse::grow_from(app, from);
	quicklook::close(app);
	let fly = &mut app.tree.flyout;
	fly.watch.dismiss(Some(file.clone()), app.ui.now, WARM_MS);
	fly.pressed = false;
	true
}
