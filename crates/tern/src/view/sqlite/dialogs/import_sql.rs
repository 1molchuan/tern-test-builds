//! Import ▸ Database from SQL file… (DB4S `importDatabaseFromSQL`): a
//! script run into the open database (revertible: Write Changes keeps it,
//! a failure rolls it back) or into a new database file, created as a new
//! SQLite block beside this one, that runs it once it has opened.
//!
//! The run reads the file (a byte-order mark decides its encoding and is
//! dropped), defers foreign keys for the script, runs it with progress and
//! Stop, puts `defer_foreign_keys` back, and says how it went: `Import
//! completed.`, a warning when `PRAGMA foreign_key_check` finds
//! violations while foreign keys are on, or `Error importing data` with
//! the statement that failed.

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
};

use stencil_kit::ToastLevel;
use stencil_sqlite::{
	Error, Value,
	conn::Conn,
	run::{self, Batch},
};
use stencil_window::{
	DialogResult, FileFilter, MessageBox, MessageKind, OpenDialog, Pick, SaveDialog,
};

use super::super::Phase;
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
	static PENDING: RefCell<Vec<(u64, PathBuf)>> = const { RefCell::new(Vec::new()) };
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
		(Asked::File, DialogResult::Open { files, .. }) => {
			// A file that isn't there cancels (DB4S).
			let Some(script) = files.first().filter(|p| p.is_file()).cloned() else {
				return;
			};
			super::note_dir(app, &script);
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
			start(app, id, script, None);
		},
		(Asked::Save(script), DialogResult::Save(Some(db))) => {
			super::note_dir(app, db);
			start(app, id, script, Some(db.clone()));
		},
		_ => {},
	}
}

/// Imports `script` into block `id`'s database, or (`new`) into a new
/// database file created as a block beside it; an existing `new` file is
/// refused (DB4S).
pub(super) fn start(app: &mut Tern, id: u64, script: PathBuf, new: Option<PathBuf>) {
	if !script.is_file() {
		let detail = script.to_string_lossy().into_owned();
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
		Phase::Opening | Phase::Closed => false,
	}
}

/// How an import went.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
	/// Every statement ran.
	Done,
	/// It ran, but foreign keys are violated.
	Violations,
	/// Stop was pressed.
	Stopped,
	/// A statement failed (the engine's message names it).
	Failed(String),
}

/// Runs `script` on block `id`'s connection as a job.
fn run_script(app: &mut Tern, id: u64, script: PathBuf, mode: Batch) -> bool {
	let name = script
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let title = format!("Importing {name}\u{2026}");
	super::job(app, id, &title, move |conn, meter| {
		let _span = tracing::debug_span!("sqlite.import_sql", path = %script.display()).entered();
		let outcome = import(conn, &script, mode, &mut |p| {
			let total = u64::try_from(p.total).unwrap_or(u64::MAX);
			meter.tick(u64::try_from(p.done).unwrap_or(total), Some(total))
		});
		if matches!(outcome, Outcome::Failed(_)) {
			tracing::warn!("SQL import failed");
		} else {
			tracing::debug!(violations = matches!(outcome, Outcome::Violations), "SQL import ended");
		}
		Box::new(move |app: &mut Tern, id: u64| landed(app, id, &name, outcome))
	})
}

/// The import landed: says how it went and re-reads the database.
fn landed(app: &mut Tern, id: u64, name: &str, outcome: Outcome) {
	let ui = &mut app.ui;
	match outcome {
		Outcome::Done => stencil_kit::toast(ui, "Import completed.", name),
		Outcome::Violations => stencil_kit::toast_level(
			ui,
			ToastLevel::Info,
			"Import completed. Some foreign key constraints are violated.",
			"Please fix them before saving.",
		),
		Outcome::Stopped => stencil_kit::toast_level(ui, ToastLevel::Info, "Import stopped", name),
		Outcome::Failed(message) => {
			stencil_kit::toast_level(ui, ToastLevel::Error, "Error importing data", &message);
		},
	}
	super::refresh(app, id);
	app.render();
}

/// A script's text: a byte-order mark picks the encoding and goes (DB4S
/// `removeBom`); without one it is UTF-8.
fn script_text(bytes: &[u8]) -> String {
	match encoding_rs::Encoding::for_bom(bytes) {
		Some((encoding, len)) => encoding
			.decode_without_bom_handling(&bytes[len..])
			.0
			.into_owned(),
		None => String::from_utf8_lossy(bytes).into_owned(),
	}
}

