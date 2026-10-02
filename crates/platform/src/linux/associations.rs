//! URL schemes and file types through freedesktop desktop entries: one
//! entry per app in `$XDG_DATA_HOME/applications` (`~/.local/share/…`),
//! listing the schemes as `x-scheme-handler/<scheme>` and the file types'
//! media types. Launching it runs this executable with [`OPEN_URL_FLAG`] or
//! [`OPEN_FILE_FLAG`]; `xdg-mime` makes it the default for each scheme, and
//! `update-desktop-database` refreshes the handler cache when present.
//!
//! The app's icon goes into the user's `hicolor` theme under the app id,
//! which the entries name as `Icon=` (and `StartupWMClass=`, the Wayland
//! app id, so docks match windows to the entry).

use std::{
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

use crate::{AppIdentity, Associations, HostError, OPEN_FILE_FLAG, OPEN_URL_FLAG};

/// Sizes of the `hicolor` theme's fixed-size app icon directories the
/// app's PNGs fill.
const THEME_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];

/// `$XDG_DATA_HOME`.
fn data_home() -> Result<PathBuf, HostError> {
	crate::user::Env::current()
		.data_home()
		.ok_or_else(|| HostError::Failed(String::from("no home directory")))
}

/// `$XDG_DATA_HOME/applications`.
fn applications() -> Result<PathBuf, HostError> {
	Ok(data_home()?.join("applications"))
}

/// Where the `size`-pixel icon of `app` goes in the `hicolor` theme at
/// `theme`.
fn icon_path(theme: &Path, app: &AppIdentity, size: u32) -> PathBuf {
	theme
		.join(format!("{size}x{size}"))
		.join("apps")
		.join(format!("{}.png", app.id))
}

/// Writes the app's PNGs into the user's `hicolor` theme and refreshes
/// the icon caches (when their tools exist).
fn install_icons(app: &AppIdentity) -> Result<(), HostError> {
	let Some(icon) = app.icon else {
		return Ok(());
	};
	let theme = data_home()?.join("icons/hicolor");
	for &(size, png) in icon.png {
		if !THEME_SIZES.contains(&size) {
			continue;
		}
		let path = icon_path(&theme, app, size);
		if let Some(dir) = path.parent() {
			std::fs::create_dir_all(dir).map_err(|err| HostError::Failed(err.to_string()))?;
		}
		std::fs::write(&path, png).map_err(|err| HostError::Failed(err.to_string()))?;
	}
	refresh_icons(&theme);
	Ok(())
}

/// Removes the app's PNGs from the user's `hicolor` theme.
fn remove_icons(app: &AppIdentity) -> Result<(), HostError> {
	let theme = data_home()?.join("icons/hicolor");
	let mut removed = false;
	for size in THEME_SIZES {
		match std::fs::remove_file(icon_path(&theme, app, size)) {
			Ok(()) => removed = true,
			Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
				return Err(HostError::Failed(err.to_string()));
			},
			Err(_) => {},
		}
	}
	if removed {
		refresh_icons(&theme);
	}
	Ok(())
}

/// Best effort: rebuilds the GTK icon cache of `theme` and tells the
/// desktop the icons changed. A failing or missing tool leaves the old
/// cache, which GTK ignores once the theme directory is newer.
fn refresh_icons(theme: &Path) {
	if let Err(err) = tool("gtk-update-icon-cache", &["-f", "-t", &theme.to_string_lossy()]) {
		tracing::warn!(error = %err, "cannot refresh the GTK icon cache");
	}
	if let Err(err) = tool("xdg-icon-resource", &["forceupdate"]) {
		tracing::warn!(error = %err, "cannot refresh the icon resources");
	}
}

/// The desktop entry names of `app`: one for URLs and one for files, as a
/// desktop entry runs one command line.
fn entries(app: &AppIdentity) -> [String; 2] {
	[format!("{}.url.desktop", app.id), format!("{}.desktop", app.id)]
}

/// A value for a desktop entry's `Exec` key: quoted, with the characters
/// the specification reserves escaped.
fn quoted(arg: &str) -> String {
	let mut out = String::from("\"");
	for ch in arg.chars() {
		if matches!(ch, '"' | '`' | '$' | '\\') {
			out.push('\\');
		}
		if ch == '%' {
			out.push('%');
		}
		out.push(ch);
	}
	out.push('"');
	out
}

/// A desktop entry for `app` running `exec` for `mime_types` (each
/// followed by `;`); `hidden` keeps it out of launchers.
fn desktop_entry(app: &AppIdentity, exec: &str, mime_types: &str, hidden: bool) -> String {
	let mut entry = format!(
		"[Desktop Entry]\nType=Application\nName={}\nExec={exec}\nMimeType={mime_types}\n",
		app.name
	);
	if app.icon.is_some() {
		entry.push_str(&format!("Icon={}\n", app.id));
	}
	entry.push_str(&format!("StartupWMClass={}\n", app.id));
	if hidden {
		entry.push_str("NoDisplay=true\n");
	}
	entry.push_str("Terminal=false\n");
	entry
}

