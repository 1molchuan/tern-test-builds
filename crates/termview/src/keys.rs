//! What a key press in a focused grid does: encoded for the program, left to
//! the text input (typing, IME, paste), kept by the app (⌘ chords), copy, or
//! a page of scrollback.

use stencil_term::{Key as TermKey, KeyAction, KeyEvent, Mods, Terminal};
use stencil_ui::{Key, Modifiers};

/// What a key press in a grid does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
	/// Left to the app's shortcuts (⌘ chords, keys the host keeps).
	App,
	/// Left to the platform's text input (typed characters, IME, ⌘V paste),
	/// which fires `input`.
	Text,
	/// ⌘C (⌃⇧C off macOS): copy the selection.
	Copy,
	/// Encoded and sent to the program.
	Send(TermKey, Mods),
	/// Sent as is (macOS line-editing chords such as ⌘←).
	Bytes(&'static [u8]),
	/// ⇧`PageUp` / ⇧`PageDown`: a page of scrollback (positive: back in
	/// history).
	Page(i32),
}

/// Maps a key press to what the grid does with it. `composing`: an IME
/// composition is in progress (its keys belong to the input method).
pub fn press(key: &Key, mods: Modifiers, composing: bool) -> Press {
	let m = term_mods(mods);
	if mods.meta {
		return match key {
			Key::Char('c') if !mods.ctrl && !mods.alt && !mods.shift => Press::Copy,
			Key::Left if !mods.ctrl && !mods.alt && !mods.shift => Press::Bytes(b"\x01"),
			Key::Right if !mods.ctrl && !mods.alt && !mods.shift => Press::Bytes(b"\x05"),
			Key::Backspace => Press::Bytes(b"\x15"),
			_ => Press::App,
		};
	}
	if composing {
		return Press::Text;
	}
	let send = |code| Press::Send(code, m);
	// Elsewhere ⌃C is SIGINT, so copy and paste are ⌃⇧C / ⌃⇧V.
	let shifted_clipboard = !cfg!(target_os = "macos") && mods.ctrl && mods.shift;
	match key {
		Key::Char('c' | 'C') if shifted_clipboard => Press::Copy,
		Key::Char('v' | 'V') if shifted_clipboard => Press::App,
		Key::Char(c) if mods.ctrl => send(TermKey::Char(*c)),
		// Option+letter is Meta (ESC prefix); Option with digits and
		// punctuation types the layout's symbols (`@`, `[`, `|`, …).
		Key::Char(c) if mods.alt && c.is_ascii_alphabetic() => {
			let shift = if mods.shift { Mods::SHIFT } else { Mods::EMPTY };
			Press::Send(TermKey::Char(c.to_ascii_lowercase()), Mods::ALT | shift)
		},
		Key::Char(_) => Press::Text,
		Key::Space if mods.ctrl || mods.alt => send(TermKey::Char(' ')),
		Key::Space => Press::Text,
		Key::Enter => send(TermKey::Enter),
		Key::Escape => send(TermKey::Escape),
		Key::Tab => send(TermKey::Tab),
		Key::Backspace => send(TermKey::Backspace),
		Key::Delete => send(TermKey::Delete),
		// Option+←/→ move by word, like Terminal.app.
		Key::Left if mods.alt && !mods.ctrl && !mods.shift => {
			Press::Send(TermKey::Char('b'), Mods::ALT)
		},
		Key::Right if mods.alt && !mods.ctrl && !mods.shift => {
			Press::Send(TermKey::Char('f'), Mods::ALT)
		},
		Key::Left => send(TermKey::Left),
		Key::Right => send(TermKey::Right),
		Key::Up => send(TermKey::Up),
		Key::Down => send(TermKey::Down),
		Key::Home => send(TermKey::Home),
		Key::End => send(TermKey::End),
		Key::PageUp if mods.shift && !mods.ctrl && !mods.alt => Press::Page(1),
		Key::PageDown if mods.shift && !mods.ctrl && !mods.alt => Press::Page(-1),
		Key::PageUp => send(TermKey::PageUp),
		Key::PageDown => send(TermKey::PageDown),
		Key::Other(code) => function_key(*code).map_or(Press::App, |n| send(TermKey::F(n))),
	}
}

