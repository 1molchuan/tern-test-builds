//! [`Shortcut`]: one key chord as keymaps spell it (`ctrl+shift+t`,
//! `cmd+/`, `alt+f5`), normalized so a key event and a parsed binding
//! compare equal.

use std::{fmt, str::FromStr};

use super::{Key, Modifiers};

/// The macOS key codes of F1–F20 (`kVK_F1`…), which every host reports its
/// function keys as ([`Key::Other`]).
const FUNCTION_KEYS: [u16; 20] = [
	0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f, 0x69, 0x6b, 0x71, 0x6a,
	0x40, 0x4f, 0x50, 0x5a,
];

/// Keycaps of the function keys, by number minus one.
const FUNCTION_CAPS: [&str; 20] = [
	"F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
	"F16", "F17", "F18", "F19", "F20",
];

/// Characters Shift types on a US layout, with the key's own character: a
/// host may report ⌃⇧1 as `!` or as `1`.
const SHIFTED: [(char, char); 21] = [
	('!', '1'),
	('@', '2'),
	('#', '3'),
	('$', '4'),
	('%', '5'),
	('^', '6'),
	('&', '7'),
	('*', '8'),
	('(', '9'),
	(')', '0'),
	('_', '-'),
	('+', '='),
	('{', '['),
	('}', ']'),
	('|', '\\'),
	(':', ';'),
	('"', '\''),
	('<', ','),
	('>', '.'),
	('?', '/'),
	('~', '`'),
];

/// Letters, sliced into keycaps.
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// Digits, sliced into keycaps.
const DIGITS: &str = "0123456789";
/// Unshifted US punctuation and its keycap.
const SYMBOLS: [(char, &str); 11] = [
	('-', "−"),
	('=', "="),
	('[', "["),
	(']', "]"),
	('\\', "\\"),
	(';', ";"),
	('\'', "'"),
	(',', ","),
	('.', "."),
	('/', "/"),
	('`', "`"),
];

/// Named keys: canonical name, other accepted names, keycap.
const NAMED: [(Key, &str, &[&str], &str); 14] = [
	(Key::Enter, "enter", &["return"], "↵"),
	(Key::Escape, "escape", &["esc"], "⎋"),
	(Key::Tab, "tab", &[], "⇥"),
	(Key::Backspace, "backspace", &[], "⌫"),
	(Key::Delete, "delete", &["del"], "⌦"),
	(Key::Left, "left", &["arrow_left"], "←"),
	(Key::Right, "right", &["arrow_right"], "→"),
	(Key::Up, "up", &["arrow_up"], "↑"),
	(Key::Down, "down", &["arrow_down"], "↓"),
	(Key::Home, "home", &[], "↖"),
	(Key::End, "end", &[], "↘"),
	(Key::PageUp, "page_up", &["pageup"], "⇞"),
	(Key::PageDown, "page_down", &["pagedown"], "⇟"),
	(Key::Space, "space", &[], "Space"),
];

/// A key with exactly these modifiers held.
///
/// [`Shortcut::new`] folds the ways hosts report one chord into one value:
/// letters are lowercase, a US-shifted character becomes its key plus
/// Shift (`!` is ⇧1, `+` is ⇧=), a typed space is [`Key::Space`], and
/// which Option key is held does not count. Parsed from `+`-joined
/// modifiers (`ctrl`/`control`, `alt`/`opt`/`option`, `shift`,
/// `cmd`/`command`/`super`/`meta`) and one key: a character (`a`, `1`,
/// `/`; `plus` and `minus` name those keys), a named key (`enter`,
/// `escape`, `tab`, `backspace`, `delete`, `left`/`right`/`up`/`down`,
/// `home`, `end`, `page_up`, `page_down`, `space`) or `f1`–`f20`;
/// case-insensitive. [`Display`](fmt::Display) prints the canonical form,
/// which parses back.
///
/// # Example
/// ```
/// use stencil_ui::{Key, Modifiers, Shortcut};
/// let tab: Shortcut = "ctrl+shift+1".parse().unwrap();
/// let pressed = Modifiers { ctrl: true, shift: true, ..Modifiers::default() };
/// assert_eq!(Shortcut::new(&Key::Char('!'), pressed), tab);
/// assert_eq!(tab.caps(), ["⌃", "⇧", "1"]);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
	/// The key, normalized (see the type docs).
	pub key:  Key,
	/// The held modifiers; `right_alt` is always false.
	pub mods: Modifiers,
}

/// Why a shortcut string does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutError {
	/// The string names no key (empty, or modifiers only).
	MissingKey,
	/// A part before the key is not a modifier.
	UnknownModifier(String),
	/// The last part is not a key name.
	UnknownKey(String),
}

