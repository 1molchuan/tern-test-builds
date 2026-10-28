//! The extra keys (Termux's): two rows of the keys a phone keyboard lacks.
//!
//! They're drawn at the phone shell's foot, just over the software keyboard,
//! while a terminal's cells have the keys ([`super::softkeys::key_row`]) on a
//! touch client whose platform puts no row of its own there ([`DRAWN`]:
//! Android, or a window a scenario's `phone on` made the phone client).
//!
//! ESC, TAB, the arrows, HOME, END, PGUP and PGDN press their keys; `/`,
//! `-`, `|` and `~` type themselves. CTRL and ALT are held for the next key:
//! one of the row's, or one the software keyboard types into the pane (its
//! character, [`text`], or a key it sends, [`held_key`]), so CTRL then `c`
//! interrupts. Tapping one again lets go. The keys go to the focused pane as
//! a hardware keyboard's would, through the same encoding (kitty's protocol,
//! application cursor keys) and shortcuts.
//!
//! The pane stops above the rows (`#panel.ph-keys`, `phone.css`). A press on
//! them keeps typing engaged and the pane's input focused, so the keyboard
//! stays up (`softkeys::types`).

use serde_json::{Value, json};
use stencil_platform::Key;
use stencil_ui::{Event, EventKind, InputEvent, Modifiers, NodeId, Physical, Ui, ui};

use super::{Tern, phone};

/// Whether this build draws the rows: the iOS app has a native row over its
/// keyboard instead (`window::key_row`), and a phone's browser lays its
/// keyboard over the page rather than shrinking the window, which would hide
/// rows at the window's foot.
const DRAWN: bool = !cfg!(any(target_os = "ios", target_arch = "wasm32"));

/// What a key of the rows does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
	/// Presses the key.
	Press(Key),
	/// Types the character.
	Type(char),
	/// Holds Control for the next key.
	Ctrl,
	/// Holds Alt for the next key.
	Alt,
}

/// A key of the rows: what it shows, its accessible name and what it does.
struct Extra {
	/// What it shows.
	label: &'static str,
	/// Its accessible name.
	name:  &'static str,
	/// What a tap does.
	does:  Does,
}

/// The two rows, left to right (Termux's, with `|` and `~`): the arrows
/// under HOME, ↑ and END.
const KEYS: [Extra; 16] = [
	Extra { label: "ESC", name: "Escape", does: Does::Press(Key::Escape) },
	Extra { label: "/", name: "Slash", does: Does::Type('/') },
	Extra { label: "-", name: "Hyphen", does: Does::Type('-') },
	Extra { label: "|", name: "Vertical bar", does: Does::Type('|') },
	Extra { label: "HOME", name: "Home", does: Does::Press(Key::Home) },
	Extra { label: "↑", name: "Up", does: Does::Press(Key::Up) },
	Extra { label: "END", name: "End", does: Does::Press(Key::End) },
	Extra { label: "PGUP", name: "Page up", does: Does::Press(Key::PageUp) },
	Extra { label: "TAB", name: "Tab", does: Does::Press(Key::Tab) },
	Extra { label: "CTRL", name: "Control", does: Does::Ctrl },
	Extra { label: "ALT", name: "Alt", does: Does::Alt },
	Extra { label: "~", name: "Tilde", does: Does::Type('~') },
	Extra { label: "←", name: "Left", does: Does::Press(Key::Left) },
	Extra { label: "↓", name: "Down", does: Does::Press(Key::Down) },
	Extra { label: "→", name: "Right", does: Does::Press(Key::Right) },
	Extra { label: "PGDN", name: "Page down", does: Does::Press(Key::PageDown) },
];

/// The modifiers held for the next key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
	/// Control.
	ctrl: bool,
	/// Alt.
	alt:  bool,
}

/// The rows and the modifiers they hold (a field of
/// [`super::softkeys::SoftKeys`]).
#[derive(Debug, Default)]
pub struct ExtraKeys {
	/// `#tn-ph-keys`.
	row:   NodeId,
	/// Its CTRL key.
	ctrl:  NodeId,
	/// Its ALT key.
	alt:   NodeId,
	/// Whether the rows show.
	shown: bool,
	/// What CTRL and ALT hold.
	held:  Held,
}

/// Mounts the rows into the phone shell's window card, hidden, and listens
/// for the keys they modify.
pub fn mount(app: &mut Tern) {
	if !DRAWN {
		return;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	let card = ui
		.query_all("#tn-ph-win")
		.ok()
		.and_then(|n| n.first().copied())
		.unwrap_or(body);
	// A press on the rows leaves focus in the pane's input: the keyboard
	// stays up.
	let row = ui!(ui, card =>
		<div id="tn-ph-keys" role="toolbar" aria-label="Extra keys" hidden
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.keep_focus()}/>
	)
	.root;
	let (mut ctrl, mut alt) = (row, row);
	for key in &KEYS {
		let does = key.does;
		let node = ui!(ui, row =>
			<button class="ph-k" aria-label={key.name}
				on:click={move |app: &mut Tern, _| tap(app, does)}>{key.label}</button>
		)
		.root;
		match does {
			Does::Ctrl => ctrl = node,
			Does::Alt => alt = node,
			Does::Press(_) | Does::Type(_) => continue,
		}
		ui.set_attr(node, "aria-pressed", "false");
	}
	ui.on_capture(body, EventKind::KeyDown, held_key);
	app.softkeys.extra = ExtraKeys { row, ctrl, alt, ..ExtraKeys::default() };
}

