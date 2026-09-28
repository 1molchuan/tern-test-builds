//! Persisted preferences: theme, layout, font size and the sidebar.
//!
//! Stored as pretty JSON in `settings.json` under [`config_dir`], written
//! atomically (temporary file + rename). A missing, unreadable or
//! unparsable file yields the defaults; headless sessions never read or
//! write it.

use std::{
	io,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stencil_termview::FONT_RANGE;

/// The settings file name inside [`config_dir`].
const FILE: &str = "settings.json";

/// Environment variable that relocates the config directory.
pub const CONFIG_DIR_ENV: &str = "TERN_CONFIG_DIR";

/// The default grid font size (px).
pub const DEFAULT_FONT: u16 = 13;

/// The window's color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePref {
	/// Follow the operating system.
	System,
	/// Always light.
	Light,
	/// Always dark: the default, the baked profile's black glass
	/// ([`crate::profile`]).
	#[default]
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

/// How much chrome frames the terminals, switched at runtime (palette,
/// ⌃⌘L). Every layout shows the same tabs and panes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
	/// The kit shell: topbar with crumbs, sidebar (tabs, panes, the focused
	/// pane's foot), the panel card and pane headers.
	#[default]
	Classic,
	/// The window is the terminal, tabs centred in a slim titlebar.
	Edge,
	/// Chrome/Zed: a tab strip whose active tab flows into the terminal,
	/// and a status line.
	Strip,
	/// Arc: two-line tabs down the left edge on the glass, no topbar.
	Rail,
	/// Zen: the terminal fills the window; a glass pill holds the tabs and
	/// fades while you type.
	Float,
	/// Tiling: every pane its own card on the glass.
	Tiles,
}

impl Layout {
	/// Every layout, in the order ⌃⌘L cycles them.
	pub const ALL: [Self; 6] = [Self::Classic, Self::Edge, Self::Strip, Self::Rail, Self::Float, Self::Tiles];

	/// The next layout ⌃⌘L switches to.
	pub fn next(self) -> Self {
		let i = Self::ALL.iter().position(|&l| l == self).unwrap_or(0);
		Self::ALL[(i + 1) % Self::ALL.len()]
	}

	/// Label for the palette.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Classic => "Classic",
			Self::Edge => "Edge",
			Self::Strip => "Strip",
			Self::Rail => "Rail",
			Self::Float => "Float",
			Self::Tiles => "Tiles",
		}
	}
}

/// Everything Tern remembers between launches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
	/// Color scheme.
	pub theme:             ThemePref,
	/// Window chrome.
	pub layout:            Layout,
	/// Grid font size (px, within [`FONT_RANGE`]).
	pub font_size:         u16,
	/// The sidebar is collapsed to the rail.
	pub sidebar_collapsed: bool,
}

impl Default for Settings {
	fn default() -> Self {
		Self {
			theme:             ThemePref::default(),
			layout:            Layout::default(),
			font_size:         DEFAULT_FONT,
			sidebar_collapsed: false,
		}
	}
}

impl Settings {
	/// The saved settings, or the defaults.
	pub fn load() -> Self {
		config_dir().map_or_else(Self::default, |dir| Self::load_from(&dir))
	}

	/// The settings saved in `dir`, or the defaults; out-of-range values are
	/// clamped.
	pub fn load_from(dir: &Path) -> Self {
		let mut settings = std::fs::read(dir.join(FILE))
			.ok()
			.and_then(|text| serde_json::from_slice::<Self>(&text).ok())
			.unwrap_or_default();
		settings.font_size = settings.font_size.clamp(FONT_RANGE.0, FONT_RANGE.1);
		settings
	}

	/// Writes the settings to [`config_dir`].
	pub fn save(&self) -> io::Result<()> {
		let dir = config_dir()
			.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration directory"))?;
		self.save_to(&dir)
	}

	/// Writes the settings to `dir/settings.json` atomically.
	pub fn save_to(&self, dir: &Path) -> io::Result<()> {
		std::fs::create_dir_all(dir)?;
		let text = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
		let tmp = dir.join(format!("{FILE}.tmp"));
		std::fs::write(&tmp, text)?;
		std::fs::rename(&tmp, dir.join(FILE))
	}
}

/// Where settings live: `$TERN_CONFIG_DIR`, else `~/Library/Application
/// Support/Tern` (macOS), `%APPDATA%\Tern` (Windows) or
/// `$XDG_CONFIG_HOME/tern` (`~/.config/tern`).
pub fn config_dir() -> Option<PathBuf> {
	let set = |key: &str| {
		std::env::var_os(key)
			.filter(|value| !value.is_empty())
			.map(PathBuf::from)
	};
	if let Some(dir) = set(CONFIG_DIR_ENV) {
		return Some(dir);
	}
	if cfg!(windows) {
		return set("APPDATA").map(|dir| dir.join("Tern"));
	}
	let home = set("HOME");
	if cfg!(target_os = "macos") {
		return home.map(|h| h.join("Library/Application Support/Tern"));
	}
	set("XDG_CONFIG_HOME")
		.or_else(|| home.map(|h| h.join(".config")))
		.map(|dir| dir.join("tern"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn round_trips_and_clamps_the_font() {
		let dir = std::env::temp_dir().join(format!("tern-settings-{}", std::process::id()));
		let settings = Settings {
			theme:             ThemePref::Light,
			layout:            Layout::Rail,
			font_size:         15,
			sidebar_collapsed: true,
		};
		settings.save_to(&dir).expect("save");
		assert_eq!(Settings::load_from(&dir), settings);
		std::fs::write(dir.join(FILE), br#"{"font_size": 400}"#).expect("write");
		let loaded = Settings::load_from(&dir);
		assert_eq!(loaded.font_size, FONT_RANGE.1);
		assert_eq!(loaded.theme, ThemePref::Dark);
		std::fs::write(dir.join(FILE), b"not json").expect("write");
		assert_eq!(Settings::load_from(&dir), Settings::default());
		let _ = std::fs::remove_dir_all(&dir);
	}
}
