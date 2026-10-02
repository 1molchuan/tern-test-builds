//! [`Shortcut`]: one key chord as keymaps spell it (`ctrl+shift+t`,
//! `cmd+/`, `alt+f5`, `cmd+digit_1`), and the chords a key press may mean
//! ([`Shortcut::pressed`]).

use std::{fmt, str::FromStr};

use smallvec::SmallVec;

use super::{Key, Modifiers, Physical};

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

/// Physical keys of the main block: name (W3C `code` in snake case),
/// `kVK_ANSI_*` code and the US character, for the
/// keycap.
const PHYSICAL: [(&str, u16, char); 48] = [
	("key_a", 0x00, 'a'),
	("key_s", 0x01, 's'),
	("key_d", 0x02, 'd'),
	("key_f", 0x03, 'f'),
	("key_h", 0x04, 'h'),
	("key_g", 0x05, 'g'),
	("key_z", 0x06, 'z'),
	("key_x", 0x07, 'x'),
	("key_c", 0x08, 'c'),
	("key_v", 0x09, 'v'),
	("intl_backslash", 0x0a, '§'),
	("key_b", 0x0b, 'b'),
	("key_q", 0x0c, 'q'),
	("key_w", 0x0d, 'w'),
	("key_e", 0x0e, 'e'),
	("key_r", 0x0f, 'r'),
	("key_y", 0x10, 'y'),
	("key_t", 0x11, 't'),
	("digit_1", 0x12, '1'),
	("digit_2", 0x13, '2'),
	("digit_3", 0x14, '3'),
	("digit_4", 0x15, '4'),
	("digit_6", 0x16, '6'),
	("digit_5", 0x17, '5'),
	("equal", 0x18, '='),
	("digit_9", 0x19, '9'),
	("digit_7", 0x1a, '7'),
	("minus", 0x1b, '-'),
	("digit_8", 0x1c, '8'),
	("digit_0", 0x1d, '0'),
	("bracket_right", 0x1e, ']'),
	("key_o", 0x1f, 'o'),
	("key_u", 0x20, 'u'),
	("bracket_left", 0x21, '['),
	("key_i", 0x22, 'i'),
	("key_p", 0x23, 'p'),
	("key_l", 0x25, 'l'),
	("key_j", 0x26, 'j'),
	("quote", 0x27, '\''),
	("key_k", 0x28, 'k'),
	("semicolon", 0x29, ';'),
	("backslash", 0x2a, '\\'),
	("comma", 0x2b, ','),
	("slash", 0x2c, '/'),
	("key_n", 0x2d, 'n'),
	("key_m", 0x2e, 'm'),
	("period", 0x2f, '.'),
	("backquote", 0x32, '`'),
];

/// Letters, sliced into keycaps.
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// Digits, sliced into keycaps.
const DIGITS: &str = "0123456789";
/// ASCII punctuation (and `§`, the ISO key's) with its keycap.
const SYMBOLS: [(char, &str); 33] = [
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
	('!', "!"),
	('@', "@"),
	('#', "#"),
	('$', "$"),
	('%', "%"),
	('^', "^"),
	('&', "&"),
	('*', "*"),
	('(', "("),
	(')', ")"),
	('_', "_"),
	('+', "+"),
	('{', "{"),
	('}', "}"),
	('|', "|"),
	(':', ":"),
	('"', "\""),
	('<', "<"),
	('>', ">"),
	('?', "?"),
	('~', "~"),
	('§', "§"),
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
/// A character (the layout's
/// character, case-folded: [`Key::Char`]), a named key, or a physical key
/// ([`Key::Other`] with its `kVK_*` code: function keys and the main
/// block's `digit_1`, `key_a`, `bracket_left`, …).
///
/// Parsed from `+`-joined modifiers (`ctrl`/`control`,
/// `alt`/`opt`/`option`, `shift`, `cmd`/`command`/`super`/`meta`) and one
/// key: any single character (`a`, `1`, `/`, `+`, `é`; `plus` names `+`,
/// and `cmd++` is `cmd+plus`), a named key (`enter`, `escape`, `tab`,
/// `backspace`, `delete`, `left`/`right`/`up`/`down`, `home`, `end`,
/// `page_up`, `page_down`, `space`), a physical key (`digit_1`, `key_a`,
/// `minus`, `equal`, `bracket_left`, `quote`, `intl_backslash`, …: W3C
/// `code` names in snake case) or `f1`–`f20`;
/// case-insensitive. Characters are what the
/// layout types, never a US reading: `ctrl+shift+2` is the key typing `2`
/// with ⌃⇧ held, and `cmd+plus` needs a key typing `+` without Shift.
/// [`Display`](fmt::Display) prints the canonical form, which parses back.
///
/// # Example
/// ```
/// use stencil_ui::{Key, KeyPress, Modifiers, Physical, Shortcut};
/// let tab: Shortcut = "ctrl+shift+2".parse().unwrap();
/// // Turkish Q: ⌃⇧2 reports `'`, from the key typing `2` alone.
/// let press = KeyPress {
/// 	key:      Key::Char('\''),
/// 	mods:     Modifiers { ctrl: true, shift: true, ..Modifiers::default() },
/// 	physical: Physical { code: Some(0x13), unshifted: Some('2') },
/// };
/// assert!(Shortcut::pressed(&press).any(|chord| chord == tab));
/// assert_eq!(tab.caps(), ["⌃", "⇧", "2"]);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
	/// The key (see the type docs).
	pub key:  Key,
	/// The held modifiers; `right_alt` is always false.
	pub mods: Modifiers,
}

