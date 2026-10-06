//! `sqlite …` world commands.
//!
//! They open databases (a fixture built from
//! `goldens/fixtures/sqlite/NAME.sql`, a file, a new one, memory), switch
//! areas and sheets, write, revert and undo, run SQL, close, and hand
//! `sqlite <area> …` to the area's own `Script`. Every command waits
//! until the focused block's jobs settled ([`super::settled`]).

use std::{
	fmt,
	path::{Path, PathBuf},
};

#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use super::{browse, cell, dialogs, execute, plot, pragmas, structure, tools};
use crate::{
	session::{
		file::Where,
		sqlite::{Area, Sheet, Start, Target},
	},
	view::{Tern, guard},
};

/// App time (ms) a command waits once its jobs settled, for the views to
/// draw.
pub const SETTLE_MS: f64 = 300.0;

/// Where the committed SQL fixtures live, under the crate.
const FIXTURES: &str = "goldens/fixtures/sqlite";

/// A `sqlite` world command.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// `sqlite fixture NAME [ro]`: a fresh database built from
	/// `goldens/fixtures/sqlite/NAME.sql` (as `tern-fixtures/sqlite/NAME.db`
	/// in the temp folder),
	/// open in a block beside the focused pane.
	Fixture {
		/// The fixture.
		name:      String,
		/// Open it read-only.
		read_only: bool,
	},
	/// `sqlite open PATH [ro]`: a database or project file.
	Open {
		/// The file.
		path:      String,
		/// Open it read-only.
		read_only: bool,
	},
	/// `sqlite new PATH`: create a database there (replacing a file).
	New(String),
	/// `sqlite memory`: an in-memory database.
	Memory,
	/// `sqlite area NAME`: show an area of the focused block.
	Area(Area),
	/// `sqlite sheet NAME|off`.
	Sheet(Option<Sheet>),
	/// `sqlite log on|off`.
	Log(bool),
	/// `sqlite write`.
	Write,
	/// `sqlite revert`: asks first (answer with `dialog button N`).
	Revert,
	/// `sqlite undo`.
	Undo,
	/// `sqlite exec "SQL"`: run statements in the block's savepoints (the
	/// block turns dirty).
	Exec(String),
	/// `sqlite close`: close the focused block through the close guard.
	Close,
	/// `sqlite structure …`.
	Structure(structure::Script),
	/// `sqlite browse …`.
	Browse(browse::Script),
	/// `sqlite execute …`.
	Execute(execute::Script),
	/// `sqlite pragmas …`.
	Pragmas(pragmas::Script),
	/// `sqlite cell …`.
	Cell(cell::Script),
	/// `sqlite plot …`.
	Plot(plot::Script),
	/// `sqlite dialogs …`.
	Dialogs(dialogs::Script),
	/// `sqlite tools …` (Tools, Attach/Detach, Project, drop options).
	Tools(tools::Script),
}

/// The words after a verb, joined, quotes trimmed.
fn rest(words: &[&str]) -> String {
	words
		.get(1..)
		.unwrap_or_default()
		.join(" ")
		.trim_matches('"')
		.to_owned()
}

/// A path argument and its trailing `ro`.
fn path_ro(words: &[&str]) -> Option<(String, bool)> {
	let read_only = words.last() == Some(&"ro") && words.len() > 2;
	let end = if read_only {
		words.len() - 1
	} else {
		words.len()
	};
	let path = words.get(1..end)?.join(" ").trim_matches('"').to_owned();
	(!path.is_empty()).then_some((path, read_only))
}

