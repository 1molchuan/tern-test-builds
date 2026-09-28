//! Key and paste encoding: what bytes a key press or paste sends to the
//! program, xterm style.

/// A key the terminal can encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
	/// A printable character, already shifted by the keyboard layout.
	Char(char),
	/// Return.
	Enter,
	/// Escape.
	Escape,
	/// Tab (shift-tab is `Tab` with `shift`).
	Tab,
	/// Backspace.
	Backspace,
	/// Forward delete.
	Delete,
	/// Left arrow.
	Left,
	/// Right arrow.
	Right,
	/// Up arrow.
	Up,
	/// Down arrow.
	Down,
	/// Home.
	Home,
	/// End.
	End,
	/// Page up.
	PageUp,
	/// Page down.
	PageDown,
	/// Insert.
	Insert,
	/// Function key F1–F20.
	F(u8),
}

/// Modifier keys held with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[allow(clippy::struct_excessive_bools, reason = "one flag per physical modifier key")]
pub struct Mods {
	/// Shift.
	pub shift: bool,
	/// Control.
	pub ctrl:  bool,
	/// Alt / Option: prefixes ESC.
	pub alt:   bool,
	/// Command / Super: never encoded (left to app shortcuts).
	pub meta:  bool,
}

impl Mods {
	/// xterm's modifier parameter (`1 + shift + 2·alt + 4·ctrl`); 1 = none.
	const fn param(self) -> u8 {
		1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
	}
}

/// The bytes `key` with `mods` sends, or `None` when it has no terminal
/// encoding (Command combinations, unknown function keys). `app_cursor` is
/// DECCKM (arrows, Home and End send SS3 sequences).
#[must_use]
pub fn encode_key(key: KeyCode, mods: Mods, app_cursor: bool) -> Option<Vec<u8>> {
	if mods.meta {
		return None;
	}
	let alt_prefixed = |bytes: &[u8]| {
		let mut out = Vec::with_capacity(bytes.len() + 1);
		if mods.alt {
			out.push(0x1b);
		}
		out.extend_from_slice(bytes);
		out
	};
	let bytes = match key {
		KeyCode::Char(c) => return Some(encode_char(c, mods)),
		KeyCode::Enter => alt_prefixed(b"\r"),
		KeyCode::Escape => alt_prefixed(b"\x1b"),
		KeyCode::Tab if mods.shift => b"\x1b[Z".to_vec(),
		KeyCode::Tab => alt_prefixed(b"\t"),
		KeyCode::Backspace if mods.ctrl => alt_prefixed(b"\x08"),
		KeyCode::Backspace => alt_prefixed(b"\x7f"),
		KeyCode::Up => cursor_key(b'A', mods, app_cursor),
		KeyCode::Down => cursor_key(b'B', mods, app_cursor),
		KeyCode::Right => cursor_key(b'C', mods, app_cursor),
		KeyCode::Left => cursor_key(b'D', mods, app_cursor),
		KeyCode::Home => cursor_key(b'H', mods, app_cursor),
		KeyCode::End => cursor_key(b'F', mods, app_cursor),
		KeyCode::Insert => tilde_key(2, mods),
		KeyCode::Delete => tilde_key(3, mods),
		KeyCode::PageUp => tilde_key(5, mods),
		KeyCode::PageDown => tilde_key(6, mods),
		KeyCode::F(n @ 1..=4) => ss3_key(b"PQRS"[usize::from(n - 1)], mods),
		KeyCode::F(n @ 5..=20) => {
			/// `CSI n ~` codes of F5–F20.
			const CODES: [u8; 16] = [15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34];
			tilde_key(CODES[usize::from(n - 5)], mods)
		},
		KeyCode::F(_) => return None,
	};
	Some(bytes)
}

/// A character key: control codes for ctrl combinations, ESC prefix for
/// alt.
fn encode_char(c: char, mods: Mods) -> Vec<u8> {
	let mut out = Vec::with_capacity(5);
	if mods.alt {
		out.push(0x1b);
	}
	match mods.ctrl.then(|| control_code(c)).flatten() {
		Some(code) => out.push(code),
		None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
	}
	out
}

/// The C0 code ctrl+`c` sends, if any.
const fn control_code(c: char) -> Option<u8> {
	match c {
		'a'..='z' => Some(c as u8 - b'a' + 1),
		'A'..='Z' => Some(c as u8 - b'A' + 1),
		'@' | ' ' | '2' => Some(0),
		'[' | '3' => Some(0x1b),
		'\\' | '4' => Some(0x1c),
		']' | '5' => Some(0x1d),
		'^' | '~' | '6' => Some(0x1e),
		'_' | '/' | '7' => Some(0x1f),
		'?' | '8' => Some(0x7f),
		_ => None,
	}
}

/// Arrows, Home, End: `CSI x`, `SS3 x` in app mode, `CSI 1;m x` modified.
fn cursor_key(final_byte: u8, mods: Mods, app_cursor: bool) -> Vec<u8> {
	match mods.param() {
		1 if app_cursor => vec![0x1b, b'O', final_byte],
		1 => vec![0x1b, b'[', final_byte],
		m => format!("\x1b[1;{m}{}", final_byte as char).into_bytes(),
	}
}

