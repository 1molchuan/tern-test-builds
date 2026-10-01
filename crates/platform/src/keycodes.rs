//! Physical keys across hosts: each key's USB HID usage (iOS `UIKey.keyCode`),
//! evdev code (Linux), Set 1 scan code with the `0xE0` prefix of extended keys
//! (Windows `lParam`), DOM `KeyboardEvent.code` (web) and the macOS `kVK_*`
//! code every host reports it as (Chromium's `dom_code_data.inc` columns).
//! Only keys macOS has a code for are listed.

use crate::input::vk;

/// One physical key; 0 (or `""`) where a host has no code for it.
struct Row {
	/// USB HID usage on the keyboard page.
	hid:   u16,
	/// `linux/input-event-codes.h` code.
	evdev: u16,
	/// Windows scan code (`0xE0xx` for extended keys).
	scan:  u16,
	/// DOM `code`.
	dom:   &'static str,
	/// `kVK_*` code.
	mac:   u16,
}

/// A table row.
const fn row(hid: u16, evdev: u16, scan: u16, dom: &'static str, mac: u16) -> Row {
	Row { hid, evdev, scan, dom, mac }
}

/// The `kVK_ANSI_*` code of the US ANSI key typing `base` unshifted
/// ([`vk::ANSI`]).
const fn ansi(base: char) -> u16 {
	let mut i = 0;
	while i < vk::ANSI.len() {
		if vk::ANSI[i].0 == base {
			return vk::ANSI[i].2;
		}
		i += 1;
	}
	panic!("not a US ANSI key")
}

