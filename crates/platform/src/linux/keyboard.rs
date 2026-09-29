//! The seat's keyboard through xkbcommon: the compositor's keymap, the
//! modifier and layout state it reports, compose (dead key) sequences from
//! the locale's table, and the translation of evdev key codes into
//! [`Key`], `NSEvent.characters` and typed text.

use std::{
	ffi::{CStr, CString, c_char},
	fs::File,
	os::{fd::OwnedFd, unix::fs::FileExt},
	ptr::{self, NonNull},
};

use xkbcommon_dl::{
	XkbCommon, XkbCommonCompose, keysyms, xkb_compose_compile_flags, xkb_compose_feed_result,
	xkb_compose_state, xkb_compose_state_flags, xkb_compose_status, xkb_compose_table, xkb_context,
	xkb_context_flags, xkb_keymap, xkb_keymap_compile_flags, xkb_keymap_format, xkb_keysym_t,
	xkb_state, xkb_state_component, xkbcommon_compose_option, xkbcommon_option,
};

use crate::{Key, conventions, conventions::Held, input::vk};

/// Offset of xkb key codes over evdev codes.
const EVDEV_OFFSET: u32 = 8;

/// What a key press types once compose sequences are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
	/// Text to insert.
	Text(String),
	/// A dead key or compose sequence is in progress: its keys so far.
	Composing(String),
	/// A sequence was cancelled, or the key types nothing.
	Nothing,
}

/// A compose table and the sequence in progress.
struct Compose {
	/// The library.
	lib:   &'static XkbCommonCompose,
	/// The locale's table.
	table: NonNull<xkb_compose_table>,
	/// The sequence state.
	state: NonNull<xkb_compose_state>,
	/// Characters of the sequence so far (shown as preedit).
	keys:  String,
}

impl Drop for Compose {
	fn drop(&mut self) {
		// SAFETY: both were created by this library and are released once.
		unsafe {
			(self.lib.xkb_compose_state_unref)(self.state.as_ptr());
			(self.lib.xkb_compose_table_unref)(self.table.as_ptr());
		}
	}
}

/// A compiled keymap and its state.
pub struct Keyboard {
	/// The library.
	lib:     &'static XkbCommon,
	/// The context the keymap was compiled in.
	context: NonNull<xkb_context>,
	/// The keymap.
	keymap:  NonNull<xkb_keymap>,
	/// The modifier and layout state.
	state:   NonNull<xkb_state>,
	/// Dead keys and compose sequences, when the locale has a table.
	compose: Option<Compose>,
}

impl Drop for Keyboard {
	fn drop(&mut self) {
		self.compose = None;
		// SAFETY: created by this library in `from_keymap` and released once.
		unsafe {
			(self.lib.xkb_state_unref)(self.state.as_ptr());
			(self.lib.xkb_keymap_unref)(self.keymap.as_ptr());
			(self.lib.xkb_context_unref)(self.context.as_ptr());
		}
	}
}

impl Keyboard {
	/// Compiles the text keymap the compositor sent (`size` bytes of `fd`,
	/// NUL included). `None` without libxkbcommon or for a keymap it
	/// rejects.
	pub fn from_keymap(fd: OwnedFd, size: u32) -> Option<Self> {
		let lib = xkbcommon_option()?;
		let mut text = vec![0; size.checked_sub(1)? as usize];
		File::from(fd).read_exact_at(&mut text, 0).ok()?;
		let text = CString::new(text).ok()?;
		// SAFETY: plain constructor.
		let context =
			NonNull::new(unsafe { (lib.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS) })?;
		// SAFETY: `context` is live and `text` NUL-terminated.
		let keymap = NonNull::new(unsafe {
			(lib.xkb_keymap_new_from_string)(
				context.as_ptr(),
				text.as_ptr(),
				xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
				xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
			)
		});
		let Some(keymap) = keymap else {
			// SAFETY: created above, released once.
			unsafe { (lib.xkb_context_unref)(context.as_ptr()) };
			return None;
		};
		// SAFETY: `keymap` is live.
		let Some(state) = NonNull::new(unsafe { (lib.xkb_state_new)(keymap.as_ptr()) }) else {
			// SAFETY: created above, released once.
			unsafe {
				(lib.xkb_keymap_unref)(keymap.as_ptr());
				(lib.xkb_context_unref)(context.as_ptr());
			}
			return None;
		};
		let compose = compose(context);
		Some(Self { lib, context, keymap, state, compose })
	}

