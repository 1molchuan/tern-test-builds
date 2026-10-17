//! Motion and key events as the crate's: fingers and styluses through the
//! gesture recognizer, the mouse and its wheel as the mouse, keys under the
//! PC keymap with their evdev scan codes as `kVK_*` codes.

use android_activity::{
	AndroidApp,
	input::{
		Axis, Button, ButtonState, KeyAction, KeyEvent, KeyMapChar, Keycode, MetaState, MotionAction,
		MotionEvent, Pointer as Contact, ToolType,
	},
};
use jni::{JavaVM, jni_sig, jni_str, objects::JObject};

use super::{State, gesture::Touch};
use crate::{
	Event, Key, Modifiers, MouseButton, Pointer, PointerKind, ScrollPhase,
	conventions::{self, Binding, Held, Keymap, MultiClick, Press, TextInput},
	input::vk,
	keycodes, menu,
};

/// Android's double-tap timeout and a mouse's slop (points).
const MULTI_CLICK: MultiClick = MultiClick { interval: 0.3, slop: 4.0 };
/// Points a wheel line scrolls (Chrome's).
const LINE: f64 = 40.0;

/// The events of `motion`, each with when it happened.
pub fn motion(state: &State, motion: &MotionEvent<'_>) -> Vec<(Event, f64)> {
	let time = motion.event_time() as f64 / 1e9;
	let index = motion.pointer_index();
	let actor = motion.pointer_at_index(index);
	if actor.tool_type() == ToolType::Mouse {
		return mouse(state, motion, &actor, time);
	}
	if motion.action() == MotionAction::Down {
		state
			.back_touch
			.set(actor.tool_type() == ToolType::Finger && system_back_edge(state, actor.x()));
	}
	if state.back_touch.get() {
		if matches!(motion.action(), MotionAction::Up | MotionAction::Cancel) {
			state.back_touch.set(false);
		}
		return Vec::new();
	}
	let mut fingers = state.fingers.borrow_mut();
	match motion.action() {
		MotionAction::Down | MotionAction::PointerDown => {
			let touch = touch(state, &actor, time, true);
			at(fingers.down(touch), time)
		},
		MotionAction::Move => {
			let samples: Vec<Touch> = motion
				.pointers()
				.map(|contact| touch(state, &contact, time, false))
				.collect();
			fingers.moved(&samples)
		},
		MotionAction::Up | MotionAction::PointerUp => {
			let touch = touch(state, &actor, time, false);
			at(fingers.up(&touch), time)
		},
		MotionAction::Cancel => {
			let mut events = Vec::new();
			for contact in motion.pointers() {
				events.extend(fingers.cancel(key_of(&contact)));
			}
			at(events, time)
		},
		_ => Vec::new(),
	}
}

/// Android owns touches starting inside its Back insets from their first
/// Down, not just after it sends Cancel. Otherwise that Down can dismiss a
/// popover or pull the drawer before the system recognizes the gesture.
/// With button navigation these insets are zero and app edge drags remain.
fn system_back_edge(state: &State, x: f32) -> bool {
	// SAFETY: the activity owns the VM for the process's lifetime.
	let vm = unsafe { JavaVM::from_raw(state.activity.vm_as_ptr().cast()) };
	let result = vm.attach_current_thread(|env| -> jni::errors::Result<(i32, i32)> {
		// SAFETY: borrow the glue's global reference without deleting it.
		let object = unsafe { JObject::from_raw(env, state.activity.activity_as_ptr().cast()) };
		let result = (|| {
			let left = env
				.get_field(&object, jni_str!("backGestureLeft"), jni_sig!("I"))?
				.i()?;
			let right = env
				.get_field(&object, jni_str!("backGestureRight"), jni_sig!("I"))?
				.i()?;
			Ok((left, right))
		})();
		if result.is_err() && env.exception_check() {
			env.exception_clear();
		}
		result
	});
	match result {
		Ok((left, right)) => {
			x < left as f32 || x >= state.surface_size.get()[0] as f32 - right as f32
		},
		Err(error) => {
			tracing::warn!(%error, "cannot read Android Back gesture insets");
			false
		},
	}
}

/// `events`, all at `time`.
fn at(events: Vec<Event>, time: f64) -> Vec<(Event, f64)> {
	events.into_iter().map(|event| (event, time)).collect()
}

/// The gesture recognizer's key of `contact`: its pointer id, stable while
/// it touches.
fn key_of(contact: &Contact<'_>) -> usize {
	usize::try_from(contact.pointer_id()).unwrap_or_default()
}

/// `contact` as the gesture recognizer's touch; a landing one (`down`)
/// counts its multi-tap.
fn touch(state: &State, contact: &Contact<'_>, time: f64, down: bool) -> Touch {
	let pos = state.point(contact.x(), contact.y());
	let kind = match contact.tool_type() {
		ToolType::Stylus | ToolType::Eraser => PointerKind::Pen,
		_ => PointerKind::Touch,
	};
	let clicks = if down {
		let press =
			Press::next(state.last_press.get(), time, pos, MouseButton::Left, MULTI_CLICK.for_taps());
		state.last_press.set(Some(press));
		press.clicks
	} else {
		state.last_press.get().map_or(1, |press| press.clicks)
	};
	Touch {
		key: key_of(contact),
		pos,
		kind,
		pressure: contact.pressure().clamp(0.0, 1.0),
		tilt: [0.0, 0.0],
		clicks,
		time,
	}
}

