//! A notebook block's file: loading, saving (atomically, with the Jupyter
//! checkpoint on explicit saves), Save As and Rename, Revert to checkpoint,
//! Reload, exports, the watch for changes on disk, New and Open, the
//! close guard, and every native dialog these ask through.
//!
//! A save refuses to silently overwrite a file another program changed
//! since it was loaded or saved (its modification time and size differ
//! from the stamp): it asks Overwrite / Reload / Cancel. A change on disk
//! while the notebook is clean reloads it; with unsaved changes it asks.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::SystemTime,
};

use stencil_kit::ToastLevel;
use stencil_notebook::Notebook;
use stencil_window::{
	DialogId, DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, SaveDialog,
};

use super::{Phase, kernel, model::Model};
use crate::{
	session::{Pane, file::Where},
	view::{Tern, guard},
};

/// A file's modification time and size, to tell another program's write
/// from ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
	/// Modification time.
	mtime: Option<SystemTime>,
	/// Size in bytes.
	size:  u64,
}

impl Stamp {
	/// The stamp of the file at `path` now.
	fn of(path: &Path) -> Option<Self> {
		let meta = std::fs::metadata(path).ok()?;
		Some(Self { mtime: meta.modified().ok(), size: meta.len() })
	}
}

/// What an export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Export {
	/// A Python script.
	Python,
	/// Markdown, images beside it.
	Markdown,
	/// A static HTML page.
	Html,
}

impl Export {
	/// The file extension.
	const fn extension(self) -> &'static str {
		match self {
			Self::Python => "py",
			Self::Markdown => "md",
			Self::Html => "html",
		}
	}
}

/// What a close question goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
	/// Closing.
	Close(guard::Target),
	/// Quitting.
	Quit,
}

/// What a native dialog asks.
pub enum Ask {
	/// Open notebook….
	Open,
	/// Save As (`rename`: Rename, the old file goes).
	SaveAs(u64, bool),
	/// Where to export.
	Export(u64, Export),
	/// The interpreter file (Choose…).
	Interpreter(u64),
	/// Restart then go on.
	Restart(u64, kernel::After),
	/// The file changed on disk since it was loaded: overwrite it with this
	/// save (`checkpoint`), reload it, or cancel.
	Overwrite(u64, bool),
	/// The file changed on disk while there are unsaved changes: reload
	/// or keep.
	Changed(u64),
	/// Revert to the checkpoint.
	Revert(u64),
	/// Reload (dropping unsaved changes).
	Reload(u64),
	/// Save / Don't Save / Cancel before closing.
	Close {
		/// The dirty blocks.
		blocks: Vec<u64>,
		/// What goes on.
		then:   Then,
	},
}

/// `<dir>/.ipynb_checkpoints/<stem>-checkpoint.ipynb`, where Jupyter keeps
/// a notebook's checkpoint.
pub fn checkpoint(path: &Path) -> PathBuf {
	let stem = path
		.file_stem()
		.map_or_else(String::new, |s| s.to_string_lossy().into_owned());
	path
		.parent()
		.unwrap_or_else(|| Path::new("."))
		.join(".ipynb_checkpoints")
		.join(format!("{stem}-checkpoint.ipynb"))
}

/// Whether block `id`'s notebook has a checkpoint.
pub fn has_checkpoint(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::notebook)
		.is_some_and(|b| checkpoint(&b.path).is_file())
}

/// Reads and parses the notebook at `path`.
fn read(path: &Path) -> Result<Notebook, String> {
	let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
	Notebook::parse(&text).map_err(|e| e.to_string())
}

