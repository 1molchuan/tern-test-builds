//! Persisted preferences: theme, layout, font size, the shell, the
//! keybinds and the rest, all editable on the preferences page
//! (`view::prefs`).
//!
//! Stored as pretty JSON in `settings.json` under [`config_dir`], written
//! atomically (temporary file + rename) off the window's thread (`writer`);
//! a browser tab keeps the same JSON in the page's local storage. The file
//! keeps only the values off their defaults (`Settings::changes`), so a
//! default a later version changes reaches everyone who never picked that
//! setting. A missing, unreadable or unparsable file yields the defaults;
//! headless sessions never read or write it.

use std::{
	collections::BTreeMap,
	io,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use stencil_kit::{
	caret::{CaretShape, CursorStyle, Pulse, Trail},
	cell::CellAdjust,
};
use stencil_macros::Sides;
use stencil_surface::{Chat, SpineWidth, view::TAB_WIDTH};
use stencil_sys::user::Env;
use stencil_term::{ClipboardPolicy, PromptConfig, PromptStyle, prompt_bar::design::Parts};
use stencil_termview::{FONT_RANGE, Keyboard, OptionAsAlt, Pointer, Scrollbar as GridScrollbar};
use stencil_window::{RenderOptions, grammar::Grammar};

/// The settings file name inside [`config_dir`].
const FILE: &str = "settings.json";

/// Environment variable that relocates the config directory.
pub const CONFIG_DIR_ENV: &str = "TERN_CONFIG_DIR";

/// [`Settings::terminal_ime`]'s default: on, except on Android, whose
/// keyboards (Samsung's, Gboard's predictions) hold a word back as a
/// composition until it is finished, which a terminal reading keys never
/// sees; off, they type each key at once.
pub const TERMINAL_IME: bool = !cfg!(target_os = "android");

/// Set to `1` in a pane's environment while command lenses are on, so the
/// shell integration exports pager hints for recognized commands.
pub const LENSES_ENV: &str = "TERN_LENSES";

/// Set to `1` in a pane's environment while native completion is on, so the
/// shell's Tab widget sends its candidates to Tern.
pub const COMPLETE_ENV: &str = "TERN_COMPLETE";

/// Set to `1` only for the login shell Tern runs in the background to learn
/// the environment a prompt has (`$SHELL -l -i -c 'env -0'`), never in a
/// pane, so startup files can skip what only a prompt wants (an SSH agent
/// asking for a PIN). Documented in docs/src/guides/shell.md.
pub const ENV_CAPTURE_ENV: &str = "TERN_ENV_CAPTURE";

/// Pane environment variable naming the `tern` executable ([`crate::exe`]).
///
/// The shell integration completes `tern`'s command line through it
/// (`$TERN_EXE __complete …`, [`crate::completion`]): this build knows the
/// commands it completes, where the `tern` on `PATH` may predate them.
pub const EXE_ENV: &str = "TERN_EXE";

/// Pane environment variable naming the `tern` executable ([`crate::exe`])
/// while [`agents::AgentSettings::auto_acp`] is on.
///
/// The shell integration then wraps agent CLIs (`claude`, `codex`, …) to
/// open as ACP chats through it (`$TERN_ACP acp --typed=claude …`).
pub const ACP_ENV: &str = "TERN_ACP";

/// A new pane's [`ACP_ENV`] from `agents`: the `tern` executable when typed
/// agent CLIs open as ACP chats (`tern` when it can't be found), empty
/// otherwise, so a pane never inherits it.
pub fn acp_var(agents: &agents::AgentSettings) -> (String, String) {
	let value = if agents.auto_acp {
		crate::exe().unwrap_or("tern")
	} else {
		""
	};
	(String::from(ACP_ENV), String::from(value))
}

/// Environment variables for a new pane: [`EXE_ENV`], [`LENSES_ENV`] and
/// [`COMPLETE_ENV`].
///
/// The executable is empty when the system can't say; the flags are `1` when on
/// and empty when off, so a pane never inherits them from the Tern pane this
/// process (a window, the daemon) was started in.
pub fn pane_vars(lenses: bool, complete: bool) -> [(String, String); 3] {
	let flag = |on: bool| String::from(if on { "1" } else { "" });
	[
		(String::from(EXE_ENV), String::from(crate::exe().unwrap_or_default())),
		(String::from(LENSES_ENV), flag(lenses)),
		(String::from(COMPLETE_ENV), flag(complete)),
	]
}

/// The default grid font size (px).
pub const DEFAULT_FONT: u16 = 13;

/// The default grid text weight.
pub const DEFAULT_WEIGHT: u16 = 400;

/// The grid text weights the Font weight setting offers.
pub const WEIGHT_RANGE: (u16, u16) = (100, 900);

/// What agent blocks run by default.
pub const DEFAULT_AGENT: &str = "omp";

/// The default background opacity (%): the baked profile's
/// `background-opacity = 0.6` ([`crate::profile`]).
pub const DEFAULT_OPACITY: u8 = 60;

/// The default blur radius (pt) of [`Material::Clear`], a touch under the
/// baked profile's `background-blur = 64`.
pub const DEFAULT_BLUR: u8 = 56;

/// Largest [`Settings::blur`] (pt).
pub const MAX_BLUR: u8 = 100;

/// The default [`Settings::unfocused_dim`] (%): the baked profile's
/// `unfocused-split-opacity = 0.8` ([`crate::profile`]).
pub const DEFAULT_DIM: u8 = 20;

/// Largest [`Settings::unfocused_dim`] (%): any stronger, the dark wash
/// would take a card past the page it sits on (`stage.css`).
pub const MAX_DIM: u8 = 40;

/// The default grid padding (px, across and down): the baked
/// profile's `window-padding-x/y = 10` ([`crate::profile`]).
pub const DEFAULT_PADDING: u8 = 10;

/// Largest [`Settings::padding_x`] and [`Settings::padding_y`] (px).
pub const MAX_PADDING: u8 = 40;

/// Smallest and largest [`Settings::scroll_speed`] (%).
pub const SCROLL_SPEED_RANGE: (u16, u16) = (25, 500);
/// Smallest and largest [`Settings::surface_tab_width`] (columns).
pub const TAB_WIDTH_RANGE: (u8, u8) = (1, 16);

/// Whether the platform's backdrop blur has one fixed radius (Windows' DWM
/// acrylic), so Blur is on/off.
pub const FIXED_BLUR: bool = cfg!(windows);

/// A program's settings sheet's default width (px).
pub const DEFAULT_PREFS_WIDTH: u16 = 440;

/// The narrowest a program's settings sheet docks (px).
pub const MIN_PREFS_WIDTH: u16 = 360;

/// Smallest and largest [`Settings::park_pile_size`] (times its own size).
pub const PARK_PILE_SIZE_RANGE: (f32, f32) = (0.5, 2.0);

/// Most frames [`Settings::frames_queued`] lets the GPU queue.
pub const MAX_FRAMES_QUEUED: u8 = 3;

/// Longest [`CursorSettings::glide`] (ms).
pub const MAX_CURSOR_GLIDE: u16 = 240;

/// The text cursor and where it applies (Settings › Appearance › Cursor).
///
/// Terminal panes, program composers (omp's) and file-block editors.
/// Elsewhere carets stay plain. Its defaults keep every place's own caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorSettings {
	/// Its shape; `None` keeps each place's own (terminals a block, editors
	/// a bar), which programs always change: shells' integration asks for
	/// a bar at the prompt (DECSCUSR), Vim's modes switch the composer's.
	pub shape:        Option<CaretShape>,
	/// Programs may switch a picked [`Self::shape`] too (back to it once
	/// they let go); off, the default, it always shows.
	pub programs:     bool,
	/// It blinks (in terminals, as programs ask); off, it holds steady.
	pub blink:        bool,
	/// The blink fades out and back in instead of switching.
	pub smooth_blink: bool,
	/// How long it glides to a new place (ms, 0–[`MAX_CURSOR_GLIDE`]); 0
	/// jumps there.
	pub glide:        u16,
	/// What it leaves behind when it jumps (after Neovide's effects), where
	/// it has focus.
	pub trail:        Trail,
	/// What a change of its shape sets off (block ↔ bar, as Vim switches
	/// modes; only programs change it, so with [`Self::shape`] unset or
	/// [`Self::programs`] on), where it has focus.
	pub pulse:        Pulse,
	/// The settings apply in terminal panes.
	pub terminals:    bool,
	/// They apply in program composers (omp's) in terminal panes.
	pub composer:     bool,
	/// They apply in file blocks' editors, code and Markdown.
	pub editors:      bool,
}

impl Default for CursorSettings {
	fn default() -> Self {
		Self {
			shape:        None,
			programs:     false,
			blink:        true,
			smooth_blink: false,
			glide:        0,
			trail:        Trail::Off,
			pulse:        Pulse::Off,
			terminals:    true,
			composer:     true,
			editors:      true,
		}
	}
}

impl CursorSettings {
	/// The style carets take where these settings apply (`on`), else the
	/// place's plain caret.
	pub const fn style(&self, on: bool) -> CursorStyle {
		if !on {
			return CursorStyle::PLAIN;
		}
		CursorStyle {
			shape:        self.shape,
			programs:     self.programs,
			blink:        self.blink,
			smooth_blink: self.smooth_blink,
			glide_ms:     self.glide,
			trail:        self.trail,
			pulse:        self.pulse,
		}
	}
}

/// The window's color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePref {
	/// Follow the operating system.
	System,
	/// Always light: the default.
	#[default]
	Light,
	/// Always dark.
	Dark,
}

impl ThemePref {
	/// The next choice in the palette's cycle: system → light → dark.
	pub const fn next(self) -> Self {
		match self {
			Self::System => Self::Light,
			Self::Light => Self::Dark,
			Self::Dark => Self::System,
		}
	}

	/// Label for menus and the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::System => "System",
			Self::Light => "Light",
			Self::Dark => "Dark",
		}
	}
}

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

/// When a pane wears its header (its title and split, float, zoom and
/// close buttons), the same in every layout (`html.tn-heads-*`).
///
/// The header also names the pane's directory and branch — unless the
/// widget bar holds the Directory widget ([`Settings::widgets`]), which is
/// then their one home; nothing is said twice. Automation names it by its word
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

/// What the window's surfaces are made of (Change interface style).
/// Automation names it by its word (`style glass|clear|solid`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum Material {
	/// Liquid Glass: translucent page and panel over the window's
	/// vibrancy.
	#[op("glass")]
	Glass,
	/// Clear glass: the same translucent page and panel over the desktop
	/// blurred by [`Settings::blur`] alone, without the vibrancy's own tint:
	/// the default.
	#[default]
	#[op("clear")]
	Clear,
	/// Solid system colors: opaque kit surfaces paint over the material.
	#[op("solid")]
	Solid,
}

impl Material {
	/// Every material, in the picker's order.
	pub const ALL: [Self; 3] = [Self::Glass, Self::Clear, Self::Solid];

	/// Label for the picker.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Glass => "Liquid Glass",
			Self::Clear => "Clear",
			Self::Solid => "Solid",
		}
	}
}

/// How panes sit in the window (Change interface style). Automation names it
/// by its word (`style compact|islands`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum Density {
	/// Panes flush against each other, hairline dividers.
	#[default]
	#[op("compact")]
	Compact,
	/// Every pane a padded card with a gutter, comfortable.
	#[op("islands")]
	Islands,
}

impl Density {
	/// Both, in the picker's order.
	pub const ALL: [Self; 2] = [Self::Islands, Self::Compact];

	/// Label for the picker.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Compact => "Compact",
			Self::Islands => "Islands",
		}
	}
}

/// How Markdown headings read on program surfaces (omp's answers).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Headings {
	/// Body size, told apart as omp's terminal render does: bold in the
	/// heading color, a dim `###` marker on deeper levels.
	Annotated,
	/// Scaled by level.
	Sized,
}

impl Headings {
	/// Label for the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Annotated => "Annotated",
			Self::Sized => "Sized",
		}
	}

	/// The style `chat` reads with until the user picks one: sized in Reader's
	/// prose, annotated in Spine's and Console's terminal-like rows.
	pub const fn of(chat: Chat) -> Self {
		match chat {
			Chat::Reader => Self::Sized,
			Chat::Spine | Chat::Console => Self::Annotated,
		}
	}
}

/// How edits (diffs) lay out on program surfaces, unless the program asks
/// for one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLayout {
	/// One column, removed lines above added ones.
	#[default]
	Inline,
	/// Old and new side by side when the pane is wide enough.
	Split,
}

impl DiffLayout {
	/// Label for the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Inline => "Inline",
			Self::Split => "Split",
		}
	}

	/// The other one (the palette's toggle).
	pub const fn next(self) -> Self {
		match self {
			Self::Inline => Self::Split,
			Self::Split => Self::Inline,
		}
	}
}

/// How omp's composer shows what is typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComposerText {
	/// Every character as typed.
	#[default]
	Plain,
	/// Markdown as it will read, as Notion shows it: bold, code, links,
	/// headings, lists and quotes styled, their syntax hidden until the
	/// caret reaches it.
	Markdown,
}

