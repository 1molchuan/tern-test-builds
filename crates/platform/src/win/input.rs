//! Win32 → Stencil input translation: physical modifiers, logical keys and
//! their `NSEvent.characters` equivalents, the `kVK_*` codes of other keys,
//! the clipboard key equivalents, and wheel deltas. Key bindings and the
//! modifier conventions live in [`conventions`](crate::conventions).

use std::ffi::c_void;

use windows_sys::Win32::UI::{
	Input::KeyboardAndMouse::{
		GetKeyState, GetKeyboardLayout, GetKeyboardState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW,
		ToUnicodeEx, VIRTUAL_KEY, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN,
		VK_END, VK_ESCAPE, VK_F1, VK_F20, VK_F24, VK_HELP, VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT,
		VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT,
		VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
	},
	WindowsAndMessaging::{SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES, SystemParametersInfoW},
};

use crate::{
	EditCommand, Key,
	conventions::{self, Held},
	input::vk,
};

/// Chrome's pixels per wheel line on Windows (`kScrollbarPixelsPerLine`).
const PIXELS_PER_LINE: f64 = 100.0 / 3.0;
/// Wheel lines per notch meaning "one page" (`WHEEL_PAGESCROLL`).
const WHEEL_PAGESCROLL: u32 = u32::MAX;
/// `ToUnicodeEx` flag: leave the keyboard's dead-key state untouched
/// (Windows 10 1607 and later), so the real `TranslateMessage` still
/// composes.
const KEEP_KEYBOARD_STATE: u32 = 0x4;

/// Physical modifier keys held as of the message being processed.
pub fn held() -> Held {
	let down = |key: VIRTUAL_KEY| {
		// SAFETY: plain query of the thread's keyboard state.
		unsafe { GetKeyState(i32::from(key)) < 0 }
	};
	Held {
		shift: down(VK_SHIFT),
		ctrl:  down(VK_CONTROL),
		alt:   down(VK_MENU),
		meta:  down(VK_LWIN) || down(VK_RWIN),
	}
}

/// A key message's virtual key and flags (`wParam`, `lParam`).
#[derive(Clone, Copy, Debug)]
pub struct KeyMessage {
	/// Virtual-key code.
	pub vk:     VIRTUAL_KEY,
	/// Repeat count, scan code and flags.
	pub lparam: isize,
}

impl KeyMessage {
	/// The key of `WM_KEYDOWN`/`WM_KEYUP`/`WM_SYS*` parameters.
	pub const fn new(wparam: usize, lparam: isize) -> Self {
		Self { vk: wparam as VIRTUAL_KEY, lparam }
	}

	/// The key is on the extended block (right Ctrl/Alt, keypad Enter, …).
	const fn extended(self) -> bool {
		self.lparam & (1 << 24) != 0
	}

	/// Auto-repeat: the key was already down.
	pub const fn repeat(self) -> bool {
		self.lparam & (1 << 30) != 0
	}

	/// Hardware scan code, with the `0xE0` prefix of extended keys.
	const fn scan(self) -> u32 {
		let code = ((self.lparam >> 16) & 0xff) as u32;
		if self.extended() { code | 0xe000 } else { code }
	}

	/// The text the key types under keyboard `state` (`None`: dead key or
	/// nothing), without disturbing dead-key composition.
	fn typed(self, state: &[u8; 256]) -> Option<String> {
		let mut buffer = [0u16; 8];
		// SAFETY: `state` has the 256 entries and `buffer` the length passed;
		// layout 0 is the thread's current layout.
		let written = unsafe {
			ToUnicodeEx(
				u32::from(self.vk),
				self.scan(),
				state.as_ptr(),
				buffer.as_mut_ptr(),
				buffer.len() as i32,
				KEEP_KEYBOARD_STATE,
				GetKeyboardLayout(0),
			)
		};
		let written = usize::try_from(written).ok().filter(|&n| n > 0)?;
		Some(String::from_utf16_lossy(&buffer[..written.min(buffer.len())]))
	}

	/// Logical key, like the macOS host's: named keys, then printable keys as
	/// `charactersIgnoringModifiers` reports them (Shift applies, Ctrl, Alt
	/// and dead-key composition do not), then [`Key::Other`] with the
	/// `kVK_*` code.
	pub fn key(self, held: Held) -> Key {
		match self.vk {
			VK_RETURN => Key::Enter,
			VK_ESCAPE => Key::Escape,
			VK_TAB => Key::Tab,
			VK_BACK => Key::Backspace,
			VK_DELETE => Key::Delete,
			VK_LEFT => Key::Left,
			VK_RIGHT => Key::Right,
			VK_UP => Key::Up,
			VK_DOWN => Key::Down,
			VK_HOME => Key::Home,
			VK_END => Key::End,
			VK_PRIOR => Key::PageUp,
			VK_NEXT => Key::PageDown,
			VK_SPACE => Key::Space,
			_ => {
				let mut state = [0u8; 256];
				if held.shift {
					state[usize::from(VK_SHIFT)] = 0x80;
				}
				self
					.typed(&state)
					.and_then(|text| single_printable(&text))
					.map_or_else(|| Key::Other(self.virtual_key()), Key::Char)
			},
		}
	}

