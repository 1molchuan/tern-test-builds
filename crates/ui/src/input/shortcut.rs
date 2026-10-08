//! [`Shortcut`]: one key chord as keymaps spell it (`ctrl+shift+t`,
//! `cmd+/`, `alt+f5`, `cmd+digit_1`) or a modifier key tapped alone (`cmd`),
//! and the chords a key press may mean, tried as its physical key and
//! characters, then as the US key at its position on layouts typing another
//! alphabet ([`Shortcut::pressed`]).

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

/// Keys outside the main block by their `kVK_*` code: name, other accepted
/// names, code, keycap. Every host reports a PC's Insert key as the Help
/// key, which sat there on Apple's extended keyboards.
const EDITING: [(&str, &[&str], u16, &str); 1] = [("insert", &["ins", "help"], 0x72, "Ins")];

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

/// No modifier held.
const NONE: Modifiers = Modifiers {
	shift:     false,
	ctrl:      false,
	alt:       false,
	meta:      false,
	right_alt: false,
};

/// Modifier keys: the flag each sets, the name a tap of it goes by
/// ([`Shortcut::tap`]), the `kVK_*` codes of its left and right keys, and
/// its keycap. Hosts report a modifier key by the role it plays, as they do
/// its flag: a PC's Ctrl key is `kVK_Command`, its flag `meta`.
const MODIFIER_KEYS: [(Modifiers, &str, u16, u16, &str); 4] = [
	(Modifiers { ctrl: true, ..NONE }, "ctrl", 0x3b, 0x3e, "⌃"),
	(Modifiers { alt: true, ..NONE }, "alt", 0x3a, 0x3d, "⌥"),
	(Modifiers { shift: true, ..NONE }, "shift", 0x38, 0x3c, "⇧"),
	(Modifiers { meta: true, ..NONE }, "cmd", 0x37, 0x36, "⌘"),
];

/// The [`MODIFIER_KEYS`] row of the key at `code`, on either side.
fn modifier_key(code: u16) -> Option<(Modifiers, &'static str, u16, u16, &'static str)> {
	MODIFIER_KEYS
		.iter()
		.find(|&&(_, _, left, right, _)| code == left || code == right)
		.copied()
}

/// A key with exactly these modifiers held.
///
/// A character (the layout's
/// character, case-folded: [`Key::Char`]), a named key, or a physical key
/// ([`Key::Other`] with its `kVK_*` code: function keys and the main
/// block's `digit_1`, `key_a`, `bracket_left`, …). A modifier named alone
/// (`cmd`, `shift`) is a tap of its key ([`Shortcut::tap`]): pressed and
/// released with nothing else, which keymaps put in sequences of taps
/// (`cmd>cmd`, ⌘ twice).
///
/// Parsed from `+`-joined modifiers (`ctrl`/`control`,
/// `alt`/`opt`/`option`, `shift`, `cmd`/`command`/`super`/`meta`) and one
/// key: any single character (`a`, `1`, `/`, `+`, `é`; `plus` names `+`,
/// and `cmd++` is `cmd+plus`), a named key (`enter`, `escape`, `tab`,
/// `backspace`, `delete`, `left`/`right`/`up`/`down`, `home`, `end`,
/// `page_up`, `page_down`, `space`, `insert`), a physical key (`digit_1`,
/// `key_a`, `minus`, `equal`, `bracket_left`, `quote`, `intl_backslash`, …: W3C
/// `code` names in snake case) or `f1`–`f20`;
/// case-insensitive. Characters are what the
/// layout types, never a US reading on a Latin layout: `ctrl+shift+2` is
/// the key typing `2` with ⌃⇧ held, and `cmd+plus` needs a key typing `+`
/// without Shift. Where the layout types a letter of another alphabet
/// (Cyrillic, Greek, …), a press also reads as the US character of its key
/// ([`KeyPress::us_char`]), as browsers and native apps read it: `cmd+t` is
/// ⌘ on the key typing Russian `е`.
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

	/// The character its key types alone on a US keyboard, where the layout
	/// types a letter of a non-Latin alphabet on it (`t` for the key typing
	/// Russian `е`, `[` for `х`): the reading shortcuts spelled in Latin
	/// characters match on Cyrillic, Greek, Hebrew, … layouts. `None` on
	/// Latin layouts (AZERTY, Dvorak, German, Turkish keep their own
	/// characters) and for keys outside the main block.
	pub fn us_char(&self) -> Option<char> {
		let typed = match self.key {
			Key::Char(c) => Some(c),
			_ => None,
		};
		[typed, self.physical.unshifted]
			.into_iter()
			.flatten()
			.any(non_latin_letter)
			.then(|| self.physical.us())
			.flatten()
	}

	/// The modifier this press is when its key is a modifier key and no
	/// other modifier is held (its own flag either way: hosts report it
	/// before or after its change, on its press and release alike); `None`
	/// for any other press. A modifier released alone after pressed alone
	/// is a tap ([`Shortcut::tap`]).
	pub fn lone_modifier(&self) -> Option<Modifiers> {
		let own = self.key.modifier()?;
		let m = self.mods;
		let other = (m.shift && !own.shift)
			|| (m.ctrl && !own.ctrl)
			|| (m.alt && !own.alt)
			|| (m.meta && !own.meta);
		(!other).then_some(own)
	}

	/// The key as code matching characters reads it on any layout: a
	/// non-Latin letter becomes its key's US character ([`KeyPress::us_char`];
	/// upper case where Shift made the letter so), every other key stays.
	pub fn latin_key(&self) -> Key {
		match (&self.key, self.us_char()) {
			(Key::Char(c), Some(us)) if c.is_uppercase() => Key::Char(us.to_ascii_uppercase()),
			(Key::Char(_), Some(us)) => Key::Char(us),
			(key, _) => key.clone(),
		}
	}
}