/// Every key macOS names, by HID usage.
const KEYS: [Row; 122] = [
	row(0x04, 30, 0x1e, "KeyA", ansi('a')),
	row(0x05, 48, 0x30, "KeyB", ansi('b')),
	row(0x06, 46, 0x2e, "KeyC", ansi('c')),
	row(0x07, 32, 0x20, "KeyD", ansi('d')),
	row(0x08, 18, 0x12, "KeyE", ansi('e')),
	row(0x09, 33, 0x21, "KeyF", ansi('f')),
	row(0x0a, 34, 0x22, "KeyG", ansi('g')),
	row(0x0b, 35, 0x23, "KeyH", ansi('h')),
	row(0x0c, 23, 0x17, "KeyI", ansi('i')),
	row(0x0d, 36, 0x24, "KeyJ", ansi('j')),
	row(0x0e, 37, 0x25, "KeyK", ansi('k')),
	row(0x0f, 38, 0x26, "KeyL", ansi('l')),
	row(0x10, 50, 0x32, "KeyM", ansi('m')),
	row(0x11, 49, 0x31, "KeyN", ansi('n')),
	row(0x12, 24, 0x18, "KeyO", ansi('o')),
	row(0x13, 25, 0x19, "KeyP", ansi('p')),
	row(0x14, 16, 0x10, "KeyQ", ansi('q')),
	row(0x15, 19, 0x13, "KeyR", ansi('r')),
	row(0x16, 31, 0x1f, "KeyS", ansi('s')),
	row(0x17, 20, 0x14, "KeyT", ansi('t')),
	row(0x18, 22, 0x16, "KeyU", ansi('u')),
	row(0x19, 47, 0x2f, "KeyV", ansi('v')),
	row(0x1a, 17, 0x11, "KeyW", ansi('w')),
	row(0x1b, 45, 0x2d, "KeyX", ansi('x')),
	row(0x1c, 21, 0x15, "KeyY", ansi('y')),
	row(0x1d, 44, 0x2c, "KeyZ", ansi('z')),
	row(0x1e, 2, 0x02, "Digit1", ansi('1')),
	row(0x1f, 3, 0x03, "Digit2", ansi('2')),
	row(0x20, 4, 0x04, "Digit3", ansi('3')),
	row(0x21, 5, 0x05, "Digit4", ansi('4')),
	row(0x22, 6, 0x06, "Digit5", ansi('5')),
	row(0x23, 7, 0x07, "Digit6", ansi('6')),
	row(0x24, 8, 0x08, "Digit7", ansi('7')),
	row(0x25, 9, 0x09, "Digit8", ansi('8')),
	row(0x26, 10, 0x0a, "Digit9", ansi('9')),
	row(0x27, 11, 0x0b, "Digit0", ansi('0')),
	row(0x28, 28, 0x1c, "Enter", vk::RETURN),
	row(0x29, 1, 0x01, "Escape", vk::ESCAPE),
	row(0x2a, 14, 0x0e, "Backspace", vk::DELETE),
	row(0x2b, 15, 0x0f, "Tab", vk::TAB),
	row(0x2c, 57, 0x39, "Space", vk::SPACE),
	row(0x2d, 12, 0x0c, "Minus", ansi('-')),
	row(0x2e, 13, 0x0d, "Equal", ansi('=')),
	row(0x2f, 26, 0x1a, "BracketLeft", ansi('[')),
	row(0x30, 27, 0x1b, "BracketRight", ansi(']')),
	row(0x31, 43, 0x2b, "Backslash", ansi('\\')),
	// ISO keyboards' key left of Return: evdev, Windows and the DOM report
	// it as the backslash key.
	row(0x32, 0, 0, "", ansi('\\')),
	row(0x33, 39, 0x27, "Semicolon", ansi(';')),
	row(0x34, 40, 0x28, "Quote", ansi('\'')),
	row(0x35, 41, 0x29, "Backquote", ansi('`')),
	row(0x36, 51, 0x33, "Comma", ansi(',')),
	row(0x37, 52, 0x34, "Period", ansi('.')),
	row(0x38, 53, 0x35, "Slash", ansi('/')),
	row(0x39, 58, 0x3a, "CapsLock", vk::CAPS_LOCK),
	row(0x3a, 59, 0x3b, "F1", vk::F1),
	row(0x3b, 60, 0x3c, "F2", vk::F2),
	row(0x3c, 61, 0x3d, "F3", vk::F3),
	row(0x3d, 62, 0x3e, "F4", vk::F4),
	row(0x3e, 63, 0x3f, "F5", vk::F5),
	row(0x3f, 64, 0x40, "F6", vk::F6),
	row(0x40, 65, 0x41, "F7", vk::F7),
	row(0x41, 66, 0x42, "F8", vk::F8),
	row(0x42, 67, 0x43, "F9", vk::F9),
	row(0x43, 68, 0x44, "F10", vk::F10),
	row(0x44, 87, 0x57, "F11", vk::F11),
	row(0x45, 88, 0x58, "F12", vk::F12),
	// Insert sits where Apple keyboards have Help.
	row(0x49, 110, 0xe052, "Insert", vk::HELP),
	row(0x4a, 102, 0xe047, "Home", vk::HOME),
	row(0x4b, 104, 0xe049, "PageUp", vk::PAGE_UP),
	row(0x4c, 111, 0xe053, "Delete", vk::FORWARD_DELETE),
	row(0x4d, 107, 0xe04f, "End", vk::END),
	row(0x4e, 109, 0xe051, "PageDown", vk::PAGE_DOWN),
	row(0x4f, 106, 0xe04d, "ArrowRight", vk::RIGHT),
	row(0x50, 105, 0xe04b, "ArrowLeft", vk::LEFT),
	row(0x51, 108, 0xe050, "ArrowDown", vk::DOWN),
	row(0x52, 103, 0xe048, "ArrowUp", vk::UP),
	// Num Lock sits where Apple keypads have Clear.
	row(0x53, 69, 0xe045, "NumLock", 0x47),
	row(0x54, 98, 0xe035, "NumpadDivide", 0x4b),
	row(0x55, 55, 0x37, "NumpadMultiply", 0x43),
	row(0x56, 74, 0x4a, "NumpadSubtract", 0x4e),
	row(0x57, 78, 0x4e, "NumpadAdd", 0x45),
	row(0x58, 96, 0xe01c, "NumpadEnter", vk::KEYPAD_ENTER),
	row(0x59, 79, 0x4f, "Numpad1", 0x53),
	row(0x5a, 80, 0x50, "Numpad2", 0x54),
	row(0x5b, 81, 0x51, "Numpad3", 0x55),
	row(0x5c, 75, 0x4b, "Numpad4", 0x56),
	row(0x5d, 76, 0x4c, "Numpad5", 0x57),
	row(0x5e, 77, 0x4d, "Numpad6", 0x58),
	row(0x5f, 71, 0x47, "Numpad7", 0x59),
	row(0x60, 72, 0x48, "Numpad8", 0x5b),
	row(0x61, 73, 0x49, "Numpad9", 0x5c),
	row(0x62, 82, 0x52, "Numpad0", 0x52),
	row(0x63, 83, 0x53, "NumpadDecimal", 0x41),
	row(0x64, 86, 0x56, "IntlBackslash", vk::ISO_SECTION),
	row(0x65, 127, 0xe05d, "ContextMenu", vk::CONTEXT_MENU),
	row(0x67, 117, 0x59, "NumpadEqual", 0x51),
	row(0x68, 183, 0x64, "F13", vk::F13),
	row(0x69, 184, 0x65, "F14", vk::F14),
	row(0x6a, 185, 0x66, "F15", vk::F15),
	row(0x6b, 186, 0x67, "F16", vk::F16),
	row(0x6c, 187, 0x68, "F17", vk::F17),
	row(0x6d, 188, 0x69, "F18", vk::F18),
	row(0x6e, 189, 0x6a, "F19", vk::F19),
	row(0x6f, 190, 0x6b, "F20", vk::F20),
	row(0x75, 138, 0, "Help", vk::HELP),
	row(0x7f, 113, 0xe020, "AudioVolumeMute", 0x4a),
	row(0x80, 115, 0xe030, "AudioVolumeUp", 0x48),
	row(0x81, 114, 0xe02e, "AudioVolumeDown", 0x49),
	row(0x85, 121, 0x7e, "NumpadComma", 0x5f),
	row(0x87, 89, 0x73, "IntlRo", 0x5e),
	row(0x89, 124, 0x7d, "IntlYen", 0x5d),
	row(0x90, 122, 0x72, "Lang1", 0x68),
	row(0x91, 123, 0x71, "Lang2", 0x66),
	row(0xe0, 29, 0x1d, "ControlLeft", vk::CONTROL),
	row(0xe1, 42, 0x2a, "ShiftLeft", vk::SHIFT),
	row(0xe2, 56, 0x38, "AltLeft", vk::OPTION),
	row(0xe3, 125, 0xe05b, "MetaLeft", vk::COMMAND),
	row(0xe4, 97, 0xe01d, "ControlRight", vk::RIGHT_CONTROL),
	row(0xe5, 54, 0x36, "ShiftRight", vk::RIGHT_SHIFT),
	row(0xe6, 100, 0xe038, "AltRight", vk::RIGHT_OPTION),
	row(0xe7, 126, 0xe05c, "MetaRight", vk::RIGHT_COMMAND),
	row(0, 464, 0, "Fn", vk::FUNCTION),
];

