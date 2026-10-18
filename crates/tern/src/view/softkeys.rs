//! The software keyboard on a touch client (the iOS app, the web client in a
//! phone's browser): what brings it up, and the key row riding it (the iOS
//! app's).
//!
//! On a phone the keyboard is the user's to raise, not the app's. A finger
//! (or a pen, which scrolls and taps as one) raises it only by pressing
//! what takes typing ([`types`]): a text field, a
//! terminal's cells, a chat's composer. A press anywhere else (a chat's
//! transcript, a button, the chrome) lets go of the field, so the keyboard
//! goes down, and a press that turns into a scroll takes back the focus it
//! gave. Between presses Tern focuses no pane's input by itself
//! ([`may_focus`]: a pane shown, an overlay closed, the drawer gone). The
//! platform raises the keyboard when a touch ends with a field focused, so
//! where focus rests after a press is the whole rule.
//!
//! The key row (esc, tab, ctrl, arrows, `|`, `~`) rides the keyboard only
//! while a terminal's cells have the keys ([`key_row`]); a chat's composer
//! gets the plain keyboard. While the focused pane is a chat, `#panel`
//! carries `.ph-chat`, and while the user types into a pane `.ph-typing`
//! ([`sync`]): the phone shell rests a chat's composer low over the home
//! indicator and spreads it to the window's edges over the keyboard
//! (`phone.css`).
//!
//! A mouse or trackpad pointer (an iPad's) and every desktop keep the
//! desktop's rules: a press focuses what it lands on, panes take focus back.

use serde_json::{Value, json};
use stencil_ui::{Event, EventKind, NodeId, PointerButton, PointerType, Ui, input::TOUCH_SLOP};

use super::Tern;

/// What takes typing: text fields, and a chat's composer (omp's editor and
/// its bar, a surface's editor). A terminal's cells take it too ([`types`]).
const TYPING: &str = "input,textarea,[contenteditable],.sf-editor,[data-role^='omp.editor'],\
                      [data-role^='omp.composer']";
/// A pane's surface content over or under its cells: a covering view, a
/// chat's dock, overlays.
const SURFACE: &str = ".tv-cover,.tv-dock,.tv-layer";

/// Where the keyboard stands with the user (a field of the app).
#[derive(Debug, Default)]
pub struct SoftKeys {
	/// The user's last press landed on what takes typing.
	engaged: bool,
	/// The touch press under way: whether typing was engaged before it, and
	/// where it touched down.
	was:     Option<(bool, [f32; 2])>,
	/// Whether the key row rides the keyboard, as the host was last told.
	pub row: Option<bool>,
	/// Whether `#panel.ph-typing` is set.
	typing:  bool,
	/// Whether `#panel.ph-chat` is set.
	chat:    bool,
}

/// Marks `#panel.ph-chat` while the focused pane is a chat, and
/// `#panel.ph-typing` while a touch client types into a pane: typing
/// engaged and a pane's input holding focus (after each press and render).
pub fn sync(app: &mut Tern) {
	let panel = app.regions.panel;
	let typing = touch_client(app)
		&& app.softkeys.engaged
		&& app
			.ui
			.focused()
			.is_some_and(|f| app.ui.has_class(f, "tv-input"));
	if typing != app.softkeys.typing {
		app.softkeys.typing = typing;
		app.ui.toggle_class(panel, "ph-typing", typing);
	}
	let chatting = app
		.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.is_some_and(|grid| chat(&app.ui, grid.root()));
	if chatting != app.softkeys.chat {
		app.softkeys.chat = chatting;
		app.ui.toggle_class(panel, "ph-chat", chatting);
	}
}

/// Listens to presses over the window.
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	app.ui.on_capture(body, EventKind::PointerDown, press);
	app.ui.on(body, EventKind::PointerDown, pressed);
	app.ui
		.on_capture(body, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| scrolled(app));
	app.ui.on_capture(body, EventKind::PointerMove, moved);
	app.ui
		.on_capture(body, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| {
			app.softkeys.was = None;
		});
}

/// Whether the keyboard is the user's to raise: the iOS app, the web client
/// on a touch-first device, or a window a scenario made its stand-in.
const fn touch_client(app: &Tern) -> bool {
	super::phone::client(app)
}

