//! Hardware keys (`UIKey`, keyboard HID usages) → logical keys, their
//! `NSEvent.characters` equivalents and physical modifiers, like the macOS
//! host reports them.

use crate::{
	Key,
	conventions::{self, Held},
	input::vk,
};

/// `UIKeyboardHIDUsage` values the host names.
pub mod hid {
	/// Return.
	pub const RETURN: isize = 0x28;
	/// Escape.
	pub const ESCAPE: isize = 0x29;
	/// Delete (backspace).
	pub const BACKSPACE: isize = 0x2a;
	/// Tab.
	pub const TAB: isize = 0x2b;
	/// Space bar.
	pub const SPACE: isize = 0x2c;
	/// Caps Lock.
	pub const CAPS_LOCK: isize = 0x39;
	/// F1 (F2–F12 follow).
	pub const F1: isize = 0x3a;
	/// F12.
	pub const F12: isize = 0x45;
	/// Insert (Help on Apple keyboards).
	pub const INSERT: isize = 0x49;
	/// Home.
	pub const HOME: isize = 0x4a;
	/// Page Up.
	pub const PAGE_UP: isize = 0x4b;
	/// Forward delete.
	pub const DELETE_FORWARD: isize = 0x4c;
	/// End.
	pub const END: isize = 0x4d;
	/// Page Down.
	pub const PAGE_DOWN: isize = 0x4e;
	/// Right arrow.
	pub const RIGHT: isize = 0x4f;
	/// Left arrow.
	pub const LEFT: isize = 0x50;
	/// Down arrow.
	pub const DOWN: isize = 0x51;
	/// Up arrow.
	pub const UP: isize = 0x52;
	/// Keypad Enter.
	pub const KEYPAD_ENTER: isize = 0x58;
	/// Application (context menu).
	pub const APPLICATION: isize = 0x65;
	/// F13 (F14–F20 follow).
	pub const F13: isize = 0x68;
	/// F20.
	pub const F20: isize = 0x6f;
	/// Left Control.
	pub const LEFT_CONTROL: isize = 0xe0;
	/// Left Shift.
	pub const LEFT_SHIFT: isize = 0xe1;
	/// Left Option.
	pub const LEFT_ALT: isize = 0xe2;
	/// Left Command.
	pub const LEFT_GUI: isize = 0xe3;
	/// Right Control.
	pub const RIGHT_CONTROL: isize = 0xe4;
	/// Right Shift.
	pub const RIGHT_SHIFT: isize = 0xe5;
	/// Right Option.
	pub const RIGHT_ALT: isize = 0xe6;
	/// Right Command.
	pub const RIGHT_GUI: isize = 0xe7;
}

/// `UIKeyModifierFlags` bits.
mod flag {
	/// Shift.
	pub const SHIFT: isize = 1 << 17;
	/// Control.
	pub const CONTROL: isize = 1 << 18;
	/// Option.
	pub const ALTERNATE: isize = 1 << 19;
	/// Command.
	pub const COMMAND: isize = 1 << 20;
}

/// Physical modifiers of `UIKeyModifierFlags`.
pub const fn held(flags: isize) -> Held {
	use flag::{ALTERNATE, COMMAND, CONTROL, SHIFT};
	Held {
		shift: flags & SHIFT != 0,
		ctrl:  flags & CONTROL != 0,
		alt:   flags & ALTERNATE != 0,
		meta:  flags & COMMAND != 0,
	}
}

/// The logical key of HID usage `usage` whose unmodified text is
/// `unmodified` (`charactersIgnoringModifiers`): named keys, then the
/// printable character (Shift applied, like AppKit's), then [`Key::Other`]
/// with the `kVK_*` code.
pub fn key(usage: isize, unmodified: &str, shift: bool) -> Key {
	match usage {
		hid::RETURN | hid::KEYPAD_ENTER => Key::Enter,
		hid::ESCAPE => Key::Escape,
		hid::TAB => Key::Tab,
		hid::BACKSPACE => Key::Backspace,
		hid::DELETE_FORWARD => Key::Delete,
		hid::LEFT => Key::Left,
		hid::RIGHT => Key::Right,
		hid::UP => Key::Up,
		hid::DOWN => Key::Down,
		hid::HOME => Key::Home,
		hid::END => Key::End,
		hid::PAGE_UP => Key::PageUp,
		hid::PAGE_DOWN => Key::PageDown,
		hid::SPACE => Key::Space,
		_ => printable(unmodified).map_or_else(
			|| Key::Other(virtual_key(usage)),
			|ch| {
				if shift && ch.is_lowercase() {
					Key::Char(ch.to_uppercase().next().unwrap_or(ch))
				} else {
					Key::Char(ch)
				}
			},
		),
	}
}

