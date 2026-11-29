//! Keyboard preferences: keymap presets, the quick terminal's style, the
//! Option key and what [`Settings::keybinds`](super::Settings::keybinds)
//! entries bind.

use serde::{Deserialize, Serialize};
use stencil_termview::OptionAsAlt;
use stencil_window::grammar::Grammar;

/// Another terminal's default shortcuts, laid over Tern's (`view::keymap`).
///
/// A preset's chords take their keys from Tern's defaults, which keep
/// every other key, so Tern's own commands stay reachable.
/// [`Settings::keybinds`](super::Settings::keybinds) go over both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeymapPreset {
	/// Tern's defaults alone.
	#[default]
	Tern,
	/// Ghostty's (its macOS keys on Apple keyboards, its Linux ones on PCs).
	Ghostty,
	/// kitty's (`kitty_mod` is ⌃⇧, plus its macOS ⌘ keys).
	Kitty,
	/// cmux's, over the Ghostty keys its terminals keep.
	Cmux,
	/// tmux's prefix table:
	/// [`Settings::keymap_prefix`](super::Settings::keymap_prefix), then a
	/// key.
	Tmux,
}

impl KeymapPreset {
	/// Every preset, in the order the Keyboard page lists them.
	pub const ALL: [Self; 5] = [Self::Tern, Self::Ghostty, Self::Kitty, Self::Cmux, Self::Tmux];

	/// Its name in `settings.json`.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Tern => "tern",
			Self::Ghostty => "ghostty",
			Self::Kitty => "kitty",
			Self::Cmux => "cmux",
			Self::Tmux => "tmux",
		}
	}

	/// The program's name, as it spells it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Tern => "Tern",
			Self::Ghostty => "Ghostty",
			Self::Kitty => "kitty",
			Self::Cmux => "cmux",
			Self::Tmux => "tmux",
		}
	}

	/// The display text in the active locale.
	pub fn localized_label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Tern => stencil_i18n::tr!("core.settings_keymap_preset_label.tern"),
			Self::Ghostty => stencil_i18n::tr!("core.settings_keymap_preset_label.ghostty"),
			Self::Kitty => stencil_i18n::tr!("core.settings_keymap_preset_label.kitty"),
			Self::Cmux => stencil_i18n::tr!("core.settings_keymap_preset_label.cmux"),
			Self::Tmux => stencil_i18n::tr!("core.settings_keymap_preset_label.tmux"),
		}
	}
}

impl<'de> Deserialize<'de> for KeymapPreset {
	/// The preset's name; an unknown one loads Tern's rather than failing
	/// the whole settings file.
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let name = String::deserialize(d)?;
		Ok(Self::ALL
			.into_iter()
			.find(|p| p.name() == name)
			.unwrap_or_default())
	}
}

/// How the quick terminal looks
/// ([`Settings::quick_style`](super::Settings::quick_style), `view::quick`).
/// Automation names it by its word (`quick summon`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
#[serde(rename_all = "snake_case")]
pub enum QuickStyle {
	/// A glass card hanging from the top of the screen, as tall as its user
	/// dragged it (Visor, Guake).
	#[default]
	#[op("drop")]
	Drop,
	/// A card a fifth of the way down the screen (Spotlight's place), as
	/// tall as what its terminal shows: one line at a fresh prompt.
	#[op("summon")]
	Summon,
}

impl QuickStyle {
	/// Every style, in the order Settings › Keyboard lists them.
	pub const ALL: [Self; 2] = [Self::Drop, Self::Summon];

	/// Its name on Settings › Keyboard.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Drop => "Drop",
			Self::Summon => "Summon",
		}
	}

	/// The display text in the active locale.
	pub fn localized_label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Drop => stencil_i18n::tr!("core.settings_quick_style_label.drop"),
			Self::Summon => stencil_i18n::tr!("core.settings_quick_style_label.summon"),
		}
	}
}

/// Which Option keys send Alt (Meta) to programs on macOS
/// ([`Settings::option_as_alt`](super::Settings::option_as_alt)); the others
/// type the layout's characters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionKey {
	/// By keyboard layout: both on the U.S. layouts,
	/// neither on others ([`OptionAsAlt::for_layout`]).
	#[default]
	Auto,
	/// Neither.
	Off,
	/// Both.
	Both,
	/// The left one.
	Left,
	/// The right one.
	Right,
}

impl OptionKey {
	/// Every choice, in the order the Keyboard page lists them.
	pub const ALL: [Self; 5] = [Self::Auto, Self::Off, Self::Both, Self::Left, Self::Right];

	/// Its name on the Keyboard page.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Auto => "Auto",
			Self::Off => "Off",
			Self::Both => "Both",
			Self::Left => "Left",
			Self::Right => "Right",
		}
	}

	/// The display text in the active locale.
	pub fn localized_label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Auto => stencil_i18n::tr!("core.settings_option_key_label.auto"),
			Self::Off => stencil_i18n::tr!("core.settings_option_key_label.off"),
			Self::Both => stencil_i18n::tr!("core.settings_option_key_label.both"),
			Self::Left => stencil_i18n::tr!("core.settings_option_key_label.left"),
			Self::Right => stencil_i18n::tr!("core.settings_option_key_label.right"),
		}
	}

	/// The grid's choice (`None`: by layout at each press).
	pub const fn alt(self) -> Option<OptionAsAlt> {
		match self {
			Self::Auto => None,
			Self::Off => Some(OptionAsAlt::Off),
			Self::Both => Some(OptionAsAlt::Both),
			Self::Left => Some(OptionAsAlt::Left),
			Self::Right => Some(OptionAsAlt::Right),
		}
	}
}

/// tmux's default prefix key,
/// [`Settings::keymap_prefix`](super::Settings::keymap_prefix)'s default.
pub const DEFAULT_PREFIX: &str = "ctrl+b";

/// What a [`Settings::keybinds`](super::Settings::keybinds) entry binds its
/// keys to.
///
/// One action name, or several tried in order (the first that applies
/// where focus is runs); `[]` or `"unbind"` leaves the keys to the focused
/// view or program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Binding {
	/// One action.
	One(String),
	/// Actions in priority order.
	Many(Vec<String>),
}

impl Binding {
	/// The action names, in priority order.
	pub fn actions(&self) -> &[String] {
		match self {
			Self::One(name) => std::slice::from_ref(name),
			Self::Many(names) => names,
		}
	}
}
