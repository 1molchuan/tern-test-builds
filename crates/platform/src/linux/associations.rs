//! URL schemes and file types through freedesktop desktop entries: one
//! entry per app in `$XDG_DATA_HOME/applications` (`~/.local/share/…`),
//! listing the schemes as `x-scheme-handler/<scheme>` and the file types'
//! media types. Launching it runs this executable with [`OPEN_URL_FLAG`] or
//! [`OPEN_FILE_FLAG`]; `xdg-mime` makes it the default for each scheme, and
//! `update-desktop-database` refreshes the handler cache when present.

use std::{
	path::PathBuf,
	process::{Command, Stdio},
};

use crate::{AppIdentity, Associations, HostError, OPEN_FILE_FLAG, OPEN_URL_FLAG};

/// `$XDG_DATA_HOME/applications`.
fn applications() -> Result<PathBuf, HostError> {
	let data = crate::user::Env::current()
		.data_home()
		.ok_or_else(|| HostError::Failed(String::from("no home directory")))?;
	Ok(data.join("applications"))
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

/// Runs `program` with `args`, ignoring a missing tool; the tool's
/// complaint when it fails.
fn tool(program: &str, args: &[&str]) -> Result<(), HostError> {
	match Command::new(program)
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.output()
	{
		Ok(output) if output.status.success() => Ok(()),
		Ok(output) => Err(HostError::Failed(format!(
			"{program}: {}",
			String::from_utf8_lossy(&output.stderr).trim()
		))),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
		Err(err) => Err(HostError::Failed(format!("{program}: {err}"))),
	}
}

/// Writes the app's desktop entries and makes it the default handler of
/// its schemes.
pub fn register(app: &AppIdentity, associations: &Associations) -> Result<(), HostError> {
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
		write(
			&url_entry,
			format!(
				"[Desktop Entry]\nType=Application\nName={}\nExec={exe} {OPEN_URL_FLAG} \
				 %u\nMimeType={mimes}\nNoDisplay=true\nTerminal=false\n",
				app.name
			),
		)?;
	}
	if !associations.file_types.is_empty() {
		let mimes: String = associations
			.file_types
			.iter()
			.flat_map(|t| t.mime_types.iter())
			.map(|m| format!("{m};"))
			.collect();
		write(
			&file_entry,
			format!(
				"[Desktop Entry]\nType=Application\nName={}\nExec={exe} {OPEN_FILE_FLAG} \
				 %f\nMimeType={mimes}\nTerminal=false\n",
				app.name
			),
		)?;
	}
	for scheme in &associations.schemes {
		tool("xdg-mime", &["default", &url_entry, &format!("x-scheme-handler/{}", scheme.scheme)])?;
	}
	tool("update-desktop-database", &[&dir.to_string_lossy()])
}

/// Removes the app's desktop entries (the schemes' defaults fall back to
/// the desktop's choice).
pub fn unregister(app: &AppIdentity, _associations: &Associations) -> Result<(), HostError> {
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
}
