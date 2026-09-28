//! Synthetic keyboard input and system drags in platform vocabulary.
//!
//! Shared by the headless session and the live window's control channel:
//! Playwright key combos, what macOS's standard key bindings make of a key
//! a single-line field did not consume, and the events of a scenario `drop`.

use stencil_platform::{
	DragData, DragKinds, DragOps, DropOp, EditCommand, Event, Key, Modifiers, Point,
};

/// The events a system drag carrying `data` sends as it enters the window
/// at `pos` and moves over it (the scenario's `drop`, before the drop);
/// the source allows `only` that operation, or any.
pub fn drag_in(pos: Point, data: &DragData, only: Option<DropOp>) -> [Event; 2] {
	let kinds = DragKinds {
		files: data.files.len() + data.blobs.len(),
		text:  data.text.is_some(),
		urls:  !data.urls.is_empty(),
	};
	let allowed = only.map_or(DragOps::ALL, DragOps::from);
	let mods = Modifiers::default();
	[Event::DragEnter { pos, kinds, allowed, mods }, Event::DragOver { pos, allowed, mods }]
}

/// The scenario `drop`'s error when the document rejected the drag at `pos`.
pub fn drop_rejected(pos: Point) -> String {
	format!("drop: rejected at {} {} (no DragOver handler accepted the drag)", pos.x, pos.y)
}

/// macOS virtual key codes (`kVK_F1` … `kVK_F12`) of the function keys, as
/// hosts report them in [`Key::Other`].
const FUNCTION_KEYS: [u16; 12] =
	[0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f];

/// [`parse_combo`] with the harness's error message.
///
/// # Errors
/// The combo names no known key or modifier.
pub fn combo(combo: &str) -> Result<(Key, Modifiers), String> {
	parse_combo(combo).ok_or_else(|| {
		format!("unknown key `{combo}` (Playwright names: Meta+k, Escape, ArrowLeft, F1, [, …)")
	})
}

/// Parses a Playwright-style combo (`Meta+k`, `cmd+shift+z`, `Escape`, `F1`,
/// `[`, `Shift++`) into a key and modifiers. Like
/// `charactersIgnoringModifiers`, a letter with Shift reports its uppercase
/// form.
pub fn parse_combo(combo: &str) -> Option<(Key, Modifiers)> {
	let (mods_part, key_name) = match combo.rsplit_once('+') {
		// `+` itself as the key (`Shift++` or `+`).
		Some((head, "")) => (head.strip_suffix('+').unwrap_or(head), "+"),
		Some((head, key)) => (head, key),
		None => ("", combo),
	};
	let mut mods = Modifiers::default();
	for part in mods_part.split('+').filter(|p| !p.is_empty()) {
		match part.to_ascii_lowercase().as_str() {
			"meta" | "cmd" | "command" | "controlormeta" => mods.cmd = true,
			"ctrl" | "control" => mods.ctrl = true,
			"alt" | "option" | "opt" => mods.alt = true,
			"shift" => mods.shift = true,
			_ => return None,
		}
	}
	let key = match key_name.to_ascii_lowercase().as_str() {
		"enter" | "return" => Key::Enter,
		"escape" | "esc" => Key::Escape,
		"tab" => Key::Tab,
		"backspace" => Key::Backspace,
		"delete" => Key::Delete,
		"arrowleft" | "left" => Key::Left,
		"arrowright" | "right" => Key::Right,
		"arrowup" | "up" => Key::Up,
		"arrowdown" | "down" => Key::Down,
		"home" => Key::Home,
		"end" => Key::End,
		"pageup" => Key::PageUp,
		"pagedown" => Key::PageDown,
		"space" | " " => Key::Space,
		f if f.len() > 1
			&& let Some(n) = f.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
			&& (1..=12).contains(&n) =>
		{
			Key::Other(FUNCTION_KEYS[n - 1])
		},
		_ => {
			let mut chars = key_name.chars();
			let ch = chars.next()?;
			if chars.next().is_some() {
				return None;
			}
			if ch.is_uppercase() {
				mods.shift = true;
			}
			return Some((shifted(ch, mods), mods));
		},
	};
	Some((key, mods))
}