impl Physical {
	/// What the key types alone on a US ANSI keyboard (`t` for
	/// `kVK_ANSI_T`); `None` outside the main block or when the key is
	/// unknown.
	pub fn us(self) -> Option<char> {
		let code = self.code?;
		PHYSICAL
			.iter()
			.find(|&&(_, at, _)| at == code)
			.map(|&(.., us)| us)
	}
}

/// Whether `c` is a letter of an alphabet other than Latin (Cyrillic `е`,
/// Greek, Hebrew, Arabic, kana, …); Latin letters with diacritics (`é`, `ü`,
/// `ı`) and the accents of dead keys (`ˆ`) are not.
fn non_latin_letter(c: char) -> bool {
	c.is_alphabetic()
		&& !matches!(
			c,
			'\0'..='\u{36f}'
				| '\u{1e00}'..='\u{1eff}'
				| '\u{2c60}'..='\u{2c7f}'
				| '\u{a720}'..='\u{a7ff}'
				| '\u{ab30}'..='\u{ab6f}'
				| '\u{ff21}'..='\u{ff5a}'
		)
}

/// Why a shortcut string does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutError {
	/// The string names no key (empty, or modifiers ending in one:
	/// `ctrl+shift`).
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
	/// types alone; last, on a layout typing a non-Latin letter there, the
	/// US character of its key ([`KeyPress::us_char`]). So on Turkish Q
	/// ⌃⇧3, which types `^`, is `ctrl+shift+^` if bound, else
	/// `ctrl+shift+3`; on AZERTY ⌘ on the key typing `&` is `cmd+digit_1` if
	/// bound, else `cmd+&`; on Russian ⌘ on the key typing `е` is `cmd+е` if
	/// bound, else `cmd+t`. Modifiers stay as held (Shift too); either Option
	/// key is `alt`.
	pub fn pressed(press: &KeyPress) -> impl Iterator<Item = Self> + use<> {
		let mods = Modifiers { right_alt: false, ..press.mods };
		let Physical { code, unshifted } = press.physical;
		let keys = [
			code.map(Key::Other),
			Some(fold(&press.key)),
			unshifted.map(|c| fold(&Key::Char(c))),
			press.us_char().map(Key::Char),
		];
		let mut chords = SmallVec::<[Self; 4]>::new();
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
	/// pressed. A key typing a non-Latin letter records its US character
	/// ([`KeyPress::us_char`]: `cmd+t`, not `cmd+е`), which it matches on
	/// every layout. A modifier key with no modifier held is its tap, as a
	/// recorder passes a modifier released alone; held (going down) it is
	/// `None`, as is a non-character key without a keycap, which no binding
	/// can name.
	pub fn recorded(press: &KeyPress) -> Option<Self> {
		if let Some(flag) = press.key.modifier() {
			let held = Modifiers { right_alt: false, ..press.mods };
			return if held == NONE { Self::tap(flag) } else { None };
		}
		let key = match (&press.key, press.us_char().or(press.physical.unshifted)) {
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

	/// A tap of modifier `flag` (one of ⌃ ⌥ ⇧ ⌘ held): its key pressed and
	/// released with nothing else, which a binding names by the modifier
	/// alone (`cmd`). Its left key's code stands for either side's. `None`
	/// for no modifier or several.
	pub fn tap(flag: Modifiers) -> Option<Self> {
		let flag = Modifiers { right_alt: false, ..flag };
		MODIFIER_KEYS
			.iter()
			.find(|&&(f, ..)| f == flag)
			.map(|&(_, _, left, ..)| Self { key: Key::Other(left), mods: NONE })
	}

	/// The modifier this chord taps ([`Shortcut::tap`]); `None` for a chord
	/// on a key of its own.
	pub fn tapped(&self) -> Option<Modifiers> {
		if self.mods == NONE {
			self.key.modifier()
		} else {
			None
		}
	}
}

impl Key {
	/// The modifier this key sets, for a modifier key on either side
	/// ([`Key::Other`] at its `kVK_*` code, which hosts report by the
	/// modifier's role: a PC's Ctrl key is ⌘'s); `None` for every other key,
	/// Caps Lock and Fn among them.
	pub fn modifier(&self) -> Option<Modifiers> {
		let Self::Other(code) = *self else {
			return None;
		};
		modifier_key(code).map(|(flag, ..)| flag)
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
				.and_then(|&(.., us)| keycap(&Key::Char(us)))
				.or_else(|| {
					EDITING
						.iter()
						.find(|&&(.., at, _)| at == code)
						.map(|&(.., cap)| cap)
				})
				.or_else(|| modifier_key(code).map(|(.., cap)| cap)),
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
	if let Some(&(_, _, code, _)) = EDITING
		.iter()
		.find(|(canonical, aliases, ..)| *canonical == name || aliases.contains(&name))
	{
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
		if key.is_empty() {
			return Err(ShortcutError::MissingKey);
		}
		// A modifier alone is a tap of its key; after others it names none.
		let mut tapped = NONE;
		if let Some(flag) = modifier(&mut tapped, key) {
			*flag = true;
			return match held {
				NONE => Self::tap(tapped).ok_or(ShortcutError::MissingKey),
				_ => Err(ShortcutError::MissingKey),
			};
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
				} else if let Some(&(name, ..)) = EDITING.iter().find(|&&(.., at, _)| at == code) {
					f.write_str(name)
				} else if let Some((_, name, ..)) = modifier_key(code) {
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
	fn non_latin_letters_also_read_as_the_us_key_after_the_layouts_own() {
		let cmd = mods(false, false, false, true);
		// Russian: ⌘ on the key typing `е` (US T), ⌘⇧ on the one typing `х`
		// (US [).
		assert_eq!(chords('е', cmd, 0x11, 'е'), ["cmd+key_t", "cmd+е", "cmd+t"]);
		assert_eq!(chords('Х', mods(false, false, true, true), 0x21, 'х'), [
			"shift+cmd+bracket_left",
			"shift+cmd+х",
			"shift+cmd+["
		]);
		// Greek ⌃⇧ on the key typing `κ` (US K), as PCs report Ctrl.
		assert_eq!(chords('Κ', mods(false, false, true, true), 0x28, 'κ'), [
			"shift+cmd+key_k",
			"shift+cmd+κ",
			"shift+cmd+k"
		]);
		// Latin layouts keep their own characters: AZERTY's `a` on US Q,
		// Dvorak's `y` on US T, German `ü` on US [, Turkish `ı` on US I.
		assert_eq!(chords('a', cmd, 0x0c, 'a'), ["cmd+key_q", "cmd+a"]);
		assert_eq!(chords('y', cmd, 0x11, 'y'), ["cmd+key_t", "cmd+y"]);
		assert_eq!(chords('ü', cmd, 0x21, 'ü'), ["cmd+bracket_left", "cmd+ü"]);
		assert_eq!(chords('ı', cmd, 0x22, 'ı'), ["cmd+key_i", "cmd+ı"]);
		// Without a physical key there is no US reading.
		let synthesized = KeyPress::new(Key::Char('е'), cmd);
		assert_eq!(Shortcut::pressed(&synthesized).collect::<Vec<_>>(), [parse("cmd+е")]);
	}

	#[test]
	fn a_binding_spelled_in_the_layouts_letter_wins_over_the_us_reading() {
		let cmd = mods(false, false, false, true);
		let press = KeyPress {
			key:      Key::Char('е'),
			mods:     cmd,
			physical: Physical { code: Some(0x11), unshifted: Some('е') },
		};
		let bound = [(parse("cmd+t"), "us"), (parse("cmd+е"), "russian")];
		let first = Shortcut::pressed(&press).find_map(|chord| {
			bound
				.iter()
				.find(|(s, _)| *s == chord)
				.map(|&(_, name)| name)
		});
		assert_eq!(first, Some("russian"));
		let us_only =
			Shortcut::pressed(&press).find_map(|chord| (chord == bound[0].0).then_some("us"));
		assert_eq!(us_only, Some("us"));
	}

	#[test]
	fn latin_key_reads_non_latin_letters_as_their_us_keys() {
		let press = |key, code, unshifted| KeyPress {
			key,
			mods: mods(false, false, false, true),
			physical: Physical { code: Some(code), unshifted: Some(unshifted) },
		};
		assert_eq!(press(Key::Char('с'), 0x08, 'с').latin_key(), Key::Char('c'));
		assert_eq!(press(Key::Char('С'), 0x08, 'с').latin_key(), Key::Char('C'));
		assert_eq!(press(Key::Char('х'), 0x21, 'х').us_char(), Some('['));
		assert_eq!(press(Key::Char('q'), 0x00, 'q').latin_key(), Key::Char('q'), "AZERTY Q on US A");
		assert_eq!(press(Key::Char('ö'), 0x29, 'ö').us_char(), None);
		assert_eq!(press(Key::Enter, 0x24, 'е').latin_key(), Key::Enter);
	}

	#[test]
	fn recording_keeps_the_unshifted_character_and_taps_modifiers_released_alone() {
		let record = |key, mods, code, unshifted| {
			let physical = Physical { code: Some(code), unshifted };
			Shortcut::recorded(&KeyPress { key, mods, physical }).map(|s| s.to_string())
		};
		let cs = mods(true, false, true, false);
		// Turkish Q ⌃⇧2 types `'`: the binding names the digit, as the defaults
		// do.
		assert_eq!(record(Key::Char('\''), cs, 0x13, Some('2')).as_deref(), Some("ctrl+shift+2"));
		assert_eq!(record(Key::Char('T'), cs, 0x11, Some('t')).as_deref(), Some("ctrl+shift+t"));
		// Russian: the key typing `е` records as US T, which it matches on
		// every layout.
		assert_eq!(record(Key::Char('Е'), cs, 0x11, Some('е')).as_deref(), Some("ctrl+shift+t"));
		assert_eq!(record(Key::Left, cs, 0x7b, None).as_deref(), Some("ctrl+shift+left"));
		// ⌘ held alone (kVK_Command) names no key; released alone it taps.
		assert_eq!(record(Key::Other(0x37), mods(false, false, false, true), 0x37, None), None);
		assert_eq!(record(Key::Other(0x36), NONE, 0x36, None).as_deref(), Some("cmd"));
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
	fn a_modifier_alone_is_a_tap_of_either_of_its_keys() {
		for s in ["ctrl", "alt", "shift", "cmd"] {
			assert_eq!(parse(s).to_string(), s);
			assert_eq!(parse(s).tapped(), parse(&format!("{s}+a")).mods.into());
		}
		assert_eq!(parse("Command"), parse("cmd"));
		assert_eq!(parse("cmd").caps(), ["⌘"]);
		// Hosts report either ⌘ key (and a PC's Ctrl) as ⌘'s role.
		let right = Shortcut { key: Key::Other(0x36), mods: NONE };
		assert_eq!(right.tapped(), parse("cmd").tapped());
		assert_eq!(Key::Other(0x39).modifier(), None, "Caps Lock taps nothing");
		// A modifier after others, or a chord, taps nothing; nor do several.
		assert_eq!("shift+cmd".parse::<Shortcut>(), Err(ShortcutError::MissingKey));
		assert_eq!(parse("cmd+t").tapped(), None);
		assert_eq!(Shortcut::tap(mods(false, false, true, true)), None);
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

	#[test]
	fn insert_is_the_help_keys_code_every_host_reports() {
		assert_eq!(parse("shift+insert"), parse("Shift+Ins"));
		assert_eq!(parse("ctrl+insert").key, Key::Other(0x72));
		assert_eq!(parse("shift+insert").to_string(), "shift+insert");
		assert_eq!(parse("shift+insert").caps(), ["⇧", "Ins"]);
		let press = KeyPress {
			key:      Key::Other(0x72),
			mods:     mods(false, false, true, false),
			physical: Physical { code: Some(0x72), unshifted: None },
		};
		assert!(Shortcut::pressed(&press).any(|chord| chord == parse("shift+insert")));
	}
}
