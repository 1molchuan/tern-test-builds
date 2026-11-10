//! Dialogs: file dialogs through the xdg-desktop-portal `FileChooser`
//! ([`file_chooser`]), else, like message boxes, through the desktop's
//! dialog tools: `zenity` (GNOME and most desktops), else `kdialog` (KDE).
//! Each runs on a thread; the answer arrives as [`Event::Dialog`]. Without
//! a portal or either tool, file dialogs answer as canceled and message
//! boxes as [`DialogResult::Unshown`]. Neither exposes an API for choosing
//! an answer, so control responses explicitly report unsupported.

use std::{
	path::PathBuf,
	process::{Command, Stdio},
	sync::Arc,
};

use stencil_thread::{Builder, Qos};

use super::{
	file_chooser,
	shared::{Message, Waker},
};
use crate::{
	Contents, DialogId, DialogResult, Event, FileFilter, MessageBox, OpenDialog, Pick, SaveDialog,
};

/// What a dialog asks.
pub enum Kind {
	/// Pick files or folders.
	Open(OpenDialog),
	/// Pick where to save.
	Save(SaveDialog),
	/// Pick where to save, then write the contents there.
	SaveFile(SaveDialog, Contents),
	/// A message with buttons.
	Message(MessageBox),
}

/// Runs `kind` on a thread; its answer goes to window `window` under a
/// fresh id, which is returned. `parent` is the window's handle as the
/// portal takes it (`x11:<XID>`, empty when it has none).
pub fn show(waker: &Arc<Waker>, window: u64, parent: String, kind: Kind) -> DialogId {
	let id = DialogId::next();
	let waker = Arc::clone(waker);
	let spawned = Builder::new("stencil-dialog", Qos::User).spawn(move || {
		let result = answer(&parent, &kind);
		waker.send(Message::Event(window, Event::Dialog { id, result }));
	});
	if let Err(err) = spawned {
		tracing::warn!(error = %err, "cannot start a dialog thread");
	}
	id
}

/// Shows `kind` for the window `parent` and waits for its answer.
fn answer(parent: &str, kind: &Kind) -> DialogResult {
	match kind {
		Kind::Open(dialog) => {
			let files = file_chooser::open(parent, dialog)
				.unwrap_or_else(|| Tool::find().map_or_default(|t| t.open(dialog)));
			DialogResult::Open { files, blobs: Vec::new() }
		},
		Kind::Save(dialog) => DialogResult::Save(save(parent, dialog)),
		Kind::SaveFile(dialog, contents) => {
			let written = match save(parent, dialog) {
				Some(path) => std::fs::write(&path, &contents[..])
					.map(|()| true)
					.map_err(|err| format!("{}: {err}", path.display())),
				None => Ok(false),
			};
			DialogResult::Written(written)
		},
		Kind::Message(message) => {
			let Some(tool) = Tool::find() else {
				return DialogResult::Unshown;
			};
			let button = tool
				.message(message)
				.or(message.cancel)
				.unwrap_or(message.default);
			let checked = message
				.checkbox
				.as_ref()
				.is_some_and(|(_, checked)| *checked);
			DialogResult::Message { button, checked }
		},
	}
}

/// The chosen save path (portal, else dialog tool), with the first filter's
/// extension appended to a name typed without one (`None` when canceled).
fn save(parent: &str, dialog: &SaveDialog) -> Option<PathBuf> {
	let mut path = file_chooser::save(parent, dialog)
		.unwrap_or_else(|| Tool::find().and_then(|t| t.save(dialog)))?;
	if path.extension().is_none()
		&& let Some(ext) = dialog
			.filters
			.first()
			.and_then(|f| f.extensions.first())
			.filter(|ext| ext.as_str() != "*")
	{
		path.set_extension(ext);
	}
	Some(path)
}

/// The dialog tool found on `$PATH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
	/// GNOME's `zenity`.
	Zenity,
	/// KDE's `kdialog`.
	Kdialog,
}

impl Tool {
	/// `zenity`, else `kdialog`, when either runs.
	fn find() -> Option<Self> {
		let runs = |program: &str| {
			Command::new(program)
				.arg("--version")
				.stdin(Stdio::null())
				.stdout(Stdio::null())
				.stderr(Stdio::null())
				.status()
				.is_ok()
		};
		if runs("zenity") {
			Some(Self::Zenity)
		} else if runs("kdialog") {
			Some(Self::Kdialog)
		} else {
			tracing::warn!("no dialog tool (install zenity or kdialog)");
			None
		}
	}

