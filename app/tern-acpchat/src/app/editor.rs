//! Ctrl+G: the draft in the user's own editor, with the pane, as omp has it.
//! Tern takes the key itself while the draft holds something and opens it in
//! its own editor, so this is how a prompt starts there, and what terminals
//! showing the chat from elsewhere get.

use std::{
	fs, io,
	io::Write as _,
	path::{Path, PathBuf},
	process::{Command, ExitStatus},
};

use super::{App, Ui};
use crate::model::Tone;

/// The user's editor as they set it, with its arguments: `$VISUAL`, else
/// `$EDITOR`.
fn editor() -> Option<String> {
	["VISUAL", "EDITOR"]
		.into_iter()
		.filter_map(|name| std::env::var(name).ok())
		.find(|editor| !editor.trim().is_empty())
}

/// What runs `editor` on `file`. The setting is a shell's to read, as git
/// has it: a program, maybe with arguments (`code --wait`).
#[cfg(unix)]
fn command(editor: &str, file: &Path) -> Command {
	let mut command = Command::new("sh");
	command
		.arg("-c")
		.arg(format!("{editor} \"$@\""))
		.arg(editor)
		.arg(file);
	command
}

/// What runs `editor` on `file`: a program, maybe with arguments.
#[cfg(not(unix))]
fn command(editor: &str, file: &Path) -> Command {
	if Path::new(editor).is_file() {
		let mut command = Command::new(editor);
		command.arg(file);
		return command;
	}
	let mut words = editor.split_whitespace();
	let mut command = Command::new(words.next().unwrap_or(editor));
	command.args(words).arg(file);
	command
}

/// Writes `text` to a new file only the user can read.
fn draft_file(text: &str) -> io::Result<PathBuf> {
	let path = std::env::temp_dir().join(format!(
		"tern-draft-{}-{}.md",
		std::process::id(),
		jiff::Timestamp::now().as_nanosecond()
	));
	let mut options = fs::OpenOptions::new();
	options.write(true).create_new(true);
	#[cfg(unix)]
	std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
	options.open(&path)?.write_all(text.as_bytes())?;
	Ok(path)
}

/// `text` in `editor`: what it was saved as, `None` when the editor failed.
fn edit(editor: &str, text: &str, cwd: &Path) -> io::Result<Option<String>> {
	let path = draft_file(text)?;
	let edited = command(editor, &path)
		.current_dir(cwd)
		.status()
		.and_then(|status: ExitStatus| {
			status
				.success()
				.then(|| fs::read_to_string(&path))
				.transpose()
		});
	if let Err(error) = fs::remove_file(&path) {
		tracing::debug!(%error, "cannot remove the edited draft");
	}
	edited
}

impl App {
	/// Opens the draft in the user's editor, which has the pane until it
	/// ends; what it saved is the draft then. `None` when TSP can't come
	/// back.
	pub(super) fn edit_outside(&mut self, ui: Ui) -> Option<Ui> {
		let Some(editor) = editor() else {
			self.hint(stencil_i18n::tr!("app_input.no_editor"));
			return Some(ui);
		};
		let text = self.draft.composer.text.clone();
		let cwd = self.launch.cwd.clone();
		let (ui, edited) = self.step_aside(ui, || edit(&editor, &text, &cwd))?;
		match edited {
			Ok(Some(edited)) => {
				// Editors end a file with a newline.
				let edited = edited.strip_suffix('\n').unwrap_or(&edited);
				if edited != text {
					self.draft.composer.set(edited, None);
				}
			},
			// The user gave up on it (`:cq`): the draft stays.
			Ok(None) => {},
			Err(error) => {
				self.transcript.notice(
					Tone::Error,
					stencil_i18n::tr!(
						"app_input.editor_failed",
						editor = editor.as_str(),
						error = error.to_string()
					),
				);
			},
		}
		Some(ui)
	}
}

#[cfg(all(test, unix))]
mod tests {
	use super::*;

	#[test]
	fn an_editor_with_arguments_edits_the_draft_and_a_failed_one_leaves_it() {
		let dir = tempfile::tempdir().unwrap();
		let edited = edit("sed -i.bak -e s/old/new/", "an old draft", dir.path()).unwrap();
		assert_eq!(edited.as_deref(), Some("an new draft"));
		assert_eq!(edit("false", "kept", dir.path()).unwrap(), None);
	}
}