/// F1–F4: `SS3 x`, `CSI 1;m x` modified.
fn ss3_key(final_byte: u8, mods: Mods) -> Vec<u8> {
	match mods.param() {
		1 => vec![0x1b, b'O', final_byte],
		m => format!("\x1b[1;{m}{}", final_byte as char).into_bytes(),
	}
}

/// Editing and function keys: `CSI n ~`, `CSI n;m ~` modified.
fn tilde_key(code: u8, mods: Mods) -> Vec<u8> {
	match mods.param() {
		1 => format!("\x1b[{code}~").into_bytes(),
		m => format!("\x1b[{code};{m}~").into_bytes(),
	}
}

/// The bytes a paste of `text` sends.
///
/// Bracketed: wrapped in `ESC [200~`/`ESC [201~` with ESC removed (so the
/// paste cannot end itself early). Otherwise newlines become carriage
/// returns, like typed Enter.
#[must_use]
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
	if bracketed {
		let mut out = Vec::with_capacity(text.len() + 12);
		out.extend_from_slice(b"\x1b[200~");
		out.extend(text.bytes().filter(|&b| b != 0x1b));
		out.extend_from_slice(b"\x1b[201~");
		out
	} else {
		text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Modifiers from flags.
	const fn mods(shift: bool, ctrl: bool, alt: bool) -> Mods {
		Mods { shift, ctrl, alt, meta: false }
	}

	/// Encodes without app cursor mode.
	fn enc(key: KeyCode, m: Mods) -> Option<Vec<u8>> {
		encode_key(key, m, false)
	}

	#[test]
	fn arrows_follow_cursor_mode_unless_modified() {
		let none = Mods::default();
		assert_eq!(encode_key(KeyCode::Up, none, false).unwrap(), b"\x1b[A");
		assert_eq!(encode_key(KeyCode::Up, none, true).unwrap(), b"\x1bOA");
		assert_eq!(encode_key(KeyCode::Left, none, true).unwrap(), b"\x1bOD");
		assert_eq!(encode_key(KeyCode::Home, none, true).unwrap(), b"\x1bOH");
		assert_eq!(encode_key(KeyCode::End, none, false).unwrap(), b"\x1b[F");
		let ctrl = mods(false, true, false);
		assert_eq!(encode_key(KeyCode::Right, ctrl, true).unwrap(), b"\x1b[1;5C");
		assert_eq!(enc(KeyCode::Down, mods(true, false, true)).unwrap(), b"\x1b[1;4B");
	}

	#[test]
	fn characters_with_ctrl_and_alt() {
		let ctrl = mods(false, true, false);
		assert_eq!(enc(KeyCode::Char('c'), ctrl).unwrap(), [0x03]);
		assert_eq!(enc(KeyCode::Char('C'), ctrl).unwrap(), [0x03]);
		assert_eq!(enc(KeyCode::Char('['), ctrl).unwrap(), [0x1b]);
		assert_eq!(enc(KeyCode::Char(' '), ctrl).unwrap(), [0x00]);
		assert_eq!(enc(KeyCode::Char('x'), mods(false, false, true)).unwrap(), b"\x1bx");
		assert_eq!(enc(KeyCode::Char('c'), mods(false, true, true)).unwrap(), [0x1b, 0x03]);
		assert_eq!(enc(KeyCode::Char('é'), Mods::default()).unwrap(), "é".as_bytes());
		assert_eq!(enc(KeyCode::Char('é'), ctrl).unwrap(), "é".as_bytes());
	}

	#[test]
	fn editing_and_function_keys() {
		let none = Mods::default();
		assert_eq!(enc(KeyCode::Tab, mods(true, false, false)).unwrap(), b"\x1b[Z");
		assert_eq!(enc(KeyCode::Tab, none).unwrap(), b"\t");
		assert_eq!(enc(KeyCode::Enter, none).unwrap(), b"\r");
		assert_eq!(enc(KeyCode::Backspace, none).unwrap(), [0x7f]);
		assert_eq!(enc(KeyCode::Backspace, mods(false, false, true)).unwrap(), [0x1b, 0x7f]);
		assert_eq!(enc(KeyCode::Delete, none).unwrap(), b"\x1b[3~");
		assert_eq!(enc(KeyCode::PageUp, mods(true, false, false)).unwrap(), b"\x1b[5;2~");
		assert_eq!(enc(KeyCode::F(1), none).unwrap(), b"\x1bOP");
		assert_eq!(enc(KeyCode::F(4), mods(true, false, false)).unwrap(), b"\x1b[1;2S");
		assert_eq!(enc(KeyCode::F(5), none).unwrap(), b"\x1b[15~");
		assert_eq!(enc(KeyCode::F(12), mods(false, true, false)).unwrap(), b"\x1b[24;5~");
		assert_eq!(enc(KeyCode::F(0), none), None);
		assert_eq!(enc(KeyCode::F(21), none), None);
		assert_eq!(enc(KeyCode::Char('c'), Mods { meta: true, ..none }), None);
	}

	#[test]
	fn paste_brackets_or_converts_newlines() {
		assert_eq!(encode_paste("a\r\nb\nc", false), b"a\rb\rc");
		assert_eq!(encode_paste("a\n\x1b[201~b", true), b"\x1b[200~a\n[201~b\x1b[201~");
	}
}
