//! The seat's keyboard through xkbcommon: the keymap the compositor sends
//! (Wayland) or the X server's XKB keyboard (through libxkbcommon-x11), the
//! modifier and layout state the server reports, compose (dead key)
//! sequences from the locale's table, and the translation of evdev key
//! codes into [`Key`], `NSEvent.characters` and typed text.

use std::{
	ffi::{CStr, CString, c_char, c_void},
	fs::File,
	os::{fd::OwnedFd, unix::fs::FileExt},
	ptr::{self, NonNull},
};

use xkbcommon_dl::{
	XkbCommon, XkbCommonCompose, keysyms, x11::xkbcommon_x11_option, xkb_compose_compile_flags,
	xkb_compose_feed_result, xkb_compose_state, xkb_compose_state_flags, xkb_compose_status,
	xkb_compose_table, xkb_context, xkb_context_flags, xkb_keymap, xkb_keymap_compile_flags,
	xkb_keymap_format, xkb_keysym_t, xkb_state, xkb_state_component, xkbcommon_compose_option,
	xkbcommon_option,
};

use crate::{Key, conventions, conventions::Held, input::vk, keycodes};

/// Offset of xkb key codes over evdev codes.
const EVDEV_OFFSET: u32 = 8;

/// What a key press types once compose sequences are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
	/// Text to insert.
	Text(String),
	/// A dead key or compose sequence is in progress: its keys so far.
	Composing(String),
	/// A sequence was canceled, or the key types nothing.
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
		let mut text = vec![0; size.checked_sub(1)? as usize];
		if let Err(err) = File::from(fd).read_exact_at(&mut text, 0) {
			tracing::warn!(error = %err, size, "cannot read the keymap");
			return None;
		}
		let text = CString::new(text).ok()?;
		let (lib, context) = context()?;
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
			tracing::warn!(size, "the xkb library rejected the keymap");
			// SAFETY: created above, released once.
			unsafe { (lib.xkb_context_unref)(context.as_ptr()) };
			return None;
		};
		// SAFETY: `keymap` is live.
		let state = unsafe { (lib.xkb_state_new)(keymap.as_ptr()) };
		Self::assemble(lib, context, keymap, state)
	}

	/// The X server's keyboard `device` (XKB's core keyboard: its keymap and
	/// current state) on the `xcb_connection_t` `connection`, whose XKB
	/// extension this sets up. `None` without libxkbcommon(-x11) or XKB.
	pub fn from_x11(connection: NonNull<c_void>) -> Option<Self> {
		let Some(x11) = xkbcommon_x11_option() else {
			tracing::warn!("cannot load libxkbcommon-x11, the keyboard is unavailable");
			return None;
		};
		let conn = connection.as_ptr();
		let (mut major, mut minor, mut event, mut error) = (0, 0, 0, 0);
		// SAFETY: `conn` is a live connection; the outputs are writable.
		let set_up = unsafe {
			(x11.xkb_x11_setup_xkb_extension)(
				conn,
				xkbcommon_dl::x11::XKB_X11_MIN_MAJOR_XKB_VERSION,
				xkbcommon_dl::x11::XKB_X11_MIN_MINOR_XKB_VERSION,
				xkbcommon_dl::x11::xkb_x11_setup_xkb_extension_flags::XKB_X11_SETUP_XKB_EXTENSION_NO_FLAGS,
				&mut major,
				&mut minor,
				&mut event,
				&mut error,
			)
		};
		if set_up == 0 {
			tracing::warn!("the X server has no usable XKB extension");
			return None;
		}
		// SAFETY: `conn` is live with XKB set up.
		let device = unsafe { (x11.xkb_x11_get_core_keyboard_device_id)(conn) };
		if device < 0 {
			tracing::warn!("the X server has no core keyboard");
			return None;
		}
		let (lib, context) = context()?;
		// SAFETY: `context` and `conn` are live, `device` the core keyboard.
		let keymap = NonNull::new(unsafe {
			(x11.xkb_x11_keymap_new_from_device)(
				context.as_ptr(),
				conn,
				device,
				xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
			)
		});
		let Some(keymap) = keymap else {
			tracing::warn!(device, "cannot read the X server's keymap");
			// SAFETY: created above, released once.
			unsafe { (lib.xkb_context_unref)(context.as_ptr()) };
			return None;
		};
		// SAFETY: `keymap` and `conn` are live.
		let state = unsafe { (x11.xkb_x11_state_new_from_device)(keymap.as_ptr(), conn, device) };
		Self::assemble(lib, context, keymap, state)
	}

	/// A keyboard of `keymap` in `state` (`None` when it is null, which
	/// releases the rest).
	fn assemble(
		lib: &'static XkbCommon,
		context: NonNull<xkb_context>,
		keymap: NonNull<xkb_keymap>,
		state: *mut xkb_state,
	) -> Option<Self> {
		let Some(state) = NonNull::new(state) else {
			// SAFETY: created by the caller, released once.
			unsafe {
				(lib.xkb_keymap_unref)(keymap.as_ptr());
				(lib.xkb_context_unref)(context.as_ptr());
			}
			return None;
		};
		let compose = compose(context);
		Some(Self { lib, context, keymap, state, compose })
	}

	/// Applies the server's modifier state (depressed, latched and locked
	/// modifiers) and layout state (depressed, latched and locked layouts).
	pub fn set_modifiers(&self, mods: [u32; 3], layouts: [u32; 3]) {
		let [depressed, latched, locked] = mods;
		let [base, latched_layout, locked_layout] = layouts;
		// SAFETY: `state` is live.
		unsafe {
			(self.lib.xkb_state_update_mask)(
				self.state.as_ptr(),
				depressed,
				latched,
				locked,
				base,
				latched_layout,
				locked_layout,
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
	pub fn sym(&self, code: u32) -> xkb_keysym_t {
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
		self
			.level_char(code, u32::from(held.shift))
			.map_or_else(|| Key::Other(virtual_key(code).unwrap_or(vk::UNKNOWN)), Key::Char)
	}

	/// What evdev key `code` types with no modifier held in the current
	/// layout: the printable character of its level-0 key symbol (`None`
	/// for keys typing no character, dead keys included).
	pub fn unshifted(&self, code: u32) -> Option<char> {
		self.level_char(code, 0)
	}

	/// The printable character of evdev key `code`'s first key symbol at
	/// shift level `level` of the current layout.
	fn level_char(&self, code: u32, level: u32) -> Option<char> {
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
				level,
				&mut syms,
			)
		};
		(count > 0 && !syms.is_null())
			// SAFETY: `count` > 0 symbols live at `syms`.
			.then(|| unsafe { *syms })
			.and_then(|sym| self.printable(sym))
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

/// The xkbcommon library and a fresh context; `None` (logged) without them.
fn context() -> Option<(&'static XkbCommon, NonNull<xkb_context>)> {
	let Some(lib) = xkbcommon_option() else {
		tracing::warn!("cannot load libxkbcommon, the keyboard is unavailable");
		return None;
	};
	// SAFETY: plain constructor.
	let context =
		NonNull::new(unsafe { (lib.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS) });
	if context.is_none() {
		tracing::warn!("cannot create the xkb context");
	}
	Some((lib, context?))
}

/// The locale's compose table and a fresh sequence state, if both load.
fn compose(context: NonNull<xkb_context>) -> Option<Compose> {
	let Some(lib) = xkbcommon_compose_option() else {
		tracing::debug!("cannot load the xkb compose library, dead keys are unavailable");
		return None;
	};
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

/// The `kVK_*` code of the physical key at evdev key `code`
/// (`linux/input-event-codes.h`), whatever the layout. Ctrl and the Super
/// key swap roles like the modifiers do (Ctrl is the shortcut key).
pub fn virtual_key(code: u32) -> Option<u16> {
	keycodes::from_evdev(code).map(keycodes::pc_roles)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn modifier_and_function_codes_map_like_the_pc_hosts() {
		assert_eq!(virtual_key(29), Some(vk::COMMAND), "left Ctrl is the shortcut key");
		assert_eq!(virtual_key(125), Some(vk::CONTROL), "Super plays macOS Control");
		assert_eq!(virtual_key(59), Some(vk::F1));
		assert_eq!(virtual_key(88), Some(vk::F12));
		assert_eq!(virtual_key(183), Some(vk::F13));
		assert_eq!(virtual_key(190), Some(vk::F20));
		assert_eq!(virtual_key(1_000), None);
	}

	#[test]
	fn main_block_and_keypad_codes_are_physical_positions() {
		assert_eq!(virtual_key(2), Some(0x12), "KEY_1 is kVK_ANSI_1");
		assert_eq!(virtual_key(30), Some(0x00), "KEY_A is kVK_ANSI_A");
		assert_eq!(virtual_key(16), Some(0x0c), "KEY_Q is kVK_ANSI_Q (AZERTY's A)");
		assert_eq!(virtual_key(86), Some(vk::ISO_SECTION), "KEY_102ND");
		assert_eq!(virtual_key(79), Some(0x53), "KEY_KP1 is kVK_ANSI_Keypad1");
		assert_eq!(virtual_key(96), Some(vk::KEYPAD_ENTER));
		assert_eq!(virtual_key(57), Some(vk::SPACE));
	}

	#[test]
	fn keypad_navigation_names_its_keys() {
		assert_eq!(named(keysyms::KP_Enter), Some(Key::Enter));
		assert_eq!(named(keysyms::ISO_Left_Tab), Some(Key::Tab), "Shift+Tab is still Tab");
		assert_eq!(named(keysyms::KP_Next), Some(Key::PageDown));
		assert_eq!(named(keysyms::a), None);
	}
}
