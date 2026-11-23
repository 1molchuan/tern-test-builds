//! The key row: one row of eight keys a phone keyboard lacks, riding it.
//!
//! It's drawn at the window's foot, just over the software keyboard, while
//! a pane's input has the keys ([`super::softkeys::key_row`]) on every
//! touch client that shrinks the window above its keyboard ([`DRAWN`]: the
//! iOS app, Android, or a window a scenario's `phone` made the phone
//! client): in the phone shell's card, and in the window's own body where
//! the shell is off (a phone on its side, a tablet), as the keyboard covers
//! the foot there too ([`place_row`]). Eight caps, each 47pt wide in a 48pt
//! bar, labelled in lowercase mono like the grid:
//!
//! - At a prompt: `esc tab ctrl alt ↑ ↓ | ~`. In a full-screen program (the
//!   alternate screen) the last four become the arrows, `← ↓ ↑ →`; the caps
//!   cross-fade as the program enters or leaves it ([`sync`]). Home, End and
//!   the page keys left the row; the Terminal Actions sheet presses them
//!   ([`press_key`]).
//! - A dim corner glyph marks a cap with alternates. Held .4s, `|` and `~` bud
//!   a popover of them (`| \ & > <`, `` ~ / - ` $ ``) whose highlight follows
//!   the finger, a selection tick per item crossed: lifting on an item types
//!   it, lifting off it types nothing. Held, `↑` opens History ([`history`]).
//! - ctrl latches for the next key: the other seven caps cross-fade outward
//!   from it to the chords they make, named (`^C stop`, `^D eof`, `^R search`,
//!   `^L clear`, `^Z suspend`, `^A start`, `^E end`). Tapping one sends it; a
//!   letter the keyboard types goes with Control too ([`text`]), as does a key
//!   it sends ([`held_key`]). Either lets go of ctrl. A double tap locks it (a
//!   lock glyph) until it's tapped again. alt latches for the next key the same
//!   way, without a layer of its own.
//! - In a chat (omp's composer has the keys) the row is `esc tab ctrl alt ← ↓ ↑
//!   →`: the arrows move in the composer or reach omp as a hardware keyboard's
//!   do, and History and the shell's characters stay with the terminal. ctrl's
//!   layer there names what omp does with each chord (`^C clear`, `^D exit`,
//!   `^R search`, `^A start`, `^E end`); the shell's `^L clear` and `^Z
//!   suspend` leave, so `←` and `↓` keep their faces and go with Control
//!   ([`CHAT_CHORDS`]).
//!
//! - Keys of your own (Settings › Keyboard › Your keys, `extra_keys`), each a
//!   chord or a sequence spelled as `keybinds` spell keys, ride a second row
//!   over the eight, a cap each, named by their keycaps (`⌃B %`, on PCs `Ctrl+B
//!   %`): a tap presses the chords in turn ([`press_mine`]). The strip scrolls
//!   sideways when they outgrow it.
//!
//! Caps tint the frame a finger lands and fade over .2s, with no dip, like
//! the keyboard's own keys, and play no haptic: they type. ctrl ticks as it
//! latches and lets go, and thuds lightly as it locks.
//!
//! The keys go to the focused pane as a hardware keyboard's would, through
//! the same encoding (kitty's protocol, application cursor keys) and
//! shortcuts. The pane stops above the row (`#panel.ph-keys`,
//! `styles/extrakeys.css`). A press on it keeps typing engaged and the
//! pane's input focused, so the keyboard stays up (`softkeys::types`).

use serde_json::{Value, json};
use stencil_platform::Key;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InputEvent, Modifiers, NodeId, Physical, Shortcut, TimerId, Ui, ui,
};

use super::{
	Tern, keymap, phone,
	touch::{self, Haptic},
};

/// Whether this build draws the row: the iOS app and Android shrink the
/// window above the software keyboard, so the row at its foot rides the
/// keyboard; a phone's browser lays its keyboard over the page instead,
/// which would hide a row at the window's foot.
const DRAWN: bool = !cfg!(target_arch = "wasm32");

/// How long a finger rests on a cap with alternates before they show (ms).
const HOLD_MS: f64 = 400.0;
/// An alternate's width in the popover (px): `.ek-i` in `extrakeys.css`.
const ITEM: f32 = 44.0;
/// The popover's padding around its alternates (px): `.ek-pop`.
const PAD: f32 = 4.0;
/// How far the finger may stray past the popover (or below the cap it
/// budded from) and still pick an alternate (px).
const SLACK: f32 = 24.0;
/// The ctrl cap's place in the row.
const CTRL: usize = 2;

/// What a cap does when tapped.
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

/// What holding a cap offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Alts {
	/// Nothing: holding it is a tap.
	None,
	/// A popover of the characters (the cap's own first).
	Chars(&'static [char]),
	/// History ([`history`]).
	History,
}

/// A cap in one of the row's layers: what it shows, its accessible name,
/// what a tap does and what holding it offers.
#[derive(Clone, Copy, Debug)]
struct Face {
	/// What it shows.
	label: &'static str,
	/// Its accessible name.
	name:  &'static str,
	/// What a tap does.
	does:  Does,
	/// What holding it offers.
	alts:  Alts,
}

impl Face {
	/// A cap pressing `key`.
	const fn press(label: &'static str, name: &'static str, key: Key) -> Self {
		Self { label, name, does: Does::Press(key), alts: Alts::None }
	}
}

/// esc, tab, ctrl and alt: the first four caps of either layer.
const ESC: Face = Face::press("esc", "Escape", Key::Escape);
/// Tab.
const TAB: Face = Face::press("tab", "Tab", Key::Tab);
/// Control.
const CTRL_FACE: Face =
	Face { label: "ctrl", name: "Control", does: Does::Ctrl, alts: Alts::None };