/// DB4S `importDatabaseFromSQL` on the connection: defers foreign keys,
/// runs the script, checks foreign keys, restores `defer_foreign_keys`.
fn import(
	conn: &mut Conn,
	script: &Path,
	mode: Batch,
	progress: &mut dyn FnMut(run::Progress) -> bool,
) -> Outcome {
	let bytes = match std::fs::read(script) {
		Ok(bytes) => bytes,
		Err(e) => return Outcome::Failed(e.to_string()),
	};
	let sql = script_text(&bytes);
	let deferred = conn
		.pragma("main", "defer_foreign_keys")
		.unwrap_or(Value::Integer(0));
	if let Err(e) = conn.set_pragma("main", "defer_foreign_keys", "1") {
		return Outcome::Failed(e.to_string());
	}
	let outcome = match run::batch(conn, &sql, mode, progress) {
		Ok(()) => {
			let checks = conn
				.pragma("main", "foreign_keys")
				.is_ok_and(|v| v == Value::Integer(1));
			let violated = checks
				&& conn
					.query_value("PRAGMA foreign_key_check")
					.is_ok_and(|v| !v.is_null());
			if violated {
				Outcome::Violations
			} else {
				Outcome::Done
			}
		},
		Err(Error::Interrupted) => Outcome::Stopped,
		Err(e) => Outcome::Failed(e.to_string()),
	};
	// Best effort, like DB4S: the import's outcome is what matters.
	let _ = conn.set_pragma("main", "defer_foreign_keys", &deferred.text());
	outcome
}

#[cfg(test)]
mod tests {
	use std::io::Write;

	use stencil_sqlite::{
		Value,
		conn::{Conn, OpenOptions, Source, Target},
		run::Batch,
	};

	use super::{Outcome, import, script_text};

	#[test]
	fn byte_order_marks_pick_the_encoding_and_go() {
		assert_eq!(script_text(b"\xEF\xBB\xBFSELECT 1;"), "SELECT 1;");
		let utf16: Vec<u8> = [0xff, 0xfe]
			.into_iter()
			.chain("SELECT 'é';".encode_utf16().flat_map(u16::to_le_bytes))
			.collect();
		assert_eq!(script_text(&utf16), "SELECT 'é';");
		assert_eq!(script_text(b"SELECT 2;"), "SELECT 2;");
	}

	/// A memory database with foreign keys on and `sql` run.
	fn memory(sql: &str) -> Conn {
		let mut conn = Conn::new();
		conn
			.open(Target::Memory, &OpenOptions { foreign_keys: true, ..OpenOptions::default() })
			.unwrap();
		conn.execute_clean(sql, Source::App).unwrap();
		conn
	}

	/// `sql` as a script file.
	fn script(sql: &[u8]) -> tempfile::NamedTempFile {
		let mut file = tempfile::NamedTempFile::new().unwrap();
		file.write_all(sql).unwrap();
		file
	}

	#[test]
	fn imports_report_foreign_key_violations_and_restore_deferral() {
		let mut conn = memory(
			"CREATE TABLE p(id INTEGER PRIMARY KEY); CREATE TABLE c(p INTEGER REFERENCES p(id));",
		);
		let ok = script(b"\xEF\xBB\xBFINSERT INTO p VALUES(1); INSERT INTO c VALUES(1);");
		assert_eq!(import(&mut conn, ok.path(), Batch::Revertible, &mut |_| true), Outcome::Done);
		assert_eq!(conn.query_value("SELECT count(*) FROM c").unwrap(), Value::Integer(1));
		assert_eq!(conn.pragma("main", "defer_foreign_keys").unwrap(), Value::Integer(0));
		// Deferred, the dangling child goes in; the check then reports it.
		let bad = script(b"INSERT INTO c VALUES(7);");
		assert_eq!(
			import(&mut conn, bad.path(), Batch::Revertible, &mut |_| true),
			Outcome::Violations
		);
		assert_eq!(conn.pragma("main", "defer_foreign_keys").unwrap(), Value::Integer(0));
	}

	#[test]
	fn failed_imports_name_the_statement_and_stops_say_so() {
		let mut conn = memory("CREATE TABLE t(x);");
		let bad = script(b"INSERT INTO t VALUES(1);\nINSERT INTO nowhere VALUES(2);");
		let Outcome::Failed(message) =
			import(&mut conn, bad.path(), Batch::Revertible, &mut |_| true)
		else {
			panic!("the second statement fails");
		};
		assert!(message.contains("#2") && message.contains("nowhere"), "{message}");
		// Revertible: the first insert went back too.
		assert_eq!(conn.query_value("SELECT count(*) FROM t").unwrap(), Value::Integer(0));
		let fine = script(b"INSERT INTO t VALUES(1); INSERT INTO t VALUES(2);");
		assert_eq!(
			import(&mut conn, fine.path(), Batch::Revertible, &mut |_| false),
			Outcome::Stopped
		);
	}
}