impl ComposerText {
	/// Label for the palette and Settings.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Plain => "Plain text",
			Self::Markdown => "Markdown",
		}
	}

	/// The other one (the palette's toggle).
	pub const fn next(self) -> Self {
		match self {
			Self::Plain => Self::Markdown,
			Self::Markdown => Self::Plain,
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
	/// A sheet docked at the pane's right edge, [`Settings::prefs_width`]
	/// wide, the chat narrowed beside it.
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

/// Automatic contrast correction: programs' text colors that read too
/// faintly on their background are relit until they pass WCAG AA.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Contrast {
	/// On light themes, where TUIs designed for dark backgrounds wash out.
	#[default]
	Light,
	/// On every theme.
	Always,
	/// Never: colors as the program sent them.
	Off,
}

impl Contrast {
	/// The next choice in the palette's cycle: light → always → off.
	pub const fn next(self) -> Self {
		match self {
			Self::Light => Self::Always,
			Self::Always => Self::Off,
			Self::Off => Self::Light,
		}
	}

	/// Label for the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Light => "Light themes",
			Self::Always => "Always",
			Self::Off => "Off",
		}
	}

	/// Whether correction applies with a dark or light theme.
	pub const fn applies(self, dark: bool) -> bool {
		match self {
			Self::Light => !dark,
			Self::Always => true,
			Self::Off => false,
		}
	}
}

/// Whether Tern's motion is reduced: animations and transitions jump to
/// their end, the fire and the running pulses hold still, and programs are
/// told to drop their own motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReduceMotion {
	/// As the system's Reduce Motion setting says.
	#[default]
	System,
	/// Always reduced.
	On,
	/// Never reduced, whatever the system says.
	Off,
}

impl ReduceMotion {
	/// Whether motion is reduced while the system's setting is `system`.
	pub const fn applies(self, system: bool) -> bool {
		match self {
			Self::System => system,
			Self::On => true,
			Self::Off => false,
		}
	}
}

/// Whether a middle click pastes the primary selection (Linux; Settings ›
/// General › Selection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MiddlePaste {
	/// As the desktop's middle-click paste setting says (GNOME's; KDE's
	/// takes the primary selection away, so nothing pastes either way).
	#[default]
	Desktop,
	/// Always, whatever the desktop says.
	On,
	/// Never.
	Off,
}

impl MiddlePaste {
	/// The document's preference ([`stencil_ui::HostPrefs::middle_paste`]):
	/// `None` follows the desktop.
	pub const fn pref(self) -> Option<bool> {
		match self {
			Self::Desktop => None,
			Self::On => Some(true),
			Self::Off => Some(false),
		}
	}
}

/// Every element a [`Settings::prompt_parts`] layout may list: the
/// names of Tern's prompt segments, in the designer's order.
pub fn prompt_segment_names() -> Vec<&'static str> {
	stencil_prompt::Engine::catalog()
		.iter()
		.map(|segment| segment.name())
		.collect()
}

/// A prompt style's label for the picker and the palette.
pub const fn prompt_style_label(style: PromptStyle) -> &'static str {
	match style {
		PromptStyle::Imported => "Your p10k config",
		PromptStyle::Tern => "Tern",
		PromptStyle::Lean => "Lean",
		PromptStyle::Classic => "Classic",
		PromptStyle::Rainbow => "Rainbow",
		PromptStyle::Pure => "Pure",
		PromptStyle::Starship => "Starship",
		PromptStyle::Spaceship => "Spaceship",
		PromptStyle::Robbyrussell => "Robby Russell",
		PromptStyle::Agnoster => "Agnoster",
		PromptStyle::Catppuccin => "Catppuccin Powerline",
		PromptStyle::Gruvbox => "Gruvbox Rainbow",
		PromptStyle::Pastel => "Pastel Powerline",
		PromptStyle::Tokyonight => "Tokyo Night",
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

/// Another terminal's default shortcuts, laid over Tern's (`view::keymap`).
///
/// A preset's chords take their keys from Tern's defaults, which keep
/// every other key, so Tern's own commands stay reachable.
/// [`Settings::keybinds`] go over both.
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
	/// tmux's prefix table: [`Settings::keymap_prefix`], then a key.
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

/// How the quick terminal looks ([`Settings::quick_style`], `view::quick`).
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
}

/// Which Option keys send Alt (Meta) to programs on macOS
/// ([`Settings::option_as_alt`]); the others type the layout's
/// characters.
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

/// tmux's default prefix key, [`Settings::keymap_prefix`]'s default.
pub const DEFAULT_PREFIX: &str = "ctrl+b";

/// [`Settings::prompt_parts`]: anything that isn't parts loads the preset as
/// it comes (each part already reads leniently on its own).
fn prompt_parts_lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Parts, D::Error> {
	let value = serde_json::Value::deserialize(d)?;
	Ok(Parts::deserialize(value).unwrap_or_default())
}

/// [`Settings::prompt_style`] stored by [`PromptStyle::name`]; an unknown
/// name loads the default.
mod prompt_style_serde {
	use serde::{Deserialize, Deserializer, Serializer};
	use stencil_term::PromptStyle;

	#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde's `with` passes a reference")]
	pub fn serialize<S: Serializer>(style: &PromptStyle, s: S) -> Result<S::Ok, S::Error> {
		s.serialize_str(style.name())
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PromptStyle, D::Error> {
		let value = serde_json::Value::deserialize(d)?;
		Ok(value
			.as_str()
			.and_then(PromptStyle::parse)
			.unwrap_or_default())
	}
}

/// [`Settings::adjust_cell_width`] and [`Settings::adjust_cell_height`]: a
/// value [`CellAdjust`] cannot read loads no adjustment rather than failing
/// the whole settings file.
fn cell_adjust_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<CellAdjust, D::Error> {
	let value = serde_json::Value::deserialize(d)?;
	Ok(CellAdjust::deserialize(value).unwrap_or_default())
}

/// Multisample anti-aliasing ([`Settings::msaa`]); stored as `"off"`,
/// `"2x"`, `"4x"` or `"8x"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Msaa {
	/// One sample per pixel: shape edges are anti-aliased analytically alone.
	#[default]
	#[serde(rename = "off")]
	Off,
	/// Two samples per pixel.
	#[serde(rename = "2x")]
	X2,
	/// Four samples per pixel.
	#[serde(rename = "4x")]
	X4,
	/// Eight samples per pixel.
	#[serde(rename = "8x")]
	X8,
}

impl Msaa {
	/// Every level, in the picker's order.
	pub const ALL: [Self; 4] = [Self::Off, Self::X2, Self::X4, Self::X8];

	/// Label for the picker.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Off => "Off",
			Self::X2 => "2×",
			Self::X4 => "4×",
			Self::X8 => "8×",
		}
	}

	/// Samples per pixel.
	pub const fn samples(self) -> u32 {
		match self {
			Self::Off => 1,
			Self::X2 => 2,
			Self::X4 => 4,
			Self::X8 => 8,
		}
	}
}

/// Most frames a second Tern's windows draw ([`Settings::frame_rate`]);
/// stored as `"display"`, `"120"`, `"60"` or `"30"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameRate {
	/// Every refresh of the display.
	#[default]
	#[serde(rename = "display")]
	Display,
	/// At most 120 frames a second.
	#[serde(rename = "120")]
	Fps120,
	/// At most 60 frames a second.
	#[serde(rename = "60")]
	Fps60,
	/// At most 30 frames a second.
	#[serde(rename = "30")]
	Fps30,
}

impl FrameRate {
	/// The choices, starting with the display's refresh rate.
	pub const ALL: [Self; 4] = [Self::Display, Self::Fps120, Self::Fps60, Self::Fps30];

	/// The label shown in Rendering settings.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Display => "Display",
			Self::Fps120 => "120",
			Self::Fps60 => "60",
			Self::Fps30 => "30",
		}
	}

	/// The cap; `None` follows the display's rate.
	pub const fn max_fps(self) -> Option<u32> {
		match self {
			Self::Display => None,
			Self::Fps120 => Some(120),
			Self::Fps60 => Some(60),
			Self::Fps30 => Some(30),
		}
	}
}

/// What draws Tern's windows ([`Settings::renderer`]); read once per start
/// (`crate::gpu::choice`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
	/// The system's GPU, moving off one that stopped responding while Tern
	/// drew (to the integrated GPU, else the CPU off macOS).
	#[default]
	Auto,
	/// The high-performance GPU, even one that stopped responding before.
	Gpu,
	/// The low-power (integrated) GPU, also one that drives no display.
	Integrated,
	/// The CPU: slower, but independent of the GPU and its driver. Windows
	/// and Linux only; macOS draws as on `Auto`.
	Cpu,
}

/// Where a new tab starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabDir {
	/// In the focused pane's directory.
	#[default]
	Focused,
	/// In the start folder ([`Settings::start_folder`], home unless set;
	/// the remote user's home on a remote host).
	Home,
}

/// Which click opens a link (a URL in terminal output, a link on a program
/// surface). ⌘-click always does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkClick {
	/// A click on its own: a drag still selects, ⇧-click extends a
	/// selection, and programs tracking the mouse (vim, tmux) keep plain
	/// clicks.
	#[default]
	Click,
	/// ⌘-click only (Ctrl-click on PCs).
	Command,
}

/// Where a web link opens; ⌥ with the click opens it in the other.
/// `file://` links always open in Tern (a file block, ⌥: beside).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
	/// A browser block beside the pane.
	#[default]
	Tern,
	/// The default browser.
	Browser,
}

/// Which website data store (cookies, storage, caches) a new browser block
/// starts in ([`Settings::browser_data`]); its profile chip switches it
/// after (`session::webdata`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserData {
	/// The store every block shares unless it picked another.
	#[default]
	Shared,
	/// Its repository's: the nearest folder above the block's directory
	/// holding `.git`, else that directory.
	Repository,
	/// Its session's, kept after the session closes.
	Session,
}

/// The mouse pointer over terminals ([`Settings::pointer_shape`]), kitty's
/// `default_pointer_shape`; links a click opens show the hand either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerShape {
	/// The I-beam, for selecting text.
	#[default]
	Text,
	/// The arrow.
	Arrow,
}

impl PointerShape {
	/// The grid's pointer.
	pub const fn pointer(self) -> Pointer {
		match self {
			Self::Text => Pointer::Text,
			Self::Arrow => Pointer::Arrow,
		}
	}
}

/// When terminals show their overlay scrollbar ([`Settings::scrollbar`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scrollbar {
	/// While scrolling or when the pointer nears the right edge, then fades.
	#[default]
	Auto,
	/// Whenever there is scrollback to scroll.
	Always,
	/// Never.
	Never,
}

impl Scrollbar {
	/// The grid's scrollbar.
	pub const fn scrollbar(self) -> GridScrollbar {
		match self {
			Self::Auto => GridScrollbar::Auto,
			Self::Always => GridScrollbar::Always,
			Self::Never => GridScrollbar::Never,
		}
	}
}

/// Whether programs in panes may use a capability, kitty's `yes`/`ask`/`no`
/// option values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
	/// Without asking.
	#[default]
	Allow,
	/// After the user confirms, each time.
	Ask,
	/// Never.
	Deny,
}

/// When closing a block, tab, session or window asks first (`view::guard`);
/// scenarios spell it by its word (`confirm-close running`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmClose {
	/// Never: closing is immediate.
	#[op("never")]
	Never,
	/// When a program other than an idle shell would end (a command running,
	/// an agent mid-turn, an editor), as Terminal.app and iTerm2 do by
	/// default: idle shells and agents between turns close at once, so only a
	/// stray ⌘W over real work asks.
	#[default]
	#[op("running")]
	RunningPrograms,
	/// Every time.
	#[op("always")]
	Always,
}

/// What happens to text pasted into a pane, kitty's `paste_actions` (its
/// `filter` script and `no-op` aside).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasteSettings {
	/// `quote-urls-at-prompt`: a URL pasted at a shell prompt is
	/// shell-quoted.
	pub quote_urls_at_prompt: bool,
	/// `confirm`: ask before pasting control codes, or newlines into a
	/// program without bracketed paste (which runs each line).
	pub confirm: bool,
	/// `confirm-if-large`: ask before pasting more than
	/// [`crate::paste::LARGE`] bytes.
	pub confirm_if_large: bool,
	/// `replace-dangerous-control-codes`: control codes paste as their
	/// visible symbols (␛), without asking.
	pub replace_dangerous_control_codes: bool,
	/// `replace-newline`: newlines paste as NEL, which moves to the next line
	/// without being Enter, into a program without bracketed paste (one with
	/// it takes newlines as text).
	pub replace_newline: bool,
}

impl Default for PasteSettings {
	/// kitty's `quote-urls-at-prompt,confirm`.
	fn default() -> Self {
		Self {
			quote_urls_at_prompt: true,
			confirm: true,
			confirm_if_large: false,
			replace_dangerous_control_codes: false,
			replace_newline: false,
		}
	}
}

/// What a block runs: the login shell, or [`Settings::agent_command`]
/// through it.
///
/// New shell block and New agent block open their own kind, whatever
/// [`Settings::new_blocks`] says. Scenarios spell it by its word
/// (`block agent`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum BlockKind {
	/// The login shell: the default.
	#[default]
	#[op("shell")]
	Shell,
	/// The agent command.
	#[op("agent")]
	Agent,
}

/// What new tabs and splits open ([`Settings::new_blocks`]): a shell or
/// agent block, or a chooser asking which block every time. Saved as
/// [`BlockKind`] was (`"Shell"`, `"Agent"`), so older settings read on.
/// Scenarios spell it by its word (`new-blocks ask`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
pub enum NewBlocks {
	/// A shell block: the default.
	#[default]
	#[op("shell")]
	Shell,
	/// An agent block.
	#[op("agent")]
	Agent,
	/// A chooser block listing the block types; the one picked takes its
	/// place (`session::chooser`).
	#[op("ask")]
	Ask,
}

impl NewBlocks {
	/// The kind of block it opens straight away; `None` for [`Self::Ask`].
	pub const fn kind(self) -> Option<BlockKind> {
		match self {
			Self::Shell => Some(BlockKind::Shell),
			Self::Agent => Some(BlockKind::Agent),
			Self::Ask => None,
		}
	}
}