/// The `kVK_*` code of the row whose `column` is `code` (0 matches nothing).
fn find(column: fn(&Row) -> u16, code: u32) -> Option<u16> {
	let code = u16::try_from(code).ok().filter(|&code| code != 0)?;
	KEYS
		.iter()
		.find(|row| column(row) == code)
		.map(|row| row.mac)
}

/// The `kVK_*` code of the key at USB HID usage `usage`.
pub fn from_hid(usage: u32) -> Option<u16> {
	find(|row| row.hid, usage)
}

/// The `kVK_*` code of evdev key `code`.
pub fn from_evdev(code: u32) -> Option<u16> {
	find(|row| row.evdev, code)
}

/// The `kVK_*` code of Windows scan code `scan` (`0xE0` prefix for
/// extended keys).
pub fn from_scan(scan: u32) -> Option<u16> {
	find(|row| row.scan, scan)
}

/// The `kVK_*` code of DOM `code` and whether it is on the keypad.
pub fn from_dom(code: &str) -> Option<(u16, bool)> {
	let code = match code {
		"OSLeft" => "MetaLeft",
		"OSRight" => "MetaRight",
		code => code,
	};
	if code.is_empty() {
		return None;
	}
	let row = KEYS.iter().find(|row| row.dom == code)?;
	Some((row.mac, code.starts_with("Numpad")))
}