/// A key press as keymaps match it ([`Shortcut::pressed`]); a key event's
/// is [`Event::key_press`](super::Event::key_press).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPress {
	/// The key: a character with Shift applied (`charactersIgnoringModifiers`).
	pub key:      Key,
	/// The held modifiers.
	pub mods:     Modifiers,
	/// Which key it was and what it types alone.
	pub physical: Physical,
}

impl KeyPress {
	/// `key` with `mods` held, its physical key unknown (synthesized
	/// presses).
	pub fn new(key: Key, mods: Modifiers) -> Self {
		Self { key, mods, physical: Physical::default() }
	}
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
	/// The chords `press` may mean, in the order a keymap tries them: its
	/// physical key, the character it typed, then the character its key
	/// types alone. So on Turkish Q ⌃⇧3, which types `^`, is `ctrl+shift+^`
	/// if bound, else `ctrl+shift+3`; on AZERTY ⌘ on the key typing `&` is
	/// `cmd+digit_1` if bound, else `cmd+&`.
	/// Modifiers stay as held (Shift too); either Option key is `alt`.
	pub fn pressed(press: &KeyPress) -> impl Iterator<Item = Self> + use<> {
		let mods = Modifiers { right_alt: false, ..press.mods };
		let Physical { code, unshifted } = press.physical;
		let keys =
			[code.map(Key::Other), Some(fold(&press.key)), unshifted.map(|c| fold(&Key::Char(c)))];
		let mut chords = SmallVec::<[Self; 3]>::new();
		for key in keys.into_iter().flatten() {
			let chord = Self { key, mods };
			if !chords.contains(&chord) {
				chords.push(chord);
			}
		}
		chords.into_iter()
	}

	/// The chord a shortcut recorder writes for `press`: the modifiers as
	/// held (either Option key is `alt`) with the character the key types
	/// alone, so ⌃⇧2 records `ctrl+shift+2` whatever ⇧2 types, else the key
	/// pressed. `None` for a non-character key without a keycap: a modifier
	/// alone, or a key no binding can name.
	pub fn recorded(press: &KeyPress) -> Option<Self> {
		let key = match (&press.key, press.physical.unshifted) {
			(Key::Char(_), Some(c)) => fold(&Key::Char(c)),
			(key, _) => fold(key),
		};
		if !matches!(key, Key::Char(_)) {
			keycap(&key)?;
		}
		Some(Self { key, mods: Modifiers { right_alt: false, ..press.mods } })
	}

	/// The chord as keycaps in macOS order (`["⌃", "⇧", "T"]`); a physical
	/// key shows its US keycap. A character no keycap is known for shows as
	/// `?`.
	pub fn caps(&self) -> Vec<&'static str> {
		let m = self.mods;
		let mut caps: Vec<&'static str> =
			[(m.ctrl, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (m.meta, "⌘")]
				.into_iter()
				.filter_map(|(held, glyph)| held.then_some(glyph))
				.collect();
		caps.push(keycap(&self.key).unwrap_or("?"));
		caps
	}
}