/// The mouse's events: presses, moves, hovering and the wheel.
fn mouse(
	state: &State,
	motion: &MotionEvent<'_>,
	actor: &Contact<'_>,
	time: f64,
) -> Vec<(Event, f64)> {
	let pos = state.point(actor.x(), actor.y());
	let mods = modifiers(motion.meta_state());
	let pointer = Pointer {
		kind:     PointerKind::Mouse,
		id:       1,
		pressure: 0.0,
		tilt:     [0.0, 0.0],
		primary:  true,
		eraser:   false,
	};
	let pressed = buttons_held(motion.button_state());
	let event = match motion.action() {
		MotionAction::ButtonPress | MotionAction::Down => {
			let button = button(motion.action_button()).unwrap_or(MouseButton::Left);
			let press = Press::next(state.last_press.get(), time, pos, button, MULTI_CLICK);
			state.last_press.set(Some(press));
			Event::PointerDown { pos, button, clicks: press.clicks, pointer, mods }
		},
		MotionAction::ButtonRelease | MotionAction::Up => {
			let button = button(motion.action_button()).unwrap_or(MouseButton::Left);
			Event::PointerUp { pos, button, pointer, mods }
		},
		MotionAction::Move | MotionAction::HoverMove | MotionAction::HoverEnter => {
			state.mouse.set(Some(pos));
			Event::PointerMove { pos, pressed, pointer, mods }
		},
		MotionAction::HoverExit => {
			state.mouse.set(None);
			Event::PointerLeave
		},
		MotionAction::Scroll => Event::Scroll {
			pos,
			dx: f64::from(actor.axis_value(Axis::Hscroll)) * LINE,
			dy: -f64::from(actor.axis_value(Axis::Vscroll)) * LINE,
			precise: false,
			phase: ScrollPhase::None,
			momentum: ScrollPhase::None,
			mods,
		},
		_ => return Vec::new(),
	};
	vec![(event, time)]
}

/// The mouse button of an Android one.
const fn button(button: Button) -> Option<MouseButton> {
	Some(match button {
		Button::Primary => MouseButton::Left,
		Button::Secondary => MouseButton::Right,
		Button::Tertiary => MouseButton::Middle,
		Button::Back => MouseButton::Back,
		Button::Forward => MouseButton::Forward,
		_ => return None,
	})
}

/// Whether any mouse button is held.
fn buttons_held(state: ButtonState) -> bool {
	state.primary() || state.secondary() || state.teriary() || state.back() || state.forward()
}

/// The physical modifiers of `meta`.
fn held(meta: MetaState) -> Held {
	Held {
		shift: meta.shift_on(),
		ctrl:  meta.ctrl_on(),
		alt:   meta.alt_on(),
		meta:  meta.meta_on(),
	}
}

/// The crate's modifiers of `meta`, under the PC keymap.
fn modifiers(meta: MetaState) -> Modifiers {
	held(meta).modifiers(Keymap::Pc)
}

/// A key explicitly sent by an IME, kept in order with its text commits.
pub(super) struct VirtualKey {
	pub code:   Keycode,
	pub meta:   MetaState,
	pub typed:  Option<char>,
	pub down:   bool,
	pub repeat: bool,
}

/// The platform-independent parts of either Android key source.
struct Stroke {
	key:       VirtualKey,
	scan:      u32,
	unshifted: Option<char>,
}

/// Dispatches an IME key through the same shortcuts and editing rules as
/// a physical key, without putting it behind a second input queue.
pub(super) fn virtual_key(
	state: &State,
	key: VirtualKey,
	dispatch: impl FnMut(Event) -> bool,
) -> bool {
	let unshifted = (!key.meta.shift_on() && !key.meta.caps_lock_on())
		.then_some(key.typed)
		.flatten();
	stroke(state, Stroke { key, scan: 0, unshifted }, dispatch)
}

/// Handles key event `event`, dispatching through `dispatch`: the
/// [`Event::Key`] first, then (unconsumed) the window menu's accelerators,
/// the editing conventions and, with text input on, the character it types.
/// Returns whether anything took it; an untaken Back goes to the system.
pub fn key(
	state: &State,
	activity: &AndroidApp,
	event: &KeyEvent<'_>,
	dispatch: impl FnMut(Event) -> bool,
) -> bool {
	let down = match event.action() {
		KeyAction::Down => true,
		KeyAction::Up => false,
		_ => return false,
	};
	let code = event.key_code();
	let meta = event.meta_state();
	let typed = character(activity, event, meta);
	let unshifted = if meta.shift_on() || meta.caps_lock_on() {
		None
	} else {
		character(activity, event, MetaState(0))
	};
	stroke(
		state,
		Stroke {
			key: VirtualKey { code, meta, typed, down, repeat: event.repeat_count() > 0 },
			scan: u32::try_from(event.scan_code()).unwrap_or_default(),
			unshifted,
		},
		dispatch,
	)
}