impl Script {
	/// Parses the words after `sqlite`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let sub = || words.get(1..).unwrap_or_default();
		let on_off = |what: &str| match words.get(1).copied() {
			Some("on") => Ok(true),
			Some("off") => Ok(false),
			_ => Err(format!("sqlite {what} takes on or off")),
		};
		match words.first().copied() {
			Some("fixture") => path_ro(words)
				.map(|(name, read_only)| Self::Fixture { name, read_only })
				.ok_or_else(|| String::from("sqlite fixture takes NAME [ro]")),
			Some("open") => path_ro(words)
				.map(|(path, read_only)| Self::Open { path, read_only })
				.ok_or_else(|| String::from("sqlite open takes PATH [ro]")),
			Some("new") if words.len() > 1 => Ok(Self::New(rest(words))),
			Some("memory") => Ok(Self::Memory),
			Some("area") => words
				.get(1)
				.and_then(|w| Area::from_code(w))
				.map(Self::Area)
				.ok_or_else(|| String::from("sqlite area takes structure, browse, execute or pragmas")),
			Some("sheet") => match words.get(1).copied() {
				Some("off") => Ok(Self::Sheet(None)),
				Some(code) => Sheet::from_code(code)
					.map(|s| Self::Sheet(Some(s)))
					.ok_or_else(|| String::from("sqlite sheet takes cell, plot, schema or off")),
				None => Err(String::from("sqlite sheet takes cell, plot, schema or off")),
			},
			Some("log") => on_off("log").map(Self::Log),
			Some("write") => Ok(Self::Write),
			Some("revert") => Ok(Self::Revert),
			Some("undo") => Ok(Self::Undo),
			Some("exec") if words.len() > 1 => Ok(Self::Exec(rest(words))),
			Some("close") => Ok(Self::Close),
			Some("structure") => structure::Script::parse(sub()).map(Self::Structure),
			Some("browse") => browse::Script::parse(sub()).map(Self::Browse),
			Some("execute") => execute::Script::parse(sub()).map(Self::Execute),
			Some("pragmas") => pragmas::Script::parse(sub()).map(Self::Pragmas),
			Some("cell") => cell::Script::parse(sub()).map(Self::Cell),
			Some("plot") => plot::Script::parse(sub()).map(Self::Plot),
			Some("dialogs") => dialogs::Script::parse(sub()).map(Self::Dialogs),
			Some("tools") => tools::Script::parse(sub()).map(Self::Tools),
			_ => Err(String::from(
				"sqlite takes fixture, open, new, memory, area, sheet, log, write, revert, undo, \
				 exec, close, or an area: structure, browse, execute, pragmas, cell, plot, dialogs, \
				 tools",
			)),
		}
	}

	/// Runs it: opening commands open a block, the rest act on the focused
	/// one; then waits for its jobs.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let _span = tracing::debug_span!("sqlite_world").entered();
		let settle = Settle::Until { done: super::settled, then: SETTLE_MS };
		match self {
			Self::Fixture { name, read_only } => {
				let path = fixture(name).map_err(CommandError::Failed)?;
				app.session.new_sqlite(
					Target::File { path, read_only: *read_only },
					Start::Open,
					Where::Beside,
				);
				app.render();
				return Ok(settle);
			},
			Self::Open { path, read_only } => {
				super::open_path(app, Path::new(path), *read_only, Where::Default);
				return Ok(settle);
			},
			Self::New(path) => {
				let path = PathBuf::from(path);
				let _ = std::fs::remove_file(&path);
				app.session.new_sqlite(
					Target::File { path, read_only: false },
					Start::Create,
					Where::Beside,
				);
				app.render();
				return Ok(settle);
			},
			Self::Memory => {
				super::new_memory(app);
				return Ok(settle);
			},
			_ => {},
		}
		let id = super::focused(app)
			.ok_or_else(|| CommandError::Failed(String::from("no SQLite block has focus")))?;
		match self {
			Self::Fixture { .. } | Self::Open { .. } | Self::New(_) | Self::Memory => {},
			Self::Area(area) => super::show_area(app, id, *area),
			Self::Sheet(sheet) => super::set_sheet(app, id, *sheet),
			Self::Log(on) => {
				app.session.set_sqlite_log(id, *on);
				app.render();
			},
			Self::Write => super::write(app, id),
			Self::Revert => super::ask_revert(app, id),
			Self::Undo => super::undo(app, id),
			Self::Exec(sql) => {
				let view = app
					.stage
					.sqlite_mut(id)
					.filter(|v| v.writable())
					.ok_or_else(|| {
						CommandError::Failed(String::from("the database isn't open for writing"))
					})?;
				let sql = sql.clone();
				view.exec("Ran the statements", super::Reload::Schema, move |c| {
					use stencil_sqlite::run;
					// As DB4S's runs do: Undo takes back this one.
					c.set_undo_savepoint()?;
					run::batch(c, &sql, run::Batch::Revertible, &mut |_| true).map(|()| String::new())
				});
				app.render();
			},
			Self::Close => {
				guard::close(app, guard::Target::Pane(id));
			},
			Self::Structure(s) => return s.run(app, id),
			Self::Browse(s) => return s.run(app, id),
			Self::Execute(s) => return s.run(app, id),
			Self::Pragmas(s) => return s.run(app, id),
			Self::Cell(s) => return s.run(app, id),
			Self::Plot(s) => return s.run(app, id),
			Self::Dialogs(s) => return s.run(app, id),
			Self::Tools(s) => return s.run(app, id),
		}
		Ok(settle)
	}
}

