//! The New tab button's block strip.
//!
//! A click on + opens a terminal tab; a pane dropped on + moves into a new
//! tab of its own (`panedrag::attach_space`). Holding it, its secondary press,
//! resting the pointer on it, or ↓ / → while it has focus turns the + into ×
//! and stretches an icon-only strip out of it: the blocks a new tab can hold
//! (terminal, browser, note, database, …; no agents), each opening its block
//! in a tab of its own through that block's own command ([`open_block`]).
//! An icon dragged onto a pane instead opens its block on the side of that
//! pane the drop overlay shows ([`land`]; the drag is `panedrag`'s). ×, Esc,
//! a press elsewhere, or (when hovering opened it) the pointer leaving folds
//! it back. The morph itself is CSS (`styles/layouts.css`, `.tb-add.open`,
//! `.tb-blocks.open`).

use stencil_ui::{Component, Event, EventKind, Key, NodeId, PointerButton, TimerId, Ui, ui};

use super::{
	Tern,
	commands::Command,
	panedrag::{self, Dragged},
};
use crate::{layout::Dir, session::Landing};

/// How long a press on + is held before the strip opens (ms).
const HOLD_MS: f64 = 400.0;

/// How long the pointer rests on + before the strip opens (ms).
const HOVER_MS: f64 = 600.0;

/// How long a hover-opened strip stays after the pointer left + and the
/// strip, so it can cross between them (ms).
const LEAVE_MS: f64 = 250.0;

/// The blocks the strip offers, in its order: one icon per block type (no
/// agents).
pub const BLOCKS: [(&str, Command); 10] = [
	("Terminal", Command::NewShellBlock),
	("Browser", Command::NewBrowserBlock),
	("Note", Command::NewNote),
	("Database", Command::NewMemoryDatabase),
	("Notebook", Command::NewNotebook),
	("Board", Command::NewBoardBlock),
	("Canvas", Command::NewCanvasBlock),
	("Task manager", Command::NewTaskManagerBlock),
	("Screen", Command::NewScreenBlock),
	("Git", Command::NewGitBlock),
];

/// The strip's state.
#[derive(Default)]
pub struct AddStrip {
	/// The pending hold or hover timer.
	timer:   Option<TimerId>,
	/// The strip is out.
	open:    bool,
	/// Resting the pointer on + opened it: it folds once the pointer leaves
	/// both.
	hovered: bool,
	/// A held press opened it: the release's click opens no tab.
	held:    bool,
	/// The pointer is over + or the strip.
	over:    bool,
	/// The New tab button.
	button:  Option<NodeId>,
	/// The strip.
	strip:   Option<NodeId>,
}

/// Fills `strip` with the blocks' icons and wires New tab button `button`
/// ([`click`] stays its click handler).
pub fn mount(ui: &mut Ui<Tern>, button: NodeId, strip: NodeId) -> AddStrip {
	for (i, (name, command)) in BLOCKS.into_iter().enumerate() {
		let r = ui!(ui, strip =>
			<button class="icon-btn tb-blk" aria-label={name} title={title(name, command)}
				on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
					panedrag::arm(app, Dragged::Block(command), ev);
				}}
				on:click={move |app: &mut Tern, _| choose(app, command)}/>
		);
		ui.set_attr(r.root, "style", format!("--i:{i}"));
		Component::<Tern>::mount(command.icon(), ui, r.root);
	}
	ui.set_attr(strip, "id", "tb-blocks");
	ui.set_attr(strip, "inert", true);
	ui.set_attr(button, "aria-haspopup", "true");
	ui.set_attr(button, "aria-controls", "tb-blocks");
	ui.set_attr(button, "aria-expanded", "false");
	ui.on(button, EventKind::PointerDown, press);
	ui.on(button, EventKind::PointerUp, |app: &mut Tern, _| stop_timer(app));
	ui.on(button, EventKind::PointerCancel, |app: &mut Tern, _| stop_timer(app));
	ui.on(button, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
		if matches!(ev.key, Some(Key::Down | Key::Right)) {
			ev.prevent();
			open(app, false, true);
		}
	});
	for node in [button, strip] {
		ui.on(node, EventKind::PointerEnter, enter);
		ui.on(node, EventKind::PointerLeave, |app: &mut Tern, _| {
			app.tabbar.add.over = false;
			stop_timer(app);
			leave(app);
		});
	}
	ui.on(strip, EventKind::KeyDown, strip_key);
	let body = ui.body();
	ui.on(body, EventKind::PointerDown, |app: &mut Tern, ev: &mut Event| {
		if app.tabbar.add.open && !inside(app, ev.target) {
			close(app);
		}
	});
	AddStrip { button: Some(button), strip: Some(strip), ..AddStrip::default() }
}

/// Whether the strip is out.
pub const fn is_open(app: &Tern) -> bool {
	app.tabbar.add.open
}

/// A block's tooltip: its name, with its command's keys when it has some.
fn title(name: &str, command: Command) -> String {
	let keys = command.shortcut();
	if keys.is_empty() {
		name.to_owned()
	} else {
		format!("{name}  {keys}")
	}
}

/// A click on +: a new terminal tab; × while the strip is out folds it.
pub fn click(app: &mut Tern, _: &mut Event) {
	if std::mem::take(&mut app.tabbar.add.held) {
		return;
	}
	if app.tabbar.add.open {
		close(app);
		return;
	}
	Command::NewTab.run(app);
}