	/// Applies the compositor's modifier and layout state.
	pub fn set_modifiers(&self, depressed: u32, latched: u32, locked: u32, group: u32) {
		// SAFETY: `state` is live.
		unsafe {
			(self.lib.xkb_state_update_mask)(
				self.state.as_ptr(),
				depressed,
				latched,
				locked,
				0,
				0,
				group,
			);
		}
	}

	/// The physical modifiers in effect.
	pub fn held(&self) -> Held {
		let active = |name: &CStr| {
			// SAFETY: `state` is live and `name` NUL-terminated.
			unsafe {
				(self.lib.xkb_state_mod_name_is_active)(
					self.state.as_ptr(),
					name.as_ptr(),
					xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
				) > 0
			}
		};
		Held {
			shift: active(c"Shift"),
			ctrl:  active(c"Control"),
			alt:   active(c"Mod1"),
			meta:  active(c"Mod4"),
		}
	}

	/// Whether evdev key `code` auto-repeats.
	pub fn repeats(&self, code: u32) -> bool {
		// SAFETY: `keymap` is live; any code is accepted.
		unsafe { (self.lib.xkb_keymap_key_repeats)(self.keymap.as_ptr(), code + EVDEV_OFFSET) != 0 }
	}

	/// The key symbol evdev key `code` produces in the current state.
	fn sym(&self, code: u32) -> xkb_keysym_t {
		// SAFETY: `state` is live; any code is accepted.
		unsafe { (self.lib.xkb_state_key_get_one_sym)(self.state.as_ptr(), code + EVDEV_OFFSET) }
	}

	/// The printable character of `sym`.
	fn printable(&self, sym: xkb_keysym_t) -> Option<char> {
		// SAFETY: pure function.
		let ch = char::from_u32(unsafe { (self.lib.xkb_keysym_to_utf32)(sym) })?;
		(ch != '\0' && !ch.is_control()).then_some(ch)
	}

	/// Logical key of evdev key `code`, like the macOS host's: named keys,
	/// then the printable character with Shift applied and other modifiers
	/// ignored (`charactersIgnoringModifiers`), then [`Key::Other`] with the
	/// `kVK_*` code.
	pub fn key(&self, code: u32, held: Held) -> Key {
		if let Some(key) = named(self.sym(code)) {
			return key;
		}
		let keycode = code + EVDEV_OFFSET;
		// SAFETY: `state` is live; any code is accepted.
		let layout = unsafe { (self.lib.xkb_state_key_get_layout)(self.state.as_ptr(), keycode) };
		let mut syms: *const xkb_keysym_t = ptr::null();
		// SAFETY: `keymap` is live and `syms` writable; the array it points
		// to belongs to the keymap.
		let count = unsafe {
			(self.lib.xkb_keymap_key_get_syms_by_level)(
				self.keymap.as_ptr(),
				keycode,
				layout,
				u32::from(held.shift),
				&mut syms,
			)
		};
		let base = (count > 0 && !syms.is_null())
			// SAFETY: `count` > 0 symbols live at `syms`.
			.then(|| unsafe { *syms })
			.and_then(|sym| self.printable(sym));
		base.map_or_else(|| Key::Other(virtual_key(code)), Key::Char)
	}

	/// `NSEvent.characters` of evdev key `code`: what it types with every
	/// modifier but Control applied (so `AltGr` characters count), the
	/// control character of Return/Tab/Delete/Escape, or the
	/// `NSFunctionKey` character of navigation and function keys; empty for
	/// modifiers and dead keys.
	pub fn characters(&self, code: u32, key: Key) -> String {
		let sym = self.sym(code);
		if let Some(ch) = self.printable(sym) {
			return String::from(ch);
		}
		conventions::named_characters(key)
			.or_else(|| {
				(keysyms::F1..=keysyms::F35)
					.contains(&sym)
					.then(|| conventions::function_key_characters(sym - keysyms::F1 + 1))
					.flatten()
			})
			.map(String::from)
			.unwrap_or_default()
	}