/// Alt.
const ALT: Face = Face { label: "alt", name: "Alt", does: Does::Alt, alts: Alts::None };
/// Down, in both layers' fifth or sixth place.
const DOWN: Face = Face::press("↓", "Down", Key::Down);

/// The row at a prompt: history and the pipe and home keys.
const PROMPT: [Face; 8] = [
	ESC,
	TAB,
	CTRL_FACE,
	ALT,
	Face {
		label: "↑",
		name:  "Up, hold for history",
		does:  Does::Press(Key::Up),
		alts:  Alts::History,
	},
	DOWN,
	Face {
		label: "|",
		name:  "Vertical bar, hold for more",
		does:  Does::Type('|'),
		alts:  Alts::Chars(&['|', '\\', '&', '>', '<']),
	},
	Face {
		label: "~",
		name:  "Tilde, hold for more",
		does:  Does::Type('~'),
		alts:  Alts::Chars(&['~', '/', '-', '`', '$']),
	},
];

/// The row in a full-screen program (the alternate screen) and in a chat:
/// the arrows.
const FULL: [Face; 8] = [
	ESC,
	TAB,
	CTRL_FACE,
	ALT,
	Face::press("←", "Left", Key::Left),
	DOWN,
	Face::press("↑", "Up", Key::Up),
	Face::press("→", "Right", Key::Right),
];

/// A chord the ctrl layer shows on a cap: Control and its letter, named by
/// what it does in a shell.
#[derive(Clone, Copy, Debug)]
struct Chord {
	/// Its letter.
	letter: char,
	/// What it does.
	name:   &'static str,
}

/// The ctrl layer, cap by cap (ctrl itself keeps its place).
const CHORDS: [Option<Chord>; 8] = [
	Some(Chord { letter: 'c', name: "stop" }),
	Some(Chord { letter: 'd', name: "eof" }),
	None,
	Some(Chord { letter: 'r', name: "search" }),
	Some(Chord { letter: 'l', name: "clear" }),
	Some(Chord { letter: 'z', name: "suspend" }),
	Some(Chord { letter: 'a', name: "start" }),
	Some(Chord { letter: 'e', name: "end" }),
];

/// The ctrl layer in a chat, named by what omp does with each chord; the
/// shell's clear and suspend leave, their caps' arrows going with Control.
const CHAT_CHORDS: [Option<Chord>; 8] = [
	Some(Chord { letter: 'c', name: "clear" }),
	Some(Chord { letter: 'd', name: "exit" }),
	None,
	Some(Chord { letter: 'r', name: "search" }),
	None,
	None,
	Some(Chord { letter: 'a', name: "start" }),
	Some(Chord { letter: 'e', name: "end" }),
];

/// The modifiers held for the next key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
	/// Control.
	ctrl: bool,
	/// Alt.
	alt:  bool,
}

/// What the row shows: the layer, and what ctrl and alt hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Look {
	/// The full-screen program's layer ([`FULL`]) rather than the prompt's.
	full:   bool,
	/// A chat's composer has the keys: the arrows ([`FULL`]) and the chat's
	/// chords ([`CHAT_CHORDS`]).
	chat:   bool,
	/// What ctrl and alt hold.
	held:   Held,
	/// Whether ctrl is locked.
	locked: bool,
}

/// A finger holding a cap with alternates.
#[derive(Debug, Default)]
enum Hold {
	/// None.
	#[default]
	Idle,
	/// Down on cap `cap`, [`HOLD_MS`] not up yet.
	Pending {
		/// The cap.
		cap:   usize,
		/// Fires at [`HOLD_MS`].
		timer: TimerId,
	},
	/// Past [`HOLD_MS`]: History opened; the lift does nothing more.
	Spent,
	/// Past [`HOLD_MS`]: the popover of `chars` shows over cap `cap`, item
	/// `at` highlighted (none while the finger is off it).
	Open {
		/// The cap it budded from.
		cap:   usize,
		/// Its characters.
		chars: &'static [char],
		/// The highlighted one.
		at:    Option<usize>,
	},
}

/// A key of the user's own on the row's strip ([`press_mine`]).
#[derive(Debug)]
struct Mine {
	/// Its cap.
	cap:    NodeId,
	/// The chords it presses in turn, as the host reports them.
	chords: Vec<Shortcut>,
}

/// The row, what it shows and what it holds (a field of
/// [`super::softkeys::SoftKeys`]).
#[derive(Debug, Default)]
pub struct ExtraKeys {
	/// `#tn-ph-keys`.
	row:     NodeId,
	/// The phone shell's card, where the row rides while the shell shows.
	card:    NodeId,
	/// Its caps, left to right.
	caps:    [NodeId; 8],
	/// Each cap's chord name (`.ek-cn`), where either ctrl layer gives it one.
	names:   [Option<NodeId>; 8],
	/// The strip of the user's own keys (`.ek-mine`).
	strip:   NodeId,
	/// The user's own keys, left to right.
	mine:    Vec<Mine>,
	/// The setting they were made from (`extra_keys`).
	spelled: Vec<String>,
	/// The alternates' popover (`.ek-pop`).
	pop:     NodeId,
	/// Its highlight (`.ek-hl`).
	hl:      NodeId,
	/// Whether the row shows.
	shown:   bool,
	/// What the row shows now.
	look:    Look,
	/// What the row was last drawn showing.
	painted: Option<Look>,
	/// A finger holding a cap.
	hold:    Hold,
}

