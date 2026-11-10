//! The key row: one row of eight keys a phone keyboard lacks, riding it.
//!
//! It's drawn at the phone shell's foot, just over the software keyboard,
//! while a pane's input has the keys ([`super::softkeys::key_row`]) on
//! every phone platform that shrinks the window above its keyboard
//! ([`DRAWN`]: the iOS app, Android, or a window a scenario's `phone` made
//! the phone client). Eight caps, each 47pt wide in a 48pt bar, labelled in
//! lowercase mono like the grid:
//!
//! - At a prompt: `esc tab ctrl alt ↑ ↓ | ~`. In a full-screen program (the
//!   alternate screen) the last four become the arrows, `← ↓ ↑ →`; the caps
//!   cross-fade as the program enters or leaves it ([`sync`]). Home, End and
//!   the page keys left the row; the Terminal Actions sheet presses them
//!   ([`press_key`]).
//! - In a chat's composer only `esc tab ⏎` show ([`Look::chat`]): Tab for a `/`
//!   or `@` completion, and a newline that doesn't send (Shift+Return,
//!   [`newline`]).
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
	Component, Event, EventKind, InputEvent, Modifiers, NodeId, Physical, TimerId, Ui, ui,
};

use super::{
	Tern, phone,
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

/// The row in a full-screen program (the alternate screen): the arrows.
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
	/// A chat's composer has the keys: only esc, tab and the newline cap
	/// show.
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

/// The row, what it shows and what it holds (a field of
/// [`super::softkeys::SoftKeys`]).
#[derive(Debug, Default)]
pub struct ExtraKeys {
	/// `#tn-ph-keys`.
	row:     NodeId,
	/// Its caps, left to right.
	caps:    [NodeId; 8],
	/// The newline cap, shown in a chat's row ([`Look::chat`]).
	newline: NodeId,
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
	for (i, cap) in caps.iter_mut().enumerate() {
		*cap = mount_cap(ui, r.row, i);
	}
	let line = ui!(ui, r.row =>
		<button class="ek-k ek-nl tp-press" aria-label="New line" hidden
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.prevent()}
			on:click={|app: &mut Tern, _: &mut Event| newline(app)}>
			<span class="ek-l"><span class="ek-f ek-b">"⏎"</span></span>
		</button>
	)
	.root;
	ui.on_capture(body, EventKind::KeyDown, held_key);
	app.softkeys.extra =
		ExtraKeys { row: r.row, caps, newline: line, pop: r.pop, hl: r.hl, ..ExtraKeys::default() };
	paint(app);
}

/// Mounts cap `i` into `row`: its faces in both layers, its chord, its
/// corner glyph, and its press and hold.
fn mount_cap(ui: &mut Ui<Tern>, row: NodeId, i: usize) -> NodeId {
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
		return cap;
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
	if let Some(chord) = CHORDS[i] {
		ui!(ui, cap =>
			<span class="ek-c">
				<span class="ek-cc">{chord_label(chord)}</span>
				<span class="ek-cn">{chord.name}</span>
			</span>
		);
	}
	cap
}

/// `^C` for Control-C.
fn chord_label(chord: Chord) -> String {
	format!("^{}", chord.letter.to_ascii_uppercase())
}

