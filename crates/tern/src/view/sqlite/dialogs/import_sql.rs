//! Import ▸ Database from SQL file… (DB4S `importDatabaseFromSQL`): a
//! script run into the open database (revertible: Write Changes keeps it,
//! a failure rolls it back) or into a new database file, created as a new
//! SQLite block beside this one, that runs it once it has opened.
//!
//! The run (`stencil_sqlite::import::import_sql` on the block's engine)
//! reads the file (a byte-order mark decides its encoding and is dropped),
//! defers foreign keys for the script, runs it with progress and Stop,
//! puts `defer_foreign_keys` back, and the dialog says how it went: `Import
//! completed.`, a warning when `PRAGMA foreign_key_check` finds
//! violations while foreign keys are on, or `Error importing data` with
//! the statement that failed.

use std::{cell::RefCell, path::PathBuf};

use stencil_kit::ToastLevel;
use stencil_sqlite::{
	import::ImportOutcome,
	ops::{Op, Reply},
	run::Batch,
};
use stencil_window::{
	DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, Pick, SaveDialog,
};

use super::{super::Phase, ImportFile};
use crate::{
	session::{
		file::Where,
		sqlite::{Start, Target},
	},
	view::Tern,
};

/// What the native dialogs Import SQL opened ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// Choose a file to import (the open dialog).
	File,
	/// Into a new database or this one? (the script).
	NewDatabase(PathBuf),
	/// Choose a filename to save under (the script).
	Save(PathBuf),
}

thread_local! {
	/// Scripts waiting for the new database block they go into to open:
	/// (its pane id, the script).
	static PENDING: RefCell<Vec<(u64, ImportFile)>> = const { RefCell::new(Vec::new()) };
}

/// Import ▸ Database from SQL file…: asks for the script.
pub(super) fn ask_file(app: &mut Tern, id: u64) {
	let filter = |name: &str, ext: &str| FileFilter {
		name:       name.to_owned(),
		extensions: vec![ext.to_owned()],
	};
	let dialog = OpenDialog {
		title: Some(String::from("Choose a file to import")),
		button: Some(String::from("Import")),
		pick: Pick::Files,
		filters: vec![
			filter("SQL Files", "sql"),
			filter("Text Files", "txt"),
			filter("All Files", "*"),
		],
		..OpenDialog::default()
	};
	super::ask_open(app, id, dialog, super::Asked::Sql(Asked::File));
}

/// A native dialog answered.
pub(super) fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	match (asked, result) {
		(Asked::File, DialogResult::Open { files, blobs }) => {
			// A browser tab's file, or one for a database on another host,
			// goes into this database: a new database's path would be the
			// window's.
			let hosted = app.stage.sqlite(id).is_some_and(|v| v.hosted.is_some());
			if let Some(blob) = blobs.first() {
				let script = ImportFile::Contents {
					name:  blob.name.clone(),
					bytes: std::sync::Arc::clone(&blob.bytes),
				};
				start(app, id, script, None);
				return;
			}
			// A file that isn't there cancels (DB4S).
			let Some(script) = files.first().filter(|p| p.is_file()).cloned() else {
				return;
			};
			super::note_dir(app, &script);
			if hosted {
				start(app, id, ImportFile::Window(script), None);
				return;
			}
			let message = MessageBox {
				kind:     MessageKind::Question,
				title:    Some(String::from("Import SQL")),
				message:  String::from(
					"Do you want to create a new database file to hold the imported data?",
				),
				detail:   Some(String::from(
					"If you answer no we will attempt to import the data in the SQL file to the \
					 current database.",
				)),
				buttons:  ["Yes", "No", "Cancel"].map(String::from).to_vec(),
				default:  0,
				cancel:   Some(2),
				checkbox: None,
			};
			super::ask_message(app, id, message, super::Asked::Sql(Asked::NewDatabase(script)));
		},
		(Asked::NewDatabase(script), DialogResult::Message { button: 0, .. }) => {
			let name = script
				.file_stem()
				.map(|s| format!("{}.db", s.to_string_lossy()));
			let filters = super::super::filters(&app.session.settings.sqlite)
				.into_iter()
				.filter(|f| {
					!f.extensions
						.iter()
						.any(|e| e == crate::settings::sqlite::PROJECT_EXTENSION)
				})
				.collect();
			let dialog = SaveDialog {
				title: Some(String::from("Choose a filename to save under")),
				button: Some(String::from("Create")),
				name,
				filters,
				..SaveDialog::default()
			};
			super::ask_save(app, id, dialog, super::Asked::Sql(Asked::Save(script)));
		},
		(Asked::NewDatabase(script), DialogResult::Message { button: 1, .. }) => {
			start(app, id, ImportFile::Window(script), None);
		},
		(Asked::Save(script), DialogResult::Save(Some(db))) => {
			super::note_dir(app, db);
			start(app, id, ImportFile::Window(script), Some(db.clone()));
		},
		_ => {},
	}
}