/// [`press`] with Option as Alt: when `option_as_alt`, Option with any
/// character (digits and punctuation too) sends it ESC-prefixed instead of
/// typing the layout's symbol.
pub fn press_with(key: &Key, mods: Modifiers, composing: bool, option_as_alt: bool) -> Press {
	match key {
		Key::Char(c) if option_as_alt && mods.alt && !mods.meta && !mods.ctrl && !composing => {
			let shift = if mods.shift { Mods::SHIFT } else { Mods::EMPTY };
			Press::Send(TermKey::Char(c.to_ascii_lowercase()), Mods::ALT | shift)
		},
		_ => press(key, mods, composing),
	}
}

/// The function key number of a macOS virtual key code (F1 stays the
/// command palette's).
#[cfg(target_os = "macos")]
const fn function_key(code: u16) -> Option<u8> {
	match code {
		0x78 => Some(2),
		0x63 => Some(3),
		0x76 => Some(4),
		0x60 => Some(5),
		0x61 => Some(6),
		0x62 => Some(7),
		0x64 => Some(8),
		0x65 => Some(9),
		0x6d => Some(10),
		0x67 => Some(11),
		0x6f => Some(12),
		_ => None,
	}
}

/// The function key number of a Windows virtual key code (`VK_F1`…`VK_F12`).
#[cfg(not(target_os = "macos"))]
#[expect(clippy::cast_possible_truncation, reason = "0x70..=0x7b minus 0x6f fits a u8")]
const fn function_key(code: u16) -> Option<u8> {
	if cfg!(windows) && code >= 0x70 && code <= 0x7b {
		Some((code - 0x6f) as u8)
	} else {
		None
	}
}

/// Presses and encodes `key` with `mods` (the shifted character of a letter
/// included, so legacy encoding sends `ESC B` for ⌥⇧B).
pub fn send_key(term: &mut Terminal, key: TermKey, mods: Mods) {
	let shifted_key = match key {
		TermKey::Char(c) if mods.contains(Mods::SHIFT) && c.is_ascii_lowercase() => {
			Some(c.to_ascii_uppercase())
		},
		_ => None,
	};
	let _ = term.key(&KeyEvent {
		key,
		mods,
		action: KeyAction::Press,
		shifted_key,
		base_layout_key: None,
		text: "",
	});
}