/// Runs `program` with `args`, ignoring a missing tool; the tool's
/// complaint when it fails.
fn tool(program: &str, args: &[&str]) -> Result<(), HostError> {
	let started = std::time::Instant::now();
	match Command::new(program)
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.output()
	{
		Ok(output) if output.status.success() => {
			tracing::debug!(
				program,
				status = %output.status,
				elapsed = ?started.elapsed(),
				"program finished"
			);
			Ok(())
		},
		Ok(output) => {
			tracing::debug!(
				program,
				status = %output.status,
				elapsed = ?started.elapsed(),
				"program failed"
			);
			Err(HostError::Failed(format!(
				"{program}: {}",
				String::from_utf8_lossy(&output.stderr).trim()
			)))
		},
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
			tracing::debug!(program, "program is not installed");
			Ok(())
		},
		Err(err) => {
			tracing::debug!(program, error = %err, "cannot run a program");
			Err(HostError::Failed(format!("{program}: {err}")))
		},
	}
}

/// Installs the app's icon, writes its desktop entries and makes it the
/// default handler of its schemes.
pub fn register(app: &AppIdentity, associations: &Associations) -> Result<(), HostError> {
	install_icons(app)?;
	let dir = applications()?;
	std::fs::create_dir_all(&dir).map_err(|err| HostError::Failed(err.to_string()))?;
	let exe = std::env::current_exe().map_err(|err| HostError::Failed(err.to_string()))?;
	let exe = quoted(&exe.to_string_lossy());
	let [url_entry, file_entry] = entries(app);
	let write = |name: &str, contents: String| {
		std::fs::write(dir.join(name), contents).map_err(|err| HostError::Failed(err.to_string()))
	};
	if !associations.schemes.is_empty() {
		let mimes: String = associations
			.schemes
			.iter()
			.map(|s| format!("x-scheme-handler/{};", s.scheme))
			.collect();
		write(&url_entry, desktop_entry(app, &format!("{exe} {OPEN_URL_FLAG} %u"), &mimes, true))?;
	}
	if !associations.file_types.is_empty() {
		let mimes: String = associations
			.file_types
			.iter()
			.flat_map(|t| t.mime_types.iter())
			.map(|m| format!("{m};"))
			.collect();
		write(&file_entry, desktop_entry(app, &format!("{exe} {OPEN_FILE_FLAG} %f"), &mimes, false))?;
	}
	for scheme in &associations.schemes {
		tool("xdg-mime", &["default", &url_entry, &format!("x-scheme-handler/{}", scheme.scheme)])?;
	}
	tool("update-desktop-database", &[&dir.to_string_lossy()])
}

/// Removes the app's desktop entries (the schemes' defaults fall back to
/// the desktop's choice) and its icon.
pub fn unregister(app: &AppIdentity, _associations: &Associations) -> Result<(), HostError> {
	remove_icons(app)?;
	let dir = applications()?;
	for entry in entries(app) {
		match std::fs::remove_file(dir.join(entry)) {
			Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
				return Err(HostError::Failed(err.to_string()));
			},
			_ => {},
		}
	}
	tool("update-desktop-database", &[&dir.to_string_lossy()])
}

/// Whether `xdg-mime` names the app's URL entry as `scheme`'s handler.
pub fn is_default_for_scheme(app: &AppIdentity, scheme: &str) -> bool {
	let [url_entry, _] = entries(app);
	Command::new("xdg-mime")
		.args(["query", "default", &format!("x-scheme-handler/{scheme}")])
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == url_entry)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exec_arguments_escape_reserved_characters() {
		assert_eq!(quoted("/opt/my app/bin"), "\"/opt/my app/bin\"");
		assert_eq!(quoted("a\"b$c%d"), "\"a\\\"b\\$c%%d\"");
	}

	#[test]
	fn entries_name_the_themed_icon_and_window_class() {
		static ICON: crate::AppIcon = crate::AppIcon { png: &[], icns: &[], ico: &[] };
		let mut app = AppIdentity {
			id:    String::from("so.stencil.tern"),
			name:  String::from("Tern"),
			icon:  Some(&ICON),
			usage: &[],
		};
		assert_eq!(
			desktop_entry(&app, "\"/bin/tern\" --open-url %u", "x-scheme-handler/tern;", true),
			concat!(
				"[Desktop Entry]\nType=Application\nName=Tern\n",
				"Exec=\"/bin/tern\" --open-url %u\nMimeType=x-scheme-handler/tern;\n",
				"Icon=so.stencil.tern\nStartupWMClass=so.stencil.tern\n",
				"NoDisplay=true\nTerminal=false\n",
			)
		);
		app.icon = None;
		let entry = desktop_entry(&app, "\"/bin/tern\" --open-file %f", "text/plain;", false);
		assert!(!entry.contains("Icon="), "{entry}");
		assert!(!entry.contains("NoDisplay"), "{entry}");
		assert!(entry.contains("\nStartupWMClass=so.stencil.tern\n"), "{entry}");
	}
}