/// Loads block `id`'s notebook from disk into its view (or the error card).
pub fn load(app: &mut Tern, id: u64) {
	let Some((path, untitled)) = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map(|b| (b.path.clone(), b.untitled))
	else {
		return;
	};
	let waker = <Tern as stencil_editor::EditorHost>::waker(app);
	let _span = tracing::debug_span!("notebook_load", id, path = %path.display()).entered();
	let result = if untitled {
		Ok(Notebook::new())
	} else {
		read(&path)
	};
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	match result {
		Ok(nb) => {
			tracing::info!(id, path = %path.display(), cells = nb.cells.len(), "notebook opened");
			let model = Model::new(nb, &waker);
			// A new notebook is there to be written in: its empty cell takes
			// the keys (edit mode); a file opens in command mode.
			view.refocus = Some(match model.cells.first() {
				Some(cell) if untitled => super::Focus::Editor(cell.key, super::Caret::Start),
				_ => super::Focus::List,
			});
			view.model = Some(model);
			view.phase = Phase::Ready;
			view.stamp = if untitled { None } else { Stamp::of(&path) };
		},
		Err(message) => {
			tracing::warn!(id, path = %path.display(), error = %message, "notebook didn't open");
			view.phase = Phase::Failed(message);
		},
	}
}

/// Try again on the error card.
pub fn retry(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id) {
		view.phase = Phase::Loading;
	}
	app.render();
}

/// Writes `text` to `path` atomically: a temporary file beside it, then a
/// rename over it.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
	let dir = path.parent().unwrap_or_else(|| Path::new("."));
	let name = path
		.file_name()
		.map_or_else(String::new, |n| n.to_string_lossy().into_owned());
	let tmp = dir.join(format!(".{name}.tern-{}", std::process::id()));
	std::fs::write(&tmp, text)?;
	std::fs::rename(&tmp, path).inspect_err(|_| {
		let _ = std::fs::remove_file(&tmp);
	})
}

/// The notebook to write for block `id`: its cells, with the kernel's
/// `language_info` and a `kernelspec` when it ran.
fn notebook_of(app: &Tern, id: u64) -> Option<Notebook> {
	let view = app.stage.notebook(id)?;
	let mut nb = view.model.as_ref()?.to_notebook();
	if let Some(info) = &view.kernel.info {
		nb.metadata.insert(
			String::from("language_info"),
			serde_json::Value::Object(info.language_info.clone()),
		);
		nb.metadata.entry("kernelspec").or_insert_with(
			|| serde_json::json!({ "display_name": "Python 3", "language": "python", "name": "python3" }),
		);
	}
	Some(nb)
}

/// Saves block `id` (`checkpoint`: an explicit save, which also writes
/// the Jupyter checkpoint; autosave doesn't). A file changed on disk since
/// asks first; an untitled notebook asks where to put it.
pub fn save(app: &mut Tern, id: u64, checkpoint_too: bool) {
	let Some((path, untitled)) = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map(|b| (b.path.clone(), b.untitled))
	else {
		return;
	};
	if untitled {
		ask_save_as(app, id, false);
		return;
	}
	let Some(view) = app.stage.notebook(id) else {
		return;
	};
	if view.phase != Phase::Ready {
		return;
	}
	let disk = Stamp::of(&path);
	if disk.is_some() && disk != view.stamp {
		ask_overwrite(app, id, checkpoint_too);
		return;
	}
	write(app, id, &path, checkpoint_too);
}

/// Writes block `id`'s notebook to `path` (and its checkpoint); toasts a
/// failure. Whether it wrote.
fn write(app: &mut Tern, id: u64, path: &Path, checkpoint_too: bool) -> bool {
	let Some(nb) = notebook_of(app, id) else {
		return false;
	};
	let json = nb.to_json();
	let _span = tracing::debug_span!("notebook_save", id, bytes = json.len()).entered();
	if let Err(e) = write_atomic(path, &json) {
		tracing::warn!(id, path = %path.display(), error = %e, "notebook save failed");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Couldn't save the notebook",
			&e.to_string(),
		);
		app.render();
		return false;
	}
	if checkpoint_too {
		let cp = checkpoint(path);
		let wrote = cp
			.parent()
			.map_or(Ok(()), std::fs::create_dir_all)
			.and_then(|()| write_atomic(&cp, &json));
		if let Err(e) = wrote {
			tracing::warn!(id, path = %cp.display(), error = %e, "checkpoint not written");
		}
	}
	if let Some(view) = app.stage.notebook_mut(id) {
		if let Some(model) = &mut view.model {
			model.mark_saved();
		}
		view.stamp = Stamp::of(path);
		view.autosave_at = None;
	}
	tracing::info!(id, path = %path.display(), checkpoint = checkpoint_too, "notebook saved");
	app.render();
	true
}