/// Mounts the row into the phone shell's window card, hidden, and listens
/// for the keys it modifies.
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
	// A press on the row leaves focus in the pane's input: the keyboard
	// stays up.
	let r = ui!(ui, card =>
		<div ref=row id="tn-ph-keys" role="toolbar" aria-label="Terminal keys" hidden
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.keep_focus()}>
			<div ref=pop class="ek-pop" role="listbox" aria-label="More keys" hidden>
				<span ref=hl class="ek-hl"/>
			</div>
		</div>
	);
	let mut caps = [r.row; 8];
	let mut names = [None; 8];
	for (i, (cap, name)) in caps.iter_mut().zip(&mut names).enumerate() {
		(*cap, *name) = mount_cap(ui, r.row, i);
	}
	let strip = ui!(ui, r.row =>
		<div class="ek-mine" role="group" aria-label="Your keys" hidden/>
	)
	.root;
	ui.on_capture(body, EventKind::KeyDown, held_key);
	app.phone_ui.softkeys.extra = ExtraKeys {
		row: r.row,
		card,
		caps,
		names,
		strip,
		pop: r.pop,
		hl: r.hl,
		..ExtraKeys::default()
	};
	paint(app);
}

/// Mounts cap `i` into `row`: its faces in both layers, its chord, its
/// corner glyph, and its press and hold. Returns the cap and its chord's
/// name, which [`paint`] names for a terminal or a chat.
fn mount_cap(ui: &mut Ui<Tern>, row: NodeId, i: usize) -> (NodeId, Option<NodeId>) {
	let (prompt, full) = (PROMPT[i], FULL[i]);
	let cap = ui!(ui, row =>
		<button class="ek-k tp-press" aria-label={prompt.name}
			on:click={move |app: &mut Tern, ev: &mut Event| tap(app, i, ev.clicks)}/>
	)
	.root;
	ui.on(cap, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| down(app, i, ev));
	ui.on(cap, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		follow(app, ev.x, ev.y);
	});
	ui.on(cap, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| lift(app));
	ui.on(cap, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| cancel_hold(app));
	if i == CTRL {
		ui.add_class(cap, "ek-ctl");
		ui.set_attr(cap, "aria-pressed", "false");
		let r = ui!(ui, cap =>
			<span class="ek-l">
				<span class="ek-f ek-b">{prompt.label}</span>
				<span ref=lock class="ek-lock"/>
			</span>
		);
		Component::<Tern>::mount(Icon::Lock, ui, r.lock);
		return (cap, None);
	}
	if prompt.does == Does::Alt {
		ui.add_class(cap, "ek-alt");
		ui.set_attr(cap, "aria-pressed", "false");
	}
	let faces = ui!(ui, cap => <span class="ek-l"/>).root;
	if prompt.label == full.label {
		ui!(ui, faces => <span class="ek-f ek-b">{prompt.label}</span>);
	} else {
		let face = ui!(ui, faces =>
			<span class="ek-f ek-p">{prompt.label}</span>
		)
		.root;
		match prompt.alts {
			Alts::None => {},
			Alts::Chars(chars) => {
				let mark = chars.get(1).copied().unwrap_or_default().to_string();
				ui!(ui, face => <span class="ek-g" aria-hidden="true">{mark}</span>);
			},
			Alts::History => {
				let mark = ui!(ui, face => <span class="ek-g" aria-hidden="true"/>).root;
				Component::<Tern>::mount(Icon::History, ui, mark);
			},
		}
		ui!(ui, faces => <span class="ek-f ek-a">{full.label}</span>);
	}
	let name = CHORDS[i].map(|chord| {
		ui!(ui, cap =>
			<span class="ek-c">
				<span class="ek-cc">{chord_label(chord)}</span>
				<span ref=name class="ek-cn">{chord.name}</span>
			</span>
		)
		.name
	});
	(cap, name)
}

/// `^C` for Control-C.
fn chord_label(chord: Chord) -> String {
	format!("^{}", chord.letter.to_ascii_uppercase())
}

/// Shows the row while a touch client types into a pane's input.
///
/// Typing is into a pane's input (`typing`: `#panel.ph-typing`, which only
/// a touch client sets), in the layer the focused pane asks for: a chat's
/// (`chat`: its composer has the keys), else its program's; hidden, it lets
/// go of what it held. The user's own keys follow their setting. Runs after
/// each press and render.
pub fn sync(app: &mut Tern, typing: bool, chat: bool) {
	if !DRAWN {
		return;
	}
	sync_mine(app);
	place_row(app);
	let shown = typing && super::softkeys::key_row(app);
	if shown != app.phone_ui.softkeys.extra.shown {
		app.phone_ui.softkeys.extra.shown = shown;
		let row = app.phone_ui.softkeys.extra.row;
		app.ui.set_attr(row, "hidden", !shown);
		let panel = app.regions.panel;
		app.ui.toggle_class(panel, "ph-keys", shown);
		if !shown {
			cancel_hold(app);
			let look = &mut app.phone_ui.softkeys.extra.look;
			look.held = Held::default();
			look.locked = false;
		}
	}
	if shown {
		let full = full_screen(app);
		let look = &mut app.phone_ui.softkeys.extra.look;
		look.full = full;
		look.chat = chat;
	}
	paint(app);
}

/// Puts the row where the window's foot is: in the phone shell's card
/// while the shell shows (it slides with the card), else in `<body>`.
fn place_row(app: &mut Tern) {
	let extra = &app.phone_ui.softkeys.extra;
	let parent = if phone::on(app) {
		extra.card
	} else {
		app.ui.body()
	};
	let row = extra.row;
	if app.ui.parent(row) != Some(parent) {
		app.ui.append(parent, row);
	}
}