/// Where New agent block (⇧⌘A) opens the agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPlacement {
	/// In a split on the focused pane's right.
	#[default]
	Split,
	/// In place of the tab's only pane when that is a shell idle at its
	/// prompt (the shell ends); otherwise in a split.
	ReplaceIfAlone,
	/// In a tab of its own.
	NewTab,
}

/// What a press on another session's tab does.
///
/// It applies in the vertical tab list and Mission Control. Deliberate
/// choices always switch: a double click, ⏎ in Mission Control, ↵ in the
/// list's filter, the session switcher (⌃⌘K) and inbox jumps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Grammar)]
#[serde(rename_all = "snake_case")]
pub enum CrossSessionClick {
	/// The press switches to that session and its tab.
	#[default]
	#[op("switch")]
	Switch,
	/// The current session stays: the press only points at the tab (the
	/// list's row flashes; Mission Control selects the block).
	#[op("stay")]
	Stay,
}

/// Everything Tern remembers between launches; each field's `#[side]` says
/// which machine it applies on in a remote tab ([`side`]: the window's
/// unless marked).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Sides)]
#[serde(default)]
#[sides(crate::settings::side)]
pub struct Settings {
	/// Appearance: follow the system, or always light or dark; it picks
	/// [`Settings::theme_dark`] or [`Settings::theme_light`].
	pub theme:                   ThemePref,
	/// The omp theme ([`crate::themes`]) for the dark appearance; `None`
	/// follows omp's own `theme.dark`.
	pub theme_dark:              Option<String>,
	/// The omp theme for the light appearance; `None` follows omp's
	/// `theme.light`.
	pub theme_light:             Option<String>,
	/// Finishing a selection copies it.
	pub copy_on_select:          bool,
	/// Whether a middle click pastes the primary selection (Linux).
	pub middle_paste:            MiddlePaste,
	/// Eased mouse-wheel steps in terminals, editors and lists; off or under
	/// reduced motion, scrolling is immediate and terminals use whole rows.
	pub smooth_scroll:           bool,
	/// Scrolling rubber-bands past the ends (terminal grids, file blocks,
	/// editors, lists); off, it stops dead there.
	pub overscroll:              bool,
	/// Three fingers swiping on the trackpad open the tab peek and Mission
	/// Control, switch tabs and dismiss banners; off, Tern ignores them.
	pub three_finger_swipes:     bool,
	/// Mouse-wheel and trackpad scroll speed, in percent of the system's
	/// ([`SCROLL_SPEED_RANGE`]): terminals and native views scroll this much
	/// for the travel the system reports.
	pub scroll_speed:            u16,
	/// The text cursor: its shape, blink, glide and effects, and where they
	/// apply.
	pub cursor:                  CursorSettings,
	/// The mouse pointer over terminals: the I-beam or the arrow.
	pub pointer_shape:           PointerShape,
	/// When terminals show their scrollbar: while scrolling, always or never.
	pub scrollbar:               Scrollbar,
	/// Whether motion is reduced: following the system, always, or never.
	pub reduce_motion:           ReduceMotion,
	/// Which click opens a link.
	pub link_click:              LinkClick,
	/// Where web links open.
	pub link_target:             LinkTarget,
	/// Which website data store new browser blocks start in (macOS and
	/// Linux; other builds keep every page in the shared one).
	pub browser_data:            BrowserData,
	/// The website data profiles the user made, by name (Settings › General
	/// › Browser, a browser block's profile menu): trimmed, never blank,
	/// without `:`.
	pub browser_profiles:        Vec<String>,
	/// Programs writing the clipboard and the primary selection (OSC 52,
	/// OSC 5522), kitty's `clipboard_control` `write-clipboard
	/// write-primary`. Programs never read them.
	pub clipboard_write:         Permission,
	/// Programs' OSC 8 hyperlinks, kitty's `allow_hyperlinks`: denied, the
	/// escape codes are ignored; asked, opening one confirms its URL.
	pub hyperlinks:              Permission,
	/// Programs' desktop notifications (OSC 9, 99, 777) show as toasts and
	/// inbox entries.
	pub notifications:           bool,
	/// ([`stencil_term::NotificationFilter`]): a notification any rule
	/// matches is dropped; `all` drops every one.
	pub notification_filters:    Vec<String>,
	/// What happens to pasted text.
	pub paste:                   PasteSettings,
	/// When closing asks first.
	pub confirm_close:           ConfirmClose,
	/// A session closes once it has no tabs or parked blocks left (Settings
	/// › Sessions › Closing; [`crate::session::Session::close_empty_spaces`]).
	pub close_empty_sessions:    bool,
	/// When low-contrast text colors are corrected.
	pub contrast:                Contrast,
	/// Window chrome.
	pub layout:                  Layout,
	/// The terminal's font size (px, within [`FONT_RANGE`]; Settings ›
	/// Appearance › Font): the grid, and the text drawn in its face beside
	/// it (editors, diffs, notebooks, programs' native views).
	pub font_size:               u16,
	/// The interface's font size (px, within [`FONT_RANGE`]; Settings ›
	/// Appearance › UI font): what the window's frame, blocks, sheets and
	/// popups zoom by ([`Settings::ui_size`]). `None` follows
	/// [`Settings::font_size`] until a size is set apart from it.
	pub ui_font_size:            Option<u16>,
	/// The grid's font families as typed (Settings › Appearance › Font):
	/// one name or a comma list, quotes optional; empty uses the built-in
	/// faces, which always follow as the fallback
	/// ([`crate::profile::font_family`]). A name may pick a face of a
	/// family, its style words after it (`JetBrainsMono Nerd Font Mono
	/// Light`): the grid draws in that face, its bold and italic text in the
	/// family's faces from that weight on (Bold, Light Italic).
	pub font_family:             String,
	/// The families bold text draws in, typed like
	/// [`Settings::font_family`] (Settings › Appearance › Bold font), with
	/// that setting's families and the built-in faces after them; empty
	/// draws the Font families at bold weight. Matched at bold weight:
	/// a family's nearest face draws as it is (a family whose one face is
	/// semibold or bold never gets heavier: bold is never synthesized).
	pub font_family_bold:        String,
	/// The families italic text draws in, typed like
	/// [`Settings::font_family`] (Settings › Appearance › Italic font);
	/// empty draws the Font families' italic. A family without an italic
	/// face draws its upright one as it is, not slanted.
	pub font_family_italic:      String,
	/// The families bold italic text draws in, typed like
	/// [`Settings::font_family`] (Settings › Appearance › Bold italic
	/// font), matched as [`Settings::font_family_bold`] and
	/// [`Settings::font_family_italic`] are; empty draws the Font
	/// families' bold italic (not the bold or italic font's).
	pub font_family_bold_italic: String,
	/// The grid's text weight (within [`WEIGHT_RANGE`]); bold draws
	/// heavier ([`stencil_termview`] derives it).
	pub font_weight:             u16,
	/// Added to the grid's cell width (Settings › Appearance › Cell width):
	/// whole px (`1`, `-1`) or a percentage (`"-7%"`) of the face's
	/// advance. Letters keep their size, centered in their cells. Wherever
	/// rows take [`Settings::adjust_cell_height`] the columns take this: file
	/// blocks' code views, and the machine text of command lenses and agent
	/// chats (`--sf-ls`).
	#[serde(deserialize_with = "cell_adjust_lenient")]
	pub adjust_cell_width:       CellAdjust,
	/// Added to the grid's row height (Settings › Appearance › Line height):
	/// whole px (`2`, `-1`) or a percentage (`"20%"`) of the face's own line
	/// height ([`crate::profile::GRID`]). Text stays centered in the row.
	/// File blocks' code views take the same row ([`crate::profile::row_height`]).
	#[serde(deserialize_with = "cell_adjust_lenient")]
	pub adjust_cell_height:      CellAdjust,
	/// macOS: the grid's text thickens by
	/// [`Settings::font_thicken_strength`] (Settings › Appearance › Thicken
	/// text): CoreText's font smoothing, without a heavier face
	/// (`--tv-thicken`, set by `view::stage`). So does every
	/// view's code and program output (code views, diffs, command lenses,
	/// agent tool output and fenced code), never prose or the interface.
	pub font_thicken:            bool,
	/// How much [`Settings::font_thicken`] thickens: 0, the lightest, to
	/// 255.
	pub font_thicken_strength:   u8,
	/// Room between the grid's text and its pane's sides (px,
	/// 0–[`MAX_PADDING`]; Settings › Appearance › Padding).
	pub padding_x:               u8,
	/// Room between the grid's text and its pane's top and bottom (px,
	/// 0–[`MAX_PADDING`]).
	pub padding_y:               u8,
	/// The interface's font families as typed (Settings › Appearance › UI
	/// font, `--sans`); empty uses the built-in face.
	pub ui_font:                 String,
	/// The monospace text outside the grid (blocks and chrome: `--mono`;
	/// editors: `--code-font`) as typed (Settings › Appearance › Code
	/// font); empty uses the built-in face, and editors follow the Font.
	pub code_font:               String,
	/// What an agent block runs, through the login shell (`omp`).
	pub agent_command:           String,
	/// omp's folder as typed (Settings › Advanced › omp folder): where
	/// Tern reads omp's `config.yml` theme choice and `themes/` (`~` is the
	/// home directory); empty uses the one omp's environment selects
	/// ([`crate::themes::Source::find`]).
	pub omp_dir:                 String,
	/// Where the tab list sits.
	pub tabs:                    TabOrientation,
	/// The vertical tab column hides to a strip at the window's left edge
	/// and slides out while the pointer rests there (or the filter, ⌥'s tab
	/// numbers or one of its menus needs it): `view::sidebar`.
	pub tabs_autohide:           bool,
	/// A wheel or trackpad scroll over the side tabs selects the next or
	/// previous tab instead of scrolling them (Settings › Appearance ›
	/// Scroll over side tabs to switch tabs): `view::vtabs`.
	pub wheel_tabs:              bool,
	/// The side tabs count as one list: tab numbers and their shortcuts
	/// (⌘1–9) run through every session's tabs in the list's order instead
	/// of the current session's (Settings › Appearance › Number side tabs
	/// across sessions). Tabs along the top keep the current session's
	/// numbers: [`Session::numbered_tabs`](crate::session::Session).
	pub global_tab_numbers:      bool,
	/// The focus keys go on to the next tab: moving focus further towards
	/// the window's edge from a block along it selects the previous or next
	/// tab and focuses its block along the edge it comes in from (Settings ›
	/// General › Move focus past the edge to the next tab). ← and → move
	/// between tabs along the top, ↑ and ↓ between side tabs
	/// (`view::commands::focus_dir`).
	pub focus_crosses_tabs:      bool,
	/// The Files pane is the left edge's neighbor for the focus keys: moving
	/// focus left from a block along the stage's left edge focuses it while
	/// it shows (Settings › General › Move focus left into Files). Off, the
	/// focus keys stay on the blocks; → still leaves a focused Files pane
	/// (`view::commands::focus_dir`).
	pub focus_enters_files:      bool,
	/// Icons worn in place of programs' own on tabs, the palette's pane rows
	/// and parked cards (Settings › Appearance › Program icons), by the
	/// program's key (`codex`, `vim`: its icons' `data-program`) or its
	/// command's name (`nvim`): an icon name as plugins give one
	/// (`provider-openai`, `provider:openai`, `sparkle`). A command's name
	/// wins over a key; a plugin's `tern.chrome.program_icon` wins over both,
	/// and a session's own icon (omp's) over all
	/// ([`crate::program::chosen_icon`]).
	pub program_icons:           BTreeMap<String, String>,
	/// Linux and Windows: the system draws the title bar and window
	/// controls above the tab bar (the compositor's server-side decorations
	/// where it offers them, Windows' caption); off, the default, the tab
	/// bar is the title bar with Tern's own controls (`view::csd`).
	pub system_title_bar:        bool,
	/// macOS: the system's traffic lights sit in the tab bar, the default;
	/// off, Tern draws its own in their place (`view::csd`).
	pub system_traffic_lights:   bool,
	/// When panes wear their headers.
	pub pane_headers:            PaneHeaders,
	/// How far panes without focus recede under a wash (`.tn-pane.dim`,
	/// `stage.css`) while a split or a focused picture-in-picture shares the
	/// window, 0–[`MAX_DIM`] %: the share of contrast their text gives up;
	/// 0 keeps every pane at full contrast.
	pub unfocused_dim:           u8,
	/// The widget bar along the window's foot, in order ([`crate::widgets`]);
	/// none by default, and the bar shows while it holds any. While it holds
	/// the Directory widget, the pane headers drop the directory and branch.
	#[serde(deserialize_with = "crate::widgets::lenient")]
	pub widgets:                 Vec<crate::widgets::Placed>,
	/// How the widget bar sets its widgets apart: plain by default, pills,
	/// outlined or divided.
	#[serde(deserialize_with = "crate::widgets::look_lenient")]
	pub widget_look:             crate::widgets::Look,
	/// The widget bar is put away (Show/hide widget bar,
	/// `toggle_widget_bar`): it keeps [`Self::widgets`] for when it shows
	/// again, as it does once its editor opens.
	pub widgets_hidden:          bool,
	/// tmux running in a pane has its status line drawn as Tern's own, in
	/// the pane headers' look (`view::tmux`).
	pub tmux_status:             bool,
	/// Glass, clear or solid surfaces.
	pub material:                Material,
	/// How much of the terminal's background covers the desktop through
	/// glass, 0–100 %: the dark panel's alpha, the light panel's halfway
	/// to opaque, the page's in step
	/// (`view::picker::glass_alpha`).
	pub opacity:                 u8,
	/// The blur radius behind [`Material::Clear`] (pt, 0–[`MAX_BLUR`], 0:
	/// sharp).
	pub blur:                    u8,
	/// Pane cards or flush panes.
	pub density:                 Density,
	/// Programs that speak the Tern Surface Protocol (omp) draw native
	/// surfaces; off, Tern never answers their `hello` and they paint cells.
	/// Plugin blocks and canvases, which have no cells to fall back to, keep
	/// theirs.
	pub native_surfaces:         bool,
	/// Recognized commands (git, ls, cargo, docker…) show their output as
	/// native blocks, the raw output one toggle away; off, they print cells.
	pub command_lenses:          bool,
	/// Built-in lens ids (`git.log`, `stencil_lens::FAMILIES`) that stay off
	/// while [`Self::command_lenses`] is on: their commands print cells.
	pub lenses_disabled:         Vec<String>,
	/// A finished shell command's output longer than this many lines folds
	/// to its first and last lines, and one command keeps this many lines
	/// or an eighth of the scrollback, whichever is more (default
	/// [`crate::profile::FOLD_OUTPUT_LINES`]); 0 never folds and keeps every
	/// line as printed (folds made before stay). Applies to running panes.
	pub fold_output_lines:       u32,
	/// Plugins under `<config>/plugins` (`docs`) load on
	/// this machine; off, none does.
	#[side(host | viewer)]
	pub plugins:                 bool,
	/// Plugin ids that stay unloaded while [`Self::plugins`] is on.
	#[side(host | viewer)]
	pub plugins_disabled:        Vec<String>,
	/// The shell's Tab completions show in a native popover at the cursor
	/// (the shell still decides what completes); off, the shell lists them.
	pub native_completion:       bool,
	/// Program composers (omp's) edit like text fields: ⇧ with the arrows
	/// or a drag selects, ⌘A/⌘C/⌘X, typing replaces the selection
	/// (`view::composer`); off, and while the program edits in Vim mode,
	/// every key is the program's.
	pub native_editing:          bool,
	/// The text system corrects words and suggests the next one as you type
	/// in chat composers (omp's and agent chats'), as in a messaging app; off,
	/// their field turns `spellcheck` off and keyboards type what you tap.
	/// On by default.
	pub chat_autocorrect:        bool,
	/// Markdown headings on surfaces: annotated at body size, or sized;
	/// `None` follows the chat style ([`Headings::of`]).
	pub surface_headings:        Option<Headings>,
	/// Edits on surfaces: inline or split (a program's explicit diff `mode`
	/// wins).
	pub surface_diffs:           DiffLayout,
	/// Columns per tab stop in code and diffs on surfaces
	/// ([`TAB_WIDTH_RANGE`]).
	pub surface_tab_width:       u8,
	/// Runs of tool calls and thoughts in chat transcripts on surfaces fold
	/// under one "Worked · …" head, in every chat style.
	pub surface_fold:            bool,
	/// omp's thoughts on surfaces stay open, flush with the answer, without
	/// the "Thought" head that folds them; the live one keeps its spinner.
	pub expand_thoughts:         bool,
	/// Long lines of code in chat transcripts on surfaces (code blocks,
	/// Markdown fences) wrap at the block's width instead of scrolling
	/// sideways; a program's own `wrap` on a block wins. On by default.
	pub surface_wrap:            bool,
	/// omp's context line along the composer's top edge shows (a click
	/// opens the context panel); off, the composer draws none.
	pub context_bar:             bool,
	/// omp's running subagents and background jobs show as the tray's cards
	/// over the composer (the `tray` surface feature); off, Tern leaves the
	/// feature out and omp shows them as before the tray, as counts over
	/// the composer. Running sessions follow at once. On by default.
	pub agents_tray:             bool,
	/// omp's composer stays open while its pane is not the one being typed
	/// in; off (the default), it folds to one row.
	pub keep_composer_open:      bool,
	/// How omp's composer shows its draft: plain text or rendered Markdown.
	pub composer_text:           ComposerText,
	/// How chat transcripts on surfaces (omp's) read: Reader, Spine or
	/// Console.
	pub surface_chat:            Chat,
	/// How wide the Spine chat style's column runs: Standard, Wide or the
	/// pane's full width.
	pub spine_width:             SpineWidth,
	/// How omp's settings (`/settings`) open over its chat: a window, or a
	/// sheet beside it.
	pub program_settings:        ProgramSettings,
	/// The shell local blocks run as a login shell (`fish`,
	/// `/opt/homebrew/bin/nu`, `~/.local/bin/nu`), with the flags it takes
	/// ([`crate::profile::login_args`]); empty: the baked one
	/// ([`crate::profile::shell`]). A remote host's shells are its own
	/// setting's.
	#[side(host)]
	pub shell:                   String,
	/// Lines of scrollback each terminal pane keeps (default
	/// [`crate::profile::SCROLLBACK_LINES`]); older lines are dropped as new
	/// ones arrive. Changing it applies to running panes too: lowering it
	/// drops their oldest lines at once and frees them.
	///
	/// Retention: the session daemon and every window showing a pane each
	/// keep its scrollback in memory, the last few hundred lines as they
	/// are and the rest as compressed pages of 128 lines, nothing on disk
	/// but the daemon's state file, which keeps each pane's newest 2 MiB of
	/// compressed scrollback (64 MiB in all, the biggest trimmed first) to
	/// restore after a crash. Clear (⇧⌘K) and a program's `ESC [3J` drop the
	/// scrollback and its pages in the daemon and every window.
	pub scrollback_lines:        usize,
	/// Shells draw their prompt as a native bar in [`Self::prompt_style`]
	/// (zsh, bash, fish, nushell and PowerShell; `Imported` only where zsh runs
	/// powerlevel10k); applies to shells started afterwards.
	pub native_prompt:           bool,
	/// The native prompt's preset (what [`Self::prompt_parts`] start from),
	/// or the user's p10k config.
	#[serde(with = "prompt_style_serde")]
	pub prompt_style:            PromptStyle,
	/// The native prompt's parts the user picked over the preset: colors,
	/// fill, shape, frame and its line ends, gap, prompt character,
	/// separators, git, directory and clock formats, icons, a blank line
	/// before each prompt, the segments (p10k element names for the left and
	/// right sides) and whether past prompts collapse to their prompt
	/// character. Each part left out (`null`) takes the preset's; picking a
	/// preset clears them. Don't apply to "Your p10k config"; apply at once
	/// to every pane and every bar on screen.
	#[serde(deserialize_with = "prompt_parts_lenient")]
	pub prompt_parts:            Parts,
	/// Where new tabs start.
	pub new_tabs:                TabDir,
	/// The folder on this machine where windows, sessions and tabs start
	/// when they have no directory to inherit (`~` for home; empty: home).
	/// One that is missing or no folder starts at home.
	#[side(host)]
	pub start_folder:            String,
	/// What new tabs and splits open (⌘T, ⌘D, ⇧⌘D…): a shell, the agent
	/// command, or a chooser asking which block.
	pub new_blocks:              NewBlocks,
	/// Where New agent block opens the agent.
	pub agent_placement:         AgentPlacement,
	/// What a press on another session's tab does.
	pub cross_session_click:     CrossSessionClick,
	/// This user's sessions may be served to other machines and browsers:
	/// off, `tern remote serve --user` and `tern web serve` refuse to start
	/// (one already serving keeps serving until it stops). Connecting to
	/// other machines' sessions does not read it, nor does the system
	/// service (`tern remote serve` as root, `/etc/tern/access.toml`).
	#[side(host)]
	pub share_sessions:          bool,
	/// The session daemon shows its icon in the menu bar (macOS) or the
	/// system tray (Windows, Linux desktops with one) for as long as it
	/// runs: what its panes do, and Tern's actions without a window
	/// (`tern tray`, `crate::tray`). The daemon starts and ends that helper
	/// as this changes (`Settings::saved_tray_icon`).
	#[side(host)]
	pub tray_icon:               bool,
	/// Reconnect to the remote hosts the last window used when Tern starts.
	/// Hosts stay saved either way (`daemon::remote::hosts`): off, Settings ›
	/// Hosts lists them to connect by hand.
	pub reconnect_hosts:         bool,
	/// A remote host that cannot be reached, or whose connection drops,
	/// says so in a notice; off, only its status in the host lists does. A
	/// connection the user just asked for still says why it failed.
	pub host_notices:            bool,
	/// Remote hosts (`user@host:port`, as `daemon::remote::HostSpec`
	/// prints them) whose notices stay quiet while [`Self::host_notices`]
	/// is on, as for that setting off.
	pub quiet_hosts:             Vec<String>,
	/// Saved hosts (`user@host:port`) this machine keeps to itself: the
	/// rest of its saved hosts show to the devices that connect to its
	/// sessions, for them to connect to as well
	/// (`daemon::wire::Request::SharedHosts`).
	#[side(host)]
	pub private_hosts:           Vec<String>,
	/// Tern checks for new builds on its own, downloads them in the
	/// background and installs a downloaded one when it quits
	/// (`crate::update`); off, only Check for Updates asks and only Restart
	/// to Update installs. Each machine keeps its own: a remote host's
	/// updates it when a window reaches it running an older Tern
	/// (`view::hosts::update::auto`).
	#[side(host | viewer)]
	pub auto_update:             bool,
	/// A shipped Tern sends the crash reports its panics leave in the logs
	/// folder to build.stencil.so (`crate::crash`; Settings › Advanced ›
	/// Send crash reports); off, they stay on disk unsent.
	/// `TERN_CRASH_REPORTS=0|1` overrides it.
	#[side(host | viewer)]
	pub crash_reports:           bool,
	/// macOS: a Tern started from a disk image, App Translocation or
	/// Downloads offers to move itself to Applications (`view::relocate`);
	/// its "Don't ask again" turns this off.
	pub ask_to_move:             bool,
	/// macOS and Linux: at each launch Tern brings its integration with the
	/// system up to date (`crate::firstrun::integrate`): on macOS any
	/// bundle its `tern` link on the login shell's `PATH`; a packaged Tern (a
	/// baked commit) on Linux its desktop entries, icons and URL handlers and
	/// the `~/.local/bin/tern` link. Off, launches write none of them;
	/// switching it off in Settings › General › System takes them back
	/// (`tern register` and `tern unregister` still do their part). A Tern
	/// run from a package manager's store (`/nix/store`, `/gnu/store`) never
	/// writes them: its package installs its own. Windows doesn't read it:
	/// Tern registers there only when asked, and that switch shows and
	/// changes the registration itself.
	pub desktop_integration:     bool,
	/// How wide a program's settings sheet (omp's `/settings`) docks in
	/// its pane (px, at least [`MIN_PREFS_WIDTH`]; the pane also keeps it
	/// within its own width).
	pub prefs_width:             u16,
	/// Where the parked panes' pile rests on the stage's bottom edge: its
	/// center as a share of the stage's width (0.5, the middle), set by
	/// sliding a card of the pile sideways (`view::park`).
	pub park_pile:               f32,
	/// The parked panes' pile's size, times its own (1.0) on top of what a
	/// large stage grows it by ([`PARK_PILE_SIZE_RANGE`]), set by dragging a
	/// card of the pile up or down with the secondary button (`view::park`).
	pub park_pile_size:          f32,
	/// Shape edges are anti-aliased; off draws them hard (MSAA still
	/// smooths them).
	pub antialias:               bool,
	/// Every glyph lands on a whole device pixel, as in most terminals
	/// (`-stencil-text-snap: pixel` on the root, set by
	/// `view::Tern::render`); off, glyphs keep quarter-pixel positions.
	pub snap_text:               bool,
	/// Multisample anti-aliasing: shapes shaded per sample.
	pub msaa:                    Msaa,
	/// Most frames a second a window draws, rounded down to a whole share of
	/// its display's refresh (60 draws 55 on a 165 Hz display); `Display`
	/// (the default) draws on every refresh.
	pub frame_rate:              FrameRate,
	/// Frames present on the display's refresh (vsync), the default; off
	/// presents each at once (may tear). It doesn't change how many frames
	/// are drawn ([`Settings::frame_rate`]).
	pub sync_to_display:         bool,
	/// Frames the GPU may queue ahead of the display (1–
	/// [`MAX_FRAMES_QUEUED`]).
	pub frames_queued:           u8,
	/// What draws the windows, from the next start (`crate::gpu::choice`).
	pub renderer:                Renderer,
	/// File blocks: how Markdown opens, wrapping, line numbers, tabs,
	/// auto-save.
	pub files:                   FileSettings,
	/// The Files pane (the file tree): shown, width, what it lists.
	pub file_tree:               FileTreeSettings,
	/// Git blocks: identity, signing, fetching, the AI, the graph and diff
	/// views (Settings › Git).
	pub git:                     stencil_git::settings::GitSettings,
	/// Send to cloud's preferences (Settings › Hosts › Cloud).
	#[cfg(desktop)]
	pub cloud:                   cloud::CloudSettings,
	/// SQLite blocks: their preferences and the recent databases
	/// (Settings › Databases).
	pub sqlite:                  sqlite::SqliteSettings,
	/// Notebook blocks: the kernel, running, editing, outputs and saving
	/// (Settings › Notebooks).
	pub notebook:                notebook::NotebookSettings,
	/// Carly, the assistant: her model, voice and heartbeat (Settings ›
	/// Carly).
	pub carly:                   carly::CarlySettings,
	/// ACP agents: typed agent commands opening as ACP chats and your own
	/// agents (Settings › Agents).
	#[side(nested)]
	pub agents:                  agents::AgentSettings,
	/// A phone: the push gateway it registers with, so the hosts it is
	/// connected to can notify it while Tern is closed (`crate::push`).
	/// `None`: Tern's own, `https://push.stencil.so`; set for a gateway you
	/// host yourself, `https://`, or `http://` for one on `127.0.0.1` or
	/// `localhost` (a test's). The phone's own: it hands the gateway to
	/// each host with its grant.
	pub push_gateway:            Option<String>,
	/// Keys bound over the defaults, by shortcut (`ctrl+a`): each replaces
	/// every default binding of its keys (`view::keymap` names the
	/// actions). Edited in `settings.json` or on the Keyboard page.
	pub keybinds:                BTreeMap<String, Binding>,
	/// The preset the defaults come from, under [`Settings::keybinds`].
	pub keymap:                  KeymapPreset,
	/// The key [`KeymapPreset::Tmux`]'s bindings follow, spelled like a
	/// `keybinds` key (`ctrl+a`), as tmux's `prefix` option.
	pub keymap_prefix:           String,
	/// macOS: Ctrl and ⌘ are swapped system-wide (Karabiner, Modifier
	/// Keys), so Tern reads them back as on PCs ([`Keyboard::Swapped`]):
	/// Ctrl chords reach programs, Ctrl+Shift chords are Tern's and
	/// `keybinds` name the physical keys. Off by default.
	pub swap_ctrl_cmd:           bool,
	/// Which Option keys send Alt on macOS.
	pub option_as_alt:           OptionKey,
	/// Input methods (IME: Japanese, Chinese, Korean…) compose in terminal
	/// panes, programs' composers included; off, keys there type what the
	/// keyboard layout has on them (on macOS the last Roman layout, such as
	/// ABC, takes over while a pane has focus). On Android, off makes the
	/// software keyboard type each key at once, as terminals read keys,
	/// instead of holding a word back until it is finished. On by default,
	/// except on Android ([`TERMINAL_IME`]).
	pub terminal_ime:            bool,
	/// The same for file blocks' editors (code, text and Markdown).
	pub editor_ime:              bool,
	/// Keys of your own on the phone's key row, a cap each, spelled like a
	/// `keybinds` key: a chord (`ctrl+alt+delete`) or a sequence pressed in
	/// turn (`ctrl+b>%`). Empty (the default): the row's own keys alone.
	pub extra_keys:              Vec<String>,
	/// A system-wide key that brings Tern to the front from any app, or
	/// hides it when it is in front (`alt+space`), spelled like a
	/// `keybinds` key; empty (the default) for none. macOS and Windows
	/// (`view::windows`).
	pub global_hotkey:           String,
	/// A system-wide key that shows the quick terminal, a Tern window of its
	/// own over whatever app is in front, or hides it while it has focus
	/// (`ctrl+grave`), spelled like a `keybinds` key; empty (the default) for
	/// none. macOS and Windows; anywhere, `tern quick` does the same
	/// (`view::quick`).
	pub quick_hotkey:            String,
	/// How the quick terminal looks ([`QuickStyle`]).
	pub quick_style:             QuickStyle,
	/// The quick terminal hides when another app or window takes the focus
	/// from it. On by default.
	pub quick_autohide:          bool,
	/// macOS: Secure Keyboard Entry turns on while the focused pane waits
	/// for a password (its program reads a line without echoing it), so
	/// other apps can't read the keys typed into it. On by default.
	pub auto_secure_input:       bool,
	/// macOS: Secure Keyboard Entry stays on whenever a Tern window is
	/// focused, as Terminal.app's menu item of that name. Off by default.
	pub secure_keyboard_entry:   bool,
	/// A lock badge on the focused pane shows while Secure Keyboard Entry
	/// is on.
	pub secure_input_indication: bool,
	/// Clawdi, the desktop pet that reacts to typing and keeps track of
	/// Claude Code and omp sessions, sits on the desktop while Tern runs
	/// (`view::clawdi`; the palette's Desktop pet). Off by default.
	pub clawdi:                  bool,
}