/// A press on +: the secondary button (⌃ on macOS) opens the strip now, the
/// primary one once held [`HOLD_MS`].
fn press(app: &mut Tern, ev: &mut Event) {
	app.tabbar.add.held = false;
	stop_timer(app);
	if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
		ev.stop();
		open(app, false, false);
		return;
	}
	if ev.button != PointerButton::Primary || app.tabbar.add.open {
		return;
	}
	let timer = app.ui.after(HOLD_MS, |app: &mut Tern| {
		app.tabbar.add.timer = None;
		app.tabbar.add.held = true;
		open(app, false, false);
	});
	app.tabbar.add.timer = Some(timer);
}

/// The pointer came over + or the strip: resting on + opens it after
/// [`HOVER_MS`].
fn enter(app: &mut Tern, _: &mut Event) {
	app.tabbar.add.over = true;
	if app.tabbar.add.timer.is_some() || app.tabbar.add.open {
		return;
	}
	let timer = app.ui.after(HOVER_MS, |app: &mut Tern| {
		app.tabbar.add.timer = None;
		if app.tabbar.add.over && !app.tabbar.add.open {
			open(app, true, false);
		}
	});
	app.tabbar.add.timer = Some(timer);
}

/// The pointer left + or the strip: a hover-opened strip folds once the
/// pointer is over neither.
fn leave(app: &mut Tern) {
	if !app.tabbar.add.hovered || !app.tabbar.add.open {
		return;
	}
	app.ui.after(LEAVE_MS, |app: &mut Tern| {
		let add = &app.tabbar.add;
		if add.open && add.hovered && !add.over {
			close(app);
		}
	});
}

/// Cancels the pending hold or hover timer.
fn stop_timer(app: &mut Tern) {
	if let Some(timer) = app.tabbar.add.timer.take() {
		app.ui.cancel_timer(timer);
	}
}

/// Whether `node` is + or inside the strip.
fn inside(app: &Tern, node: NodeId) -> bool {
	let add = &app.tabbar.add;
	app.ui
		.inclusive_ancestors(node)
		.any(|n| Some(n) == add.button || Some(n) == add.strip)
}

/// The strip's blocks that can open now.
fn shown(app: &Tern) -> Vec<NodeId> {
	let Some(strip) = app.tabbar.add.strip else {
		return Vec::new();
	};
	app.ui
		.children(strip)
		.iter()
		.copied()
		.filter(|&n| !app.ui.has_class(n, "off"))
		.collect()
}

/// Stretches the strip out of + (`hovered`: by resting the pointer on it;
/// `focus`: the first block takes keyboard focus).
fn open(app: &mut Tern, hovered: bool, focus: bool) {
	stop_timer(app);
	let (Some(button), Some(strip)) = (app.tabbar.add.button, app.tabbar.add.strip) else {
		return;
	};
	let children = app.ui.children(strip).to_vec();
	for (&child, (_, command)) in children.iter().zip(BLOCKS) {
		let available = command.available(app);
		app.ui.toggle_class(child, "off", !available);
	}
	app.ui.add_class(button, "open");
	app.ui.add_class(strip, "open");
	app.ui.remove_attr(strip, "inert");
	app.ui.set_attr(button, "aria-expanded", "true");
	app.ui.set_attr(button, "title", "Close  Esc");
	let add = &mut app.tabbar.add;
	add.open = true;
	add.hovered = hovered;
	if focus && let Some(&first) = shown(app).first() {
		app.ui.focus(first);
	}
}

/// Folds the strip back into +, handing focus back to + if it was inside.
fn close(app: &mut Tern) {
	stop_timer(app);
	let (Some(button), Some(strip)) = (app.tabbar.add.button, app.tabbar.add.strip) else {
		return;
	};
	if !app.tabbar.add.open {
		return;
	}
	let had_focus = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.inclusive_ancestors(f).any(|n| n == strip));
	app.ui.remove_class(button, "open");
	app.ui.remove_class(strip, "open");
	app.ui.set_attr(strip, "inert", true);
	app.ui.set_attr(button, "aria-expanded", "false");
	app.ui.set_attr(button, "title", Command::NewTab.title());
	let add = &mut app.tabbar.add;
	add.open = false;
	add.hovered = false;
	if had_focus {
		app.ui.focus(button);
	}
	// An auto-hidden column it held out may go back in now.
	super::sidebar::sync(app);
}

/// Keys in the strip: ← → Home End move between blocks, Esc folds it.
fn strip_key(app: &mut Tern, ev: &mut Event) {
	let items = shown(app);
	let at = app
		.ui
		.focused()
		.and_then(|f| items.iter().position(|&n| n == f));
	let next = match (&ev.key, at) {
		(Some(Key::Escape), _) => {
			ev.prevent();
			ev.stop();
			close(app);
			return;
		},
		(Some(Key::Right), Some(i)) => (i + 1) % items.len(),
		(Some(Key::Left), Some(i)) => (i + items.len() - 1) % items.len(),
		(Some(Key::Home), Some(_)) => 0,
		(Some(Key::End), Some(_)) => items.len() - 1,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	app.ui.focus(items[next]);
}

/// A block's icon chosen: the strip folds and the block opens in a new tab.
fn choose(app: &mut Tern, command: Command) {
	close(app);
	open_block(app, command, Landing::Tab);
}

/// A block's icon dropped on pane `pane`: the strip folds and the block
/// opens on that pane's `dir` side, as though it had focus (a git block
/// shows its checkout, a terminal starts in its directory).
pub fn land(app: &mut Tern, command: Command, pane: u64, dir: Dir) {
	close(app);
	app.session.focus(pane);
	open_block(app, command, Landing::Edge(dir));
}

/// Runs block `command` with the block it opens landing at `landing` rather
/// than beside the focused pane.
fn open_block(app: &mut Tern, command: Command, landing: Landing) {
	app.session.landing = landing;
	command.run(app);
	app.session.landing = Landing::Beside;
}