/// Makes the strip's caps again when the user's keys changed
/// ([`crate::settings::Settings::extra_keys`]): a cap per key that names
/// keys, labelled by their keycaps; one that names none is left off, with
/// a warning (Settings says why). The strip shows while it has a cap, and
/// `html.ek-two` makes the row a row taller.
fn sync_mine(app: &mut Tern) {
	let settings = &app.session.settings;
	if app.phone_ui.softkeys.extra.spelled == settings.extra_keys {
		return;
	}
	let spelled = settings.extra_keys.clone();
	let keys: Vec<(String, Vec<Shortcut>)> = spelled
		.iter()
		.filter_map(|key| match keymap::extra_key(settings, key) {
			Ok(chords) => Some((key.clone(), chords)),
			Err(err) => {
				tracing::warn!(%err, "extra key left off the key row");
				None
			},
		})
		.collect();
	let extra = &mut app.phone_ui.softkeys.extra;
	let strip = extra.strip;
	let old = std::mem::take(&mut extra.mine);
	extra.spelled = spelled;
	for mine in old {
		app.ui.remove(mine.cap);
	}
	let ui = &mut app.ui;
	let mut mine = Vec::with_capacity(keys.len());
	for (i, (spelled, chords)) in keys.into_iter().enumerate() {
		let label = keymap::label(&keymap::caps(&chords));
		let cap = ui!(ui, strip =>
			<button class="ek-k ek-u tp-press" aria-label={spelled}
				on:click={move |app: &mut Tern, _: &mut Event| press_mine(app, i)}>
				{label}
			</button>
		)
		.root;
		mine.push(Mine { cap, chords });
	}
	ui.set_attr(strip, "hidden", mine.is_empty());
	let html = ui.root();
	ui.toggle_class(html, "ek-two", !mine.is_empty());
	app.phone_ui.softkeys.extra.mine = mine;
}

/// The user's key `i` was tapped: its chords go to the focused pane's
/// input in turn, as a hardware keyboard would press them; what ctrl and
/// alt hold stays for the next key.
fn press_mine(app: &mut Tern, i: usize) {
	let Some(chords) = app
		.phone_ui
		.softkeys
		.extra
		.mine
		.get(i)
		.map(|m| m.chords.clone())
	else {
		return;
	};
	for chord in chords {
		stroke(app, chord.key, chord.mods);
	}
}

/// Whether the focused pane's program shows the alternate screen.
fn full_screen(app: &Tern) -> bool {
	app.session
		.focused()
		.and_then(|p| p.term.as_ref())
		.is_some_and(|t| t.screen().alt_screen())
}

/// Text the software keyboard typed into the focused pane: one character
/// while ctrl or alt is held goes as that chord instead (`true`), letting go
/// of them (a locked ctrl stays).
pub fn text(app: &mut Tern, text: &str) -> bool {
	let held = app.phone_ui.softkeys.extra.look.held;
	if !app.phone_ui.softkeys.extra.shown || held == Held::default() {
		return false;
	}
	let mut chars = text.chars();
	let (Some(c), None) = (chars.next(), chars.next()) else {
		return false;
	};
	let_go(app);
	press(app, typed_key(c), held);
	true
}

/// Presses and releases `key` in the focused pane's input as a cap of the
/// row does.
///
/// It goes with no modifiers and whatever ctrl and alt hold left as it is
/// (the Terminal Actions sheet's Home, End, Page up and Page down).
pub fn press_key(app: &mut Tern, key: Key) {
	press(app, key, Held::default());
}

/// Where the row stands (automation state).
pub fn state(app: &Tern) -> Value {
	let extra = &app.phone_ui.softkeys.extra;
	let look = extra.look;
	let pop = match extra.hold {
		Hold::Open { chars, at, .. } => json!({
			"keys": chars.iter().collect::<String>(),
			"at": at,
		}),
		Hold::Idle | Hold::Pending { .. } | Hold::Spent => Value::Null,
	};
	let mine: Vec<String> = extra
		.mine
		.iter()
		.map(|m| app.ui.text_content(m.cap))
		.collect();
	let layer = if look.chat {
		"chat"
	} else if look.full {
		"full"
	} else {
		"prompt"
	};
	json!({
		"shown": extra.shown,
		"layer": layer,
		"mine": mine,
		"ctrl": look.held.ctrl,
		"locked": look.locked,
		"alt": look.held.alt,
		"alternates": pop,
	})
}

/// What cap `i` does when tapped now: ctrl's layer turns the others into
/// chords.
const fn does(look: Look, i: usize) -> Does {
	match chord(look, i) {
		Some(chord) if look.held.ctrl => Does::Press(Key::Char(chord.letter)),
		_ => layer(look)[i].does,
	}
}

/// The layer the row shows: the arrows in a full-screen program or a chat.
const fn layer(look: Look) -> &'static [Face; 8] {
	if look.full || look.chat {
		&FULL
	} else {
		&PROMPT
	}
}

/// The chord ctrl's layer makes of cap `i`: a chat's or a terminal's.
const fn chord(look: Look, i: usize) -> Option<Chord> {
	if look.chat { CHAT_CHORDS[i] } else { CHORDS[i] }
}

/// Cap `i` was tapped (`clicks`: its click count, 2 for a double tap).
fn tap(app: &mut Tern, i: usize, clicks: u32) {
	let look = app.phone_ui.softkeys.extra.look;
	match does(look, i) {
		Does::Ctrl => ctrl(app, clicks),
		Does::Alt => {
			app.phone_ui.softkeys.extra.look.held.alt = !look.held.alt;
			paint(app);
		},
		Does::Press(key) => {
			let_go(app);
			press(app, key, look.held);
		},
		Does::Type(c) => type_char(app, c),
	}
}