/// What a [`Settings::keybinds`] entry binds its keys to.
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

/// The Files pane's default width (px).
pub const DEFAULT_TREE_WIDTH: u16 = 256;

/// The narrowest Files pane (px).
pub const MIN_TREE_WIDTH: u16 = 180;

/// The widest Files pane (px; the view also keeps it within 45% of the
/// window).
pub const MAX_TREE_WIDTH: u16 = 560;

/// The Files pane (`view::files`): whether it shows and what it lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileTreeSettings {
	/// The pane shows.
	pub open:           bool,
	/// Its width (px, [`MIN_TREE_WIDTH`]–[`MAX_TREE_WIDTH`]).
	pub width:          u16,
	/// Dotfiles show (⇧⌘.).
	pub hidden:         bool,
	/// Git-ignored entries show, dimmed.
	pub ignored:        bool,
	/// The filter searches inside ignored folders.
	pub search_ignored: bool,
	/// Chains of single-folder folders show as one row.
	pub compact:        bool,
	/// The tree reveals the active editor block's file.
	pub reveal:         bool,
	/// A single click glimpses a file (`session::glimpse`); off, it only
	/// selects it, and a double click or Space glimpses it.
	pub preview_click:  bool,
}

impl Default for FileTreeSettings {
	fn default() -> Self {
		Self {
			open:           false,
			width:          DEFAULT_TREE_WIDTH,
			hidden:         true,
			ignored:        true,
			search_ignored: false,
			compact:        true,
			reveal:         true,
			preview_click:  true,
		}
	}
}

