//! A screen block's input: the local pointer, wheel, keys and text, mapped
//! onto the shared display and sent to its host while control is on.
//!
//! Points speak the display's own px: viewport px to the canvas, the canvas
//! to the frame's place in it ([`paint::placement`]), the frame to the
//! display. A press outside the frame (the letterbox) stays here. Keys go
//! by their physical position (macOS key codes, which every host reports,
//! to USB HID) with the modifiers held after them; text an input method
//! commits, or a key without a position types, goes as text. A key goes one
//! way or the other, never both: a key sent is consumed before it can type.
//!
//! The release chord (`release_screen`) runs as Tern's own chords do; once
//! it switched the block to view only, the same chord pressed again within
//! [`AGAIN_MS`], its key lifted in between and no other key pressed, turns
//! control back on and goes to the host ([`key_down`]). On this machine
//! that press comes back to the block as a fresh one, which releases again.

use stencil_screen::{Button, Buttons, Mods, Os, keys::Code, proto::Request};
use stencil_ui::{Event, KeyPress, Modifiers, PointerButton, Ui};
use web_time::Instant;

use super::{ScreenView, Tern, block_of, paint};
use crate::view::{commands::Command, keymap::Action, keys};

/// USB HID usage of the C key (the copy chord's).
pub const HID_C: u16 = 0x06;
/// USB HID usage of the V key (the paste chord's).
pub const HID_V: u16 = 0x19;
/// How soon after the release chord switched a block to view only the same
/// chord, pressed again, goes to the host instead (ms).
const AGAIN_MS: f64 = 500.0;

/// What a block holds down on its host, so it can let go.
#[derive(Debug, Default)]
pub struct Held {
	/// Pointer buttons.
	pub buttons: Buttons,
	/// Keys, in the order they went down.
	pub keys:    Vec<Code>,
	/// Where the pointer was last sent (display px).
	pub at:      Option<[f32; 2]>,
	/// The modifiers last sent.
	pub mods:    Mods,
	/// When input last went to the host (scripts wait for what it draws).
	pub sent:    Option<Instant>,
}

/// The release chord's last press on a block, which switched it to view
/// only.
#[derive(Clone, Copy, Debug)]
pub struct Released {
	/// When (document time, ms).
	pub at:     f64,
	/// A key went up since: a press of the chord now is a second one, not
	/// its key repeating.
	pub lifted: bool,
}

/// The modifiers the UI reports, as the protocol carries them.
const fn mods(m: Modifiers) -> Mods {
	let mut bits = 0;
	if m.shift {
		bits |= Mods::SHIFT.0;
	}
	if m.ctrl {
		bits |= Mods::CONTROL.0;
	}
	if m.alt {
		bits |= Mods::ALT.0;
	}
	if m.meta {
		bits |= Mods::META.0;
	}
	Mods(bits)
}

/// The modifier HID key `code` is, if it is one.
const fn modifier(code: Code) -> Option<Mods> {
	match code.0 {
		0xe0 | 0xe4 => Some(Mods::CONTROL),
		0xe1 | 0xe5 => Some(Mods::SHIFT),
		0xe2 | 0xe6 => Some(Mods::ALT),
		0xe3 | 0xe7 => Some(Mods::META),
		_ => None,
	}
}

/// The protocol's button for a UI one.
const fn button(button: PointerButton) -> Button {
	match button {
		PointerButton::Primary => Button::Left,
		PointerButton::Secondary => Button::Right,
		PointerButton::Auxiliary => Button::Middle,
		PointerButton::Back => Button::Back,
		PointerButton::Forward => Button::Forward,
	}
}

/// Sends `request` on `view`'s session, noting when input last went.
pub(super) fn send(view: &mut ScreenView, request: Request) {
	if let Some(link) = &view.link {
		link.send(request);
		view.held.sent = Some(Instant::now());
	}
}

/// Where a viewport point is over a canvas.
#[derive(Clone, Copy, Debug)]
struct Spot {
	/// Display px, brought to the frame's nearest edge when outside it (a
	/// drag that left it).
	at:     [f32; 2],
	/// Canvas px.
	local:  [f32; 2],
	/// Over the frame (not the letterbox or past the canvas).
	inside: bool,
	/// Display px per canvas px.
	per:    f32,
}