/// The evdev code of DOM `code`.
pub fn evdev_from_dom(code: &str) -> Option<u32> {
	let code = match code {
		"OSLeft" => "MetaLeft",
		"OSRight" => "MetaRight",
		code => code,
	};
	KEYS
		.iter()
		.find(|row| !code.is_empty() && row.dom == code && row.evdev != 0)
		.map(|row| u32::from(row.evdev))
}

/// The evdev code of the key macOS calls `kVK_*` code `mac`.
pub fn evdev_from_mac(mac: u16) -> Option<u32> {
	KEYS
		.iter()
		.find(|row| row.mac == mac && row.evdev != 0)
		.map(|row| u32::from(row.evdev))
}

/// `code` on a PC keymap, where Ctrl is the shortcut key: Ctrl and the
/// Super/Windows key swap roles like the modifiers do.
pub const fn pc_roles(code: u16) -> u16 {
	match code {
		vk::CONTROL => vk::COMMAND,
		vk::RIGHT_CONTROL => vk::RIGHT_COMMAND,
		vk::COMMAND => vk::CONTROL,
		vk::RIGHT_COMMAND => vk::RIGHT_CONTROL,
		code => code,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_host_code_names_one_key() {
		for (i, a) in KEYS.iter().enumerate() {
			for b in &KEYS[i + 1..] {
				assert!(a.hid == 0 || a.hid != b.hid, "HID usage {:#x} twice", a.hid);
				assert!(a.evdev == 0 || a.evdev != b.evdev, "evdev {} twice", a.evdev);
				assert!(a.scan == 0 || a.scan != b.scan, "scan code {:#x} twice", a.scan);
				assert!(a.dom.is_empty() || a.dom != b.dom, "DOM code {} twice", a.dom);
			}
		}
	}

	#[test]
	fn every_us_ansi_key_has_a_row_on_every_host() {
		for (base, _, code) in vk::ANSI {
			let row = KEYS
				.iter()
				.find(|row| row.mac == code)
				.expect("ANSI key listed");
			assert!(row.hid != 0 && row.evdev != 0 && row.scan != 0, "{base:?} lacks a host code");
			assert!(!row.dom.is_empty(), "{base:?} lacks a DOM code");
		}
	}

	#[test]
	fn keypad_digits_are_not_the_main_row() {
		assert_eq!(from_evdev(79), Some(0x53), "KP1");
		assert_eq!(from_evdev(2), Some(0x12), "main-row 1");
		assert_eq!(from_scan(0x4f), Some(0x53), "keypad 1 (End without Num Lock)");
		assert_eq!(from_scan(0xe04f), Some(vk::END));
		assert_eq!(from_hid(0x59), Some(0x53));
		assert_eq!(from_dom("Numpad1"), Some((0x53, true)));
		assert_eq!(from_dom("Digit1"), Some((0x12, false)));
	}

	#[test]
	fn unknown_and_empty_codes_have_no_key() {
		assert_eq!(from_evdev(0), None);
		assert_eq!(from_scan(0), None);
		assert_eq!(from_scan(0xe000), None);
		assert_eq!(from_hid(0x32), Some(0x2a), "ISO hash key");
		assert_eq!(from_dom(""), None);
		assert_eq!(from_dom("KeyAB"), None);
		assert_eq!(from_dom("OSRight"), Some((vk::RIGHT_COMMAND, false)));
	}
}