/// How file blocks open and show text (the Files preferences page).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
	/// Markdown opens as an editorial document (else as highlighted source).
	pub markdown_rendered: bool,
	/// Code wraps long lines.
	pub wrap_code:         bool,
	/// Prose (Markdown, plain text) wraps long lines.
	pub wrap_prose:        bool,
	/// The code view shows line numbers.
	pub line_numbers:      bool,
	/// Cells per tab stop, unless `.editorconfig` or detection says
	/// otherwise.
	pub tab_width:         u8,
	/// Saving without ⌘S.
	pub auto_save:         AutoSave,
	/// Where images pasted into Markdown are saved, relative to the
	/// document (empty: beside it).
	pub attachments:       String,
}

/// Whether this build is the phone client (iOS, Android): its file
/// defaults read and save as a phone wants.
const PHONE: bool = cfg!(not(hosts));

impl Default for FileSettings {
	fn default() -> Self {
		Self {
			markdown_rendered: true,
			// A phone reads code wrapped, and saves on its own: it has no
			// ⌘S (the phone's file page).
			wrap_code:         PHONE,
			wrap_prose:        true,
			line_numbers:      true,
			tab_width:         4,
			auto_save:         if PHONE {
				AutoSave::AfterDelay(1000)
			} else {
				AutoSave::Off
			},
			attachments:       String::new(),
		}
	}
}

/// The auto-save delay choosing "After a delay" starts with (ms).
pub const AUTO_SAVE_MS: u32 = 1_000;

/// When file blocks save on their own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSave {
	/// Only ⌘S (hot exit keeps unsaved work across quits).
	#[default]
	Off,
	/// This many ms after typing stops.
	AfterDelay(u32),
	/// When the block loses focus.
	OnFocusChange,
}

impl Default for Settings {
	fn default() -> Self {
		Self {
			theme:                   ThemePref::default(),
			theme_dark:              None,
			theme_light:             None,
			copy_on_select:          false,
			middle_paste:            MiddlePaste::Desktop,
			smooth_scroll:           true,
			overscroll:              true,
			three_finger_swipes:     true,
			scroll_speed:            100,
			cursor:                  CursorSettings::default(),
			pointer_shape:           PointerShape::default(),
			scrollbar:               Scrollbar::default(),
			reduce_motion:           ReduceMotion::System,
			link_click:              LinkClick::default(),
			link_target:             LinkTarget::default(),
			browser_data:            BrowserData::default(),
			browser_profiles:        Vec::new(),
			clipboard_write:         Permission::default(),
			hyperlinks:              Permission::default(),
			notifications:           true,
			notification_filters:    Vec::new(),
			paste:                   PasteSettings::default(),
			confirm_close:           ConfirmClose::default(),
			close_empty_sessions:    false,
			contrast:                Contrast::default(),
			layout:                  Layout::default(),
			font_size:               DEFAULT_FONT,
			ui_font_size:            None,
			font_family:             String::new(),
			font_family_bold:        String::new(),
			font_family_italic:      String::new(),
			font_family_bold_italic: String::new(),
			font_weight:             DEFAULT_WEIGHT,
			adjust_cell_width:       CellAdjust::NONE,
			adjust_cell_height:      CellAdjust::NONE,
			font_thicken:            false,
			font_thicken_strength:   u8::MAX,
			padding_x:               DEFAULT_PADDING,
			padding_y:               DEFAULT_PADDING,
			ui_font:                 String::new(),
			code_font:               String::new(),
			agent_command:           String::from(DEFAULT_AGENT),
			omp_dir:                 String::new(),
			tabs:                    TabOrientation::default(),
			tabs_autohide:           false,
			wheel_tabs:              false,
			global_tab_numbers:      false,
			focus_crosses_tabs:      false,
			focus_enters_files:      true,
			program_icons:           BTreeMap::new(),
			system_title_bar:        false,
			system_traffic_lights:   true,
			pane_headers:            PaneHeaders::default(),
			unfocused_dim:           DEFAULT_DIM,
			widgets:                 Vec::new(),
			widget_look:             crate::widgets::Look::default(),
			widgets_hidden:          false,
			tmux_status:             true,
			material:                Material::default(),
			opacity:                 DEFAULT_OPACITY,
			blur:                    DEFAULT_BLUR,
			density:                 Density::default(),
			native_surfaces:         true,
			command_lenses:          true,
			lenses_disabled:         Vec::new(),
			fold_output_lines:       crate::profile::FOLD_OUTPUT_LINES,
			plugins:                 true,
			plugins_disabled:        Vec::new(),
			native_completion:       true,
			native_editing:          true,
			chat_autocorrect:        true,
			surface_headings:        None,
			surface_diffs:           DiffLayout::default(),
			surface_tab_width:       TAB_WIDTH,
			surface_fold:            false,
			expand_thoughts:         false,
			surface_wrap:            true,
			context_bar:             true,
			agents_tray:             true,
			keep_composer_open:      false,
			composer_text:           ComposerText::default(),
			surface_chat:            Chat::default(),
			spine_width:             SpineWidth::default(),
			program_settings:        ProgramSettings::default(),
			shell:                   String::new(),
			scrollback_lines:        crate::profile::SCROLLBACK_LINES,
			native_prompt:           true,
			prompt_style:            PromptStyle::default(),
			prompt_parts:            Parts::default(),
			new_tabs:                TabDir::default(),
			start_folder:            String::new(),
			new_blocks:              NewBlocks::default(),
			agent_placement:         AgentPlacement::default(),
			cross_session_click:     CrossSessionClick::default(),
			share_sessions:          true,
			tray_icon:               true,
			reconnect_hosts:         true,
			host_notices:            true,
			quiet_hosts:             Vec::new(),
			private_hosts:           Vec::new(),
			auto_update:             true,
			crash_reports:           true,
			ask_to_move:             true,
			desktop_integration:     true,
			prefs_width:             DEFAULT_PREFS_WIDTH,
			park_pile:               0.5,
			park_pile_size:          1.0,
			antialias:               true,
			snap_text:               false,
			msaa:                    Msaa::default(),
			frame_rate:              FrameRate::Display,
			sync_to_display:         true,
			frames_queued:           MAX_FRAMES_QUEUED,
			renderer:                Renderer::default(),
			files:                   FileSettings::default(),
			file_tree:               FileTreeSettings::default(),
			git:                     stencil_git::settings::GitSettings::default(),
			#[cfg(desktop)]
			cloud:                   cloud::CloudSettings::default(),
			sqlite:                  sqlite::SqliteSettings::default(),
			notebook:                notebook::NotebookSettings::default(),
			carly:                   carly::CarlySettings::default(),
			agents:                  agents::AgentSettings::default(),
			push_gateway:            None,
			keybinds:                BTreeMap::new(),
			keymap:                  KeymapPreset::default(),
			keymap_prefix:           String::from(DEFAULT_PREFIX),
			swap_ctrl_cmd:           false,
			option_as_alt:           OptionKey::default(),
			terminal_ime:            TERMINAL_IME,
			editor_ime:              true,
			extra_keys:              Vec::new(),
			auto_secure_input:       true,
			secure_keyboard_entry:   false,
			secure_input_indication: true,
			global_hotkey:           String::new(),
			quick_hotkey:            String::new(),
			quick_style:             QuickStyle::default(),
			quick_autohide:          true,
			clawdi:                  false,
		}
	}
}

impl Settings {
	/// Whose conventions keys are read by: this host's, or
	/// [`Keyboard::Swapped`] with [`Settings::swap_ctrl_cmd`] on macOS.
	pub const fn keyboard(&self) -> Keyboard {
		Keyboard::HOST.swapped(self.swap_ctrl_cmd)
	}

	/// The grid's padding across and down (px): [`Settings::padding_x`] and
	/// [`Settings::padding_y`].
	pub fn padding(&self) -> (f32, f32) {
		(f32::from(self.padding_x), f32::from(self.padding_y))
	}

	/// The interface's font size (px): [`Settings::ui_font_size`], else the
	/// terminal's.
	pub fn ui_size(&self) -> u16 {
		self.ui_font_size.unwrap_or(self.font_size)
	}

	/// Sets the terminal's font size alone (Settings › Appearance › Font),
	/// clamped: an interface that followed it keeps the size it had.
	pub fn set_font_size(&mut self, px: u16) {
		self.ui_font_size.get_or_insert(self.font_size);
		self.font_size = px.clamp(FONT_RANGE.0, FONT_RANGE.1);
	}

	/// Zooms the text to terminal size `px` (⌘+ ⌘−, pinches), moving the
	/// interface's size by as much. The move stops where either size meets
	/// [`FONT_RANGE`], so the gap set between them holds.
	pub fn zoom_font(&mut self, px: u16) {
		let (min, max) = (i32::from(FONT_RANGE.0), i32::from(FONT_RANGE.1));
		let (font, ui) = (i32::from(self.font_size), i32::from(self.ui_size()));
		let by = (i32::from(px) - font)
			.min(max - font.max(ui))
			.max(min - font.min(ui));
		let by = i16::try_from(by).unwrap_or(0);
		self.font_size = self.font_size.saturating_add_signed(by);
		self.ui_font_size = self.ui_font_size.map(|ui| ui.saturating_add_signed(by));
	}