/// Shows the row while the phone shell shows and the user types.
///
/// Typing is into a pane's input (`typing`: `#panel.ph-typing`), in the
/// layer the focused pane's program asks for, or a chat's; hidden or in a
/// chat, it lets go of what it held. Runs after each press and render.
pub fn sync(app: &mut Tern, typing: bool) {
	if !DRAWN {
		return;
	}
	let shown = typing && phone::on(app) && super::softkeys::key_row(app);
	if shown != app.softkeys.extra.shown {
		app.softkeys.extra.shown = shown;
		let row = app.softkeys.extra.row;
		app.ui.set_attr(row, "hidden", !shown);
		let panel = app.regions.panel;
		app.ui.toggle_class(panel, "ph-keys", shown);
		if !shown {
			cancel_hold(app);
			let look = &mut app.softkeys.extra.look;
			look.held = Held::default();
			look.locked = false;
		}
	}
	if shown {
		let chat = super::softkeys::chat_row(app);
		let full = full_screen(app);
		let look = &mut app.softkeys.extra.look;
		look.chat = chat;
		if chat {
			look.held = Held::default();
			look.locked = false;
		}
		look.full = full;
	}
	paint(app);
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
	let held = app.softkeys.extra.look.held;
	if !app.softkeys.extra.shown || held == Held::default() {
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
	let extra = &app.softkeys.extra;
	let look = extra.look;
	let pop = match extra.hold {
		Hold::Open { chars, at, .. } => json!({
			"keys": chars.iter().collect::<String>(),
			"at": at,
		}),
		Hold::Idle | Hold::Pending { .. } | Hold::Spent => Value::Null,
	};
	let layer = match (look.chat, look.full) {
		(true, _) => "chat",
		(false, true) => "full",
		(false, false) => "prompt",
	};
	json!({
		"shown": extra.shown,
		"layer": layer,
		"ctrl": look.held.ctrl,
		"locked": look.locked,
		"alt": look.held.alt,
		"alternates": pop,
	})
}

/// What cap `i` does when tapped now: ctrl's layer turns the others into
/// chords.
const fn does(look: Look, i: usize) -> Does {
	match CHORDS[i] {
		Some(chord) if look.held.ctrl => Does::Press(Key::Char(chord.letter)),
		_ => layer(look)[i].does,
	}
}

/// The layer the row shows.
const fn layer(look: Look) -> &'static [Face; 8] {
	if look.full { &FULL } else { &PROMPT }
}