/// Delivers the raw key first; only an untaken key becomes text or a menu.
fn stroke(state: &State, stroke: Stroke, mut dispatch: impl FnMut(Event) -> bool) -> bool {
	let Stroke { key: VirtualKey { code, meta, typed, down, repeat }, scan, unshifted } = stroke;
	if code == Keycode::Back {
		if down {
			if !repeat {
				let taken = if state.ime.keyboard_visible(&state.activity) {
					state.keyboard.set(false);
					state.touched.set(false);
					state.sync_keyboard(false);
					true
				} else {
					dispatch(Event::Back)
				};
				state.back_taken.set(taken);
			}
			if state.back_taken.get() {
				return true;
			}
		} else if state.back_taken.replace(false) {
			return true;
		}
	}
	let held = held(meta);
	let mods = held.modifiers(Keymap::Pc);
	// Ctrl+letter can type a control code, which is not the key's shortcut
	// identity.
	let Some(key) = named(code).or_else(|| {
		typed
			.filter(|ch| !ch.is_control())
			.or(unshifted)
			.map(Key::Char)
	}) else {
		return false;
	};
	let (code_vk, us_unshifted) = vk::us_physical(key);
	let physical = keycodes::from_evdev(scan)
		.map(keycodes::pc_roles)
		.or(code_vk);
	let unshifted = if meta.shift_on() || meta.caps_lock_on() {
		None
	} else {
		unshifted.or(us_unshifted)
	};
	let chars = typed
		.filter(|ch| !ch.is_control())
		.or_else(|| conventions::named_characters(key))
		.map_or_else(String::new, String::from);
	let consumed =
		dispatch(Event::Key { key, code: physical, unshifted, chars, mods, repeat, down });
	if !down || consumed {
		return consumed || code != Keycode::Back;
	}
	let chord = vk::latin_key(key, physical);
	let command = menu::find_accelerator(&state.menu.borrow(), chord, mods, Keymap::Pc).cloned();
	if let Some(command) = command {
		match command {
			menu::Command::Id(id) => dispatch(Event::Menu(id)),
			menu::Command::Role(role) => {
				edit_role(role).is_some_and(|edit| dispatch(Event::Command(edit)))
			},
		};
		return true;
	}
	if let Some(command) = conventions::clipboard_command(chord, held) {
		return dispatch(Event::Command(command));
	}
	let text_input = if state.text_input.get().is_some() {
		TextInput::On
	} else {
		TextInput::Off
	};
	match conventions::binding(chord, held, Keymap::Pc, text_input) {
		Some(Binding::Menu(command)) => return dispatch(Event::Command(command)),
		Some(Binding::Text(command)) => {
			if let Some(command) = command {
				dispatch(Event::Command(command));
			}
			return true;
		},
		None => {},
	}
	if text_input == TextInput::On && !held.ctrl && !held.alt && !held.meta {
		if let Some(ch) = typed.filter(|ch| !ch.is_control()) {
			dispatch(Event::Text(ch.to_string()));
			return true;
		}
	}
	code != Keycode::Back
}

/// The Edit command of an Edit menu role.
pub const fn edit_role(role: crate::Role) -> Option<crate::EditCommand> {
	use crate::{EditCommand, Role};
	Some(match role {
		Role::Undo => EditCommand::Undo,
		Role::Redo => EditCommand::Redo,
		Role::Cut => EditCommand::Cut,
		Role::Copy => EditCommand::Copy,
		Role::Paste => EditCommand::Paste,
		Role::SelectAll => EditCommand::SelectAll,
		_ => return None,
	})
}

/// The character `event`'s key types under `meta` on its device's layout.
fn character(activity: &AndroidApp, event: &KeyEvent<'_>, meta: MetaState) -> Option<char> {
	let map = activity.device_key_character_map(event.device_id()).ok()?;
	match map.get(event.key_code(), meta).ok()? {
		KeyMapChar::Unicode(ch) | KeyMapChar::CombiningAccent(ch) => Some(ch),
		KeyMapChar::None => None,
	}
}

/// The named key of Android key code `code`; Back is Escape.
const fn named(code: Keycode) -> Option<Key> {
	Some(match code {
		Keycode::Enter | Keycode::NumpadEnter => Key::Enter,
		Keycode::Escape | Keycode::Back => Key::Escape,
		Keycode::Tab => Key::Tab,
		Keycode::Del => Key::Backspace,
		Keycode::ForwardDel => Key::Delete,
		Keycode::DpadLeft => Key::Left,
		Keycode::DpadRight => Key::Right,
		Keycode::DpadUp => Key::Up,
		Keycode::DpadDown => Key::Down,
		Keycode::MoveHome => Key::Home,
		Keycode::MoveEnd => Key::End,
		Keycode::PageUp => Key::PageUp,
		Keycode::PageDown => Key::PageDown,
		Keycode::Space => Key::Space,
		_ => return None,
	})
}