/// Builds fixture `name` (`goldens/fixtures/sqlite/NAME.sql`) into a fresh
/// `NAME.db` under the temp folder: created, the script run and written,
/// on a connection of its own.
#[cfg(not(target_arch = "wasm32"))]
fn fixture(name: &str) -> Result<PathBuf, String> {
	use std::sync::Arc;

	let source = stencil_window::fixture_root!()
		.map_err(|e| e.to_string())?
		.join(FIXTURES)
		.join(format!("{name}.sql"));
	let sql = std::fs::read_to_string(&source).map_err(|e| format!("{}: {e}", source.display()))?;
	// Beside the file fixtures (`tern-fixtures`), at a path the header can
	// show the same in every run.
	let dir = std::env::temp_dir().join("tern-fixtures").join("sqlite");
	std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
	let path = dir.join(format!("{name}.db"));
	let _ = std::fs::remove_file(&path);
	let db = stencil_sqlite::Db::spawn(Arc::new(|| {}));
	let target = stencil_sqlite::conn::Target::Create(path.clone());
	let built = db
		.call(move |c| {
			c.open(target, &stencil_sqlite::conn::OpenOptions::default())?;
			let mode = stencil_sqlite::run::Batch::Revertible;
			stencil_sqlite::run::batch(c, &sql, mode, &mut |_| true)?;
			c.release_all()?;
			c.close()
		})
		.wait()
		.ok_or_else(|| String::from("the fixture's connection went away"))?;
	built.map_err(|e| format!("{name}.sql: {e}"))?;
	Ok(path)
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let ro = |on: bool| if on { " ro" } else { "" };
		match self {
			Self::Fixture { name, read_only } => write!(f, "sqlite fixture {name}{}", ro(*read_only)),
			Self::Open { path, read_only } => write!(f, "sqlite open {path:?}{}", ro(*read_only)),
			Self::New(path) => write!(f, "sqlite new {path:?}"),
			Self::Memory => write!(f, "sqlite memory"),
			Self::Area(area) => write!(f, "sqlite area {}", area.code()),
			Self::Sheet(Some(sheet)) => write!(f, "sqlite sheet {}", sheet.code()),
			Self::Sheet(None) => write!(f, "sqlite sheet off"),
			Self::Log(on) => write!(f, "sqlite log {}", if *on { "on" } else { "off" }),
			Self::Write => write!(f, "sqlite write"),
			Self::Revert => write!(f, "sqlite revert"),
			Self::Undo => write!(f, "sqlite undo"),
			Self::Exec(sql) => write!(f, "sqlite exec {sql:?}"),
			Self::Close => write!(f, "sqlite close"),
			Self::Structure(s) => s.fmt(f),
			Self::Browse(s) => s.fmt(f),
			Self::Execute(s) => s.fmt(f),
			Self::Pragmas(s) => s.fmt(f),
			Self::Cell(s) => s.fmt(f),
			Self::Plot(s) => s.fmt(f),
			Self::Dialogs(s) => s.fmt(f),
			Self::Tools(s) => s.fmt(f),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn sqlite_world_commands_print_back_as_they_parse() {
		for text in [
			"sqlite fixture sample",
			"sqlite fixture sample ro",
			"sqlite open \"/tmp/a b.db\" ro",
			"sqlite new \"/tmp/new.db\"",
			"sqlite memory",
			"sqlite area browse",
			"sqlite sheet schema",
			"sqlite sheet off",
			"sqlite log on",
			"sqlite write",
			"sqlite revert",
			"sqlite undo",
			"sqlite exec \"DELETE FROM t\"",
			"sqlite close",
			"sqlite structure open \"artists\"",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
	}
}
