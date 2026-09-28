//! Tern's baked-in profile: the owner's terminal setup, compiled in as Tern's defaults.
//!
//! | Config | Tern |
//! |---|---|
//! | `font-family = "SF Mono"`, `font-size = 13` | [`FONT_FAMILY`], [`crate::settings::DEFAULT_FONT`] |
//! | `font-feature = +calt, +liga` | on by default in the text stack |
//! | `window-padding-x/y = 10` | [`GRID`] padding |
//! | `adjust-cell-height = 0` | [`GRID`] line height (SF Mono's own ≈ 1.2) |
//! | `bold-color = bright` | [`GRID`] `bold_is_bright` |
//! | `macos-option-as-alt = left` | [`GRID`] `option_as_alt` (either Option key: the platform reports no side) |
//! | `command = /bin/zsh` | [`SHELL`] (a login shell on macOS) |
//! | `scrollback-limit = 500000000` | [`SCROLLBACK_LINES`] |
//! | `cursor-style = block`, `cursor-style-blink = true` | the grid's default cursor |
//! | `unfocused-split-opacity = 0.8` | the `.tn-veil` over unfocused panes (`stage.css`) |
//! | `background = #000000` at `background-opacity = 0.6`, `background-blur = 64` | the dark [`theme`], the glass window (`shell.css`, `Material::Hud`) |
//! | `foreground`, `cursor-color`, `cursor-text`, `palette = 0…15` | the dark [`theme`] |
//! | `window-inherit-working-directory = true` | new tabs and splits start in the focused pane's directory |
//! | `quit-after-last-window-closed = false`, `confirm-close-surface = false` | closing the last tab leaves the empty state; no close confirmations |
//! | `keybind = …` | `view::keys` |

use stencil_term::{Config, Theme};
use stencil_termview::Options;
use stencil_ui::color::Rgb8;

/// The shell every pane runs, and its arguments.
pub const SHELL: (&str, &[&str]) = ("/bin/zsh", &["-l"]);

/// The grid face, most preferred first.
pub const FONT_FAMILY: &str = "\"SF Mono\", \"Berkeley Mono\", monospace";

/// Grid drawing and key options.
pub const GRID: Options = Options {
	padding:        (10.0, 10.0),
	line_height:    1.2,
	bold_is_bright: true,
	option_as_alt:  true,
};

/// Scrollback kept per pane (a 500 MB budget is in bytes; this is
/// its order of magnitude in lines of a wide window).
pub const SCROLLBACK_LINES: usize = 200_000;

/// The dark theme's background, foreground, cursor and cursor text.
const DARK: [Rgb8; 4] = [
	Rgb8::from_u32(0x000000),
	Rgb8::from_u32(0xdddddd),
	Rgb8::from_u32(0xcccccc),
	Rgb8::from_u32(0x111111),
];

/// The dark theme's ANSI colours 0–15 (the Kitty palette).
const DARK_ANSI: [Rgb8; 16] = [
	Rgb8::from_u32(0x000000),
	Rgb8::from_u32(0xcc0403),
	Rgb8::from_u32(0x19cb00),
	Rgb8::from_u32(0xcecb00),
	Rgb8::from_u32(0x0d73cc),
	Rgb8::from_u32(0xcb1ed1),
	Rgb8::from_u32(0x0dcdcd),
	Rgb8::from_u32(0xdddddd),
	Rgb8::from_u32(0x767676),
	Rgb8::from_u32(0xf2201f),
	Rgb8::from_u32(0x23fd00),
	Rgb8::from_u32(0xfffd00),
	Rgb8::from_u32(0x1a8fff),
	Rgb8::from_u32(0xfd28ff),
	Rgb8::from_u32(0x14ffff),
	Rgb8::from_u32(0xffffff),
];

/// The light theme's background and foreground (`termview.css`'s light
/// grid; its ANSI colours stay the stylesheet's).
const LIGHT: [Rgb8; 2] = [Rgb8::from_u32(0xfbfbfa), Rgb8::from_u32(0x1f2126)];

/// The terminal colours programs see (OSC 4/10/11/12 queries, colour-scheme
/// reports) for the dark or light theme.
pub fn theme(dark: bool) -> Theme {
	let mut theme = Theme::default();
	if dark {
		let [bg, fg, cursor, cursor_text] = DARK;
		theme.background = bg;
		theme.foreground = fg;
		theme.cursor = Some(cursor);
		theme.cursor_text = Some(cursor_text);
		theme.palette[..DARK_ANSI.len()].copy_from_slice(&DARK_ANSI);
	} else {
		let [bg, fg] = LIGHT;
		theme.background = bg;
		theme.foreground = fg;
	}
	theme
}

/// A pane's screen settings for the dark or light theme.
pub fn config(dark: bool) -> Config {
	Config { scrollback_lines: SCROLLBACK_LINES, theme: theme(dark), ..Config::default() }
}

/// The grid tokens (`--tv-*`, `--ansi0…15`) the stage sets for the dark
/// theme; the light theme keeps the stylesheet's (empty values clear them).
pub fn grid_tokens(dark: bool) -> Vec<(String, String)> {
	let [bg, fg, cursor, cursor_text] = DARK;
	let solid =
		[("--tv-bg", bg), ("--tv-fg", fg), ("--tv-cur", cursor), ("--tv-cur-ink", cursor_text)];
	solid
		.into_iter()
		.map(|(name, color)| (name.to_owned(), color))
		.chain(
			DARK_ANSI
				.into_iter()
				.enumerate()
				.map(|(i, color)| (format!("--ansi{i}"), color)),
		)
		.map(|(name, color)| {
			(
				name,
				if dark {
					color.to_string()
				} else {
					String::new()
				},
			)
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn dark_theme_carries_the_profile_colours_to_programs() {
		let dark = theme(true);
		assert_eq!(dark.background, Rgb8::new(0, 0, 0));
		assert_eq!(dark.foreground, Rgb8::new(0xdd, 0xdd, 0xdd));
		assert_eq!(dark.palette[12], Rgb8::new(0x1a, 0x8f, 0xff));
		// Beyond the 16 base colours the xterm cube is untouched.
		assert_eq!(dark.palette[200], Theme::default().palette[200]);
		assert_eq!(theme(false).background, Rgb8::new(0xfb, 0xfb, 0xfa));
	}

	#[test]
	fn grid_tokens_set_dark_and_clear_light() {
		let dark = grid_tokens(true);
		assert!(dark.contains(&(String::from("--tv-bg"), String::from("#000000"))));
		assert!(dark.contains(&(String::from("--ansi9"), String::from("#f2201f"))));
		assert!(grid_tokens(false).iter().all(|(_, v)| v.is_empty()));
		assert_eq!(dark.len(), 20);
	}
}