/// The file changed on disk before a save: Overwrite / Reload / Cancel.
fn ask_overwrite(app: &mut Tern, id: u64, checkpoint_too: bool) {
	let name = name_of(app, id);
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("File changed on disk")),
		message:  format!("“{name}” changed on disk since it was opened."),
		detail:   Some(String::from(
			"Overwriting replaces what the other program wrote; reloading drops your unsaved changes.",
		)),
		buttons:  vec![String::from("Overwrite"), String::from("Reload"), String::from("Cancel")],
		default:  2,
		cancel:   Some(2),
		checkbox: None,
	});
	app.notebooks
		.asks
		.push((dialog, Ask::Overwrite(id, checkpoint_too)));
}

/// The block's file name.
fn name_of(app: &Tern, id: u64) -> String {
	app.session
		.pane(id)
		.and_then(Pane::notebook)
		.map_or_default(|b| b.name().to_owned())
}

/// The folder dialogs start in: the last one used, else block `id`'s.
fn dialog_dir(app: &Tern, id: Option<u64>) -> Option<PathBuf> {
	app.notebooks.last_dir.clone().or_else(|| {
		id.and_then(|id| app.session.pane(id))
			.and_then(Pane::notebook)
			.and_then(|b| b.path.parent().map(Path::to_path_buf))
	})
}

/// Notes the folder of `path` for the next dialog.
fn note_dir(app: &mut Tern, path: &Path) {
	app.notebooks.last_dir = path.parent().map(Path::to_path_buf);
}

/// The notebook file filter.
fn filters() -> Vec<FileFilter> {
	vec![
		FileFilter {
			name:       String::from("Jupyter notebooks (*.ipynb)"),
			extensions: vec![String::from("ipynb")],
		},
		FileFilter { name: String::from("All files (*)"), extensions: vec![String::from("*")] },
	]
}

/// Save As… (`rename`: Rename…): asks where.
pub fn ask_save_as(app: &mut Tern, id: u64, rename: bool) {
	let name = name_of(app, id);
	let dialog = app.system.save_dialog(SaveDialog {
		title: Some(String::from(if rename {
			"Rename notebook"
		} else {
			"Save notebook as"
		})),
		button: Some(String::from(if rename { "Rename" } else { "Save" })),
		directory: dialog_dir(app, Some(id)),
		name: Some(name),
		filters: filters(),
		..SaveDialog::default()
	});
	app.notebooks.asks.push((dialog, Ask::SaveAs(id, rename)));
}

/// Saves block `id` to `path` and goes on there; `rename` moves the old
/// file (and its checkpoint) instead of leaving it.
fn save_as(app: &mut Tern, id: u64, path: &Path, rename: bool) {
	let Some((old, untitled)) = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map(|b| (b.path.clone(), b.untitled))
	else {
		return;
	};
	let path = if path.extension().is_none() {
		path.with_extension("ipynb")
	} else {
		path.to_path_buf()
	};
	if !write(app, id, &path, true) {
		return;
	}
	if rename && !untitled && old != path {
		let _ = std::fs::remove_file(&old);
		let _ = std::fs::remove_file(checkpoint(&old));
	}
	app.session.set_notebook_path(id, path.clone());
	if let Some(view) = app.stage.notebook_mut(id) {
		view.stamp = Stamp::of(&path);
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		{
			view.watch = None;
		}
	}
	let verb = if rename && !untitled {
		"Renamed to"
	} else {
		"Saved as"
	};
	let shown = path
		.file_name()
		.map_or_else(String::new, |n| n.to_string_lossy().into_owned());
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Info,
		&format!("{verb} {shown}"),
		&crate::session::display_path(&path),
	);
	app.render();
}

