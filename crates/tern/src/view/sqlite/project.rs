//! DB4S project files (`.sqbpro`) for a SQLite block: Open Project…, Save
//! Project, Save Project As…, Save All and Close Project.
//!
//! A block's project ([`SqliteBlock::project`]) is kept current by the
//! areas as they change (browse tabs and table settings, SQL tabs, plot
//! settings); saving adds what DB4S reads live (the database path,
//! read-only, the five pragmas, attached databases) on the connection and
//! the Structure area's expanded rows, then writes it through
//! `stencil_sqlite::project::write` atomically. Opening hands the file to
//! the block's opening path, which applies it. Close Project asks to save
//! when saving now would write something other than the file holds (DB4S
//! "Do you want to save the changes made to the project file?").

use std::path::Path;

use stencil_icons::Icon;
use stencil_kit::MenuItem;
use stencil_sqlite::project::{self as sqbpro, Project};
use stencil_window::{FileFilter, MessageBox, MessageKind, OpenDialog, Pick, SaveDialog};

use super::{Reload, SqliteView, execute, structure, tools};
use crate::{
	session::{Pane, file::Where, sqlite::Target},
	settings::sqlite::PROJECT_EXTENSION,
	view::{
		Tern, guard,
		keymap::{self, SqliteChord, sqlite::tools::Key as Chord},
	},
};

/// The project file type the dialogs offer.
fn filters() -> Vec<FileFilter> {
	vec![
		FileFilter {
			name:       String::from("DB Browser for SQLite project files (*.sqbpro)"),
			extensions: vec![PROJECT_EXTENSION.trim_start_matches('.').to_owned()],
		},
		FileFilter { name: String::from("All files"), extensions: vec![String::from("*")] },
	]
}

/// Open Project…: asks which file.
pub fn ask_open(app: &mut Tern, id: u64) {
	let dialog = app.system.open_dialog(OpenDialog {
		title: Some(String::from("Open project")),
		button: Some(String::from("Open")),
		directory: super::dialog_dir(app),
		pick: Pick::Files,
		filters: filters(),
		..OpenDialog::default()
	});
	tools::track(app, dialog, id, tools::Asked::OpenProject);
}

/// Opens project `path`: its database in a block with the project applied.
pub fn open_path(app: &mut Tern, path: &Path) {
	super::open_path(app, path, false, Where::Default);
}

/// Whether block `id` holds a database a project can name (not in
/// memory).
fn has_file(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| !matches!(b.target, Target::Memory))
}

/// Save Project: to the block's project file, or asks where first;
/// `close` closes the project once saved.
pub fn save(app: &mut Tern, id: u64, close: bool) {
	if !has_file(app, id) {
		return;
	}
	match app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project_file.clone())
	{
		Some(path) => save_to(app, id, &path, close),
		None => ask_save_as(app, id, close),
	}
}

/// Save Project As…: asks where (DB4S's default: the database's name with
/// `.sqbpro`, beside it).
pub fn ask_save_as(app: &mut Tern, id: u64, close: bool) {
	if !has_file(app, id) {
		return;
	}
	let block = app.session.pane(id).and_then(Pane::sqlite);
	let current = block.and_then(|b| b.project_file.clone());
	let db = block.and_then(|b| b.target.path().map(Path::to_path_buf));
	let base = current.as_deref().or(db.as_deref());
	let name = base
		.and_then(Path::file_stem)
		.map(|s| format!("{}{PROJECT_EXTENSION}", s.to_string_lossy()));
	let directory = base
		.and_then(Path::parent)
		.map(Path::to_path_buf)
		.or_else(|| super::dialog_dir(app));
	let dialog = app.system.save_dialog(SaveDialog {
		title: Some(String::from("Save project")),
		button: Some(String::from("Save")),
		directory,
		name,
		filters: filters(),
		..SaveDialog::default()
	});
	tools::track(app, dialog, id, tools::Asked::SaveProjectAs { close });
}

/// The block's project as saving it now writes it, before what the
/// connection adds: the Structure area's expanded rows put in.
fn current(app: &Tern, id: u64) -> Option<Project> {
	let view = app.stage.sqlite(id)?;
	let mut project = app.session.pane(id).and_then(Pane::sqlite)?.project.clone();
	project.structure.expanded = structure::expanded(view);
	Some(project)
}

/// Writes block `id`'s project to `path` (the connection adds the
/// database, read-only, pragmas and attachments); `close` closes it after.
pub fn save_to(app: &mut Tern, id: u64, path: &Path, close: bool) {
	execute::flush(app, id);
	let Some(project) = current(app, id) else {
		return;
	};
	let expanded = project.structure.expanded.clone();
	app.session
		.update_sqlite_project(id, |p| p.structure.expanded = expanded);
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.is_open()) else {
		return;
	};
	let (to, shown) = (path.to_path_buf(), crate::session::display_path(path));
	tools::run(
		view,
		String::from("Saved the project"),
		String::from("Couldn't save the project"),
		Reload::Status,
		move |c| {
			let mut project = project;
			project.db = c.path().map(Path::to_path_buf);
			project.sync_from(c)?;
			let xml = sqbpro::write(&project, &to, |t| sqbpro::schema_columns(c.schema(), t));
			stencil_sqlite::export::write_file(&to, |w| Ok(w.write_all(xml.as_bytes())?))?;
			Ok(shown)
		},
		tools::Then::ProjectSaved { path: path.to_path_buf(), close },
	);
	app.render();
}