	/// The program's name.
	const fn program(self) -> &'static str {
		match self {
			Self::Zenity => "zenity",
			Self::Kdialog => "kdialog",
		}
	}

	/// Runs the tool with `args`: its exit code and standard output.
	fn run(self, args: &[String]) -> Option<(i32, String)> {
		let program = self.program();
		let _span = tracing::debug_span!("dialog", program).entered();
		let started = std::time::Instant::now();
		let output = match Command::new(program)
			.args(args)
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
		{
			Ok(output) => output,
			Err(err) => {
				tracing::warn!(program, error = %err, "cannot run the dialog tool");
				return None;
			},
		};
		tracing::debug!(
			program,
			status = %output.status,
			elapsed = ?started.elapsed(),
			"dialog finished"
		);
		let code = output.status.code()?;
		Some((
			code,
			String::from_utf8_lossy(&output.stdout)
				.trim_end_matches('\n')
				.to_owned(),
		))
	}

	/// The chosen files or folders (none when canceled).
	fn open(self, dialog: &OpenDialog) -> Vec<PathBuf> {
		let directories = dialog.pick == Pick::Directories;
		let start = dialog
			.directory
			.as_ref()
			.map_or_default(|dir| format!("{}/", dir.display()));
		let args = match self {
			Self::Zenity => {
				let mut args = vec![String::from("--file-selection"), String::from("--separator=\n")];
				if directories {
					args.push(String::from("--directory"));
				}
				if dialog.multiple {
					args.push(String::from("--multiple"));
				}
				if let Some(title) = &dialog.title {
					args.push(format!("--title={title}"));
				}
				if !start.is_empty() {
					args.push(format!("--filename={start}"));
				}
				args.extend(
					dialog
						.filters
						.iter()
						.map(|f| format!("--file-filter={}", zenity_filter(f))),
				);
				args
			},
			Self::Kdialog => {
				let mut args = vec![String::from(if directories {
					"--getexistingdirectory"
				} else {
					"--getopenfilename"
				})];
				args.push(if start.is_empty() {
					String::from(".")
				} else {
					start
				});
				if !directories {
					args.push(kdialog_filters(&dialog.filters));
					if dialog.multiple {
						args.extend([String::from("--multiple"), String::from("--separate-output")]);
					}
				}
				if let Some(title) = &dialog.title {
					args.extend([String::from("--title"), title.clone()]);
				}
				args
			},
		};
		match self.run(&args) {
			Some((0, out)) => out
				.lines()
				.filter(|l| !l.is_empty())
				.map(PathBuf::from)
				.collect(),
			_ => Vec::new(),
		}
	}

	/// The chosen save path (`None` when canceled).
	fn save(self, dialog: &SaveDialog) -> Option<PathBuf> {
		let dir = dialog
			.directory
			.as_ref()
			.map_or_else(|| String::from("."), |dir| dir.display().to_string());
		let start = format!("{dir}/{}", dialog.name.as_deref().unwrap_or_default());
		let args = match self {
			Self::Zenity => {
				let mut args = vec![
					String::from("--file-selection"),
					String::from("--save"),
					String::from("--confirm-overwrite"),
					format!("--filename={start}"),
				];
				if let Some(title) = &dialog.title {
					args.push(format!("--title={title}"));
				}
				args.extend(
					dialog
						.filters
						.iter()
						.map(|f| format!("--file-filter={}", zenity_filter(f))),
				);
				args
			},
			Self::Kdialog => {
				let mut args =
					vec![String::from("--getsavefilename"), start, kdialog_filters(&dialog.filters)];
				if let Some(title) = &dialog.title {
					args.extend([String::from("--title"), title.clone()]);
				}
				args
			},
		};
		let (0, out) = self.run(&args)? else {
			return None;
		};
		Some(PathBuf::from(out.lines().next()?))
	}

	/// The index of the chosen button (`None`: closed without a choice).
	fn message(self, message: &MessageBox) -> Option<usize> {
		let buttons: Vec<String> = if message.buttons.is_empty() {
			vec![String::from("OK")]
		} else {
			message.buttons.iter().map(|b| b.replace('&', "")).collect()
		};
		let text = match &message.detail {
			Some(detail) => format!("{}\n\n{detail}", message.message),
			None => message.message.clone(),
		};
		match self {
			Self::Zenity => {
				let mut args =
					vec![String::from("--question"), String::from("--switch"), format!("--text={text}")];
				if let Some(title) = &message.title {
					args.push(format!("--title={title}"));
				}
				args.extend(buttons.iter().map(|b| format!("--extra-button={b}")));
				let (_, out) = self.run(&args)?;
				buttons.iter().position(|b| *b == out)
			},
			Self::Kdialog => {
				let mut args = match buttons.len() {
					1 => vec![String::from("--msgbox"), text],
					2 => vec![String::from("--yesno"), text],
					_ => vec![String::from("--yesnocancel"), text],
				};
				for (flag, label) in ["--yes-label", "--no-label", "--cancel-label"]
					.iter()
					.zip(&buttons)
				{
					if buttons.len() > 1 {
						args.extend([String::from(*flag), label.clone()]);
					}
				}
				if let Some(title) = &message.title {
					args.extend([String::from("--title"), title.clone()]);
				}
				let (code, _) = self.run(&args)?;
				usize::try_from(code).ok().filter(|&i| i < buttons.len())
			},
		}
	}
}

/// A filter as `zenity --file-filter` spells it: `Images | *.png *.jpg`.
fn zenity_filter(filter: &FileFilter) -> String {
	format!("{} | {}", filter.name, patterns(filter))
}

/// Filters as `kdialog` spells them: `Images (*.png *.jpg)|Text (*.txt)`.
fn kdialog_filters(filters: &[FileFilter]) -> String {
	filters
		.iter()
		.map(|f| format!("{} ({})", f.name, patterns(f)))
		.collect::<Vec<_>>()
		.join("|")
}

/// `*.ext` patterns of a filter (`*` for any file).
fn patterns(filter: &FileFilter) -> String {
	filter
		.extensions
		.iter()
		.map(|ext| {
			if ext == "*" {
				String::from("*")
			} else {
				format!("*.{ext}")
			}
		})
		.collect::<Vec<_>>()
		.join(" ")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn filters_spell_as_each_tool_expects() {
		let images =
			FileFilter { name: "Images".into(), extensions: vec!["png".into(), "jpg".into()] };
		let any = FileFilter { name: "All".into(), extensions: vec!["*".into()] };
		assert_eq!(zenity_filter(&images), "Images | *.png *.jpg");
		assert_eq!(kdialog_filters(&[images, any]), "Images (*.png *.jpg)|All (*)");
	}
}