/// ctrl was tapped: it latches, a double tap locks it, and a tap on a held
/// or locked ctrl lets go.
fn ctrl(app: &mut Tern, clicks: u32) {
	let look = &mut app.phone_ui.softkeys.extra.look;
	let feel = match (look.held.ctrl, look.locked) {
		(false, _) => {
			look.held.ctrl = true;
			Haptic::Selection
		},
		(true, false) if clicks >= 2 => {
			look.locked = true;
			Haptic::Light
		},
		(true, _) => {
			look.held.ctrl = false;
			look.locked = false;
			Haptic::Selection
		},
	};
	paint(app);
	touch::haptic(app, feel);
}

/// Types `c`: as itself, or as a chord with what ctrl and alt hold.
fn type_char(app: &mut Tern, c: char) {
	let held = app.phone_ui.softkeys.extra.look.held;
	if held == Held::default() {
		Ui::handle_input(app, InputEvent::Text(c.to_string()));
	} else {
		let_go(app);
		press(app, typed_key(c), held);
	}
}

/// A key went with what ctrl and alt held: alt lets go, and ctrl unless
/// locked.
fn let_go(app: &mut Tern) {
	let look = &mut app.phone_ui.softkeys.extra.look;
	look.held = Held { ctrl: look.held.ctrl && look.locked, alt: false };
	paint(app);
}

/// History, held `↑`: the History sheet, Tern's block log with this
/// folder's commands first ([`super::term_history`]).
fn history(app: &mut Tern) {
	super::term_history::open(app);
}

/// A finger (or the mouse) went down on cap `i`: the row claims the press
/// (no context menu, no pan), and a cap with alternates starts its hold.
fn down(app: &mut Tern, i: usize, ev: &mut Event) {
	ev.prevent();
	cancel_hold(app);
	let look = app.phone_ui.softkeys.extra.look;
	if look.held.ctrl || layer(look)[i].alts == Alts::None {
		return;
	}
	let timer = app
		.ui
		.after(HOLD_MS, move |app: &mut Tern| held_long(app, i));
	app.phone_ui.softkeys.extra.hold = Hold::Pending { cap: i, timer };
}

/// The finger rested [`HOLD_MS`] on cap `i`: `↑` opens History, `|` and `~`
/// bud their popover with the cap's own character highlighted. Either way
/// the lift clicks nothing.
fn held_long(app: &mut Tern, i: usize) {
	if !matches!(app.phone_ui.softkeys.extra.hold, Hold::Pending { cap, .. } if cap == i) {
		return;
	}
	app.ui.deny_click();
	match layer(app.phone_ui.softkeys.extra.look)[i].alts {
		Alts::None => app.phone_ui.softkeys.extra.hold = Hold::Idle,
		Alts::History => {
			app.phone_ui.softkeys.extra.hold = Hold::Spent;
			touch::haptic(app, Haptic::Light);
			history(app);
		},
		Alts::Chars(chars) => open(app, i, chars),
	}
}

/// Buds the popover of `chars` from cap `i`.
fn open(app: &mut Tern, i: usize, chars: &'static [char]) {
	let extra = &app.phone_ui.softkeys.extra;
	let (row, cap, pop, hl) = (extra.row, extra.caps[i], extra.pop, extra.hl);
	let row_rect = app.ui.rect(row);
	let cap_rect = app.ui.rect(cap);
	let width = popover_width(chars.len());
	let center = cap_rect.x + cap_rect.w / 2.0 - row_rect.x;
	let left = place(center, width, row_rect.w);
	for item in app.ui.children(pop).to_vec() {
		if item != hl {
			app.ui.remove(item);
		}
	}
	let ui = &mut app.ui;
	for &c in chars {
		ui!(ui, pop => <span class="ek-i" role="option">{c.to_string()}</span>);
	}
	ui.set_style(pop, format!("left:{left}px;--ek-o:{}px", center - left));
	ui.set_attr(pop, "hidden", false);
	app.phone_ui.softkeys.extra.hold = Hold::Open { cap: i, chars, at: None };
	highlight(app, Some(0));
}

/// The popover's width for `n` alternates.
fn popover_width(n: usize) -> f32 {
	ITEM * n as f32 + 2.0 * PAD
}

/// The popover's left edge in the row: centred over the cap (`center`) and
/// kept 4px inside the row (`row` wide).
fn place(center: f32, width: f32, row: f32) -> f32 {
	(center - width / 2.0).clamp(4.0, (row - width - 4.0).max(4.0))
}

/// The alternate under the finger at (`x`, `y`), the popover `n` items wide
/// standing at `pop` over a cap whose foot is at `foot`: none off it.
fn item_at(x: f32, y: f32, pop: stencil_ui::gfx::Rect, foot: f32, n: usize) -> Option<usize> {
	let inside =
		x >= pop.x - SLACK && x <= pop.x + pop.w + SLACK && y >= pop.y - SLACK && y <= foot + SLACK;
	if !inside || n == 0 {
		return None;
	}
	let at = ((x - pop.x - PAD) / ITEM).floor().max(0.0) as usize;
	Some(at.min(n - 1))
}

/// The finger moved while holding a cap: past [`HOLD_MS`], the popover's
/// highlight follows it.
fn follow(app: &mut Tern, x: f32, y: f32) {
	let Hold::Open { cap, chars, .. } = app.phone_ui.softkeys.extra.hold else {
		return;
	};
	let (pop, cap) = (app.phone_ui.softkeys.extra.pop, app.phone_ui.softkeys.extra.caps[cap]);
	let rect = app.ui.rect(pop);
	let cap_rect = app.ui.rect(cap);
	let at = item_at(x, y, rect, cap_rect.y + cap_rect.h, chars.len());
	highlight(app, at);
}