/// A save to `path` worked: it is the block's project file now, in the
/// recent list; Close Project's save closes it.
pub fn saved(app: &mut Tern, id: u64, path: &Path, close: bool) {
	app.session
		.set_sqlite_project_file(id, Some(path.to_path_buf()));
	if let Some(block) = app.session.pane(id).and_then(Pane::sqlite).cloned() {
		super::remember(app, &block, Some(path));
	}
	if close {
		close_now(app, id);
	}
	app.render();
}

/// Save All (DB4S's Ctrl+Shift+S): every changed SQL file, the project
/// when it has a file, then Write Changes.
pub fn save_all(app: &mut Tern, id: u64) {
	execute::flush(app, id);
	if !execute::save_files(app, id) {
		return;
	}
	let file = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project_file.clone());
	if let Some(path) = file {
		save_to(app, id, &path, false);
	}
	super::write(app, id);
	app.render();
}

/// Whether saving block `id`'s project now would write something other
/// than its file holds (the file read back through the same writer, so
/// only what a project stores counts).
fn modified(app: &Tern, id: u64) -> bool {
	let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project_file.clone())
	else {
		return false;
	};
	let (Some(view), Some(mut now)) = (app.stage.sqlite(id), current(app, id)) else {
		return false;
	};
	let columns = |t: &stencil_sqlite::ident::ObjectId| sqbpro::schema_columns(&view.schema, t);
	let Some(disk) = std::fs::read_to_string(&path)
		.ok()
		.and_then(|xml| sqbpro::read(&xml, &path, columns).ok())
	else {
		return true;
	};
	// What the connection adds when saving isn't the user's to lose here.
	now.db = disk.db.clone();
	now.read_only = disk.read_only;
	now.pragmas = disk.pragmas.clone();
	now.attached = disk.attached.clone();
	sqbpro::write(&now, &path, columns) != sqbpro::write(&disk, &path, columns)
}

/// Close Project: asks to save a changed project (Save / Don't Save /
/// Cancel), then closes it and its database.
pub fn close(app: &mut Tern, id: u64) {
	let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project_file.clone())
	else {
		return;
	};
	if !modified(app, id) {
		close_now(app, id);
		return;
	}
	let name = file
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Save the project?")),
		message:  format!("Do you want to save the changes made to the project file “{name}”?"),
		detail:   Some(String::from(
			"Your browse settings, SQL tabs and layout changed since it was saved.",
		)),
		buttons:  vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default:  0,
		cancel:   Some(2),
		checkbox: None,
	});
	tools::track(app, dialog, id, tools::Asked::CloseProject);
}

/// Closes block `id`'s project and its database (asking about unwritten
/// changes as any close does).
pub fn close_now(app: &mut Tern, id: u64) {
	app.session.set_sqlite_project_file(id, None);
	guard::close(app, guard::Target::Pane(id));
	app.render();
}

/// A menu row running project `chord` in block `id`.
fn row(chord: Chord, label: &str, icon: Option<Icon>, enabled: bool, id: u64) -> MenuItem<Tern> {
	let caps =
		keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(SqliteChord::Tools(chord))));
	let mut item = MenuItem::new(label).sub(caps).disabled(!enabled);
	if let Some(icon) = icon {
		item = item.lead(icon);
	}
	item.on_click(move |app: &mut Tern| tools::run_chord(app, id, chord))
}

/// The ⋯ Database menu's Project ▸ submenu.
pub fn project_menu(app: &Tern, id: u64) -> MenuItem<Tern> {
	let open = app.stage.sqlite(id).is_some_and(SqliteView::is_open);
	let file = open && has_file(app, id);
	let has_project = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.project_file.is_some());
	let mut items = vec![
		row(Chord::OpenProject, "Open project…", Some(Icon::FolderOpen), true, id),
		row(Chord::SaveProject, "Save project", Some(Icon::Save), file, id),
		row(Chord::SaveProjectAs, "Save project as…", None, file, id),
		row(Chord::SaveAll, "Save all", None, file, id),
		MenuItem::separator(),
		row(Chord::CloseProject, "Close project", Some(Icon::X), has_project, id),
	];
	if let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.project_file.as_deref())
	{
		items.insert(0, MenuItem::section(crate::session::display_path(path)));
	}
	MenuItem::submenu("Project", items).lead(Icon::Layers)
}