/// `key` as bindings spell it: characters case-folded, a typed space the
/// Space key.
fn fold(key: &Key) -> Key {
	match *key {
		Key::Char(' ') => Key::Space,
		Key::Char(c) => {
			let mut lower = c.to_lowercase();
			match (lower.next(), lower.next()) {
				(Some(l), None) => Key::Char(l),
				_ => Key::Char(c),
			}
		},
		ref other => other.clone(),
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
		Key::Other(code) => match FUNCTION_KEYS.iter().position(|&f| f == code) {
			Some(i) => Some(FUNCTION_CAPS[i]),
			None => PHYSICAL
				.iter()
				.find(|&&(_, at, _)| at == code)
				.and_then(|&(.., us)| keycap(&Key::Char(us))),
		},
		ref named => NAMED
			.iter()
			.find(|(k, ..)| k == named)
			.map(|&(.., cap)| cap),
	}
}

/// The key named `name` (lowercase).
fn parse_key(name: &str) -> Option<Key> {
	let mut chars = name.chars();
	if let (Some(c), None) = (chars.next(), chars.next()) {
		return Some(fold(&Key::Char(c)));
	}
	if name == "plus" {
		return Some(Key::Char('+'));
	}
	if let Some((key, ..)) = NAMED
		.iter()
		.find(|(_, canonical, aliases, _)| *canonical == name || aliases.contains(&name))
	{
		return Some(key.clone());
	}
	if let Some(&(_, code, _)) = PHYSICAL.iter().find(|&&(physical, ..)| physical == name) {
		return Some(Key::Other(code));
	}
	let n: usize = name.strip_prefix('f')?.parse().ok()?;
	let code = FUNCTION_KEYS.get(n.checked_sub(1)?)?;
	Some(Key::Other(*code))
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
		let key = parse_key(key).ok_or_else(|| ShortcutError::UnknownKey(key.to_owned()))?;
		Ok(Self { key, mods: held })
	}
}