impl fmt::Display for ShortcutError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::MissingKey => f.write_str("names no key"),
			Self::UnknownModifier(part) => write!(f, "unknown modifier `{part}`"),
			Self::UnknownKey(part) => write!(f, "unknown key `{part}`"),
		}
	}
}

impl std::error::Error for ShortcutError {}

impl Shortcut {
	/// The chord a key event of `key` with `mods` presses (normalized).
	pub fn new(key: &Key, mods: Modifiers) -> Self {
		let mut mods = Modifiers { right_alt: false, ..mods };
		let key = match *key {
			Key::Char(' ') => Key::Space,
			Key::Char(c) => match SHIFTED.iter().find(|&&(shifted, _)| shifted == c) {
				Some(&(_, base)) => {
					mods.shift = true;
					Key::Char(base)
				},
				None => Key::Char(c.to_ascii_lowercase()),
			},
			ref other => other.clone(),
		};
		Self { key, mods }
	}

	/// The chord as keycaps in macOS order (`["⌃", "⇧", "T"]`). A character
	/// no keycap is known for shows as `?` (parsed shortcuts never have one).
	pub fn caps(&self) -> Vec<&'static str> {
		let m = self.mods;
		let mut caps: Vec<&'static str> = [(m.ctrl, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (m.meta, "⌘")]
			.into_iter()
			.filter_map(|(held, glyph)| held.then_some(glyph))
			.collect();
		caps.push(keycap(&self.key).unwrap_or("?"));
		caps
	}
}

/// The keycap of `key`, when it has one.
fn keycap(key: &Key) -> Option<&'static str> {
	let slice = |set: &'static str, c: char| {
		let upper = c.to_ascii_uppercase();
		set.find(upper).map(|i| &set[i..i + upper.len_utf8()])
	};
	match *key {
		Key::Char(c) if c.is_ascii_alphabetic() => slice(LETTERS, c),
		Key::Char(c) if c.is_ascii_digit() => slice(DIGITS, c),
		Key::Char(c) => SYMBOLS.iter().find(|&&(s, _)| s == c).map(|&(_, cap)| cap),
		Key::Other(code) => FUNCTION_KEYS
			.iter()
			.position(|&f| f == code)
			.map(|i| FUNCTION_CAPS[i]),
		ref named => NAMED.iter().find(|(k, ..)| k == named).map(|&(.., cap)| cap),
	}
}

/// The key named `name` (lowercase), with the Shift a `plus` implies.
fn parse_key(name: &str) -> Option<(Key, bool)> {
	let mut chars = name.chars();
	if let (Some(c), None) = (chars.next(), chars.next()) {
		let known = c.is_ascii_alphanumeric()
			|| SYMBOLS.iter().any(|&(s, _)| s == c)
			|| SHIFTED.iter().any(|&(s, _)| s == c);
		return known.then(|| {
			let Shortcut { key, mods } = Shortcut::new(&Key::Char(c), Modifiers::default());
			(key, mods.shift)
		});
	}
	match name {
		"plus" => return Some((Key::Char('='), true)),
		"minus" => return Some((Key::Char('-'), false)),
		_ => {},
	}
	if let Some((key, ..)) = NAMED
		.iter()
		.find(|(_, canonical, aliases, _)| *canonical == name || aliases.contains(&name))
	{
		return Some((key.clone(), false));
	}
	let n: usize = name.strip_prefix('f')?.parse().ok()?;
	let code = FUNCTION_KEYS.get(n.checked_sub(1)?)?;
	Some((Key::Other(*code), false))
}

/// The flag of `held` that modifier name `part` (lowercase) sets.
fn modifier<'a>(held: &'a mut Modifiers, part: &str) -> Option<&'a mut bool> {
	Some(match part {
		"ctrl" | "control" => &mut held.ctrl,
		"alt" | "opt" | "option" => &mut held.alt,
		"shift" => &mut held.shift,
		"cmd" | "command" | "super" | "meta" => &mut held.meta,
		_ => return None,
	})
}

impl FromStr for Shortcut {
	type Err = ShortcutError;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let s = s.trim().to_lowercase();
		// `cmd++` names the `+` key like `cmd+plus`.
		let (mods, key) = match s.strip_suffix("++") {
			Some(rest) => (rest, "+"),
			None if s == "+" => ("", "+"),
			None => s.rsplit_once('+').unwrap_or(("", s.as_str())),
		};
		let mut held = Modifiers::default();
		for part in mods.split('+').filter(|part| !part.is_empty()) {
			let flag = modifier(&mut held, part)
				.ok_or_else(|| ShortcutError::UnknownModifier(part.to_owned()))?;
			*flag = true;
		}
		if key.is_empty() || modifier(&mut Modifiers::default(), key).is_some() {
			return Err(ShortcutError::MissingKey);
		}
		let (key, shift) = parse_key(key).ok_or_else(|| ShortcutError::UnknownKey(key.to_owned()))?;
		held.shift |= shift;
		Ok(Self { key, mods: held })
	}
}

