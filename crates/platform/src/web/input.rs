//! DOM → Stencil input translation: positions, physical modifiers, logical
//! keys and their `NSEvent.characters` equivalents. Key bindings and the
//! modifier conventions live in [`conventions`](crate::conventions).

use wasm_bindgen::prelude::wasm_bindgen;
use web_sys::{KeyboardEvent, MouseEvent};

use crate::{
	Key, Point,
	conventions::{self, Held, Keymap},
	input::vk,
};

#[wasm_bindgen]
extern "C" {
	/// A `MouseEvent` read through its fractional CSS-px offsets (web-sys
	/// binds the legacy integer ones).
	#[wasm_bindgen(extends = MouseEvent)]
	pub type PreciseMouseEvent;

	/// `offsetX`: CSS px from the target's left padding edge.
	#[wasm_bindgen(method, getter, js_name = offsetX)]
	fn offset_x(this: &PreciseMouseEvent) -> f64;

	/// `offsetY`: CSS px from the target's top padding edge.
	#[wasm_bindgen(method, getter, js_name = offsetY)]
	fn offset_y(this: &PreciseMouseEvent) -> f64;
}

/// Position of a mouse, pointer or wheel event targeting the canvas, in view
/// points (CSS px).
pub fn position(event: &MouseEvent) -> Point {
	let event: &PreciseMouseEvent = wasm_bindgen::JsCast::unchecked_ref(event);
	Point { x: event.offset_x(), y: event.offset_y() }
}

impl Keymap {
	/// The conventions of the platform the browser runs on.
	pub fn detect(navigator: &web_sys::Navigator) -> Self {
		let platform = navigator.platform().unwrap_or_default();
		if ["Mac", "iPhone", "iPad", "iPod"]
			.iter()
			.any(|name| platform.contains(name))
		{
			Self::Apple
		} else {
			Self::Pc
		}
	}
}

impl Held {
	/// Modifiers of a keyboard event.
	pub fn of_key(event: &KeyboardEvent) -> Self {
		Self {
			shift: event.shift_key(),
			ctrl:  event.ctrl_key(),
			alt:   event.alt_key(),
			meta:  event.meta_key(),
		}
	}

	/// Modifiers of a mouse, pointer or wheel event.
	pub fn of_mouse(event: &MouseEvent) -> Self {
		Self {
			shift: event.shift_key(),
			ctrl:  event.ctrl_key(),
			alt:   event.alt_key(),
			meta:  event.meta_key(),
		}
	}
}

/// The `kVK_*` code of a key without a logical [`Key`], by DOM `code`. On
/// [`Keymap::Pc`] Ctrl and the Windows key swap roles like the modifiers do.
fn virtual_key(code: &str, keymap: Keymap) -> u16 {
	let (control, right_control, command, right_command) = match keymap {
		Keymap::Apple => (vk::CONTROL, vk::RIGHT_CONTROL, vk::COMMAND, vk::RIGHT_COMMAND),
		Keymap::Pc => (vk::COMMAND, vk::RIGHT_COMMAND, vk::CONTROL, vk::RIGHT_CONTROL),
	};
	match code {
		"ShiftLeft" => vk::SHIFT,
		"ShiftRight" => vk::RIGHT_SHIFT,
		"ControlLeft" => control,
		"ControlRight" => right_control,
		"AltLeft" => vk::OPTION,
		"AltRight" => vk::RIGHT_OPTION,
		"MetaLeft" | "OSLeft" => command,
		"MetaRight" | "OSRight" => right_command,
		"CapsLock" => vk::CAPS_LOCK,
		"Fn" => vk::FUNCTION,
		"ContextMenu" => vk::CONTEXT_MENU,
		"Insert" | "Help" => vk::HELP,
		function => function
			.strip_prefix('F')
			.and_then(|n| n.parse::<usize>().ok())
			.and_then(|n| vk::FUNCTION_KEYS.get(n.checked_sub(1)?).copied())
			.unwrap_or(vk::UNKNOWN),
	}
}

/// The single printable character of a DOM `key` value.
fn printable(key: &str) -> Option<char> {
	let mut chars = key.chars();
	let ch = chars.next()?;
	(chars.next().is_none() && !ch.is_control()).then_some(ch)
}

/// The unmodified lowercase character of a letter or digit key by physical
/// `code` (`KeyA`, `Digit1`).
fn code_char(code: &str) -> Option<char> {
	code
		.strip_prefix("Key")
		.or_else(|| code.strip_prefix("Digit"))
		.and_then(printable)
		.map(|ch| ch.to_ascii_lowercase())
}

/// Logical key of a keyboard event, like the macOS host's: named keys, then
/// printable keys as `charactersIgnoringModifiers` reports them (Shift
/// applies, Option and dead-key composition do not), then [`Key::Other`]
/// with the `kVK_*` code.
pub fn key(event: &KeyboardEvent, keymap: Keymap) -> Key {
	let name = event.key();
	match name.as_str() {
		"Enter" => Key::Enter,
		"Escape" => Key::Escape,
		"Tab" => Key::Tab,
		"Backspace" => Key::Backspace,
		"Delete" => Key::Delete,
		"ArrowLeft" => Key::Left,
		"ArrowRight" => Key::Right,
		"ArrowUp" => Key::Up,
		"ArrowDown" => Key::Down,
		"Home" => Key::Home,
		"End" => Key::End,
		"PageUp" => Key::PageUp,
		"PageDown" => Key::PageDown,
		" " => Key::Space,
		_ => {
			let code = event.code();
			let shift = event.shift_key();
			let composed = event.alt_key() || name == "Dead";
			let ch = if composed {
				code_char(&code).or_else(|| printable(&name).filter(|_| name != "Dead"))
			} else {
				printable(&name)
			};
			// Shift applies like AppKit's (Chrome reports ⌘⇧Z as "z").
			let ch = ch.map(|ch| {
				if shift && ch.is_lowercase() {
					ch.to_uppercase().next().unwrap_or(ch)
				} else {
					ch
				}
			});
			ch.map_or_else(|| Key::Other(virtual_key(&code, keymap)), Key::Char)
		},
	}
}

/// `NSEvent.characters` of a keyboard event whose logical key is `key`:
/// the typed character, the control character of Return/Tab/Delete/Escape,
/// or the `NSFunctionKey` private-use character of navigation and function
/// keys; empty for modifiers and dead keys.
pub fn characters(event: &KeyboardEvent, key: Key) -> String {
	let name = event.key();
	printable(&name)
		.or_else(|| conventions::named_characters(key))
		.or_else(|| {
			name
				.strip_prefix('F')
				.and_then(|n| n.parse().ok())
				.and_then(conventions::function_key_characters)
		})
		.map(String::from)
		.unwrap_or_default()
}
