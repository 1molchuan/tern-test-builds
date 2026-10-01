//! DOM keys as the key events the engines take
//! ([`WebInput::Key`](crate::WebInput::Key)): a keysym, the evdev code of
//! the physical key (the DOM `code` when given, else the US layout's key
//! for a character) and the text a press types.

use xkbcommon_dl::keysyms as sym;

use crate::{input::vk, keycodes};

/// What a played key event carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stroke {
	/// The evdev code (0 for characters no US key types).
	pub code: u32,
	/// The keysym.
	pub sym:  u32,
	/// What a press types.
	pub text: Option<String>,
}

/// The stroke of DOM key value `key`, at the physical key DOM `code` names
/// when given, typing `text` when given (else `key` itself when it is one
/// character, or the control character of Enter, Tab, Backspace and
/// Escape).
///
/// # Errors
/// A named key no keysym stands for, or a `code` no evdev key has.
pub fn stroke(key: &str, code: Option<&str>, text: Option<&str>) -> Result<Stroke, String> {
	let mut stroke = named(key, code)
		.or_else(|| single(key).map(character))
		.ok_or_else(|| format!("unknown key {key:?}"))?;
	if let Some(code) = code {
		stroke.code =
			keycodes::evdev_from_dom(code).ok_or_else(|| format!("unknown key code {code:?}"))?;
		if let Some(keypad) = keypad(code) {
			stroke.sym = keypad;
		}
	}
	if let Some(text) = text {
		stroke.text = Some(text.to_owned());
	}
	Ok(stroke)
}

/// The only character of `key`, when it has exactly one.
fn single(key: &str) -> Option<char> {
	let mut chars = key.chars();
	let ch = chars.next()?;
	chars.next().is_none().then_some(ch)
}

/// The stroke typing `ch`: its keysym (Latin-1 characters are their own,
/// the rest Unicode keysyms) at the US key typing it.
fn character(ch: char) -> Stroke {
	let cp = u32::from(ch);
	let keysym = if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
		cp
	} else {
		0x0100_0000 | cp
	};
	let code = if ch == ' ' {
		keycodes::evdev_from_dom("Space")
	} else {
		vk::ansi_key(ch).and_then(|(mac, _)| keycodes::evdev_from_mac(mac))
	};
	Stroke { code: code.unwrap_or(0), sym: keysym, text: Some(ch.to_string()) }
}

/// The keypad keysym of DOM `code`, when it names a keypad key.
fn keypad(code: &str) -> Option<u32> {
	let key = code.strip_prefix("Numpad")?;
	Some(match key {
		"Enter" => sym::KP_Enter,
		"Decimal" => sym::KP_Decimal,
		"Add" => sym::KP_Add,
		"Subtract" => sym::KP_Subtract,
		"Multiply" => sym::KP_Multiply,
		"Divide" => sym::KP_Divide,
		"Equal" => sym::KP_Equal,
		digit => sym::KP_0 + digit.parse::<u32>().ok().filter(|d| *d < 10)?,
	})
}

/// The stroke of a named DOM key (`Enter`, `ArrowLeft`, `Shift`, `F5`);
/// `code` picks a modifier's side.
fn named(key: &str, code: Option<&str>) -> Option<Stroke> {
	let right = code.is_some_and(|code| code.ends_with("Right"));
	let side = |left: (&'static str, u32), right_key: (&'static str, u32)| {
		if right { right_key } else { left }
	};
	let ((dom, keysym), text) = match key {
		"Enter" => (("Enter", sym::Return), Some("\r")),
		"Tab" => (("Tab", sym::Tab), Some("\t")),
		"Backspace" => (("Backspace", sym::BackSpace), Some("\u{8}")),
		"Escape" => (("Escape", sym::Escape), Some("\u{1b}")),
		"Delete" => (("Delete", sym::Delete), None),
		"Home" => (("Home", sym::Home), None),
		"End" => (("End", sym::End), None),
		"PageUp" => (("PageUp", sym::Prior), None),
		"PageDown" => (("PageDown", sym::Next), None),
		"ArrowUp" => (("ArrowUp", sym::Up), None),
		"ArrowDown" => (("ArrowDown", sym::Down), None),
		"ArrowLeft" => (("ArrowLeft", sym::Left), None),
		"ArrowRight" => (("ArrowRight", sym::Right), None),
		"Insert" => (("Insert", sym::Insert), None),
		"Help" => (("Insert", sym::Help), None),
		"ContextMenu" => (("ContextMenu", sym::Menu), None),
		"Clear" => (("NumLock", sym::Clear), None),
		"NumLock" => (("NumLock", sym::Num_Lock), None),
		"CapsLock" => (("CapsLock", sym::Caps_Lock), None),
		"Shift" => (side(("ShiftLeft", sym::Shift_L), ("ShiftRight", sym::Shift_R)), None),
		"Control" => (side(("ControlLeft", sym::Control_L), ("ControlRight", sym::Control_R)), None),
		"Alt" => (side(("AltLeft", sym::Alt_L), ("AltRight", sym::Alt_R)), None),
		"AltGraph" => (("AltRight", sym::ISO_Level3_Shift), None),
		"Meta" => (side(("MetaLeft", sym::Super_L), ("MetaRight", sym::Super_R)), None),
		function => {
			let n = function.strip_prefix('F')?.parse::<u32>().ok()?;
			if !(1..=35).contains(&n) {
				return None;
			}
			let dom = format!("F{n}");
			let code = keycodes::evdev_from_dom(&dom).unwrap_or(0);
			return Some(Stroke { code, sym: sym::F1 + n - 1, text: None });
		},
	};
	let code = keycodes::evdev_from_dom(dom).unwrap_or(0);
	Some(Stroke { code, sym: keysym, text: text.map(str::to_owned) })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn characters_are_their_keysyms_at_their_us_keys() {
		let a = stroke("a", None, None).expect("a");
		assert_eq!((a.code, a.sym, a.text.as_deref()), (30, u32::from('a'), Some("a")));
		let upper = stroke("A", None, None).expect("A");
		assert_eq!((upper.code, upper.sym), (30, u32::from('A')), "the shifted character's key");
		assert_eq!(stroke(" ", None, None).expect("space").code, 57);
		let euro = stroke("€", None, None).expect("€");
		assert_eq!((euro.code, euro.sym), (0, 0x0100_20ac), "a Unicode keysym");
	}

	#[test]
	fn named_keys_and_codes() {
		let enter = stroke("Enter", None, None).expect("Enter");
		assert_eq!((enter.code, enter.sym, enter.text.as_deref()), (28, sym::Return, Some("\r")));
		let shift = stroke("Shift", Some("ShiftRight"), None).expect("Shift");
		assert_eq!((shift.code, shift.sym, shift.text), (54, sym::Shift_R, None));
		assert_eq!(stroke("F5", None, None).expect("F5").sym, sym::F5);
		let one = stroke("1", Some("Numpad1"), None).expect("Numpad1");
		assert_eq!((one.code, one.sym), (79, sym::KP_1));
		let q = stroke("a", Some("KeyQ"), Some("à")).expect("KeyQ");
		assert_eq!((q.code, q.text.as_deref()), (16, Some("à")));
		assert!(stroke("Hyper", None, None).is_err());
		assert!(stroke("a", Some("KeyAB"), None).is_err());
	}
}