/// Cap `i` was tapped (`clicks`: its click count, 2 for a double tap).
fn tap(app: &mut Tern, i: usize, clicks: u32) {
	let look = app.softkeys.extra.look;
	match does(look, i) {
		Does::Ctrl => ctrl(app, clicks),
		Does::Alt => {
			app.softkeys.extra.look.held.alt = !look.held.alt;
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
	let look = &mut app.softkeys.extra.look;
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
	let held = app.softkeys.extra.look.held;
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
	let look = &mut app.softkeys.extra.look;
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
	let look = app.softkeys.extra.look;
	if look.held.ctrl || layer(look)[i].alts == Alts::None {
		return;
	}
	let timer = app
		.ui
		.after(HOLD_MS, move |app: &mut Tern| held_long(app, i));
	app.softkeys.extra.hold = Hold::Pending { cap: i, timer };
}

/// The finger rested [`HOLD_MS`] on cap `i`: `↑` opens History, `|` and `~`
/// bud their popover with the cap's own character highlighted. Either way
/// the lift clicks nothing.
fn held_long(app: &mut Tern, i: usize) {
	if !matches!(app.softkeys.extra.hold, Hold::Pending { cap, .. } if cap == i) {
		return;
	}
	app.ui.deny_click();
	match layer(app.softkeys.extra.look)[i].alts {
		Alts::None => app.softkeys.extra.hold = Hold::Idle,
		Alts::History => {
			app.softkeys.extra.hold = Hold::Spent;
			touch::haptic(app, Haptic::Light);
			history(app);
		},
		Alts::Chars(chars) => open(app, i, chars),
	}
}

/// Buds the popover of `chars` from cap `i`.
fn open(app: &mut Tern, i: usize, chars: &'static [char]) {
	let extra = &app.softkeys.extra;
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
	app.softkeys.extra.hold = Hold::Open { cap: i, chars, at: None };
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
	let Hold::Open { cap, chars, .. } = app.softkeys.extra.hold else {
		return;
	};
	let (pop, cap) = (app.softkeys.extra.pop, app.softkeys.extra.caps[cap]);
	let rect = app.ui.rect(pop);
	let cap_rect = app.ui.rect(cap);
	let at = item_at(x, y, rect, cap_rect.y + cap_rect.h, chars.len());
	highlight(app, at);
}

/// Highlights alternate `at` (none: the finger is off the popover), with a
/// selection tick on reaching a new one.
fn highlight(app: &mut Tern, at: Option<usize>) {
	let Hold::Open { at: was, .. } = &mut app.softkeys.extra.hold else {
		return;
	};
	if *was == at {
		return;
	}
	let crossed = was.is_some() && at.is_some();
	*was = at;
	let (pop, hl) = (app.softkeys.extra.pop, app.softkeys.extra.hl);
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
	let hold = std::mem::take(&mut app.softkeys.extra.hold);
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
	match std::mem::take(&mut app.softkeys.extra.hold) {
		Hold::Pending { timer, .. } => app.ui.cancel_timer(timer),
		Hold::Open { .. } => close(app),
		Hold::Idle | Hold::Spent => {},
	}
}

/// Hides the popover.
fn close(app: &mut Tern) {
	let pop = app.softkeys.extra.pop;
	app.ui.set_attr(pop, "hidden", true);
	app.ui.remove_class(pop, "ek-off");
}

/// Draws the row as [`ExtraKeys::look`] says: the layer, ctrl's chords, what
/// ctrl and alt hold, the lock, and the caps' accessible names.
fn paint(app: &mut Tern) {
	let extra = &app.softkeys.extra;
	let look = extra.look;
	if extra.painted == Some(look) {
		return;
	}
	let (row, caps, newline) = (extra.row, extra.caps, extra.newline);
	app.softkeys.extra.painted = Some(look);
	let ui = &mut app.ui;
	ui.toggle_class(row, "ek-full", look.full);
	ui.toggle_class(row, "ek-chat", look.chat);
	ui.set_attr(newline, "hidden", !look.chat);
	for &cap in &caps[CTRL..] {
		ui.set_attr(cap, "hidden", look.chat);
	}
	ui.toggle_class(row, "ek-chords", look.held.ctrl);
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
	match CHORDS[i] {
		Some(chord) if look.held.ctrl => {
			format!("Control-{}, {}", chord.letter.to_ascii_uppercase(), chord.name)
		},
		_ if i == CTRL && look.locked => String::from("Control, locked"),
		_ => layer(look)[i].name.to_owned(),
	}
}

/// A key going down in the focused pane's input (capture) while ctrl or alt
/// is held: a key the software keyboard sends (Return, delete) or a
/// hardware key takes them too, and they let go (a locked ctrl stays).
fn held_key(app: &mut Tern, ev: &mut Event) {
	let held = app.softkeys.extra.look.held;
	if !app.softkeys.extra.shown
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
/// a hardware keyboard would: a character key nothing took without Control
/// (Alt where Option types, as on a Mac standing in for a phone) types its
/// character.
fn press(app: &mut Tern, key: Key, held: Held) {
	let typed = match key {
		Key::Char(c) if !held.ctrl => Some(c),
		Key::Space if !held.ctrl => Some(' '),
		_ => None,
	};
	keystroke(app, key, modifiers(app, held), typed);
}

/// The newline cap was tapped: Shift+Return in the focused chat's composer,
/// which starts a new line where Return sends.
fn newline(app: &mut Tern) {
	let shift = Modifiers { shift: true, ..Modifiers::default() };
	keystroke(app, Key::Enter, shift, None);
}

/// Presses and releases `key` with `mods` in the focused pane's input:
/// `typed`, the character it types, goes as text when nothing took the key.
fn keystroke(app: &mut Tern, key: Key, mods: Modifiers, typed: Option<char>) {
	let (code, unshifted) = key.us_physical();
	let physical = Physical { code, unshifted };
	let key = key.lowercase();
	let down = InputEvent::KeyDown { key, mods, repeat: false, physical };
	let taken = Ui::handle_input(app, down);
	if !taken && let Some(c) = typed {
		Ui::handle_input(app, InputEvent::Text(c.to_string()));
	}
	Ui::handle_input(app, InputEvent::KeyUp { key, mods, physical });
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

	/// The newline cap presses Return with Shift (a chat composer's newline,
	/// where Return sends), and only esc, tab and it show in a chat's row.
	#[test]
	fn the_newline_key_sends_shift_return() {
		use std::{cell::Cell, path::PathBuf, rc::Rc};

		use crate::{session::Session, settings::Settings};

		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		let body = app.ui.body();
		let ui = &mut app.ui;
		let field = ui!(ui, body => <textarea/>).root;
		let seen = Rc::new(Cell::new(None));
		let pressed = Rc::clone(&seen);
		app.ui
			.on(field, EventKind::KeyDown, move |_: &mut Tern, ev: &mut Event| {
				pressed.set(ev.key.map(|key| (key, ev.mods.shift)));
			});
		app.render();
		app.ui.focus(field);
		newline(&mut app);
		assert_eq!(seen.get(), Some((Key::Enter, true)));

		let chat = Look { chat: true, ..Look::default() };
		assert_eq!(label(chat, 1), "Tab");
		assert_eq!(does(chat, 1), Does::Press(Key::Tab));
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