	/// The text evdev key `code` types into a field, through compose
	/// sequences (dead keys first).
	pub fn typed(&mut self, code: u32) -> Typed {
		let sym = self.sym(code);
		let dead = self.dead_character(sym);
		if let Some(compose) = &mut self.compose {
			let lib = compose.lib;
			// SAFETY: `state` is live.
			let fed = unsafe { (lib.xkb_compose_state_feed)(compose.state.as_ptr(), sym) };
			if fed == xkb_compose_feed_result::XKB_COMPOSE_FEED_ACCEPTED {
				// SAFETY: as above.
				let status = unsafe { (lib.xkb_compose_state_get_status)(compose.state.as_ptr()) };
				match status {
					xkb_compose_status::XKB_COMPOSE_COMPOSING => {
						if let Some(ch) = dead {
							compose.keys.push(ch);
						}
						return Typed::Composing(compose.keys.clone());
					},
					xkb_compose_status::XKB_COMPOSE_COMPOSED => {
						compose.keys.clear();
						let text = utf8(|buffer, size| {
							// SAFETY: `buffer` has `size` writable bytes.
							unsafe {
								(lib.xkb_compose_state_get_utf8)(compose.state.as_ptr(), buffer, size)
							}
						});
						// SAFETY: as above.
						unsafe { (lib.xkb_compose_state_reset)(compose.state.as_ptr()) };
						return if text.is_empty() {
							Typed::Nothing
						} else {
							Typed::Text(text)
						};
					},
					xkb_compose_status::XKB_COMPOSE_CANCELLED => {
						compose.keys.clear();
						// SAFETY: as above.
						unsafe { (lib.xkb_compose_state_reset)(compose.state.as_ptr()) };
						return Typed::Nothing;
					},
					xkb_compose_status::XKB_COMPOSE_NOTHING => {},
				}
			}
		}
		let (lib, state) = (self.lib, self.state);
		let text = utf8(|buffer, size| {
			// SAFETY: `state` is live and `buffer` has `size` writable bytes.
			unsafe { (lib.xkb_state_key_get_utf8)(state.as_ptr(), code + EVDEV_OFFSET, buffer, size) }
		});
		let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
		if text.is_empty() {
			Typed::Nothing
		} else {
			Typed::Text(text)
		}
	}

	/// Forgets a compose sequence in progress (focus moved, or the key was
	/// consumed as a shortcut).
	pub fn reset_compose(&mut self) {
		if let Some(compose) = &mut self.compose {
			compose.keys.clear();
			// SAFETY: `state` is live.
			unsafe { (compose.lib.xkb_compose_state_reset)(compose.state.as_ptr()) };
		}
	}

	/// The spacing character of dead-key symbol `sym` (`dead_acute` → ´),
	/// else its own character.
	fn dead_character(&self, sym: xkb_keysym_t) -> Option<char> {
		let spacing = match sym {
			keysyms::dead_grave => '`',
			keysyms::dead_acute => '´',
			keysyms::dead_circumflex => '^',
			keysyms::dead_tilde => '~',
			keysyms::dead_macron => '¯',
			keysyms::dead_breve => '˘',
			keysyms::dead_abovedot => '˙',
			keysyms::dead_diaeresis => '¨',
			keysyms::dead_abovering => '˚',
			keysyms::dead_doubleacute => '˝',
			keysyms::dead_caron => 'ˇ',
			keysyms::dead_cedilla => '¸',
			keysyms::dead_ogonek => '˛',
			_ => return self.printable(sym),
		};
		Some(spacing)
	}
}