/// Shows the rows while the phone shell shows and the user types into a
/// terminal's cells (`typing`: `#panel.ph-typing`); hidden, they let go of
/// what they held.
pub fn sync(app: &mut Tern, typing: bool) {
	let shown = DRAWN && typing && phone::on(app) && super::softkeys::key_row(app);
	if shown == app.softkeys.extra.shown {
		return;
	}
	app.softkeys.extra.shown = shown;
	let row = app.softkeys.extra.row;
	app.ui.set_attr(row, "hidden", !shown);
	let panel = app.regions.panel;
	app.ui.toggle_class(panel, "ph-keys", shown);
	if !shown {
		set_held(app, Held::default());
	}
}

/// Text the software keyboard typed into the focused pane: one character
/// while CTRL or ALT is held goes as that chord instead (`true`), letting
/// go of them.
pub fn text(app: &mut Tern, text: &str) -> bool {
	let held = app.softkeys.extra.held;
	if !app.softkeys.extra.shown || held == Held::default() {
		return false;
	}
	let mut chars = text.chars();
	let (Some(c), None) = (chars.next(), chars.next()) else {
		return false;
	};
	set_held(app, Held::default());
	press(app, typed_key(c), held);
	true
}

/// Where the rows stand (automation state).
pub fn state(app: &Tern) -> Value {
	let extra = &app.softkeys.extra;
	json!({ "shown": extra.shown, "ctrl": extra.held.ctrl, "alt": extra.held.alt })
}

/// A key of the rows was tapped.
fn tap(app: &mut Tern, does: Does) {
	let held = app.softkeys.extra.held;
	match does {
		Does::Ctrl => set_held(app, Held { ctrl: !held.ctrl, ..held }),
		Does::Alt => set_held(app, Held { alt: !held.alt, ..held }),
		Does::Press(key) => {
			set_held(app, Held::default());
			press(app, key, held);
		},
		Does::Type(c) if held == Held::default() => {
			Ui::handle_input(app, ui_of, InputEvent::Text(c.to_string()));
		},
		Does::Type(c) => {
			set_held(app, Held::default());
			press(app, typed_key(c), held);
		},
	}
}

/// A key going down in the focused pane's input (capture) while CTRL or ALT
/// is held: a key the software keyboard sends (Return, delete) or a
/// hardware key takes them too, and they let go.
fn held_key(app: &mut Tern, ev: &mut Event) {
	let Held { ctrl, alt } = app.softkeys.extra.held;
	if !app.softkeys.extra.shown || !(ctrl || alt) || !app.ui.has_class(ev.target, "tv-input") {
		return;
	}
	let add = modifiers(app, Held { ctrl, alt });
	ev.mods.ctrl |= add.ctrl;
	ev.mods.alt |= add.alt;
	ev.mods.meta |= add.meta;
	set_held(app, Held::default());
}

/// Presses and releases `key` in the focused pane's input with `held`, as
/// a hardware keyboard would: a character key nothing took without Control
/// (Alt where Option types, as on a Mac standing in for a phone) types its
/// character.
fn press(app: &mut Tern, key: Key, held: Held) {
	let mods = modifiers(app, held);
	let (code, unshifted) = stencil_platform::us_physical(key);
	let physical = Physical { code, unshifted };
	let typed = match key {
		Key::Char(c) => Some(c),
		Key::Space => Some(' '),
		_ => None,
	};
	let key = stencil_window::key(key);
	let down = InputEvent::KeyDown { key: key.clone(), mods, repeat: false, physical };
	let taken = Ui::handle_input(app, ui_of, down);
	if !taken
		&& !held.ctrl
		&& let Some(c) = typed
	{
		Ui::handle_input(app, ui_of, InputEvent::Text(c.to_string()));
	}
	Ui::handle_input(app, ui_of, InputEvent::KeyUp { key, mods, physical });
}

/// The key that types `c` (Space for a space).
const fn typed_key(c: char) -> Key {
	if c == ' ' { Key::Space } else { Key::Char(c) }
}

/// `held` as this host's keyboard reports the keys (a PC's Ctrl is `meta`).
fn modifiers(app: &Tern, held: Held) -> Modifiers {
	let physical = Modifiers { ctrl: held.ctrl, alt: held.alt, ..Modifiers::default() };
	app.session.settings.keyboard().physical(physical)
}

/// Holds `held`, CTRL and ALT showing it.
fn set_held(app: &mut Tern, held: Held) {
	let extra = &mut app.softkeys.extra;
	if extra.held == held {
		return;
	}
	extra.held = held;
	let (ctrl, alt) = (extra.ctrl, extra.alt);
	let pressed = |on: bool| if on { "true" } else { "false" };
	app.ui.set_attr(ctrl, "aria-pressed", pressed(held.ctrl));
	app.ui.set_attr(alt, "aria-pressed", pressed(held.alt));
}

/// The app's document, for [`Ui::handle_input`].
const fn ui_of(app: &mut Tern) -> &mut Ui<Tern> {
	&mut app.ui
}