/// Imports `script` into block `id`'s database, or (`new`) into a new
/// database file created as a block beside it; an existing `new` file is
/// refused (DB4S).
pub(super) fn start(app: &mut Tern, id: u64, script: ImportFile, new: Option<PathBuf>) {
	if let ImportFile::Window(path) = &script
		&& !path.is_file()
	{
		let detail = path.to_string_lossy().into_owned();
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "No such file to import", &detail);
		return;
	}
	let Some(db) = new else {
		if app
			.stage
			.sqlite(id)
			.is_some_and(super::super::SqliteView::writable)
		{
			run_script(app, id, script, Batch::Revertible);
		} else {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Can't import here",
				"The database isn't open for writing.",
			);
		}
		return;
	};
	if db.exists() {
		let message =
			format!("File {} already exists. Please choose a different name.", db.to_string_lossy());
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Can't create the database",
			&message,
		);
		return;
	}
	let block = app.session.new_sqlite(
		Target::File { path: db, read_only: false },
		Start::Create,
		Where::Beside,
	);
	PENDING.with_borrow_mut(|p| p.push((block, script)));
	app.render();
}

/// Starts the import waiting for block `id` once it has opened (from the
/// dialogs' poll); whether one started. A block that failed to open drops
/// it (the block shows why).
pub(super) fn pending(app: &mut Tern, id: u64) -> bool {
	if !PENDING.with_borrow(|p| p.iter().any(|(b, _)| *b == id)) {
		return false;
	}
	let Some(phase) = app.stage.sqlite(id).map(|v| v.phase.clone()) else {
		return false;
	};
	match phase {
		Phase::Open => {
			let script = PENDING.with_borrow_mut(|p| {
				let at = p.iter().position(|(b, _)| *b == id)?;
				Some(p.remove(at).1)
			});
			match script {
				Some(script) => run_script(app, id, script, Batch::Clean),
				None => false,
			}
		},
		Phase::Failed(_) => {
			PENDING.with_borrow_mut(|p| p.retain(|(b, _)| *b != id));
			false
		},
		Phase::Opening | Phase::Closed | Phase::Unhosted(..) => false,
	}
}

/// Runs `script` on block `id`'s engine as a job (the engine reads the
/// file, uploaded to its host first when that's another: a byte-order
/// mark picks its encoding).
fn run_script(app: &mut Tern, id: u64, script: ImportFile, mode: Batch) -> bool {
	let name = script
		.shown()
		.file_name()
		.map_or_default(|n| n.to_string_lossy().into_owned());
	let source = match super::engine_source(app, id, &script) {
		Ok(source) => source,
		Err(why) => {
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Couldn't read the file", &why);
			return false;
		},
	};
	let title = format!("Importing {name}\u{2026}");
	let op = Op::SqlImport { source, mode };
	super::job(app, id, &title, op, move |app: &mut Tern, id: u64, reply: Reply| {
		let outcome = match reply {
			Reply::Imported(outcome) => outcome,
			_ => Err(Some(String::from("The import didn't run"))),
		};
		landed(app, id, &name, outcome);
	})
}

/// The import landed (`Err(None)`: stopped): says how it went and
/// re-reads the database.
fn landed(app: &mut Tern, id: u64, name: &str, outcome: Result<ImportOutcome, Option<String>>) {
	let ui = &mut app.ui;
	match outcome {
		Ok(ImportOutcome::Sql { violations: true }) => stencil_kit::toast_level(
			ui,
			ToastLevel::Info,
			"Import completed. Some foreign key constraints are violated.",
			"Please fix them before saving.",
		),
		Ok(_) => stencil_kit::toast(ui, "Import completed.", name),
		Err(None) => stencil_kit::toast_level(ui, ToastLevel::Info, "Import stopped", name),
		Err(Some(message)) => {
			stencil_kit::toast_level(ui, ToastLevel::Error, "Error importing data", &message);
		},
	}
	super::refresh(app, id);
	app.render();
}