/// The locale's compose table and a fresh sequence state, if both load.
fn compose(context: NonNull<xkb_context>) -> Option<Compose> {
	let lib = xkbcommon_compose_option()?;
	let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
		.into_iter()
		.find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
		.unwrap_or_else(|| String::from("C"));
	let locale = CString::new(locale).ok()?;
	// SAFETY: `context` is live and `locale` NUL-terminated.
	let table = NonNull::new(unsafe {
		(lib.xkb_compose_table_new_from_locale)(
			context.as_ptr(),
			locale.as_ptr(),
			xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
		)
	})?;
	// SAFETY: `table` is live.
	let state = NonNull::new(unsafe {
		(lib.xkb_compose_state_new)(
			table.as_ptr(),
			xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS,
		)
	});
	let Some(state) = state else {
		// SAFETY: created above, released once.
		unsafe { (lib.xkb_compose_table_unref)(table.as_ptr()) };
		return None;
	};
	Some(Compose { lib, table, state, keys: String::new() })
}

/// The UTF-8 text an xkb `*_get_utf8` call writes.
fn utf8(get: impl Fn(*mut c_char, usize) -> i32) -> String {
	let mut buffer = [0u8; 64];
	let written = get(buffer.as_mut_ptr().cast(), buffer.len());
	let len = usize::try_from(written).unwrap_or(0).min(buffer.len() - 1);
	String::from_utf8_lossy(&buffer[..len]).into_owned()
}

/// The named [`Key`] of key symbol `sym`.
const fn named(sym: xkb_keysym_t) -> Option<Key> {
	Some(match sym {
		keysyms::Return | keysyms::KP_Enter | keysyms::ISO_Enter => Key::Enter,
		keysyms::Escape => Key::Escape,
		keysyms::Tab | keysyms::ISO_Left_Tab | keysyms::KP_Tab => Key::Tab,
		keysyms::BackSpace => Key::Backspace,
		keysyms::Delete | keysyms::KP_Delete => Key::Delete,
		keysyms::Left | keysyms::KP_Left => Key::Left,
		keysyms::Right | keysyms::KP_Right => Key::Right,
		keysyms::Up | keysyms::KP_Up => Key::Up,
		keysyms::Down | keysyms::KP_Down => Key::Down,
		keysyms::Home | keysyms::KP_Home => Key::Home,
		keysyms::End | keysyms::KP_End => Key::End,
		keysyms::Prior | keysyms::KP_Prior => Key::PageUp,
		keysyms::Next | keysyms::KP_Next => Key::PageDown,
		keysyms::space | keysyms::KP_Space => Key::Space,
		_ => return None,
	})
}

/// The `kVK_*` code of evdev key `code` (`linux/input-event-codes.h`),
/// for keys without a logical [`Key`]. Ctrl and the Super key swap roles
/// like the modifiers do (Ctrl is the shortcut key).
const fn virtual_key(code: u32) -> u16 {
	match code {
		29 => vk::COMMAND,
		97 => vk::RIGHT_COMMAND,
		42 => vk::SHIFT,
		54 => vk::RIGHT_SHIFT,
		56 => vk::OPTION,
		100 => vk::RIGHT_OPTION,
		125 => vk::CONTROL,
		126 => vk::RIGHT_CONTROL,
		58 => vk::CAPS_LOCK,
		127 => vk::CONTEXT_MENU,
		110 | 138 => vk::HELP,
		59..=68 => vk::FUNCTION_KEYS[(code - 59) as usize],
		87 => vk::F11,
		88 => vk::F12,
		183..=190 => vk::FUNCTION_KEYS[(code - 183 + 12) as usize],
		_ => vk::UNKNOWN,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn modifier_and_function_codes_map_like_the_pc_hosts() {
		assert_eq!(virtual_key(29), vk::COMMAND, "left Ctrl is the shortcut key");
		assert_eq!(virtual_key(125), vk::CONTROL, "Super plays macOS Control");
		assert_eq!(virtual_key(59), vk::F1);
		assert_eq!(virtual_key(88), vk::F12);
		assert_eq!(virtual_key(183), vk::F13);
		assert_eq!(virtual_key(190), vk::F20);
		assert_eq!(virtual_key(1_000), vk::UNKNOWN);
	}

	#[test]
	fn keypad_navigation_names_its_keys() {
		assert_eq!(named(keysyms::KP_Enter), Some(Key::Enter));
		assert_eq!(named(keysyms::ISO_Left_Tab), Some(Key::Tab), "Shift+Tab is still Tab");
		assert_eq!(named(keysyms::KP_Next), Some(Key::PageDown));
		assert_eq!(named(keysyms::a), None);
	}
}