/// `NSEvent.characters` of a press of `key` that typed `typed`
/// (`UIKey.characters`): the typed character, the control character of
/// Return/Tab/Delete/Escape, or the `NSFunctionKey` private-use character
/// of navigation and function keys; empty for modifiers.
pub fn characters(usage: isize, key: Key, typed: &str) -> String {
	printable(typed)
		.or_else(|| conventions::named_characters(key))
		.or_else(|| function_number(usage).and_then(conventions::function_key_characters))
		.map(String::from)
		.unwrap_or_default()
}

/// Whether HID usage `usage` is the right Option key.
pub const fn is_right_alt(usage: isize) -> bool {
	usage == hid::RIGHT_ALT
}

/// The `kVK_*` code of a key without a logical [`Key`].
const fn virtual_key(usage: isize) -> u16 {
	match usage {
		hid::LEFT_SHIFT => vk::SHIFT,
		hid::RIGHT_SHIFT => vk::RIGHT_SHIFT,
		hid::LEFT_CONTROL => vk::CONTROL,
		hid::RIGHT_CONTROL => vk::RIGHT_CONTROL,
		hid::LEFT_ALT => vk::OPTION,
		hid::RIGHT_ALT => vk::RIGHT_OPTION,
		hid::LEFT_GUI => vk::COMMAND,
		hid::RIGHT_GUI => vk::RIGHT_COMMAND,
		hid::CAPS_LOCK => vk::CAPS_LOCK,
		hid::INSERT => vk::HELP,
		hid::APPLICATION => vk::CONTEXT_MENU,
		_ => match function_number(usage) {
			Some(n) => vk::FUNCTION_KEYS[n as usize - 1],
			None => vk::UNKNOWN,
		},
	}
}

/// The F-key number (1–20) of HID usage `usage`.
const fn function_number(usage: isize) -> Option<u32> {
	match usage {
		hid::F1..=hid::F12 => Some((usage - hid::F1) as u32 + 1),
		hid::F13..=hid::F20 => Some((usage - hid::F13) as u32 + 13),
		_ => None,
	}
}

/// The single printable character of `text`.
fn printable(text: &str) -> Option<char> {
	let mut chars = text.chars();
	let ch = chars.next()?;
	(chars.next().is_none() && !ch.is_control() && !is_private_use(ch)).then_some(ch)
}

/// Whether `ch` is one of the private-use characters UIKit (like AppKit)
/// reports for function and navigation keys.
const fn is_private_use(ch: char) -> bool {
	matches!(ch, '\u{f700}'..='\u{f8ff}')
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn named_printable_and_other_keys() {
		assert_eq!(key(hid::RETURN, "\r", false), Key::Enter);
		assert_eq!(key(hid::KEYPAD_ENTER, "\u{3}", false), Key::Enter);
		assert_eq!(key(0x04, "a", false), Key::Char('a'));
		// Shift applies to letters like AppKit's `charactersIgnoringModifiers`.
		assert_eq!(key(0x1d, "z", true), Key::Char('Z'));
		assert_eq!(key(hid::LEFT_GUI, "", false), Key::Other(vk::COMMAND));
		assert_eq!(key(hid::F1 + 4, "\u{f708}", false), Key::Other(vk::F5));
		assert_eq!(key(hid::F13 + 7, "", false), Key::Other(vk::F20));
		assert_eq!(key(0x99, "", false), Key::Other(vk::UNKNOWN));
	}

	#[test]
	fn characters_follow_the_mac_host() {
		assert_eq!(characters(0x04, Key::Char('a'), "a"), "a");
		assert_eq!(characters(hid::ESCAPE, Key::Escape, "\u{1b}"), "\u{1b}");
		assert_eq!(characters(hid::UP, Key::Up, "\u{f700}"), "\u{f700}");
		assert_eq!(characters(hid::F1, Key::Other(vk::F1), ""), "\u{f704}");
		assert_eq!(characters(hid::LEFT_SHIFT, Key::Other(vk::SHIFT), ""), "");
	}
}
