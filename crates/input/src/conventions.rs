//! Which platform's keyboard conventions apply ([`Keymap`]) and the physical
//! modifier keys an event held ([`Held`]): hosts read their native events
//! into [`Held`] and map them to [`Modifiers`] under a keymap; documents ask
//! the keymap where Apple and PC conventions differ (shortcut labels,
//! ⌃-click).

use crate::Modifiers;

/// Which platform's keyboard conventions apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keymap {
	/// macOS / iOS: ⌘ is the shortcut modifier, ⌥ moves by words.
	Apple,
	/// Windows, Linux, `ChromeOS`: Ctrl is the shortcut modifier (reported as
	/// [`Modifiers::primary`], with the Windows/Super key as
	/// [`Modifiers::secondary`]) and moves by words.
	Pc,
}

impl Keymap {
	/// The conventions of the platform this build targets: Apple's on macOS
	/// and iOS, the PC's elsewhere. The web host detects the browser's at run
	/// time instead, which this cannot know, so a web build reads `Pc`.
	pub const HOST: Self = if cfg!(any(target_os = "macos", target_os = "ios")) {
		Self::Apple
	} else {
		Self::Pc
	};

	/// Whether ⌃-click is a secondary click that opens the context menu, as
	/// on Apple systems.
	pub const fn ctrl_click_is_secondary(self) -> bool {
		matches!(self, Self::Apple)
	}
}

/// Physical modifier keys held during an event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
	/// Shift.
	pub shift: bool,
	/// Control.
	pub ctrl:  bool,
	/// Alt / Option.
	pub alt:   bool,
	/// Meta: ⌘ on Apple keyboards, the Windows/Super key elsewhere.
	pub meta:  bool,
}

impl Held {
	/// Stencil modifiers under `keymap`: the shortcut key is always
	/// [`Modifiers::primary`]. No side is known ([`Modifiers::alt_right`]
	/// stays off).
	pub const fn modifiers(self, keymap: Keymap) -> Modifiers {
		match keymap {
			Keymap::Apple => Modifiers {
				shift:     self.shift,
				secondary: self.ctrl,
				alt:       self.alt,
				primary:   self.meta,
				alt_right: false,
			},
			Keymap::Pc => Modifiers {
				shift:     self.shift,
				secondary: self.meta,
				alt:       self.alt,
				primary:   self.ctrl,
				alt_right: false,
			},
		}
	}

	/// Whether the platform's shortcut modifier (⌘ or Ctrl) is held; hosts
	/// resolve Edit-menu key equivalents by it.
	pub const fn shortcut(self, keymap: Keymap) -> bool {
		match keymap {
			Keymap::Apple => self.meta,
			Keymap::Pc => self.ctrl,
		}
	}
}