/// The terminal modifiers of a UI event (⌘ is never encoded).
pub const fn term_mods(mods: Modifiers) -> Mods {
	let mut out = Mods::EMPTY;
	if mods.shift {
		out.insert(Mods::SHIFT);
	}
	if mods.ctrl {
		out.insert(Mods::CTRL);
	}
	if mods.alt {
		out.insert(Mods::ALT);
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Modifiers from flags.
	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta }
	}

	const NONE: Modifiers = mods(false, false, false, false);
	const CTRL: Modifiers = mods(false, true, false, false);
	const ALT: Modifiers = mods(false, false, true, false);
	const META: Modifiers = mods(false, false, false, true);
	const SHIFT: Modifiers = mods(true, false, false, false);

	#[test]
	fn control_and_alt_chords_go_to_the_program() {
		let ctrl = Mods::CTRL;
		let alt = Mods::ALT;
		assert_eq!(press(&Key::Char('c'), CTRL, false), Press::Send(TermKey::Char('c'), ctrl));
		assert_eq!(press(&Key::Char('`'), CTRL, false), Press::Send(TermKey::Char('`'), ctrl));
		assert_eq!(press(&Key::Space, CTRL, false), Press::Send(TermKey::Char(' '), ctrl));
		assert_eq!(press(&Key::Char('b'), ALT, false), Press::Send(TermKey::Char('b'), alt));
		assert_eq!(
			press(&Key::Char('b'), mods(true, false, true, false), false),
			Press::Send(TermKey::Char('b'), alt | Mods::SHIFT)
		);
		assert_eq!(press(&Key::Left, ALT, false), Press::Send(TermKey::Char('b'), alt));
		assert_eq!(press(&Key::Right, ALT, false), Press::Send(TermKey::Char('f'), alt));
	}

	#[test]
	fn typing_is_left_to_the_text_input() {
		assert_eq!(press(&Key::Char('a'), NONE, false), Press::Text);
		assert_eq!(press(&Key::Char('a'), SHIFT, false), Press::Text);
		assert_eq!(press(&Key::Space, NONE, false), Press::Text);
		// Option+digit types the layout's symbol.
		assert_eq!(press(&Key::Char('2'), ALT, false), Press::Text);
		// While composing, even Enter and arrows belong to the IME.
		assert_eq!(press(&Key::Enter, NONE, true), Press::Text);
		assert_eq!(press(&Key::Left, NONE, true), Press::Text);
	}

	#[test]
	fn editing_and_navigation_keys_are_encoded() {
		let shift = Mods::SHIFT;
		assert_eq!(press(&Key::Enter, NONE, false), Press::Send(TermKey::Enter, Mods::EMPTY));
		assert_eq!(press(&Key::Escape, NONE, false), Press::Send(TermKey::Escape, Mods::EMPTY));
		assert_eq!(press(&Key::Tab, SHIFT, false), Press::Send(TermKey::Tab, shift));
		assert_eq!(press(&Key::Backspace, NONE, false), Press::Send(TermKey::Backspace, Mods::EMPTY));
		assert_eq!(press(&Key::Up, SHIFT, false), Press::Send(TermKey::Up, shift));
		assert_eq!(press(&Key::PageUp, NONE, false), Press::Send(TermKey::PageUp, Mods::EMPTY));
		assert_eq!(press(&Key::PageUp, SHIFT, false), Press::Page(1));
		assert_eq!(press(&Key::PageDown, SHIFT, false), Press::Page(-1));
	}

	#[test]
	fn command_chords_stay_with_the_app_except_copy_and_line_editing() {
		assert_eq!(press(&Key::Char('c'), META, false), Press::Copy);
		assert_eq!(press(&Key::Char('c'), mods(true, false, false, true), false), Press::App);
		assert_eq!(press(&Key::Char('k'), META, false), Press::App);
		assert_eq!(press(&Key::Char('v'), META, false), Press::App);
		assert_eq!(press(&Key::Char('t'), META, true), Press::App);
		assert_eq!(press(&Key::Left, META, false), Press::Bytes(b"\x01"));
		assert_eq!(press(&Key::Right, META, false), Press::Bytes(b"\x05"));
		assert_eq!(press(&Key::Backspace, META, false), Press::Bytes(b"\x15"));
		// ⌥⌘← and ⌃⌘→ are app chords (pane focus, split resizing).
		assert_eq!(press(&Key::Left, mods(false, false, true, true), false), Press::App);
		assert_eq!(press(&Key::Right, mods(false, true, false, true), false), Press::App);
		assert_eq!(press(&Key::Up, META, false), Press::App);
	}

	#[test]
	fn option_as_alt_sends_digits_and_punctuation_as_meta() {
		assert_eq!(press_with(&Key::Char('2'), ALT, false, true), Press::Send(TermKey::Char('2'), Mods::ALT));
		assert_eq!(press_with(&Key::Char('.'), ALT, false, true), Press::Send(TermKey::Char('.'), Mods::ALT));
		assert_eq!(press_with(&Key::Char('2'), ALT, false, false), Press::Text);
		// Composition and ⌘ chords are unaffected.
		assert_eq!(press_with(&Key::Char('e'), ALT, true, true), Press::Text);
		assert_eq!(press_with(&Key::Char('k'), mods(false, false, true, true), false, true), Press::App);
	}

	#[test]
	fn unknown_platform_keys_are_not_consumed() {
		// Modifier-only presses arrive as `Other` key codes.
		assert_eq!(press(&Key::Other(0x38), SHIFT, false), Press::App);
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn mac_function_keys_are_encoded_except_the_palettes_f1() {
		assert_eq!(press(&Key::Other(0x60), NONE, false), Press::Send(TermKey::F(5), Mods::EMPTY));
		assert_eq!(press(&Key::Other(0x6f), NONE, false), Press::Send(TermKey::F(12), Mods::EMPTY));
		assert_eq!(press(&Key::Other(0x7a), NONE, false), Press::App);
	}
}