/// The key a typed character presses, with Shift for uppercase letters.
pub fn typed_key(ch: char) -> (Key, Modifiers) {
	let key = match ch {
		' ' => Key::Space,
		'\n' => Key::Enter,
		'\t' => Key::Tab,
		c => Key::Char(c),
	};
	(key, Modifiers { shift: ch.is_uppercase(), ..Modifiers::default() })
}

/// `Key::Char` for `ch` as `charactersIgnoringModifiers` reports it: Shift
/// uppercases letters.
fn shifted(ch: char, mods: Modifiers) -> Key {
	if mods.shift {
		Key::Char(ch.to_uppercase().next().unwrap_or(ch))
	} else {
		Key::Char(ch.to_lowercase().next().unwrap_or(ch))
	}
}

/// The editing command macOS's standard key bindings map an unconsumed key
/// to in a single-line field.
pub const fn edit_command(key: Key, mods: Modifiers) -> Option<EditCommand> {
	let extend = mods.shift;
	Some(match key {
		Key::Backspace if mods.cmd => EditCommand::DeleteToLineStart,
		Key::Backspace if mods.alt => EditCommand::DeleteWordBackward,
		Key::Backspace => EditCommand::DeleteBackward,
		Key::Delete if mods.alt => EditCommand::DeleteWordForward,
		Key::Delete => EditCommand::DeleteForward,
		Key::Left if mods.cmd => EditCommand::MoveLineStart { extend },
		Key::Left if mods.alt => EditCommand::MoveWordLeft { extend },
		Key::Left => EditCommand::MoveLeft { extend },
		Key::Right if mods.cmd => EditCommand::MoveLineEnd { extend },
		Key::Right if mods.alt => EditCommand::MoveWordRight { extend },
		Key::Right => EditCommand::MoveRight { extend },
		Key::Up => EditCommand::MoveUp { extend },
		Key::Down => EditCommand::MoveDown { extend },
		Key::Home | Key::PageUp => EditCommand::MoveDocStart { extend },
		Key::End | Key::PageDown => EditCommand::MoveDocEnd { extend },
		Key::Enter => EditCommand::InsertNewline,
		Key::Tab => EditCommand::InsertTab,
		Key::Escape => EditCommand::Cancel,
		Key::Char('a' | 'A') if mods.cmd => EditCommand::SelectAll,
		Key::Char('c' | 'C') if mods.cmd => EditCommand::Copy,
		Key::Char('x' | 'X') if mods.cmd => EditCommand::Cut,
		Key::Char('v' | 'V') if mods.cmd => EditCommand::Paste,
		Key::Char('z' | 'Z') if mods.cmd && mods.shift => EditCommand::Redo,
		Key::Char('z' | 'Z') if mods.cmd => EditCommand::Undo,
		_ => return None,
	})
}

/// The text a printable key inserts (none with ⌘ or ⌃ held):
/// `NSEvent.characters`.
pub fn key_text(key: Key, mods: Modifiers) -> Option<String> {
	if mods.cmd || mods.ctrl {
		return None;
	}
	match key {
		Key::Space => Some(" ".to_owned()),
		Key::Char(c) if mods.shift => Some(c.to_uppercase().collect()),
		Key::Char(c) => Some(c.to_string()),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn combos_parse_like_playwright() {
		let cmd = Modifiers { cmd: true, ..Modifiers::default() };
		assert_eq!(parse_combo("Meta+k"), Some((Key::Char('k'), cmd)));
		let shift = Modifiers { shift: true, ..Modifiers::default() };
		assert_eq!(parse_combo("Shift++"), Some((Key::Char('+'), shift)));
		assert_eq!(parse_combo("K"), Some((Key::Char('K'), shift)));
		let redo = parse_combo("cmd+shift+z").and_then(|(k, m)| edit_command(k, m));
		assert_eq!(redo, Some(EditCommand::Redo));
		assert_eq!(parse_combo("Hyper+k"), None);
		assert_eq!(parse_combo("Escape"), Some((Key::Escape, Modifiers::default())));
	}
}