/// Revert to checkpoint…: asks first.
pub fn ask_revert(app: &mut Tern, id: u64) {
	if !has_checkpoint(app, id) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"No checkpoint yet",
			"Saving (⌘S) writes one.",
		);
		return;
	}
	let modified = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.and_then(|b| std::fs::metadata(checkpoint(&b.path)).ok())
		.and_then(|m| m.modified().ok())
		.and_then(|t| jiff::Timestamp::try_from(t).ok())
		.map_or_default(|t| t.strftime("%Y-%m-%d %H:%M").to_string());
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Revert to checkpoint")),
		message:  format!("Revert “{}” to its checkpoint?", name_of(app, id)),
		detail:   Some(format!(
			"The checkpoint from {modified} replaces the cells; save to keep it."
		)),
		buttons:  vec![String::from("Revert"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.notebooks.asks.push((dialog, Ask::Revert(id)));
}

/// Replaces block `id`'s cells with its checkpoint's (dirty until saved).
fn revert(app: &mut Tern, id: u64) {
	let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map(|b| checkpoint(&b.path))
	else {
		return;
	};
	let waker = <Tern as stencil_editor::EditorHost>::waker(app);
	match read(&path) {
		Ok(nb) => {
			if let Some(view) = app.stage.notebook_mut(id) {
				let mut model = Model::new(nb, &waker);
				model.changed = true;
				view.model = Some(model);
			}
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				"Reverted to the checkpoint",
				"Save (⌘S) to keep it.",
			);
		},
		Err(e) => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Couldn't read the checkpoint",
			&e,
		),
	}
	app.render();
}

/// Reload from disk: asks first while there are unsaved changes.
pub fn ask_reload(app: &mut Tern, id: u64) {
	if !app
		.stage
		.notebook(id)
		.is_some_and(super::NotebookView::dirty)
	{
		reload(app, id);
		return;
	}
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Reload notebook")),
		message:  format!("Reload “{}” from disk?", name_of(app, id)),
		detail:   Some(String::from("Your unsaved changes are lost.")),
		buttons:  vec![String::from("Reload"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	app.notebooks.asks.push((dialog, Ask::Reload(id)));
}

/// Reads block `id`'s file again.
fn reload(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id) {
		view.phase = Phase::Loading;
	}
	app.render();
}

/// Export as…: asks where.
pub fn ask_export(app: &mut Tern, id: u64, what: Export) {
	let name = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.and_then(|b| b.path.file_stem().map(|s| s.to_string_lossy().into_owned()))
		.unwrap_or_else(|| String::from("notebook"));
	let (title, filter) = match what {
		Export::Python => ("Export as Python", "Python scripts (*.py)"),
		Export::Markdown => ("Export as Markdown", "Markdown (*.md)"),
		Export::Html => ("Export as HTML", "HTML pages (*.html)"),
	};
	let dialog = app.system.save_dialog(SaveDialog {
		title: Some(String::from(title)),
		button: Some(String::from("Export")),
		directory: dialog_dir(app, Some(id)),
		name: Some(format!("{name}.{}", what.extension())),
		filters: vec![FileFilter {
			name:       String::from(filter),
			extensions: vec![String::from(what.extension())],
		}],
		..SaveDialog::default()
	});
	app.notebooks.asks.push((dialog, Ask::Export(id, what)));
}

/// Writes block `id`'s export to `path`.
fn export(app: &mut Tern, id: u64, what: Export, path: &Path) {
	let Some(nb) = notebook_of(app, id) else {
		return;
	};
	let stem = path
		.file_stem()
		.map_or_else(|| String::from("notebook"), |s| s.to_string_lossy().into_owned());
	let result = match what {
		Export::Python => std::fs::write(path, stencil_notebook::export::python(&nb)),
		Export::Html => std::fs::write(path, stencil_notebook::export::html(&nb, &stem)),
		Export::Markdown => {
			let (text, files) = stencil_notebook::export::markdown(&nb, &stem);
			let dir = path.parent().unwrap_or_else(|| Path::new("."));
			files
				.into_iter()
				.try_for_each(|(name, bytes)| {
					let file = dir.join(name);
					if let Some(parent) = file.parent() {
						std::fs::create_dir_all(parent)?;
					}
					std::fs::write(file, bytes)
				})
				.and_then(|()| std::fs::write(path, text))
		},
	};
	match result {
		Ok(()) => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&format!(
				"Exported {}",
				path
					.file_name()
					.map_or_else(String::new, |n| n.to_string_lossy().into_owned())
			),
			&crate::session::display_path(path),
		),
		Err(e) => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Couldn't export the notebook",
			&e.to_string(),
		),
	}
}