/// Highlights alternate `at` (none: the finger is off the popover), with a
/// selection tick on reaching a new one.
fn highlight(app: &mut Tern, at: Option<usize>) {
	let Hold::Open { at: was, .. } = &mut app.phone_ui.softkeys.extra.hold else {
		return;
	};
	if *was == at {
		return;
	}
	let crossed = was.is_some() && at.is_some();
	*was = at;
	let (pop, hl) = (app.phone_ui.softkeys.extra.pop, app.phone_ui.softkeys.extra.hl);
	app.ui.toggle_class(pop, "ek-off", at.is_none());
	if let Some(i) = at {
		app.ui
			.set_style(hl, format!("transform:translateX({}px)", ITEM * i as f32));
		#[expect(
			clippy::needless_collect,
			reason = "the children borrow app.ui, which set_attr needs mutably"
		)]
		let items: Vec<NodeId> = app
			.ui
			.children(pop)
			.iter()
			.copied()
			.filter(|&n| n != hl)
			.collect();
		for (j, item) in items.into_iter().enumerate() {
			app.ui
				.set_attr(item, "aria-selected", if j == i { "true" } else { "false" });
		}
	}
	if crossed {
		touch::haptic(app, Haptic::Selection);
	}
}

/// The finger lifted off a held cap: on an alternate it types it; off the
/// popover it types nothing; before [`HOLD_MS`] it's a tap (the click).
fn lift(app: &mut Tern) {
	let hold = std::mem::take(&mut app.phone_ui.softkeys.extra.hold);
	match hold {
		Hold::Pending { timer, .. } => app.ui.cancel_timer(timer),
		Hold::Open { chars, at, .. } => {
			close(app);
			if let Some(&c) = at.and_then(|i| chars.get(i)) {
				type_char(app, c);
			}
		},
		Hold::Idle | Hold::Spent => {},
	}
}

/// Drops a hold under way: its timer, its popover.
fn cancel_hold(app: &mut Tern) {
	match std::mem::take(&mut app.phone_ui.softkeys.extra.hold) {
		Hold::Pending { timer, .. } => app.ui.cancel_timer(timer),
		Hold::Open { .. } => close(app),
		Hold::Idle | Hold::Spent => {},
	}
}

/// Hides the popover.
fn close(app: &mut Tern) {
	let pop = app.phone_ui.softkeys.extra.pop;
	app.ui.set_attr(pop, "hidden", true);
	app.ui.remove_class(pop, "ek-off");
}

/// Draws the row as [`ExtraKeys::look`] says: the layer, ctrl's chords (a
/// chat's or a terminal's), what ctrl and alt hold, the lock, and the caps'
/// accessible names.
fn paint(app: &mut Tern) {
	let extra = &app.phone_ui.softkeys.extra;
	let look = extra.look;
	if extra.painted == Some(look) {
		return;
	}
	let chat_changed = extra.painted.is_none_or(|was| was.chat != look.chat);
	let (row, caps, names) = (extra.row, extra.caps, extra.names);
	app.phone_ui.softkeys.extra.painted = Some(look);
	let ui = &mut app.ui;
	ui.toggle_class(row, "ek-full", look.full || look.chat);
	ui.toggle_class(row, "ek-chords", look.held.ctrl);
	if chat_changed {
		let aria = if look.chat {
			"Chat keys"
		} else {
			"Terminal keys"
		};
		ui.set_attr(row, "aria-label", aria);
		// A cap with no chord in this layer (`.ek-nc`) keeps its face.
		for (i, (&cap, name)) in caps.iter().zip(names).enumerate() {
			let Some(name) = name else {
				continue;
			};
			let chord = chord(look, i);
			ui.toggle_class(cap, "ek-nc", chord.is_none());
			if let Some(chord) = chord {
				ui.set_text(name, chord.name);
			}
		}
	}
	let pressed = |on: bool| if on { "true" } else { "false" };
	ui.set_attr(caps[CTRL], "aria-pressed", pressed(look.held.ctrl));
	ui.toggle_class(caps[CTRL], "ek-locked", look.locked);
	for (i, &cap) in caps.iter().enumerate() {
		let face = layer(look)[i];
		if face.does == Does::Alt {
			ui.set_attr(cap, "aria-pressed", pressed(look.held.alt));
		}
		ui.set_attr(cap, "aria-label", label(look, i));
	}
}

/// Cap `i`'s accessible name in `look`.
fn label(look: Look, i: usize) -> String {
	match chord(look, i) {
		Some(chord) if look.held.ctrl => {
			format!("Control-{}, {}", chord.letter.to_ascii_uppercase(), chord.name)
		},
		_ if i == CTRL && look.locked => String::from("Control, locked"),
		_ => layer(look)[i].name.to_owned(),
	}
}

/// A key going down in the focused pane's input (capture; a chat's composer
/// has it too) while ctrl or alt is held: a key the software keyboard sends
/// (Return, delete) or a hardware key takes them too, and they let go (a
/// locked ctrl stays).
fn held_key(app: &mut Tern, ev: &mut Event) {
	let held = app.phone_ui.softkeys.extra.look.held;
	if !app.phone_ui.softkeys.extra.shown
		|| held == Held::default()
		|| !app.ui.has_class(ev.target, "tv-input")
	{
		return;
	}
	let add = modifiers(app, held);
	ev.mods.secondary |= add.secondary;
	ev.mods.alt |= add.alt;
	ev.mods.primary |= add.primary;
	let_go(app);
}

/// Presses and releases `key` in the focused pane's input with `held`, as
/// a hardware keyboard would ([`stroke`]).
fn press(app: &mut Tern, key: Key, held: Held) {
	let mods = modifiers(app, held);
	stroke(app, key, mods);
}

