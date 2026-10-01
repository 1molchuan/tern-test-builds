//! Tern's baked-in profile: the owner's terminal setup, compiled in as Tern's defaults.
//!
//! | Config key | Tern |
//! |---|---|
//! | `font-family = "SF Mono"`, `font-size = 13` | [`FONT_FAMILY`], [`crate::settings::DEFAULT_FONT`] |
//! | `font-feature = +calt, +liga` | on by default in the text stack |
//! | `window-padding-x/y = 10` | [`GRID`] padding |
//! | `adjust-cell-height = 0` | [`GRID`] line height (SF Mono's own ≈ 1.2) |
//! | `bold-color = bright` | [`GRID`] `bold_is_bright` |
//! | `macos-option-as-alt = left` | [`GRID`] `option_as_alt` (the right Option key types the layout's characters) |
//! | `command = /bin/zsh` | [`shell`]: the user's own login shell (zsh for the owner), run as a login shell on macOS |
//! | `scrollback-limit = 500000000` | [`SCROLLBACK_LINES`] |
//! | `cursor-style = block`, `cursor-style-blink = true` | the grid's default cursor |
//! | `unfocused-split-opacity = 0.8` | the `.tn-veil` over unfocused panes (`stage.css`) |
//! | `background-opacity = 0.6`, `background-blur = 64` | the glass window (`themes.css`, `Material::Hud`); the Opacity and Blur settings ([`crate::settings::DEFAULT_OPACITY`], [`crate::settings::DEFAULT_BLUR`] (56), the default Clear material) |
//! | `background`, `foreground`, `cursor-color`, `cursor-text`, `palette = 0…15` | the omp theme's ([`crate::themes`]) |
//! | `window-inherit-working-directory = true` | new tabs and splits start in the focused pane's directory |
//! | `quit-after-last-window-closed = false`, `confirm-close-surface = false` | closing the last tab leaves the empty state; no close confirmations |
//! | `keybind = …` | `view::keys` |

use std::{path::PathBuf, sync::LazyLock};

use stencil_platform::user::Env;
use stencil_term::{Config, TermProgram, Theme};
use stencil_termview::{OptionAsAlt, Options};

use crate::themes::Variant;