	/// Both font sizes back to [`DEFAULT_FONT`], the interface following the
	/// terminal's again (⌘0).
	pub const fn reset_font(&mut self) {
		self.font_size = DEFAULT_FONT;
		self.ui_font_size = None;
	}

	/// The heading style in effect: the user's pick, else the chat style's.
	pub fn headings(&self) -> Headings {
		self
			.surface_headings
			.unwrap_or_else(|| Headings::of(self.surface_chat))
	}

	/// The program local blocks run: [`Settings::shell`] with a leading `~/`
	/// as this user's home, else the baked login shell.
	pub fn shell_program(&self) -> String {
		let shell = self.shell.trim();
		if shell.is_empty() {
			return crate::profile::shell().to_owned();
		}
		match shell
			.strip_prefix('~')
			.and_then(|rest| rest.strip_prefix(std::path::is_separator))
		{
			Some(rest) => crate::session::home_dir()
				.join(rest)
				.to_string_lossy()
				.into_owned(),
			None => shell.to_owned(),
		}
	}

	/// Where windows, sessions and tabs on this machine start with no
	/// directory to inherit: [`Settings::start_folder`] under this user's
	/// home ([`start_folder_in`]).
	pub fn start_folder_dir(&self) -> PathBuf {
		start_folder_in(&self.start_folder, &crate::session::home_dir())
	}

	/// The native prompt style new shells start with; `None` when
	/// [`Settings::native_prompt`] is off.
	pub fn prompt(&self) -> Option<PromptStyle> {
		self.native_prompt.then_some(self.prompt_style)
	}

	/// How native prompt bars look: [`Settings::prompt_style`] with
	/// [`Settings::prompt_parts`] (what every pane's daemon is told).
	pub fn prompt_config(&self) -> PromptConfig {
		PromptConfig { style: self.prompt_style, parts: self.prompt_parts.clone() }
	}

	/// What programs may do with the clipboard: write it unless
	/// [`Settings::clipboard_write`] denies it, and only ask to read it
	/// (which panes refuse).
	pub fn clipboard_policy(&self) -> ClipboardPolicy {
		let write = self.clipboard_write != Permission::Deny;
		ClipboardPolicy { write_clipboard: write, write_primary: write, ..ClipboardPolicy::default() }
	}

	/// How the window draws and presents (the Rendering settings).
	pub fn render_options(&self) -> RenderOptions {
		RenderOptions {
			antialias: self.antialias,
			msaa: self.msaa.samples(),
			max_fps: self.frame_rate.max_fps(),
			vsync: self.sync_to_display,
			frame_latency: u32::from(self.frames_queued),
			..RenderOptions::default()
		}
	}

	/// The saved settings, or the defaults; waits for this process's queued
	/// saves first.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn load() -> Self {
		flush();
		config_dir().map_or_default(|dir| Self::load_from(&dir))
	}

	/// The saved [`Settings::renderer`] alone, or the default: read while the
	/// app boots, before its device opens, without building every setting.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn saved_renderer() -> Renderer {
		/// The one field read of `settings.json`.
		#[derive(Default, Deserialize)]
		#[serde(default)]
		struct Saved {
			/// [`Settings::renderer`].
			renderer: Renderer,
		}
		saved::<Saved>().renderer
	}

	/// The saved [`Settings::crash_reports`] alone, or the default: what a
	/// crash report sender reads (`tern crash-report send` has no window),
	/// without building every setting.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn saved_crash_reports() -> bool {
		/// The one field read of `settings.json`.
		#[derive(Deserialize)]
		#[serde(default)]
		struct Saved {
			/// [`Settings::crash_reports`].
			crash_reports: bool,
		}
		impl Default for Saved {
			/// On, as in [`Settings::default`].
			fn default() -> Self {
				Self { crash_reports: true }
			}
		}
		saved::<Saved>().crash_reports
	}

	/// The saved [`Settings::tray_icon`] alone, or the default: what the
	/// session daemon reads again and again to start and end its tray
	/// helper as the setting changes, without building every setting.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn saved_tray_icon() -> bool {
		/// The one field read of `settings.json`.
		#[derive(Deserialize)]
		#[serde(default)]
		struct Saved {
			/// [`Settings::tray_icon`].
			tray_icon: bool,
		}
		impl Default for Saved {
			/// On, as in [`Settings::default`].
			fn default() -> Self {
				Self { tray_icon: true }
			}
		}
		saved::<Saved>().tray_icon
	}

	/// The saved [`Settings::share_sessions`] alone, or the default: what
	/// the tray's Share Sessions row checks each time the file changes,
	/// without building every setting.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn saved_share_sessions() -> bool {
		/// The one field read of `settings.json`.
		#[derive(Deserialize)]
		#[serde(default)]
		struct Saved {
			/// [`Settings::share_sessions`].
			share_sessions: bool,
		}
		impl Default for Saved {
			/// On, as in [`Settings::default`].
			fn default() -> Self {
				Self { share_sessions: true }
			}
		}
		saved::<Saved>().share_sessions
	}

	/// The settings the page's local storage keeps, or the defaults.
	#[cfg(target_arch = "wasm32")]
	pub fn load() -> Self {
		let text = local_storage().and_then(|storage| storage.get_item(FILE).ok().flatten());
		Self::parse(text.unwrap_or_default().as_bytes())
	}

	/// The settings saved in `dir`, or the defaults; out-of-range values are
	/// clamped.
	pub fn load_from(dir: &Path) -> Self {
		let _span = tracing::debug_span!("settings_load", path = %dir.display()).entered();
		let path = dir.join(FILE);
		let text = std::fs::read(&path).unwrap_or_else(|error| {
			if error.kind() != io::ErrorKind::NotFound {
				tracing::warn!(path = %path.display(), error = %error, "cannot read settings");
			}
			Vec::new()
		});
		let settings = Self::parse(&text);
		tracing::info!(path = %path.display(), "settings loaded");
		settings
	}

	/// Settings from their JSON, or the defaults; out-of-range values are
	/// clamped.
	fn parse(text: &[u8]) -> Self {
		let mut settings = serde_json::from_slice::<Self>(text).unwrap_or_else(|error| {
			if text.is_empty() {
				return Self::default();
			}
			// One unreadable value (a misspelled enum word) leaves just
			// that setting at its default, not the whole file.
			if let Ok(Value::Object(values)) = serde_json::from_slice::<Value>(text) {
				serde_json::from_value(Value::Object(Self::readable(values, &[]))).unwrap_or_else(
					|error| {
						tracing::warn!(%error, "cannot read settings; using defaults");
						Self::default()
					},
				)
			} else {
				tracing::warn!(
					line = error.line(),
					column = error.column(),
					"cannot parse settings; using defaults"
				);
				Self::default()
			}
		});
		settings.migrate(text);
		settings.clamp();
		settings
	}

	/// Carries retired settings over to their successors in a file without
	/// them: `"status_bar": true` loads the widgets the status line showed,
	/// `"dim_unfocused": false` an [`Self::unfocused_dim`] of 0.
	fn migrate(&mut self, text: &[u8]) {
		let Ok(Value::Object(values)) = serde_json::from_slice::<Value>(text) else {
			return;
		};
		if !values.contains_key("widgets") && values.get("status_bar") == Some(&Value::Bool(true)) {
			self.widgets = crate::widgets::classic();
		}
		if !values.contains_key("unfocused_dim")
			&& values.get("dim_unfocused") == Some(&Value::Bool(false))
		{
			self.unfocused_dim = 0;
		}
	}

	/// The entries of `values`, at `path` inside the settings, that read:
	/// an object's unreadable entries are left out one by one, any other
	/// unreadable value whole, with a warning naming it.
	fn readable(values: Map<String, Value>, path: &[&str]) -> Map<String, Value> {
		values
			.into_iter()
			.filter_map(|(key, value)| {
				let Err(error) = serde_json::from_value::<Self>(nest(path, &key, value.clone())) else {
					return Some((key, value));
				};
				if let Value::Object(entries) = value {
					let read = {
						let mut inner = path.to_vec();
						inner.push(key.as_str());
						Self::readable(entries, &inner)
					};
					let read = Value::Object(read);
					if serde_json::from_value::<Self>(nest(path, &key, read.clone())).is_ok() {
						return Some((key, read));
					}
				}
				tracing::warn!(
					key = %dotted(path, &key),
					%error,
					"cannot read a setting; using its default"
				);
				None
			})
			.collect()
	}

	/// Keeps preferences within the same bounds used when loading settings.
	pub fn clamp(&mut self) {
		let settings = self;
		settings.font_size = settings.font_size.clamp(FONT_RANGE.0, FONT_RANGE.1);
		settings.ui_font_size = settings
			.ui_font_size
			.map(|px| px.clamp(FONT_RANGE.0, FONT_RANGE.1));
		settings.font_weight = settings.font_weight.clamp(WEIGHT_RANGE.0, WEIGHT_RANGE.1);
		settings.cursor.glide = settings.cursor.glide.min(MAX_CURSOR_GLIDE);
		settings.opacity = settings.opacity.min(100);
		settings.blur = settings.blur.min(MAX_BLUR);
		settings.unfocused_dim = settings.unfocused_dim.min(MAX_DIM);
		settings.padding_x = settings.padding_x.min(MAX_PADDING);
		settings.padding_y = settings.padding_y.min(MAX_PADDING);
		settings.prefs_width = settings.prefs_width.max(MIN_PREFS_WIDTH);
		settings.park_pile = if settings.park_pile.is_finite() {
			settings.park_pile.clamp(0.0, 1.0)
		} else {
			0.5
		};
		settings.park_pile_size = if settings.park_pile_size.is_finite() {
			settings
				.park_pile_size
				.clamp(PARK_PILE_SIZE_RANGE.0, PARK_PILE_SIZE_RANGE.1)
		} else {
			1.0
		};
		settings.file_tree.width = settings
			.file_tree
			.width
			.clamp(MIN_TREE_WIDTH, MAX_TREE_WIDTH);
		settings.frames_queued = settings.frames_queued.clamp(1, MAX_FRAMES_QUEUED);
		settings.scroll_speed = settings
			.scroll_speed
			.clamp(SCROLL_SPEED_RANGE.0, SCROLL_SPEED_RANGE.1);
		settings.surface_tab_width = settings
			.surface_tab_width
			.clamp(TAB_WIDTH_RANGE.0, TAB_WIDTH_RANGE.1);
		settings.sqlite.clamp();
		settings.notebook.clamp();
		settings.carly.clamp();
		settings.agents.clamp();
		settings.push_gateway = settings
			.push_gateway
			.take()
			.map(|url| url.trim().trim_end_matches('/').to_owned())
			.filter(|url| !url.is_empty());
	}

	/// The JSON `settings.json` keeps: the values off [`Settings::default`]'s.
	/// A section ([`schema::is_section`]: `cursor`, `sqlite.drop`) keeps only
	/// its own changed fields; a map, list or enum stays whole once it
	/// differs. Loading fills in the rest from the defaults of the version
	/// reading it.
	///
	/// # Errors
	/// The settings do not serialize.
	fn changes(&self) -> serde_json::Result<Value> {
		let mut value = serde_json::to_value(self)?;
		if let (Value::Object(values), Value::Object(defaults)) =
			(&mut value, serde_json::to_value(Self::default())?)
		{
			prune(values, &defaults, "");
		}
		Ok(value)
	}

	/// What wheel and trackpad travel is multiplied by
	/// ([`Settings::scroll_speed`] as a factor).
	pub fn wheel_scale(&self) -> f32 {
		f32::from(self.scroll_speed) / 100.0
	}

	/// Queues the settings to be written to [`config_dir`] off this thread
	/// (a newer save replaces one still waiting).
	///
	/// # Errors
	/// No configuration directory, or the settings do not serialize. A failed
	/// write comes later from [`save_failure`], waking `wake`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn save(&self, wake: stencil_thread::Wake) -> io::Result<()> {
		let dir = config_dir()
			.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration directory"))?;
		let changes = self.changes().map_err(io::Error::other)?;
		writer::queue(writer::Save { dir, changes, wake });
		Ok(())
	}

	/// Writes the settings to [`config_dir`] now, on this thread, after any
	/// queued save: a session daemon saving the host preferences a window
	/// edited for its machine ([`side::apply_host`]).
	///
	/// # Errors
	/// No configuration directory, or the settings do not serialize or
	/// write.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn save_now(&self) -> io::Result<()> {
		let dir = config_dir()
			.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration directory"))?;
		flush();
		write(&dir, self.changes().map_err(io::Error::other)?)
	}

	/// Writes the settings to the page's local storage (`wake` is unused: the
	/// write is done on return).
	///
	/// # Errors
	/// No local storage, or the browser refused the write.
	#[cfg(target_arch = "wasm32")]
	pub fn save(&self, wake: stencil_thread::Wake) -> io::Result<()> {
		let _ = wake;
		let storage = local_storage()
			.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no local storage"))?;
		let old = storage.get_item(FILE).ok().flatten();
		let changes = self.changes().map_err(io::Error::other)?;
		let text = serde_json::to_string(&with_unread(changes, old.as_deref().map(str::as_bytes)))
			.map_err(io::Error::other)?;
		storage
			.set_item(FILE, &text)
			.map_err(|_| io::Error::other("the browser refused to store the settings"))
	}
}