/// Presses and releases `key` with `mods` (as this host reports them) in
/// the focused pane's input, as a hardware keyboard would: a character key
/// nothing took without Control or ⌘ (Alt where Option types, as on a Mac
/// standing in for a phone) types its character ([`typed`]).
fn stroke(app: &mut Tern, key: Key, mods: Modifiers) {
	let (code, unshifted) = key.us_physical();
	let physical = Physical { code, unshifted };
	let typed = typed(&key, mods);
	let key = key.lowercase();
	let down = InputEvent::KeyDown { key, mods, repeat: false, physical };
	let taken = Ui::handle_input(app, down);
	if !taken && let Some(c) = typed {
		Ui::handle_input(app, InputEvent::Text(c.to_string()));
	}
	Ui::handle_input(app, InputEvent::KeyUp { key, mods, physical });
}

/// The character `key` types with `mods` when no shortcut takes it: none
/// under Control or ⌘, a letter in capitals under Shift.
fn typed(key: &Key, mods: Modifiers) -> Option<char> {
	if mods.primary || mods.secondary {
		return None;
	}
	match *key {
		Key::Char(c) if mods.shift => Some(c.to_uppercase().next().unwrap_or(c)),
		Key::Char(c) => Some(c),
		Key::Space => Some(' '),
		_ => None,
	}
}

/// The key that types `c` (Space for a space).
const fn typed_key(c: char) -> Key {
	if c == ' ' { Key::Space } else { Key::Char(c) }
}

/// `held` as this host's keyboard reports the keys (a PC's Ctrl is `primary`).
fn modifiers(app: &Tern, held: Held) -> Modifiers {
	let keys = stencil_ui::Held { ctrl: held.ctrl, alt: held.alt, ..Default::default() };
	keys.modifiers(app.session.settings.keyboard().keymap())
}

#[cfg(test)]
mod tests {
	use stencil_ui::gfx::Rect;

	use super::*;

	/// Every cap's ctrl chord is Control and its letter, and ctrl keeps its
	/// place; off the ctrl layer the caps do what their layer says.
	#[test]
	fn ctrl_turns_the_other_caps_into_their_chords() {
		let latched = Look { held: Held { ctrl: true, alt: false }, ..Look::default() };
		let chords: String = (0..8)
			.filter_map(|i| match does(latched, i) {
				Does::Press(Key::Char(c)) => Some(c),
				_ => None,
			})
			.collect();
		assert_eq!(chords, "cdrlzae");
		assert_eq!(does(latched, CTRL), Does::Ctrl);
		assert_eq!(label(latched, 0), "Control-C, stop");
		assert_eq!(does(Look::default(), 0), Does::Press(Key::Escape));
		assert_eq!(does(Look::default(), 6), Does::Type('|'));
	}

	/// A full-screen program gets the four arrows where a prompt has history
	/// and the pipe keys; the first four caps stay.
	#[test]
	fn a_full_screen_program_gets_the_arrows() {
		let full = Look { full: true, ..Look::default() };
		let keys: Vec<Does> = (4..8).map(|i| does(full, i)).collect();
		assert_eq!(
			keys,
			[Key::Left, Key::Down, Key::Up, Key::Right]
				.map(Does::Press)
				.to_vec()
		);
		let labels = |l: &[Face; 8]| l.iter().map(|f| f.label).collect::<Vec<_>>().join(" ");
		assert_eq!(labels(&PROMPT), "esc tab ctrl alt ↑ ↓ | ~");
		assert_eq!(labels(&FULL), "esc tab ctrl alt ← ↓ ↑ →");
		assert!(FULL.iter().all(|f| f.alts == Alts::None), "arrows have no alternates");
	}

	/// The character a key types where no shortcut takes it: none under
	/// Control or ⌘, a capital under Shift (a user's `shift+a`).
	#[test]
	fn a_chord_types_only_without_control() {
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		let ctrl = Modifiers { secondary: true, ..Modifiers::default() };
		let pc_ctrl = Modifiers { primary: true, ..Modifiers::default() };
		assert_eq!(typed(&Key::Char('%'), Modifiers::default()), Some('%'));
		assert_eq!(typed(&Key::Char('a'), shift), Some('A'));
		assert_eq!(typed(&Key::Space, Modifiers::default()), Some(' '));
		assert_eq!(typed(&Key::Char('b'), ctrl), None);
		assert_eq!(typed(&Key::Char('b'), pc_ctrl), None);
		assert_eq!(typed(&Key::Delete, Modifiers::default()), None);
	}

	/// With the phone shell off (a phone on its side), a touch client still
	/// gets the row at the window's foot while it types into a pane, and
	/// the user's keys ride over it: a cap per key that names keys, which
	/// presses its chords in turn.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn the_row_rides_the_keyboard_without_the_shell_with_the_users_keys() {
		use std::{cell::RefCell, path::PathBuf, rc::Rc};

		use crate::{session::Session, settings::Settings};