/// The shell every pane runs by default, and its arguments: the user's login
/// shell ([`login_shell`], resolved once) with `-l`.
#[cfg(unix)]
pub fn shell() -> (&'static str, &'static [&'static str]) {
	static PROGRAM: LazyLock<String> = LazyLock::new(|| {
		login_shell(&|key| std::env::var_os(key).map(PathBuf::from), &passwd_shell, &executable)
	});
	(PROGRAM.as_str(), &["-l"])
}

/// The shell every pane runs by default, and its arguments: Windows
/// PowerShell, on every Windows machine (found on `PATH`), without its banner.
#[cfg(windows)]
pub fn shell() -> (&'static str, &'static [&'static str]) {
	("powershell.exe", &["-NoLogo"])
}

/// The shell every pane runs by default, and its arguments, in the web
/// client: an empty program, which the daemon resolves to its user's login
/// shell, with `-l`.
#[cfg(not(any(unix, windows)))]
pub fn shell() -> (&'static str, &'static [&'static str]) {
	("", &["-l"])
}

/// The user's login shell: `$SHELL` when it names an executable, else the
/// passwd entry's shell when executable, else the first of zsh, bash and sh
/// on `$PATH`, else `/bin/sh`. `env` reads the environment, `passwd` the
/// passwd entry's shell, `executable` whether a path is an executable file.
#[cfg(unix)]
fn login_shell(
	env: &dyn Fn(&str) -> Option<PathBuf>,
	passwd: &dyn Fn() -> Option<PathBuf>,
	executable: &dyn Fn(&std::path::Path) -> bool,
) -> String {
	let named = |p: &PathBuf| p.is_absolute() && executable(p);
	env("SHELL")
		.filter(named)
		.or_else(|| passwd().filter(named))
		.or_else(|| {
			let path = env("PATH")?;
			["zsh", "bash", "sh"].iter().find_map(|name| {
				std::env::split_paths(&path)
					.map(|dir| dir.join(name))
					.find(|p| named(p))
			})
		})
		.and_then(|p| p.into_os_string().into_string().ok())
		.unwrap_or_else(|| String::from("/bin/sh"))
}

/// The current user's shell from the passwd database (`getpwuid`).
#[cfg(unix)]
fn passwd_shell() -> Option<PathBuf> {
	use std::{ffi::CStr, os::unix::ffi::OsStrExt};
	// SAFETY: getpwuid returns null or a pointer to static storage valid until
	// the next passwd call; pw_shell is copied out before returning.
	unsafe {
		let entry = libc::getpwuid(libc::getuid());
		if entry.is_null() || (*entry).pw_shell.is_null() {
			return None;
		}
		let shell = CStr::from_ptr((*entry).pw_shell).to_bytes();
		(!shell.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(shell)))
	}
}

/// Whether `path` is a file someone may execute.
#[cfg(unix)]
fn executable(path: &std::path::Path) -> bool {
	use std::os::unix::fs::PermissionsExt;
	std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The grid face, most preferred first.
pub const FONT_FAMILY: &str = "\"SF Mono\", \"Berkeley Mono\", monospace";

/// Grid drawing and key options.
pub const GRID: Options = Options {
	padding:        (10.0, 10.0),
	line_height:    1.2,
	bold_is_bright: true,
	option_as_alt:  Some(OptionAsAlt::Left),
};

/// Scrollback kept per pane (a 500 MB budget is in bytes; this is
/// its order of magnitude in lines of a wide window).
pub const SCROLLBACK_LINES: usize = 200_000;

/// The terminal colours programs see (OSC 4/10/11/12 queries, colour-scheme
/// reports) for a theme variant: its 16 ANSI colours over the xterm cube,
/// its foreground, background and cursor.
pub fn theme(variant: &Variant) -> Theme {
	let mut theme = Theme::default();
	theme.background = variant.background;
	theme.foreground = variant.foreground;
	theme.cursor = Some(variant.cursor);
	theme.cursor_text = Some(variant.cursor_text);
	theme.palette[..variant.ansi.len()].copy_from_slice(&variant.ansi);
	theme
}

/// Most bytes of surface images [`blob_cache`] keeps; the least recently
/// shown go first when the daemon starts.
pub const BLOB_CACHE_BYTES: u64 = 1 << 30;

/// Where panes keep the images programs send their surfaces (Tern's cache
/// folder, `blobs/`), so a window restarted over its daemon, or a pane
/// restored after a crash, shows them again; `None` without a cache folder.
pub fn blob_cache() -> Option<PathBuf> {
	static DIR: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
		Env::current()
			.cache_dir("Tern")
			.map(|dir| dir.join("blobs"))
	});
	DIR.clone()
}

/// A pane's screen settings with the colours `theme`: programs learn they
/// run in Tern (`TERM_PROGRAM`, the surface `hello`), surfaces are
/// modelled (the "Native program surfaces" setting turns the answer off at
/// runtime through [`stencil_term::SurfaceEnv`]) and their images kept in
/// [`blob_cache`].
pub fn config(theme: Theme) -> Config {
	Config {
		scrollback_lines: SCROLLBACK_LINES,
		theme,
		surfaces: true,
		blob_cache: blob_cache(),
		lenses: Some(stencil_lens::registry()),
		term_program: Some(TermProgram {
			name:    String::from("tern"),
			version: String::from(env!("CARGO_PKG_VERSION")),
		}),
		..Config::default()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::themes;

	#[test]
	fn programs_see_the_theme_over_the_xterm_cube() {
		let themes = themes::Themes::builtin();
		let variant = themes
			.get(themes.chosen(true, None))
			.expect("default")
			.variant;
		let seen = theme(&variant);
		assert_eq!((seen.background, seen.foreground), (variant.background, variant.foreground));
		assert_eq!(seen.palette[..16], variant.ansi);
		// Beyond the 16 base colours the xterm cube is untouched.
		assert_eq!(seen.palette[200], Theme::default().palette[200]);
	}

	#[cfg(unix)]
	#[test]
	fn login_shell_prefers_shell_then_passwd_then_path() {
		let installed = ["/usr/bin/fish", "/run/current-system/sw/bin/bash", "/usr/bin/zsh"];
		let executable = |p: &std::path::Path| installed.iter().any(|i| p == std::path::Path::new(i));
		let resolve = |shell: Option<&str>, passwd: Option<&str>, path: Option<&str>| {
			let env = |key: &str| match key {
				"SHELL" => shell.map(PathBuf::from),
				"PATH" => path.map(PathBuf::from),
				_ => None,
			};
			login_shell(&env, &|| passwd.map(PathBuf::from), &executable)
		};
		let path = Some("/nowhere:/run/current-system/sw/bin:/usr/bin");
		assert_eq!(resolve(Some("/usr/bin/fish"), Some("/usr/bin/zsh"), path), "/usr/bin/fish");
		// A $SHELL that isn't there (NixOS has no /bin/zsh) falls to passwd.
		assert_eq!(resolve(Some("/bin/zsh"), Some("/usr/bin/fish"), path), "/usr/bin/fish");
		assert_eq!(resolve(None, Some("/bin/bash"), path), "/usr/bin/zsh");
		assert_eq!(
			resolve(None, None, Some("/run/current-system/sw/bin")),
			"/run/current-system/sw/bin/bash"
		);
		assert_eq!(resolve(Some("fish"), None, None), "/bin/sh");
	}
}