/// New notebook: an unsaved `Untitled.ipynb` (`Untitled1.ipynb`, … when
/// taken) in the focused pane's folder, opened beside it; nothing is
/// written until it is saved.
pub fn new_notebook(app: &mut Tern) {
	// Notebooks run on this machine: a remote pane's directory is no path
	// here, though one of the same name may exist.
	let dir = app
		.session
		.focused()
		.filter(|p| crate::session::hosts::on_this_machine(crate::session::hosts::host_of(p.id)))
		.map(|p| p.cwd.clone())
		.filter(|d| d.is_dir())
		.unwrap_or_else(crate::session::home_dir);
	create_in(app, &dir);
}

/// Opens an unsaved notebook beside the focused pane, named for the next
/// `Untitled.ipynb` free in `dir` and among the open notebooks.
pub fn create_in(app: &mut Tern, dir: &Path) {
	let path = (0..10_000)
		.map(|n| {
			if n == 0 {
				dir.join("Untitled.ipynb")
			} else {
				dir.join(format!("Untitled{n}.ipynb"))
			}
		})
		.find(|p| !p.exists() && !app.session.notebook_named(p))
		.unwrap_or_else(|| dir.join("Untitled.ipynb"));
	tracing::info!(path = %path.display(), "new notebook");
	app.session.new_untitled_notebook(path);
	app.render();
}

/// Open notebook…: asks which.
pub fn open_dialog(app: &mut Tern) {
	let dialog = app.system.open_dialog(OpenDialog {
		title: Some(String::from("Open notebook")),
		button: Some(String::from("Open")),
		directory: dialog_dir(app, super::focused(app)),
		filters: filters(),
		..OpenDialog::default()
	});
	app.notebooks.asks.push((dialog, Ask::Open));
}

/// Keeps a watch on every loaded notebook's file.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn sync_watches(app: &mut Tern) {
	let wake = app.notebooks.wake();
	let Tern { session, stage, .. } = app;
	for view in stage.notebook_views() {
		if view.watch.is_some() || view.phase != Phase::Ready {
			continue;
		}
		let Some(path) = session
			.pane(view.id)
			.and_then(Pane::notebook)
			.filter(|b| !b.untitled)
			.map(|b| b.path.clone())
		else {
			continue;
		};
		let changed = Arc::clone(&view.file_changed);
		let wake = wake.clone();
		let sink: stencil_platform::watch::Sink = Box::new(move |_events| {
			changed.store(true, std::sync::atomic::Ordering::Relaxed);
			wake();
		});
		match stencil_platform::watch::files(WATCH_LATENCY, sink) {
			Ok(watch) => {
				watch.add(&path);
				view.watch = Some(watch);
			},
			Err(e) => tracing::warn!(id = view.id, error = %e, "can't watch the notebook"),
		}
	}
}

/// No file watching on this platform.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub const fn sync_watches(_app: &mut Tern) {}

/// How long the watch gathers changes before it reports.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const WATCH_LATENCY: std::time::Duration = std::time::Duration::from_millis(250);

