//! Layout preferences: the window's layout, when panes wear headers,
//! where the tab list sits, how a program's settings page opens and how an
//! empty omp chat opens.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use stencil_surface::Intro;
use stencil_window::grammar::Grammar;

/// How much chrome frames the terminals, switched at runtime (palette, ⌃⌘L).
///
/// Every layout is terminal-first (the window is the terminal, a
/// tab bar above it) and shows the same tabs and panes. A layout name a
/// settings file no longer knows loads as the default. Automation names it
/// by its word (`Display`, `FromStr`: `layout rail`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Grammar)]
pub enum Layout {
	/// Arc: two-line tabs down the left edge on the glass, no top bar.
	#[op("rail")]
	Rail,
	/// Zen: the terminal fills the window; a glass pill holds the tabs and
	/// fades while you type.
	#[op("float")]
	Float,
	/// Tiling: every pane its own card on the glass: the default.
	#[default]
	#[op("tiles")]
	Tiles,
	/// Studio: tabs as pills inside a 38px titlebar, every pane
	/// headed (title, split buttons), the whole window one tinted surface.
	#[op("studio")]
	Studio,
}

impl Layout {
	/// Every layout, in the order ⌃⌘L cycles them.
	pub const ALL: [Self; 4] = [Self::Rail, Self::Float, Self::Tiles, Self::Studio];

	/// The next layout ⌃⌘L switches to.
	pub fn next(self) -> Self {
		let i = Self::ALL.iter().position(|&l| l == self).unwrap_or(0);
		Self::ALL[(i + 1) % Self::ALL.len()]
	}

	/// Whether its tab bar shows each tab's Deck icon: Rail and Studio do,
	/// Float and Tiles name tabs in text alone (`layouts.css`).
	pub const fn tab_icons(self) -> bool {
		matches!(self, Self::Rail | Self::Studio)
	}

	/// Label for the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Rail => "Rail",
			Self::Float => "Float",
			Self::Tiles => "Tiles",
			Self::Studio => "Studio",
		}
	}
}

impl<'de> Deserialize<'de> for Layout {
	/// The variant's name; a name Tern no longer has (an earlier release's
	/// `Classic`, `Edge` or `Strip`) loads the default rather than failing
	/// the whole settings file.
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let name = String::deserialize(d)?;
		Ok(Self::ALL
			.into_iter()
			.find(|l| l.label() == name)
			.unwrap_or_default())
	}
}

/// When a pane wears its header (its title and split, float, zoom and
/// close buttons), the same in every layout (`html.tn-heads-*`).
///
/// The header also names the pane's directory and branch — unless the
/// widget bar holds the Directory widget
/// ([`Settings::widgets`](super::Settings::widgets)), which is then their one
/// home; nothing is said twice. Automation names it by its word
/// (`pane-headers never|split|always`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum PaneHeaders {
	/// Never, the default: the tab names what runs, the veil marks the
	/// unfocused pane, and a split pane is dragged by its grip.
	#[default]
	#[op("never")]
	Never,
	/// Once a tab is split.
	#[op("split")]
	Split,
	/// On every pane, lone ones too.
	#[op("always")]
	Always,
}

impl PaneHeaders {
	/// Every choice, in the picker's order.
	pub const ALL: [Self; 3] = [Self::Never, Self::Split, Self::Always];

	/// Label for the picker and the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Never => "Never",
			Self::Split => "When split",
			Self::Always => "Always",
		}
	}

	/// Whether a pane shows its header, `multi` when its tab is split.
	pub const fn shows(self, multi: bool) -> bool {
		match self {
			Self::Never => false,
			Self::Split => multi,
			Self::Always => true,
		}
	}

	/// The `html` class the sheets read.
	pub const fn class(self) -> &'static str {
		match self {
			Self::Never => "tn-heads-never",
			Self::Split => "tn-heads-split",
			Self::Always => "tn-heads-always",
		}
	}
}

/// Where the tab list sits, switched at runtime (⇧⌘S). Each layout reads
/// it its own way (`view::vtabs` has the rule). Automation names it by its
/// word (`tabs horizontal|vertical`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum TabOrientation {
	/// Along the top: the layout's own tab bar.
	#[default]
	#[op("horizontal")]
	Horizontal,
	/// Down the left edge: every session's tabs grouped, with a filter.
	#[op("vertical")]
	Vertical,
}

impl TabOrientation {
	/// The other orientation.
	pub const fn toggled(self) -> Self {
		match self {
			Self::Horizontal => Self::Vertical,
			Self::Vertical => Self::Horizontal,
		}
	}
}

/// How a program's settings page (omp's `/settings`) opens over its chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgramSettings {
	/// A window centered over the pane on a dim backdrop, as Tern's own
	/// Settings: the chat stays whole under it.
	#[default]
	Window,
	/// A sheet docked at the pane's right edge,
	/// [`Settings::prefs_width`](super::Settings::prefs_width) wide, the chat
	/// narrowed beside it.
	Sheet,
}

impl ProgramSettings {
	/// Every choice, in Settings' order.
	pub const ALL: [Self; 2] = [Self::Window, Self::Sheet];

	/// Label for Settings.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Window => "Window",
			Self::Sheet => "Beside the chat",
		}
	}
}

/// How an empty omp chat opens ([`Intro`]): a burst over the pane in one
/// medium as omp's welcome arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WelcomeIntro {
	/// One of the others, picked once per launch.
	#[default]
	Random,
	/// A ring of ASCII glyphs.
	Shockwave,
	/// A printhead printing braille.
	DotMatrix,
	/// A ripple through the dot field.
	Halftone,
}

impl WelcomeIntro {
	/// Every choice, in Settings' order.
	pub const ALL: [Self; 4] = [Self::Random, Self::Shockwave, Self::DotMatrix, Self::Halftone];

	/// Label for Settings.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Random => "Random",
			Self::Shockwave => "Shockwave",
			Self::DotMatrix => "Dot-matrix",
			Self::Halftone => "Halftone",
		}
	}

	/// The intro omp's chats open with: this one, or for [`Self::Random`]
	/// this launch's pick (headless: Halftone, so a scenario shoots the same
	/// pixels every run).
	pub fn resolve(self, headless: bool) -> Intro {
		match self {
			Self::Random if headless => Intro::Halftone,
			Self::Random => *LAUNCH_INTRO,
			Self::Shockwave => Intro::Shockwave,
			Self::DotMatrix => Intro::DotMatrix,
			Self::Halftone => Intro::Halftone,
		}
	}
}

/// The intro [`WelcomeIntro::Random`] picked for this launch.
static LAUNCH_INTRO: LazyLock<Intro> = LazyLock::new(|| {
	let mut bytes = [0; 4];
	// Without the OS's randomness the bytes stay zero: the first intro.
	getrandom::fill(&mut bytes).unwrap_or(());
	let pick = u32::from_le_bytes(bytes) as usize % Intro::ALL.len();
	Intro::ALL[pick]
});