impl fmt::Display for Shortcut {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let m = self.mods;
		for (held, name) in
			[(m.ctrl, "ctrl+"), (m.alt, "alt+"), (m.shift, "shift+"), (m.meta, "cmd+")]
		{
			if held {
				f.write_str(name)?;
			}
		}
		match self.key {
			Key::Char('+') => f.write_str("plus"),
			Key::Char(c) => write!(f, "{c}"),
			Key::Other(code) => {
				if let Some(i) = FUNCTION_KEYS.iter().position(|&k| k == code) {
					write!(f, "f{}", i + 1)
				} else if let Some(&(name, ..)) = PHYSICAL.iter().find(|&&(_, at, _)| at == code) {
					f.write_str(name)
				} else {
					write!(f, "code{code}")
				}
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

	/// The chords of a press of `key` at `code` typing `unshifted` alone.
	fn chords(key: char, mods: Modifiers, code: u16, unshifted: char) -> Vec<String> {
		let physical = Physical { code: Some(code), unshifted: Some(unshifted) };
		Shortcut::pressed(&KeyPress { key: Key::Char(key), mods, physical })
			.map(|s| s.to_string())
			.collect()
	}

	#[test]
	fn presses_try_the_physical_key_then_the_typed_then_the_unshifted_character() {
		let cs = mods(true, false, true, false);
		// US: ⌃⇧1 types `!` on the key typing `1`.
		assert_eq!(chords('!', cs, 0x12, '1'), [
			"ctrl+shift+digit_1",
			"ctrl+shift+!",
			"ctrl+shift+1"
		]);
		// Turkish Q: ⌃⇧3 types `^` on the same key; never read as US ⇧6.
		assert_eq!(chords('^', cs, 0x14, '3'), [
			"ctrl+shift+digit_3",
			"ctrl+shift+^",
			"ctrl+shift+3"
		]);
		// AZERTY: ⌘ on the key typing `&` alone.
		assert_eq!(chords('&', mods(false, false, false, true), 0x12, '&'), ["cmd+digit_1", "cmd+&"]);
		// Letters fold; Shift stays held.
		assert_eq!(chords('T', cs, 0x11, 't'), ["ctrl+shift+key_t", "ctrl+shift+t"]);
		// Either Option key; a typed space is the Space key.
		let right = Modifiers { right_alt: true, ..mods(false, true, false, false) };
		assert_eq!(chords('z', right, 0x06, 'z'), ["alt+key_z", "alt+z"]);
		let space = KeyPress::new(Key::Char(' '), mods(true, false, false, false));
		assert_eq!(Shortcut::pressed(&space).collect::<Vec<_>>(), [parse("ctrl+space")]);
	}

	#[test]
	fn recording_keeps_the_unshifted_character_and_skips_bare_modifiers() {
		let record = |key, mods, code, unshifted| {
			let physical = Physical { code: Some(code), unshifted };
			Shortcut::recorded(&KeyPress { key, mods, physical }).map(|s| s.to_string())
		};
		let cs = mods(true, false, true, false);
		// Turkish Q ⌃⇧2 types `'`: the binding names the digit, as the defaults
		// do.
		assert_eq!(record(Key::Char('\''), cs, 0x13, Some('2')).as_deref(), Some("ctrl+shift+2"));
		assert_eq!(record(Key::Char('T'), cs, 0x11, Some('t')).as_deref(), Some("ctrl+shift+t"));
		assert_eq!(record(Key::Left, cs, 0x7b, None).as_deref(), Some("ctrl+shift+left"));
		// ⌘ held alone (kVK_Command) names no key.
		assert_eq!(record(Key::Other(0x37), mods(false, false, false, true), 0x37, None), None);
	}

	#[test]
	fn characters_are_the_layouts_never_a_us_reading() {
		assert_ne!(parse("cmd+plus"), parse("cmd+shift+="));
		assert_eq!(parse("cmd+plus"), parse("cmd++"));
		assert_eq!(parse("ctrl+shift+é").key, Key::Char('é'));
		// Where only ⇧ types `+`, ⇧⌘ on it is not `cmd+plus`.
		let bigger = parse("cmd+plus");
		assert!(
			!chords('+', mods(false, false, true, true), 0x15, '4').contains(&bigger.to_string())
		);
	}

	#[test]
	fn modifiers_must_match_exactly() {
		let pressed =
			|mods| Shortcut::pressed(&KeyPress::new(Key::Char('a'), mods)).collect::<Vec<_>>();
		assert_eq!(pressed(mods(true, false, false, true)), [parse("ctrl+cmd+a")]);
		assert!(!pressed(mods(false, false, false, false)).contains(&parse("ctrl+a")));
	}

	#[test]
	fn names_aliases_and_case_parse_to_one_shortcut_that_prints_back() {
		assert_eq!(parse("Control+Option+Return"), parse("ctrl+alt+enter"));
		assert_eq!(parse("Super+Arrow_Left"), parse("cmd+left"));
		assert_eq!(parse("F5").key, Key::Other(0x60));
		assert_eq!(parse("cmd+Digit_1").key, Key::Other(0x12));
		for s in [
			"ctrl+alt+shift+cmd+f12",
			"cmd+/",
			"shift+enter",
			"ctrl+page_down",
			"alt+-",
			"shift+cmd+=",
			"cmd+plus",
			"cmd+digit_1",
			"ctrl+minus",
		] {
			assert_eq!(parse(s).to_string(), s);
			assert_eq!(parse(&parse(s).to_string()), parse(s));
		}
	}

	#[test]
	fn bad_strings_say_what_is_wrong() {
		assert_eq!("".parse::<Shortcut>(), Err(ShortcutError::MissingKey));
		assert_eq!("ctrl+shift".parse::<Shortcut>(), Err(ShortcutError::MissingKey));
		assert_eq!(
			"hyper+a".parse::<Shortcut>(),
			Err(ShortcutError::UnknownModifier("hyper".into()))
		);
		assert_eq!("ctrl+f21".parse::<Shortcut>(), Err(ShortcutError::UnknownKey("f21".into())));
		assert_eq!(
			"ctrl+digit_x".parse::<Shortcut>(),
			Err(ShortcutError::UnknownKey("digit_x".into()))
		);
	}

	#[test]
	fn keycaps_follow_macos_modifier_order() {
		assert_eq!(parse("cmd+alt+shift+b").caps(), ["⌥", "⇧", "⌘", "B"]);
		assert_eq!(parse("ctrl+shift+-").caps(), ["⌃", "⇧", "−"]);
		assert_eq!(parse("ctrl+shift+f2").caps(), ["⌃", "⇧", "F2"]);
		assert_eq!(parse("cmd+digit_1").caps(), ["⌘", "1"]);
		assert_eq!(parse("cmd+plus").caps(), ["⌘", "+"]);
		assert_eq!(parse("home").caps(), ["↖"]);
	}
}