/// `value` as the settings JSON holding it at `path` then `key`
/// (`{"cursor": {"glide": 120}}`).
fn nest(path: &[&str], key: &str, value: Value) -> Value {
	let mut nested = Value::Object(Map::from_iter([(key.to_owned(), value)]));
	for section in path.iter().rev() {
		nested = Value::Object(Map::from_iter([((*section).to_owned(), nested)]));
	}
	nested
}

/// `key` at `path`, dotted (`cursor.glide`).
fn dotted(path: &[&str], key: &str) -> String {
	path
		.iter()
		.copied()
		.chain([key])
		.collect::<Vec<_>>()
		.join(".")
}

/// Adds to `changes` (at `path`; what [`Settings::changes`] keeps) the
/// entries of the file's previous `old` ones that the settings did not take
/// in, so a save keeps them: names this version does not know (a newer
/// Tern's, a misspelling) and values it cannot read, both loaded as the
/// defaults. An entry that read as a setting is the settings' to keep or
/// leave out; a section is merged field by field.
fn keep_unread(
	changes: &mut Map<String, Value>,
	old: Map<String, Value>,
	path: &[&str],
	base: &Settings,
) {
	for (key, value) in old {
		if path.is_empty() && RETIRED.contains(&key.as_str()) {
			continue;
		}
		let inner: Vec<&str> = path.iter().copied().chain([key.as_str()]).collect();
		match value {
			Value::Object(old) if schema::is_section(&inner.join(".")) => {
				match changes.get_mut(&key) {
					Some(Value::Object(fields)) => keep_unread(fields, old, &inner, base),
					Some(_) => {},
					None => {
						let mut fields = Map::new();
						keep_unread(&mut fields, old, &inner, base);
						if !fields.is_empty() {
							changes.insert(key.clone(), Value::Object(fields));
						}
					},
				}
			},
			value => {
				if changes.contains_key(&key) {
					continue;
				}
				let read = serde_json::from_value::<Settings>(nest(path, &key, value.clone()));
				if !matches!(read, Ok(read) if read != *base) {
					changes.insert(key.clone(), value);
				}
			},
		}
	}
}

/// Root keys earlier releases wrote that [`Settings::migrate`] carried over:
/// a save drops them, so a successor the user changed since (an emptied
/// widget bar) is not migrated again.
const RETIRED: &[&str] = &["status_bar", "dim_unfocused"];

/// `changes` ([`Settings::changes`]) with what the file's previous `old`
/// text holds that the settings did not read ([`keep_unread`]).
fn with_unread(changes: Value, old: Option<&[u8]>) -> Value {
	let Value::Object(mut changes) = changes else {
		return changes;
	};
	let old = old.and_then(|text| serde_json::from_slice::<Value>(text).ok());
	if let Some(Value::Object(old)) = old
		&& let Ok(base) = serde_json::from_value::<Settings>(Value::Object(Map::new()))
	{
		keep_unread(&mut changes, old, &[], &base);
	}
	Value::Object(changes)
}

/// Drops the fields of `values` (at the dotted `path`, empty at the root)
/// equal to `defaults`', and those of each section under it.
fn prune(values: &mut Map<String, Value>, defaults: &Map<String, Value>, path: &str) {
	values.retain(|key, value| {
		let Some(default) = defaults.get(key) else {
			return true;
		};
		if value == default {
			return false;
		}
		let dotted = if path.is_empty() {
			key.clone()
		} else {
			format!("{path}.{key}")
		};
		if let (Value::Object(section), Value::Object(section_defaults)) = (value, default)
			&& schema::is_section(&dotted)
		{
			prune(section, section_defaults, &dotted);
		}
		true
	});
}

/// Writes `changes` ([`Settings::changes`]) to `dir/settings.json`
/// atomically, keeping what the file held that the settings did not read
/// ([`with_unread`]).
#[cfg(not(target_arch = "wasm32"))]
fn write(dir: &Path, changes: Value) -> io::Result<()> {
	let _span = tracing::debug_span!("settings_save", path = %dir.display()).entered();
	std::fs::create_dir_all(dir)?;
	let old = std::fs::read(dir.join(FILE)).ok();
	let json =
		serde_json::to_vec_pretty(&with_unread(changes, old.as_deref())).map_err(io::Error::other)?;
	let tmp = dir.join(format!("{FILE}.tmp"));
	std::fs::write(&tmp, json)?;
	std::fs::rename(&tmp, dir.join(FILE))
}

/// Why the last queued save failed to write, once (a window shows it).
#[cfg(not(target_arch = "wasm32"))]
pub fn save_failure() -> Option<String> {
	writer::take_failure()
}

/// Waits until this process's queued saves are on disk: before reading
/// the file back, and as the app quits.
#[cfg(not(target_arch = "wasm32"))]
pub fn flush() {
	writer::flush();
}

pub mod agents;
pub mod carly;
#[cfg(desktop)]
pub mod cloud;
pub mod notebook;
pub mod prompt;
pub(crate) mod schema;
pub mod side;
pub mod sqlite;
#[cfg(not(target_arch = "wasm32"))]
mod writer;

/// The page's local storage, when the browser allows it.
#[cfg(target_arch = "wasm32")]
fn local_storage() -> Option<web_sys::Storage> {
	web_sys::window()?.local_storage().ok().flatten()
}

/// The folder a [`Settings::start_folder`] of `text` names for `home`'s user.
///
/// `~` and `~/…` resolve under `home`, a relative path from it, an absolute
/// one as it is. Empty, missing or not a folder: `home` (the last two with a
/// warning), so a start folder never fails a spawn.
pub fn start_folder_in(text: &str, home: &Path) -> PathBuf {
	let text = text.trim();
	if text.is_empty() {
		return home.to_path_buf();
	}
	let dir = match text.strip_prefix('~') {
		Some("") => home.to_path_buf(),
		Some(rest) if rest.starts_with(std::path::is_separator) => {
			home.join(rest.trim_start_matches(std::path::is_separator))
		},
		// An absolute path replaces `home`.
		_ => home.join(text),
	};
	if dir.is_dir() {
		return dir;
	}
	tracing::warn!(start_folder = text, "the start folder is not a folder: starting at home");
	home.to_path_buf()
}

/// The fields `T` reads of the saved `settings.json`, or `T`'s defaults
/// when it is missing or unreadable.
#[cfg(not(target_arch = "wasm32"))]
fn saved<T: serde::de::DeserializeOwned + Default>() -> T {
	let Some(path) = config_dir().map(|dir| dir.join(FILE)) else {
		return T::default();
	};
	std::fs::read(&path)
		.ok()
		.and_then(|text| serde_json::from_slice::<T>(&text).ok())
		.unwrap_or_default()
}

/// The file the settings are saved in (`settings.json` in [`config_dir`]),
/// whether or not it exists yet: what a process that follows another's
/// saves watches (`crate::tray`).
#[cfg(not(target_arch = "wasm32"))]
pub fn file() -> Option<PathBuf> {
	config_dir().map(|dir| dir.join(FILE))
}

/// Where settings live: `$TERN_CONFIG_DIR`, else the platform's
/// configuration directory for Tern ([`Env::config_dir`]).
pub fn config_dir() -> Option<PathBuf> {
	config_dir_in(Env::current())
}