/// Where viewport point (`x`, `y`) is over `view`'s canvas; `None` before
/// a frame.
fn locate(ui: &mut Ui<Tern>, view: &ScreenView, x: f32, y: f32) -> Option<Spot> {
	let r = ui.rect(view.canvas);
	let scene = view.scene.borrow();
	let place = paint::placement([r.w, r.h], scene.frame, scene.actual, ui.scale);
	if place.is_empty() || scene.display[0] == 0 {
		return None;
	}
	let local = [x - r.x, y - r.y];
	let (u, v) = ((local[0] - place.x) / place.w, (local[1] - place.y) / place.h);
	let inside = (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v);
	#[expect(clippy::cast_precision_loss, reason = "display sizes are far below 2^24")]
	let (w, h) = (scene.display[0] as f32, scene.display[1] as f32);
	// The last pixel, not one past it.
	let at = [(u.clamp(0.0, 1.0) * w).min(w - 1.0), (v.clamp(0.0, 1.0) * h).min(h - 1.0)];
	Some(Spot { at, local, inside, per: w / place.w })
}

/// Whether an input method composes in `view`'s input, which then shows
/// what it composes (the text goes to the host once committed).
fn composing(ui: &mut Ui<Tern>, view: &ScreenView) -> bool {
	let on = ui.node(view.input).input.preedit.is_some();
	ui.toggle_class(view.input, "ime", on);
	on
}

/// Shows the host's pointer under the local one at canvas point `local`
/// (`None`: where the host says), hiding the local pointer over the frame.
fn follow(ui: &mut Ui<Tern>, view: &ScreenView, local: Option<[f32; 2]>) {
	let mut scene = view.scene.borrow_mut();
	if scene.local == local {
		return;
	}
	scene.local = local;
	let own = local.is_some() && scene.shape.is_some();
	drop(scene);
	ui.toggle_class(view.canvas, "over", own);
	ui.mark_paint(view.canvas);
}

/// A press on block `id`'s canvas: the block takes the keys
/// ([`super::pressed`]); with control on, a press over the frame goes to
/// the host (captured until every button is up) and stays from the pane's
/// own handlers.
pub fn pointer_down(app: &mut Tern, id: u64, ev: &mut Event) {
	super::pressed(app, id, ev);
	let control = block_of(app, id).control;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	if !view.live(control) {
		return;
	}
	let Some(Spot { at, local, inside: true, .. }) = locate(ui, view, ev.x, ev.y) else {
		return;
	};
	follow(ui, view, Some(local));
	view.held.buttons = Buttons(view.held.buttons.0 | button(ev.button).bit().0);
	view.held.at = Some(at);
	view.held.mods = mods(ev.mods);
	let pointer = Request::Pointer {
		x:       at[0],
		y:       at[1],
		buttons: view.held.buttons,
		mods:    view.held.mods,
	};
	send(view, pointer);
	ui.set_pointer_capture(view.canvas);
	ev.prevent();
	ev.stop();
}

/// The pointer moved over block `id`'s canvas (or anywhere, captured): the
/// host's pointer follows it over the frame.
pub fn pointer_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let control = block_of(app, id).control;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	if !view.live(control) {
		follow(ui, view, None);
		return;
	}
	let dragging = view.held.buttons.0 != 0;
	let spot = locate(ui, view, ev.x, ev.y);
	follow(ui, view, spot.filter(|s| s.inside).map(|s| s.local));
	let Some(at) = spot.filter(|s| s.inside || dragging).map(|s| s.at) else {
		return;
	};
	let held = mods(ev.mods);
	if view.held.at == Some(at) && view.held.mods == held {
		return;
	}
	view.held.at = Some(at);
	view.held.mods = held;
	let pointer = Request::Pointer {
		x:       at[0],
		y:       at[1],
		buttons: view.held.buttons,
		mods:    held,
	};
	send(view, pointer);
	if dragging {
		ev.prevent();
	}
}