/// Block `id`'s file changed on disk (the watch): another program's write
/// reloads a clean notebook and asks about one with unsaved changes; our
/// own saves (same stamp) change nothing. Whether it did anything.
pub fn poll_file(app: &mut Tern, id: u64) -> bool {
	let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::notebook)
		.map(|b| b.path.clone())
	else {
		return false;
	};
	let Some(view) = app.stage.notebook_mut(id) else {
		return false;
	};
	if !view
		.file_changed
		.swap(false, std::sync::atomic::Ordering::Relaxed)
		|| view.phase != Phase::Ready
		|| view.asking_disk
	{
		return false;
	}
	let disk = Stamp::of(&path);
	if disk.is_none() || disk == view.stamp {
		return false;
	}
	if view.dirty() {
		view.asking_disk = true;
		let name = name_of(app, id);
		let dialog = app.system.message_box(MessageBox {
			kind:     MessageKind::Warning,
			title:    Some(String::from("File changed on disk")),
			message:  format!("“{name}” changed on disk."),
			detail:   Some(String::from("Reload it (dropping your unsaved changes), or keep yours.")),
			buttons:  vec![String::from("Reload"), String::from("Keep Mine")],
			default:  1,
			cancel:   Some(1),
			checkbox: None,
		});
		app.notebooks.asks.push((dialog, Ask::Changed(id)));
	} else {
		tracing::info!(id, "notebook changed on disk, reloading");
		view.phase = Phase::Loading;
	}
	true
}

/// The notebook blocks closing `target` closes.
pub fn blocks_of(app: &Tern, target: guard::Target) -> Vec<u64> {
	let s = &app.session;
	let in_tabs = |pred: &dyn Fn(&crate::session::Tab) -> bool| -> Vec<u64> {
		s.tabs
			.iter()
			.filter(|t| pred(t))
			.flat_map(crate::session::Tab::blocks)
			.collect()
	};
	let ids = match target {
		guard::Target::Pane(id) => vec![id],
		guard::Target::Tab(id) => in_tabs(&|t| t.id == id),
		guard::Target::Space(id) => in_tabs(&|t| t.space == id),
		guard::Target::Window => in_tabs(&|_| true),
	};
	ids.into_iter()
		.filter(|id| app.stage.notebook(*id).is_some())
		.collect()
}

/// Asks Save / Don't Save / Cancel about `blocks` with unsaved changes
/// before `then`; whether it asked. A fresh close starts over; one going
/// on after an answer keeps what was settled.
pub fn ask_close(app: &mut Tern, blocks: &[u64], then: Then) -> bool {
	let continuing = std::mem::take(&mut app.notebooks.continuing);
	if !continuing {
		for &id in blocks {
			if let Some(view) = app.stage.notebook_mut(id) {
				view.settled = false;
				view.closing = None;
			}
		}
	}
	let dirty: Vec<(u64, String)> = blocks
		.iter()
		.filter(|&&id| {
			app.stage
				.notebook(id)
				.is_some_and(|v| !v.settled && v.dirty())
		})
		.map(|&id| (id, name_of(app, id)))
		.collect();
	if dirty.is_empty() {
		return false;
	}
	let (message, detail) = match dirty.as_slice() {
		[(_, name)] => (
			format!("Save the changes to “{name}” before closing?"),
			String::from("Your changes are lost if you don't save them."),
		),
		many => (
			format!("{} notebooks have unsaved changes. Save them before closing?", many.len()),
			String::from("Your changes are lost if you don't save them."),
		),
	};
	let dialog = app.system.message_box(MessageBox {
		kind: MessageKind::Warning,
		title: Some(String::from("Unsaved changes")),
		message,
		detail: Some(detail),
		buttons: vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default: 0,
		cancel: Some(2),
		checkbox: None,
	});
	let ids: Vec<u64> = dirty.iter().map(|(id, _)| *id).collect();
	for &id in &ids {
		if let Some(view) = app.stage.notebook_mut(id) {
			view.closing = Some(then);
		}
	}
	app.notebooks
		.asks
		.push((dialog, Ask::Close { blocks: ids, then }));
	true
}