impl fmt::Display for Shortcut {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let m = self.mods;
		for (held, name) in [(m.ctrl, "ctrl+"), (m.alt, "alt+"), (m.shift, "shift+"), (m.meta, "cmd+")] {
			if held {
				f.write_str(name)?;
			}
		}
		match self.key {
			Key::Char(c) => write!(f, "{c}"),
			Key::Other(code) => match FUNCTION_KEYS.iter().position(|&k| k == code) {
				Some(i) => write!(f, "f{}", i + 1),
				None => write!(f, "code{code}"),
			},
			ref named => {
				let name = NAMED
					.iter()
					.find(|(k, ..)| k == named)
					.map_or("?", |&(_, name, ..)| name);
				f.write_str(name)
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(s: &str) -> Shortcut {
		s.parse().unwrap_or_else(|err| panic!("{s}: {err}"))
	}

	#[expect(clippy::fn_params_excessive_bools, reason = "one flag per modifier key")]
	const fn mods(ctrl: bool, alt: bool, shift: bool, meta: bool) -> Modifiers {
		Modifiers { shift, ctrl, alt, meta, right_alt: false }
	}

	#[test]
	fn events_match_bindings_however_the_host_reports_the_key() {
		let tab = parse("ctrl+shift+1");
		assert_eq!(Shortcut::new(&Key::Char('!'), mods(true, false, true, false)), tab);
		assert_eq!(Shortcut::new(&Key::Char('1'), mods(true, false, true, false)), tab);
		assert_eq!(Shortcut::new(&Key::Char('T'), mods(true, false, true, false)), parse("ctrl+shift+t"));
		// `+` is ⇧=: `cmd+plus`, `cmd++` and `cmd+shift+=` are one chord.
		let bigger = Shortcut::new(&Key::Char('+'), mods(false, false, false, true));
		assert_eq!(bigger, parse("cmd+plus"));
		assert_eq!(bigger, parse("cmd++"));
		assert_eq!(bigger, parse("cmd+shift+="));
		assert_ne!(bigger, parse("cmd+="));
		// Either Option key.
		let right = Modifiers { right_alt: true, ..mods(false, true, false, false) };
		assert_eq!(Shortcut::new(&Key::Char('z'), right), parse("alt+z"));
		assert_eq!(Shortcut::new(&Key::Char(' '), mods(true, false, false, false)), parse("ctrl+space"));
	}

	#[test]
	fn modifiers_must_match_exactly() {
		assert_ne!(Shortcut::new(&Key::Char('a'), mods(true, false, false, true)), parse("cmd+a"));
		assert_ne!(Shortcut::new(&Key::Char('a'), mods(false, false, false, false)), parse("ctrl+a"));
	}

	#[test]
	fn names_aliases_and_case_parse_to_one_shortcut_that_prints_back() {
		assert_eq!(parse("Control+Option+Return"), parse("ctrl+alt+enter"));
		assert_eq!(parse("Super+Arrow_Left"), parse("cmd+left"));
		assert_eq!(parse("F5").key, Key::Other(0x60));
		for s in ["ctrl+alt+shift+cmd+f12", "cmd+/", "shift+enter", "ctrl+page_down", "alt+-", "shift+cmd+="] {
			assert_eq!(parse(s).to_string(), s);
			assert_eq!(parse(&parse(s).to_string()), parse(s));
		}
	}

	#[test]
	fn bad_strings_say_what_is_wrong() {
		assert_eq!("".parse::<Shortcut>(), Err(ShortcutError::MissingKey));
		assert_eq!("ctrl+shift".parse::<Shortcut>(), Err(ShortcutError::MissingKey));
		assert_eq!("hyper+a".parse::<Shortcut>(), Err(ShortcutError::UnknownModifier("hyper".into())));
		assert_eq!("ctrl+f21".parse::<Shortcut>(), Err(ShortcutError::UnknownKey("f21".into())));
		assert_eq!("ctrl+é".parse::<Shortcut>(), Err(ShortcutError::UnknownKey("é".into())));
	}

	#[test]
	fn keycaps_follow_macos_modifier_order() {
		assert_eq!(parse("cmd+alt+shift+b").caps(), ["⌥", "⇧", "⌘", "B"]);
		assert_eq!(parse("ctrl+shift+-").caps(), ["⌃", "⇧", "−"]);
		assert_eq!(parse("ctrl+shift+f2").caps(), ["⌃", "⇧", "F2"]);
		assert_eq!(parse("home").caps(), ["↖"]);
	}
}