/// A release over (or captured by) block `id`'s canvas: the host releases
/// the button too.
pub fn pointer_up(app: &mut Tern, id: u64, ev: &mut Event) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	let bit = button(ev.button).bit().0;
	if view.held.buttons.0 & bit == 0 {
		return;
	}
	view.held.buttons = Buttons(view.held.buttons.0 & !bit);
	let at = locate(ui, view, ev.x, ev.y)
		.map(|s| s.at)
		.or(view.held.at)
		.unwrap_or_default();
	view.held.at = Some(at);
	view.held.mods = mods(ev.mods);
	let pointer = Request::Pointer {
		x:       at[0],
		y:       at[1],
		buttons: view.held.buttons,
		mods:    view.held.mods,
	};
	send(view, pointer);
	if view.held.buttons.0 == 0 {
		ui.release_pointer_capture();
	}
	ev.prevent();
	ev.stop();
}

/// The pointer left block `id`'s canvas: the host's pointer draws where the
/// host says again.
pub fn pointer_left(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.screen_mut(id) {
		follow(ui, view, None);
	}
}

/// The press under way on block `id`'s canvas was taken away (canceled,
/// capture lost): the host releases the buttons it holds.
pub fn lost(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.screen_mut(id) else {
		return;
	};
	if view.held.buttons.0 == 0 {
		return;
	}
	view.held.buttons = Buttons(0);
	let at = view.held.at.unwrap_or_default();
	let pointer = Request::Pointer {
		x:       at[0],
		y:       at[1],
		buttons: Buttons(0),
		mods:    view.held.mods,
	};
	send(view, pointer);
}

/// Block `id` lost the keys (focus moved away): the host lets go of
/// everything it holds.
pub fn blurred(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.screen_mut(id) {
		release(view);
	}
}

/// The wheel over block `id`'s frame scrolls on the host: a trackpad's
/// pixels (as the frame shows them, in display px), a wheel's lines.
pub fn wheel(app: &mut Tern, id: u64, ev: &mut Event) {
	/// The px a notched wheel's line arrives as (macOS and the web; close
	/// enough to Windows' 33⅓).
	const LINE: f32 = 40.0;
	let control = block_of(app, id).control;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	if !view.live(control) {
		return;
	}
	let Some(Spot { at, inside: true, per, .. }) = locate(ui, view, ev.x, ev.y) else {
		return;
	};
	let [dx, dy] = ev.delta;
	let (dx, dy, lines) = if ev.precise {
		(dx * per, dy * per, false)
	} else {
		(dx / LINE, dy / LINE, true)
	};
	send(view, Request::Wheel { x: at[0], y: at[1], dx, dy, lines, mods: mods(ev.mods) });
	ev.prevent();
	ev.stop();
}

/// A key down in block `id`'s input. Tern's own chords bubble on to the
/// window's keys; with control on every other key goes to the host by its
/// position (consumed, so it types nothing here), except while an input
/// method composes and for keys without a position, whose text arrives as
/// [`text`]. The release chord pressed again right after it switched the
/// block to view only goes to the host ([`again`]); any other key ends that
/// chance.
pub fn key_down(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	if again(app, id, &press, ev.time) {
		pass(app, id, ev);
		return;
	}
	if press.key.modifier().is_none()
		&& let Some(view) = app.stage.screen_mut(id)
	{
		view.released = None;
	}
	if keys::kept(app, &press) {
		return;
	}
	let control = block_of(app, id).control;
	if !app.stage.screen(id).is_some_and(|v| v.live(control)) {
		return;
	}
	let Tern { ui, stage, .. } = app;
	if stage.screen(id).is_some_and(|v| composing(ui, v)) {
		ev.stop();
		return;
	}
	// ⌘C and ⌘V (the menu bar's, outside the keymap) copy and paste on the
	// host with its own chords, this clipboard's text going first.
	if let Some(command) = Command::native_pressed(&press) {
		ev.prevent();
		ev.stop();
		command.run(app);
		return;
	}
	let Some(view) = app.stage.screen_mut(id) else {
		return;
	};
	let Some(code) = ev.physical.code.and_then(Code::from_mac) else {
		ev.stop();
		return;
	};
	// A modifier's own flag may come before or after its change: its
	// event carries the state after it.
	let mut held = mods(ev.mods);
	if let Some(bit) = modifier(code) {
		held = held | bit;
	}
	if !view.held.keys.contains(&code) {
		view.held.keys.push(code);
	}
	view.held.mods = held;
	send(view, Request::Key { code, down: true, mods: held });
	ev.prevent();
	ev.stop();
}