/// [`config_dir`] for `env` (another user's login environment, when the
/// network service looks for their daemon).
pub fn config_dir_in(env: Env<'_>) -> Option<PathBuf> {
	env.path(CONFIG_DIR_ENV).or_else(|| env.config_dir("Tern"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn saves_only_values_off_their_defaults() {
		assert_eq!(Settings::default().changes().expect("json"), serde_json::json!({}));
		let mut settings = Settings { font_size: 15, ..Settings::default() };
		settings.cursor.glide = 120;
		settings.sqlite.drop.quoted = false;
		settings.files.auto_save = AutoSave::AfterDelay(1200);
		settings.prompt_parts.icons = Some(false);
		settings
			.keybinds
			.insert(String::from("ctrl+a"), Binding::One(String::from("new_tab")));
		let changes = settings.changes().expect("json");
		assert_eq!(
			changes,
			serde_json::json!({
				"font_size": 15,
				"cursor": {"glide": 120},
				"sqlite": {"drop": {"quoted": false}},
				"files": {"auto_save": {"after_delay": 1200}},
				"prompt_parts": {"icons": false},
				"keybinds": {"ctrl+a": "new_tab"},
			})
		);
		assert_eq!(Settings::parse(changes.to_string().as_bytes()), settings);
	}

	#[test]
	fn font_keys_move_both_sizes_and_keep_their_gap() {
		let mut s = Settings::default();
		s.zoom_font(16);
		assert_eq!((s.font_size, s.ui_size()), (16, 16), "the interface follows until set apart");
		s.set_font_size(18);
		assert_eq!((s.font_size, s.ui_size()), (18, 16), "the Font size alone");
		s.zoom_font(FONT_RANGE.1);
		assert_eq!((s.font_size, s.ui_size()), (FONT_RANGE.1, FONT_RANGE.1 - 2), "stops at the end");
		s.zoom_font(0);
		assert_eq!((s.font_size, s.ui_size()), (FONT_RANGE.0 + 2, FONT_RANGE.0), "and the start");
		s.reset_font();
		assert_eq!((s.font_size, s.ui_font_size), (DEFAULT_FONT, None));
	}

	#[test]
	fn an_interface_size_set_apart_survives_a_reload() {
		// Even at the default: were it left out, it would follow the Font
		// size again.
		let settings =
			Settings { font_size: 16, ui_font_size: Some(DEFAULT_FONT), ..Settings::default() };
		let saved = settings.changes().expect("json").to_string();
		assert_eq!(Settings::parse(saved.as_bytes()).ui_size(), DEFAULT_FONT);
	}

	/// [`Settings::changes`] leaves out a section's fields at their defaults,
	/// so every section must read a left-out field as [`Settings::default`]'s.
	#[test]
	fn every_section_reads_left_out_fields_as_the_defaults() {
		fn sections(value: &Value, path: &str, out: &mut Vec<String>) {
			let Some(fields) = value.as_object() else {
				return;
			};
			if !path.is_empty() {
				if !schema::is_section(path) {
					return;
				}
				out.push(path.to_owned());
			}
			for (key, field) in fields {
				let key = if path.is_empty() {
					key.clone()
				} else {
					format!("{path}.{key}")
				};
				sections(field, &key, out);
			}
		}
		let defaults = serde_json::to_value(Settings::default()).expect("json");
		let mut paths = Vec::new();
		sections(&defaults, "", &mut paths);
		for known in ["cursor", "prompt_parts", "files", "sqlite", "sqlite.drop", "carly", "agents"] {
			assert!(paths.iter().any(|path| path == known), "{known} in {paths:?}");
		}
		for path in paths {
			let mut tree = defaults.clone();
			*tree
				.pointer_mut(&format!("/{}", path.replace('.', "/")))
				.expect("section") = serde_json::json!({});
			let loaded: Settings =
				serde_json::from_value(tree).unwrap_or_else(|error| panic!("{path}: {error}"));
			assert_eq!(loaded, Settings::default(), "{path}");
		}
	}

	#[test]
	fn load_drops_invalid_built_in_blank_and_duplicate_custom_agents() {
		let dir = std::env::temp_dir().join(format!("tern-settings-agents-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("dir");
		let agent =
			|id: &str, command: &str| serde_json::json!({"id": id, "name": id, "command": command});
		let custom = [
			(agent("mine", "my-agent"), true),
			(agent("Mine", "x"), false),
			(agent("-mine", "x"), false),
			(agent(&"a".repeat(65), "x"), false),
			(agent("claude", "x"), false),
			(agent("blank", "  "), false),
			(agent("mine", "other"), false),
		];
		let json = serde_json::json!({
			"agents": {"custom": custom.iter().map(|(agent, _)| agent.clone()).collect::<Vec<_>>()}
		});
		std::fs::write(dir.join("settings.json"), json.to_string()).expect("write");
		let loaded = Settings::load_from(&dir);
		let _ = std::fs::remove_dir_all(&dir);
		let kept: Vec<_> = loaded
			.agents
			.custom
			.iter()
			.map(|agent| (agent.id.as_str(), agent.command.as_str()))
			.collect();
		assert_eq!(kept, [("mine", "my-agent")]);
		assert_eq!(custom.iter().filter(|(_, keep)| *keep).count(), kept.len());
	}

	#[test]
	fn round_trips_defaults_missing_keys_and_clamps_the_font() {
		let dir = std::env::temp_dir().join(format!("tern-settings-{}", std::process::id()));
		let settings = Settings {
			theme: ThemePref::Dark,
			theme_light: Some(String::from("dark-nord")),
			layout: Layout::Rail,
			font_size: 15,
			widgets: crate::widgets::classic(),
			overscroll: false,
			native_prompt: false,
			prompt_style: PromptStyle::Starship,
			prompt_parts: Parts {
				palette: Some(stencil_term::prompt_bar::design::Palette::Nord),
				shape: stencil_term::PromptShape::Chips,
				char: stencil_term::prompt_bar::design::PromptChar::custom("»"),
				icons: Some(false),
				collapse: false,
				layout: Some(stencil_term::Layout {
					left:  vec![String::from("dir"), String::from("vcs")],
					right: vec![String::from("kubecontext")],
				}),
				..Parts::default()
			},
			msaa: Msaa::X4,
			keymap: KeymapPreset::Tmux,
			keymap_prefix: String::from("ctrl+a"),
			agent_placement: AgentPlacement::ReplaceIfAlone,
			reduce_motion: ReduceMotion::On,
			pointer_shape: PointerShape::Arrow,
			scrollbar: Scrollbar::Always,
			..Settings::default()
		};
		let changes = settings.changes().expect("json");
		write(&dir, changes).expect("save");
		assert_eq!(Settings::load_from(&dir), settings);
		let saved = std::fs::read_to_string(dir.join(FILE)).expect("read");
		assert!(saved.contains(r#""prompt_style": "starship""#), "{saved}");
		assert!(saved.contains(r#""palette": "nord""#), "{saved}");
		assert!(saved.contains(r#""char": "custom:»""#), "{saved}");
		assert!(saved.contains(r#""msaa": "4x""#), "{saved}");
		assert!(saved.contains(r#""keymap": "tmux""#), "{saved}");
		assert!(saved.contains(r#""agent_placement": "replace_if_alone""#), "{saved}");
		assert!(saved.contains(r#""reduce_motion": "on""#), "{saved}");
		assert!(saved.contains(r#""pointer_shape": "arrow""#), "{saved}");
		assert!(saved.contains(r#""scrollbar": "always""#), "{saved}");
		assert_eq!(settings.prompt(), None);
		assert_eq!(settings.render_options().msaa, 4);
		std::fs::write(
			dir.join(FILE),
			br#"{"font_size": 400, "frames_queued": 0, "prompt_look": "native", "prompt_style": "bogus", "keymap": "zellij",
			"prompt_parts": {"palette": "blob", "fill": "text", "shape": "zigzag", "layout": ["dir"]},
			"keybinds": {"ctrl+a": "edit.select_all", "cmd+d": ["split_right", "new_tab"], "ctrl+b": []}}"#,
		)
		.expect("write");
		let loaded = Settings::load_from(&dir);
		let actions = |keys: &str| loaded.keybinds.get(keys).map(Binding::actions);
		assert_eq!(actions("ctrl+a"), Some(["edit.select_all".to_owned()].as_slice()));
		assert_eq!(
			actions("cmd+d"),
			Some(["split_right".to_owned(), "new_tab".to_owned()].as_slice())
		);
		assert_eq!(actions("ctrl+b"), Some([].as_slice()));
		assert_eq!(loaded.font_size, FONT_RANGE.1);
		assert_eq!(loaded.frames_queued, 1);
		assert_eq!(loaded.theme, ThemePref::Light);
		assert_eq!(loaded.keymap, KeymapPreset::Tern);
		assert_eq!(loaded.prompt(), Some(PromptStyle::Imported));
		let parts = &loaded.prompt_parts;
		assert_eq!(parts.palette, None, "an unknown palette is the preset's");
		assert_eq!(parts.fill, Some(stencil_term::prompt_bar::design::Fill::Text));
		assert_eq!(parts.layout, None);
		assert!(parts.collapse);
		let odd: Settings = serde_json::from_str(r#"{"prompt_parts":"classic"}"#).expect("parse");
		assert_eq!(odd.prompt_parts, Parts::default());
		std::fs::write(dir.join(FILE), b"not json").expect("write");
		assert_eq!(Settings::load_from(&dir), Settings::default());
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn frame_rate_is_optional_and_independent_of_vsync() {
		assert_eq!(Settings::parse(br#"{"frame_rate":"60"}"#).frame_rate, FrameRate::Fps60);
		let unknown = Settings::parse(br#"{"frame_rate":"75","font_size":16}"#);
		assert_eq!(unknown.frame_rate, FrameRate::Display);
		assert_eq!(unknown.font_size, 16);
		let vsync_off = Settings::parse(br#"{"sync_to_display":false}"#);
		assert_eq!(vsync_off.frame_rate, FrameRate::Display);
		assert!(!vsync_off.render_options().vsync);
		assert!(vsync_off.changes().unwrap().get("frame_rate").is_none());
		for (frame_rate, expected) in
			FrameRate::ALL
				.into_iter()
				.zip([None, Some(120), Some(60), Some(30)])
		{
			let settings = Settings { frame_rate, ..Settings::default() };
			assert_eq!(settings.render_options().max_fps, expected);
		}
	}

	#[test]
	fn an_unreadable_value_defaults_alone_and_saves_keep_what_did_not_read() {
		let dir = std::env::temp_dir().join(format!("tern-settings-unread-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("dir");
		std::fs::write(
			dir.join(FILE),
			br#"{"tabs": "vertical", "widgets": [{"id": "cwd"}], "surface_fold": true, "font_size": 15,
			"from_a_newer_tern": {"x": 1}, "cursor": {"glide": "fast", "blink": false}}"#,
		)
		.expect("write");
		let mut loaded = Settings::load_from(&dir);
		assert_eq!(loaded.tabs, TabOrientation::default());
		assert!(!loaded.widgets.is_empty() && loaded.surface_fold);
		assert_eq!(loaded.font_size, 15);
		assert_eq!((loaded.cursor.blink, loaded.cursor.glide), (false, 0));
		loaded.font_size = 16;
		loaded.widgets.clear();
		write(&dir, loaded.changes().expect("json")).expect("save");
		let saved: Value =
			serde_json::from_slice(&std::fs::read(dir.join(FILE)).expect("read")).expect("json");
		let _ = std::fs::remove_dir_all(&dir);
		assert_eq!(
			saved,
			serde_json::json!({
				"tabs": "vertical",
				"surface_fold": true,
				"font_size": 16,
				"from_a_newer_tern": {"x": 1},
				"cursor": {"glide": "fast", "blink": false},
			})
		);
	}

	#[test]
	fn removed_layout_names_and_null_widgets_load_leniently() {
		let loaded: Settings =
			serde_json::from_str(r#"{"layout":"Classic","font_size":15,"widgets":null}"#)
				.expect("parse");
		assert_eq!(loaded.layout, Layout::default());
		assert_eq!(loaded.font_size, 15);
		assert!(loaded.widgets.is_empty());
		for name in ["Edge", "Strip", "bogus"] {
			let loaded: Settings =
				serde_json::from_str(&format!(r#"{{"layout":"{name}"}}"#)).expect("parse");
			assert_eq!(loaded.layout, Layout::Tiles, "{name}");
		}
		let loaded: Settings = serde_json::from_str(r#"{"layout":"Studio"}"#).expect("parse");
		assert_eq!(loaded.layout, Layout::Studio);
	}

	#[test]
	fn a_shown_status_bar_migrates_to_the_classic_widgets_once() {
		let dir = std::env::temp_dir().join(format!("tern-settings-widgets-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("dir");
		std::fs::write(dir.join(FILE), br#"{"status_bar": true}"#).expect("write");
		let mut loaded = Settings::load_from(&dir);
		assert_eq!(loaded.widgets, crate::widgets::classic());
		write(&dir, loaded.changes().expect("json")).expect("save");
		let saved: Value =
			serde_json::from_slice(&std::fs::read(dir.join(FILE)).expect("read")).expect("json");
		assert!(saved.get("widgets").is_some() && saved.get("status_bar").is_none(), "{saved}");
		loaded.widgets.clear();
		write(&dir, loaded.changes().expect("json")).expect("save");
		let emptied = Settings::load_from(&dir);
		std::fs::write(dir.join(FILE), br#"{"status_bar": true, "widgets": []}"#).expect("write");
		let both = Settings::load_from(&dir);
		let _ = std::fs::remove_dir_all(&dir);
		assert!(emptied.widgets.is_empty());
		assert!(both.widgets.is_empty());
	}

	#[test]
	fn dimming_turned_off_stays_off_until_changed() {
		assert_eq!(Settings::parse(br#"{"dim_unfocused": true}"#).unfocused_dim, DEFAULT_DIM);
		assert_eq!(Settings::parse(br#"{"unfocused_dim": 90}"#).unfocused_dim, MAX_DIM);
		let both = br#"{"dim_unfocused": false, "unfocused_dim": 15}"#;
		assert_eq!(Settings::parse(both).unfocused_dim, 15);
		let dir = std::env::temp_dir().join(format!("tern-settings-dim-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("dir");
		std::fs::write(dir.join(FILE), br#"{"dim_unfocused": false}"#).expect("write");
		let mut loaded = Settings::load_from(&dir);
		let off = loaded.unfocused_dim;
		// Back to the default, which a save leaves out: the retired key
		// must go with it, or the next load turns dimming off again.
		loaded.unfocused_dim = DEFAULT_DIM;
		write(&dir, loaded.changes().expect("json")).expect("save");
		let reset = Settings::load_from(&dir);
		let _ = std::fs::remove_dir_all(&dir);
		assert_eq!(off, 0);
		assert_eq!(reset.unfocused_dim, DEFAULT_DIM);
	}

	#[test]
	fn font_settings_round_trip_and_the_weight_clamps() {
		let settings = Settings {
			font_weight: 500,
			ui_font: String::from("Inter"),
			code_font: String::from("JetBrains Mono"),
			..Settings::default()
		};
		let json = serde_json::to_vec(&settings).expect("serialize");
		assert_eq!(Settings::parse(&json), settings);
		assert_eq!(Settings::parse(br#"{"font_weight": 2000}"#).font_weight, WEIGHT_RANGE.1);
		assert_eq!(Settings::parse(b"{}").font_weight, DEFAULT_WEIGHT);
	}

	#[test]
	fn new_blocks_read_older_kinds_and_round_trip_ask() {
		assert_eq!(Settings::parse(b"{}").new_blocks, NewBlocks::Shell);
		assert_eq!(Settings::parse(br#"{"new_blocks": "Agent"}"#).new_blocks, NewBlocks::Agent);
		assert_eq!(Settings::parse(br#"{"new_blocks": "Shell"}"#).new_blocks, NewBlocks::Shell);
		let settings = Settings { new_blocks: NewBlocks::Ask, ..Settings::default() };
		let changes = settings.changes().expect("json");
		assert_eq!(changes, serde_json::json!({"new_blocks": "Ask"}));
		let json = serde_json::to_vec(&settings).expect("serialize");
		assert_eq!(Settings::parse(&json), settings);
		assert_eq!(
			Settings::parse(br#"{"new_blocks": "Sometimes", "font_size": 15}"#).new_blocks,
			NewBlocks::Shell,
			"an unknown word leaves just this setting at its default"
		);
	}

	#[test]
	fn chat_autocorrect_defaults_on_and_round_trips_off() {
		assert!(Settings::default().chat_autocorrect);
		assert!(Settings::parse(b"{}").chat_autocorrect);
		let settings = Settings { chat_autocorrect: false, ..Settings::default() };
		let changes = settings.changes().expect("json");
		assert_eq!(changes, serde_json::json!({"chat_autocorrect": false}));
		let json = serde_json::to_vec(&settings).expect("serialize");
		assert_eq!(Settings::parse(&json), settings);
		assert!(!Settings::parse(br#"{"chat_autocorrect": false}"#).chat_autocorrect);
	}

	#[test]
	fn cell_adjustments_round_trip_and_load_leniently() {
		for (adjust, json) in [(CellAdjust::Px(-2), "-2"), (CellAdjust::Percent(12.5), r#""12.5%""#)]
		{
			let settings = Settings {
				adjust_cell_width: adjust,
				adjust_cell_height: adjust,
				..Settings::default()
			};
			let saved = serde_json::to_string(&settings).expect("serialize");
			for key in ["adjust_cell_width", "adjust_cell_height"] {
				assert!(saved.contains(&format!(r#""{key}":{json}"#)), "{saved}");
			}
			assert_eq!(Settings::parse(saved.as_bytes()), settings);
		}
		let loaded = Settings::parse(br#"{"adjust_cell_width": "-7%", "font_size": 15}"#);
		assert_eq!(loaded.adjust_cell_width, CellAdjust::Percent(-7.0));
		for bad in [r#""tall""#, "2.5", "40000", "null"] {
			let loaded = Settings::parse(
				format!(
					r#"{{"adjust_cell_width": {bad}, "adjust_cell_height": {bad}, "font_size": 15}}"#
				)
				.as_bytes(),
			);
			assert_eq!(loaded.adjust_cell_width, CellAdjust::NONE, "{bad}");
			assert_eq!(loaded.adjust_cell_height, CellAdjust::NONE, "{bad}");
			assert_eq!(loaded.font_size, 15, "{bad}");
		}
	}

	#[test]
	fn the_start_folder_resolves_under_home_and_falls_back_to_it() {
		let home = tempfile::tempdir().expect("home");
		let home = home.path();
		let code = home.join("code");
		std::fs::create_dir(&code).expect("code");
		std::fs::write(home.join("notes.txt"), "").expect("file");
		let absolute = code.to_string_lossy().into_owned();
		for (text, want) in [
			("", home.to_path_buf()),
			("  ", home.to_path_buf()),
			("~", home.to_path_buf()),
			("~/code", code.clone()),
			(" ~/code/ ", code.clone()),
			("code", code.clone()),
			(absolute.as_str(), code),
			("~/missing", home.to_path_buf()),
			("/nowhere/at/all", home.to_path_buf()),
			("~/notes.txt", home.to_path_buf()),
			("~code", home.to_path_buf()),
		] {
			assert_eq!(start_folder_in(text, home), want, "{text:?}");
		}
		let settings = Settings { start_folder: String::from("~/code"), ..Settings::default() };
		let changes = settings.changes().expect("json");
		assert_eq!(changes, serde_json::json!({"start_folder": "~/code"}));
		assert_eq!(Settings::parse(changes.to_string().as_bytes()), settings);
		assert_eq!(Settings::parse(b"{}").start_folder, "", "unset: home");
	}

	#[test]
	fn the_shell_setting_starts_from_home_after_a_tilde() {
		let program = |shell: &str| Settings { shell: shell.to_owned(), ..Settings::default() };
		let nu = crate::session::home_dir().join(".local/bin/nu");
		assert_eq!(program(" ~/.local/bin/nu ").shell_program(), nu.to_string_lossy());
		assert_eq!(program("/opt/homebrew/bin/nu").shell_program(), "/opt/homebrew/bin/nu");
		assert_eq!(program("~nu").shell_program(), "~nu", "another user's home is not ours");
		assert_eq!(program("").shell_program(), crate::profile::shell());
	}
}