		let settings = Settings {
			extra_keys: vec![
				String::from("ctrl+b>%"),
				String::from("hyper+x"),
				String::from("ctrl+alt+delete"),
			],
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(844.0, 390.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		app.render();
		assert!(!phone::on(&app), "too wide for the phone shell");
		let id = app.session.focus_id().expect("a pane");
		let input = app.stage.grid(id).expect("its grid").input();
		app.ui.focus(input);
		super::super::softkeys::resume(&mut app, true);

		let extra = &app.phone_ui.softkeys.extra;
		assert!(extra.shown, "the row rides the keyboard");
		assert_eq!(app.ui.attr(extra.row, "hidden"), None);
		assert_eq!(app.ui.parent(extra.row), Some(app.ui.body()), "at the window's foot");
		let mine = &state(&app)["mine"];
		assert_eq!(mine.as_array().map(Vec::len), Some(2), "the key naming none is left off");
		assert!(app.ui.has_class(app.ui.root(), "ek-two"));

		let seen = Rc::new(RefCell::new(Vec::new()));
		let log = Rc::clone(&seen);
		let body = app.ui.body();
		app.ui
			.on_capture(body, EventKind::KeyDown, move |_: &mut Tern, ev: &mut Event| {
				log.borrow_mut()
					.push((ev.key.clone(), ev.mods.secondary || ev.mods.primary));
			});
		press_mine(&mut app, 0);
		assert_eq!(*seen.borrow(), [(Some(Key::Char('b')), true), (Some(Key::Char('%')), false)]);
	}

	/// With a chat's composer focused on the phone shell the row rides the
	/// keyboard with the arrows, and its caps reach the composer as a
	/// hardware keyboard's keys would: a latched ctrl or alt goes with the
	/// next key the row or the keyboard sends, and ctrl's layer leaves the
	/// shell's clear and suspend to a terminal, their arrows going with
	/// Control.
	#[test]
	#[cfg(not(target_arch = "wasm32"))]
	fn a_chats_composer_gets_the_row_as_hardware_keys() {
		use std::{cell::RefCell, path::PathBuf, rc::Rc};

		use crate::{session::Session, settings::Settings};

		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(390.0, 844.0, 1.0);
		phone::Script::Phone(None)
			.run(&mut app)
			.expect("the phone client");
		app.render();
		assert!(phone::on(&app), "the phone shell");
		let id = app.session.focus_id().expect("a pane");
		let grid = app.stage.grid(id).expect("its grid");
		let (dock, input) = (grid.dock(), grid.input());
		let ui = &mut app.ui;
		ui!(ui, dock =>
			<div class="sf-region sf-dock">
				<div data-composer-part="composer"/>
			</div>
		);
		app.ui.focus(input);
		super::super::softkeys::resume(&mut app, true);

		assert!(app.phone_ui.softkeys.extra.shown, "the row rides the keyboard in a chat");
		assert_eq!(state(&app)["layer"], "chat");
		assert!(app.ui.has_class(app.phone_ui.softkeys.extra.row, "ek-full"), "the arrows show");
		let chat = app.phone_ui.softkeys.extra.look;
		let alts = layer(chat).iter().all(|f| f.alts == Alts::None);
		assert!(alts, "no History, no shell characters");
		let latched = Look { held: Held { ctrl: true, alt: false }, ..chat };
		assert_eq!(label(latched, 0), "Control-C, clear");
		assert_eq!(does(latched, 4), Does::Press(Key::Left), "no ^L clear in a chat");
		assert_eq!(does(latched, 5), Does::Press(Key::Down), "no ^Z suspend in a chat");

		let seen = Rc::new(RefCell::new(Vec::new()));
		let log = Rc::clone(&seen);
		let body = app.ui.body();
		app.ui
			.on_capture(body, EventKind::KeyDown, move |_: &mut Tern, ev: &mut Event| {
				let ctrl = ev.mods.secondary || ev.mods.primary;
				log.borrow_mut().push((ev.key, ctrl, ev.mods.alt));
			});
		tap(&mut app, 4, 1);
		tap(&mut app, CTRL, 1);
		tap(&mut app, 0, 1);
		tap(&mut app, CTRL, 1);
		tap(&mut app, 4, 1);
		tap(&mut app, CTRL, 1);
		assert!(text(&mut app, "e"), "the keyboard's letter goes as ^E");
		tap(&mut app, 3, 1);
		stroke(&mut app, Key::Enter, Modifiers::default());
		tap(&mut app, 0, 1);
		assert_eq!(*seen.borrow(), [
			(Some(Key::Left), false, false),
			(Some(Key::Char('c')), true, false),
			(Some(Key::Left), true, false),
			(Some(Key::Char('e')), true, false),
			(Some(Key::Enter), false, true),
			(Some(Key::Escape), false, false),
		]);
	}

	/// The popover centres over its cap and stays inside the row at its
	/// ends.
	#[test]
	fn the_popover_stays_inside_the_row() {
		let width = popover_width(5);
		assert_eq!(place(200.0, width, 390.0), 200.0 - width / 2.0);
		assert_eq!(place(20.0, width, 390.0), 4.0);
		assert_eq!(place(370.0, width, 390.0), 390.0 - width - 4.0);
	}

	/// The finger picks the alternate it's over, the nearest end past the
	/// popover's sides within reach, and none once it strays off.
	#[test]
	fn the_finger_picks_the_alternate_it_is_over() {
		let pop = Rect { x: 100.0, y: 300.0, w: popover_width(5), h: 56.0 };
		let foot = 404.0;
		let mid = |i: f32| pop.x + PAD + ITEM * i + ITEM / 2.0;
		assert_eq!(item_at(mid(0.0), 330.0, pop, foot, 5), Some(0));
		assert_eq!(item_at(mid(3.0), 390.0, pop, foot, 5), Some(3), "down on the cap still picks");
		assert_eq!(item_at(pop.x - 10.0, 330.0, pop, foot, 5), Some(0));
		assert_eq!(item_at(pop.x + pop.w + 10.0, 330.0, pop, foot, 5), Some(4));
		assert_eq!(item_at(mid(2.0), 200.0, pop, foot, 5), None, "far above");
		assert_eq!(item_at(pop.x + pop.w + 80.0, 330.0, pop, foot, 5), None, "far aside");
		assert_eq!(item_at(mid(2.0), foot + 60.0, pop, foot, 5), None, "far below");
	}
}