/// A key up in block `id`'s input: the host releases it when it went
/// there.
pub fn key_up(app: &mut Tern, id: u64, ev: &mut Event) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	composing(ui, view);
	let Some(code) = ev.physical.code.and_then(Code::from_mac) else {
		return;
	};
	if modifier(code).is_none()
		&& let Some(released) = &mut view.released
	{
		released.lifted = true;
	}
	let Some(at) = view.held.keys.iter().position(|&k| k == code) else {
		return;
	};
	view.held.keys.remove(at);
	let mut held = mods(ev.mods);
	if let Some(bit) = modifier(code) {
		held = Mods(held.0 & !bit.0);
	}
	view.held.mods = held;
	send(view, Request::Key { code, down: false, mods: held });
	ev.prevent();
	ev.stop();
}

/// Text block `id`'s input took (an input method's commit, a key without
/// a position): typed on the host as is with control on, dropped else.
pub fn text(app: &mut Tern, id: u64, ev: &Event) {
	let control = block_of(app, id).control;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.screen_mut(id) else {
		return;
	};
	let typed = ui.input_value(ev.target).to_owned();
	composing(ui, view);
	if typed.is_empty() {
		return;
	}
	ui.set_input_value(ev.target, "");
	if view.live(control) {
		send(view, Request::Text(typed));
	}
}

/// Whether `press` at `at` presses the release chord again: block `id`
/// is still in the view only it switched to under [`AGAIN_MS`] ago, and a
/// key went up since.
fn again(app: &Tern, id: u64, press: &KeyPress, at: f64) -> bool {
	let Some(released) = app.stage.screen(id).and_then(|v| v.released) else {
		return false;
	};
	released.lifted
		&& at - released.at <= AGAIN_MS
		&& !block_of(app, id).control
		&& keys::binds(press, &Action::Run(Command::ReleaseScreen))
}

/// The release chord pressed again on block `id`: control comes back on
/// and the chord, as pressed, goes to the host.
fn pass(app: &mut Tern, id: u64, ev: &mut Event) {
	tracing::debug!(id, "screen release chord passed to the host");
	app.session.set_screen_control(id, true);
	if let Some(view) = app.stage.screen_mut(id) {
		view.released = None;
		if let Some(code) = ev.physical.code.and_then(Code::from_mac) {
			tap(view, code, mods(ev.mods));
		}
	}
	app.render();
	ev.prevent();
	ev.stop();
}

/// Presses and releases `key` with the host's command modifier (⌘ on a
/// Mac, else Ctrl): its copy or paste chord.
pub fn chord(view: &mut ScreenView, key: Code) {
	let mods = if view.os.unwrap_or_default() == Os::Mac {
		Mods::META
	} else {
		Mods::CONTROL
	};
	tap(view, key, mods);
}

/// Presses and releases `key` on the host with `mods` held. The release
/// lets go of the modifiers too, whatever is held here.
fn tap(view: &mut ScreenView, key: Code, mods: Mods) {
	send(view, Request::Key { code: key, down: true, mods });
	send(view, Request::Key { code: key, down: false, mods: Mods::NONE });
	view.held.mods = Mods::NONE;
}

/// Lets go of everything `view` holds on its host.
pub fn release(view: &mut ScreenView) {
	if view.held.buttons.0 == 0 && view.held.keys.is_empty() {
		return;
	}
	view.held.buttons = Buttons(0);
	view.held.keys.clear();
	view.held.mods = Mods::NONE;
	send(view, Request::Release);
}

/// Forgets what `view` held (its session ended, which released it all) and
/// where the local pointer was.
pub fn forget(ui: &mut Ui<Tern>, view: &mut ScreenView) {
	view.held = Held::default();
	follow(ui, view, None);
}