/// Whether panes may take keyboard focus by themselves: anywhere but a
/// touch client, and there only while the user is typing.
pub const fn may_focus(app: &Tern) -> bool {
	!touch_client(app) || app.softkeys.engaged
}

/// Lets go of a pane's input that holds focus, so the keyboard goes down
/// (`stage::focus_grid` while [`may_focus`] says no).
pub fn let_go(app: &mut Tern) {
	if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.has_class(f, "tv-input"))
	{
		app.ui.blur();
	}
}

/// Whether a press on `target` asks to type: a text field or a chat's
/// composer, or a terminal's cells and the blocks among them (in a pane,
/// off its surface content; a chat's blocks are its transcript).
fn types(ui: &Ui<Tern>, target: NodeId) -> bool {
	if ui.closest(target, TYPING).is_some() {
		return true;
	}
	let Some(tv) = ui.closest(target, ".tv") else {
		return false;
	};
	ui.closest(target, SURFACE).is_none()
		&& (ui.closest(target, ".tv-block").is_none() || !chat(ui, tv))
}

/// Whether grid `tv` shows a chat: a dock (its composer) under the cells.
fn chat(ui: &Ui<Tern>, tv: NodeId) -> bool {
	ui.children(tv)
		.iter()
		.any(|&n| ui.has_class(n, "tv-dock") && !ui.children(n).is_empty())
}

/// A press on a touch client (capture): a finger or a pen engages typing
/// on what takes it, else disengages; a mouse or trackpad press (an iPad's
/// pointer) goes back to the desktop's rules.
fn press(app: &mut Tern, ev: &mut Event) {
	if !touch_client(app) || ev.button != PointerButton::Primary {
		return;
	}
	if ev.pointer.kind == PointerType::Mouse {
		app.softkeys.engaged = true;
		return;
	}
	app.softkeys.was = Some((app.softkeys.engaged, [ev.x, ev.y]));
	app.softkeys.engaged = types(&app.ui, ev.target);
}

/// The finger or pen moves: past the slop, its press is a scroll
/// ([`scrolled`]), which a terminal's cells take as moves rather than a
/// canceled press.
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some((_, [x, y])) = app.softkeys.was else {
		return;
	};
	if ev.pointer.kind != PointerType::Mouse && (ev.x - x).hypot(ev.y - y) > TOUCH_SLOP {
		scrolled(app);
	}
}

/// After the press's own handlers (a pane focuses its input on any press):
/// a press that doesn't type lets go of the field; one that does keeps the
/// field the pane focused (a finger's press on the cells isn't prevented,
/// and its default would move focus to the cells, which take none).
fn pressed(app: &mut Tern, ev: &mut Event) {
	if app.softkeys.was.is_none() {
		return;
	}
	if !app.softkeys.engaged {
		blur_field(app);
	} else if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.has_class(f, "tv-input"))
	{
		ev.keep_focus();
	}
	sync(app);
}

/// The press became a scroll or a pinch: typing stays as it was before it,
/// and a field it focused lets go.
fn scrolled(app: &mut Tern) {
	if let Some((was, _)) = app.softkeys.was.take()
		&& !was
	{
		app.softkeys.engaged = false;
		blur_field(app);
		sync(app);
	}
}

/// Drops focus off a text field (the keyboard's reason to show).
fn blur_field(app: &mut Tern) {
	if app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, "input,textarea,[contenteditable]")
			.is_some()
	}) {
		app.ui.blur();
	}
}

/// Whether the key row rides the keyboard: the focused pane's cells have the
/// keys, with no chat over or under them.
pub fn key_row(app: &Tern) -> bool {
	let Some(grid) = app.session.focus_id().and_then(|id| app.stage.grid(id)) else {
		return false;
	};
	grid.focused(&app.ui) && !chat(&app.ui, grid.root()) && app.ui.children(grid.cover()).is_empty()
}

/// Where the keyboard stands (automation state).
pub fn state(app: &Tern) -> Value {
	json!({ "typing": app.softkeys.engaged, "key_row": key_row(app) })
}