	/// `NSEvent.characters`: the typed text (Ctrl alone does not turn
	/// letters into control characters, `AltGr` applies), the control character
	/// of Return/Tab/Delete/Escape, or the `NSFunctionKey` character of
	/// navigation and function keys; empty for modifiers and dead keys.
	pub fn characters(self, key: Key, held: Held) -> String {
		let mut state = [0u8; 256];
		// SAFETY: `state` has the 256 entries the call fills.
		unsafe { GetKeyboardState(state.as_mut_ptr()) };
		if held.ctrl && !held.alt {
			for key in [VK_CONTROL, VK_LCONTROL, VK_RCONTROL] {
				state[usize::from(key)] = 0;
			}
		}
		if let Some(text) = self
			.typed(&state)
			.filter(|text| !text.chars().any(char::is_control))
		{
			return text;
		}
		conventions::named_characters(key)
			.or_else(|| {
				(VK_F1..=VK_F24)
					.contains(&self.vk)
					.then(|| conventions::function_key_characters(u32::from(self.vk - VK_F1) + 1))
					.flatten()
			})
			.map(String::from)
			.unwrap_or_default()
	}

	/// The `kVK_*` code of a key without a logical [`Key`]. Ctrl and the
	/// Windows key swap roles like the modifiers do.
	fn virtual_key(self) -> u16 {
		let right = self.extended();
		match self.vk {
			VK_SHIFT => {
				// SAFETY: plain scan-code translation.
				let side = unsafe { MapVirtualKeyW(self.scan() & 0xff, MAPVK_VSC_TO_VK_EX) };
				if side == u32::from(VK_RSHIFT) {
					vk::RIGHT_SHIFT
				} else {
					vk::SHIFT
				}
			},
			VK_LSHIFT => vk::SHIFT,
			VK_RSHIFT => vk::RIGHT_SHIFT,
			VK_CONTROL if right => vk::RIGHT_COMMAND,
			VK_CONTROL | VK_LCONTROL => vk::COMMAND,
			VK_RCONTROL => vk::RIGHT_COMMAND,
			VK_MENU if right => vk::RIGHT_OPTION,
			VK_MENU | VK_LMENU => vk::OPTION,
			VK_RMENU => vk::RIGHT_OPTION,
			VK_LWIN => vk::CONTROL,
			VK_RWIN => vk::RIGHT_CONTROL,
			VK_CAPITAL => vk::CAPS_LOCK,
			VK_APPS => vk::CONTEXT_MENU,
			VK_INSERT | VK_HELP => vk::HELP,
			VK_F1..=VK_F20 => vk::FUNCTION_KEYS[usize::from(self.vk - VK_F1)],
			_ => vk::UNKNOWN,
		}
	}
}

/// The single printable character of `text`.
fn single_printable(text: &str) -> Option<char> {
	let mut chars = text.chars();
	let ch = chars.next()?;
	(chars.next().is_none() && !ch.is_control()).then_some(ch)
}

/// Ctrl+C, Ctrl+X and Ctrl+V: the clipboard key equivalents (on the Mac they
/// come from the Edit menu, on the web from clipboard events).
pub const fn clipboard_command(key: Key, held: Held) -> Option<EditCommand> {
	if !held.ctrl || held.alt || held.meta || held.shift {
		return None;
	}
	match key {
		Key::Char(ch) => match ch.to_ascii_lowercase() {
			'c' => Some(EditCommand::Copy),
			'x' => Some(EditCommand::Cut),
			'v' => Some(EditCommand::Paste),
			_ => None,
		},
		_ => None,
	}
}

/// Points one wheel notch scrolls: the system's lines (or characters, for
/// horizontal wheels) per notch at Chrome's pixels per line, or a whole
/// `page` when the system scrolls by pages.
pub fn wheel_step(horizontal: bool, page: f64) -> f64 {
	let (action, fallback) = if horizontal {
		(SPI_GETWHEELSCROLLCHARS, 3)
	} else {
		(SPI_GETWHEELSCROLLLINES, 3)
	};
	let mut lines: u32 = fallback;
	// SAFETY: both actions write one `u32` to the pointer.
	let read =
		unsafe { SystemParametersInfoW(action, 0, (&raw mut lines).cast::<c_void>(), 0) } != 0;
	match (read, lines) {
		(false, _) => f64::from(fallback) * PIXELS_PER_LINE,
		(true, WHEEL_PAGESCROLL) => page,
		(true, lines) => f64::from(lines) * PIXELS_PER_LINE,
	}
}

/// Signed wheel notches of a `WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` `wParam`.
pub fn wheel_notches(wparam: usize) -> f64 {
	f64::from((wparam >> 16) as u16 as i16) / 120.0
}

/// Client (or screen, for wheel messages) coordinates packed in `lParam`.
pub const fn lparam_point(lparam: isize) -> (i32, i32) {
	((lparam & 0xffff) as u16 as i16 as i32, ((lparam >> 16) & 0xffff) as u16 as i16 as i32)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lparam_points_are_signed_16_bit_pairs() {
		let packed = (0xfffe_isize << 16) | 0x0010;
		assert_eq!(lparam_point(packed), (16, -2));
	}

	#[test]
	fn wheel_notches_are_signed_multiples_of_120() {
		assert_eq!(wheel_notches(120 << 16), 1.0);
		assert_eq!(wheel_notches((0xff88_usize) << 16), -1.0);
		assert_eq!(wheel_notches(60 << 16), 0.5);
	}

	#[test]
	fn clipboard_equivalents_need_ctrl_alone() {
		let ctrl = Held { ctrl: true, ..Held::default() };
		assert_eq!(clipboard_command(Key::Char('V'), ctrl), Some(EditCommand::Paste));
		assert_eq!(clipboard_command(Key::Char('c'), Held { alt: true, ..ctrl }), None);
		assert_eq!(clipboard_command(Key::Char('x'), Held::default()), None);
	}
}