/// The close question answered with `button`.
fn answer_close(app: &mut Tern, blocks: &[u64], then: Then, button: usize) {
	if button > 1 {
		for &id in blocks {
			if let Some(view) = app.stage.notebook_mut(id) {
				view.closing = None;
			}
		}
		return;
	}
	for &id in blocks {
		if button == 0 {
			let Some(block) = app.session.pane(id).and_then(Pane::notebook) else {
				return;
			};
			if block.untitled {
				// Where to save is a dialog of its own: the block stays open
				// until it is answered and closing is asked for again.
				ask_save_as(app, id, false);
				if let Some(view) = app.stage.notebook_mut(id) {
					view.closing = None;
				}
				return;
			}
			let path = block.path.clone();
			if !write(app, id, &path, true) {
				// A failed save keeps the block open.
				return;
			}
		}
		if let Some(view) = app.stage.notebook_mut(id) {
			view.settled = true;
			view.closing = None;
		}
	}
	app.notebooks.continuing = true;
	match then {
		Then::Close(guard::Target::Window) => {
			if !guard::window_requested(app) {
				app.close_window = true;
			}
		},
		Then::Close(target) => {
			guard::close(app, target);
		},
		Then::Quit => crate::view::commands::Command::Quit.run(app),
	}
	app.notebooks.continuing = false;
	app.render();
}

/// A native dialog answered; whether it was one of ours.
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	let Some(at) = app.notebooks.asks.iter().position(|(d, _)| *d == id) else {
		return false;
	};
	let (_, ask) = app.notebooks.asks.remove(at);
	match (ask, result) {
		(Ask::Open, DialogResult::Open { files, .. }) => {
			for path in files {
				note_dir(app, path);
				super::open_path(app, path, Where::Default);
			}
		},
		(Ask::SaveAs(block, rename), DialogResult::Save(Some(path))) => {
			note_dir(app, path);
			save_as(app, block, path, rename);
		},
		(Ask::Export(block, what), DialogResult::Save(Some(path))) => {
			note_dir(app, path);
			export(app, block, what, path);
		},
		(Ask::Interpreter(block), DialogResult::Open { files, .. }) => {
			if let Some(path) = files.first() {
				kernel::set_python(app, block, Some(path.clone()));
			}
		},
		(Ask::Restart(block, after), DialogResult::Message { button: 0, checked }) => {
			if *checked {
				app.session.settings.notebook.ask_restart = false;
				app.session.save_settings();
			}
			kernel::restart(app, block, after);
		},
		(Ask::Overwrite(block, cp), DialogResult::Message { button, .. }) => match button {
			0 => {
				if let Some(path) = app
					.session
					.pane(block)
					.and_then(Pane::notebook)
					.map(|b| b.path.clone())
				{
					write(app, block, &path, cp);
				}
			},
			1 => reload(app, block),
			_ => {},
		},
		(Ask::Changed(block), DialogResult::Message { button, .. }) => {
			if let Some(view) = app.stage.notebook_mut(block) {
				view.asking_disk = false;
				if *button == 0 {
					view.phase = Phase::Loading;
				} else {
					// Kept: the next save asks before overwriting.
				}
			}
		},
		(Ask::Changed(block), _) => {
			if let Some(view) = app.stage.notebook_mut(block) {
				view.asking_disk = false;
			}
		},
		(Ask::Revert(block), DialogResult::Message { button: 0, .. }) => revert(app, block),
		(Ask::Reload(block), DialogResult::Message { button: 0, .. }) => reload(app, block),
		(Ask::Close { blocks, then }, DialogResult::Message { button, .. }) => {
			answer_close(app, &blocks, then, *button);
		},
		(Ask::Close { blocks, then }, _) => answer_close(app, &blocks, then, 2),
		_ => {},
	}
	app.render();
	true
}
