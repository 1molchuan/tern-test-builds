//! `sqlite execute …` world commands: drive the Execute area as a user
//! would (tabs, typing, selecting, running, stopping, completing, saving,
//! exporting) for goldens and automation. Text arguments take `\n` and
//! `\t` escapes.

use std::{fmt, path::PathBuf};

use stencil_sqlite::{conn::Source, run::Scope};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use super::{Chord, complete, log, results, run, tabs};
use crate::view::Tern;

/// A `sqlite execute …` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `new [TITLE]`: a new SQL tab.
	New(Option<String>),
	/// `text TEXT`: replace the current tab's SQL (caret at the end).
	Text(String),
	/// `type TEXT`: type at the caret (completion follows, as for keys).
	Type(String),
	/// `caret N`: put the caret at byte N.
	Caret(usize),
	/// `select FROM TO`: select bytes FROM..TO.
	Select(usize, usize),
	/// `run`: Execute all (or the selection).
	Run,
	/// `line`: Execute current line.
	Line,
	/// `stop`.
	Stop,
	/// `tab N`: show tab N (0-based).
	Tab(usize),
	/// `close`: close the current tab (asking as the keys do).
	Close,
	/// `rename TITLE`.
	Rename(String),
	/// `duplicate`.
	Duplicate,
	/// `move FROM TO`: reorder tabs.
	Move(usize, usize),
	/// `complete`: ⌃Space.
	Complete,
	/// `accept`: insert the selected completion.
	Accept,
	/// `pick N`: select completion row N.
	Pick(usize),
	/// `open PATH`: open an SQL file into a tab.
	Open(PathBuf),
	/// `save PATH`: save the current tab to PATH.
	Save(PathBuf),
	/// `view NAME`: save the results as view NAME.
	View(String),
	/// `cell ROW COL`: select a results cell.
	Cell(usize, usize),
	/// `copy plain|headers|sql`: copy the selected results.
	Copy(results::CopyMode),
	/// `tiling on|off`.
	Tiling(bool),
	/// `zoom in|out|reset`.
	Zoom(i16),
	/// `focus editor|results`.
	Focus(bool),
	/// `chord ID`: run an Execute chord by its id.
	Chord(Chord),
	/// `log-source user|app|error`: what the SQL Log shows.
	LogSource(Source),
	/// `log-find QUERY`: the SQL Log's find bar searching for QUERY.
	LogFind(String),
}

/// `text` with `\n` and `\t` escapes read.
fn unescape(text: &str) -> String {
	text.replace("\\n", "\n").replace("\\t", "\t")
}

/// `text` with line breaks and tabs escaped.
fn escape(text: &str) -> String {
	text.replace('\n', "\\n").replace('\t', "\\t")
}

impl Script {
	/// Parses the words after `sqlite execute`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let rest = || {
			words
				.get(1..)
				.unwrap_or_default()
				.join(" ")
				.trim_matches('"')
				.to_owned()
		};
		let num = |i: usize| -> Result<usize, String> {
			words
				.get(i)
				.and_then(|w| w.parse().ok())
				.ok_or_else(|| format!("sqlite execute {} takes numbers", words[0]))
		};
		match words.first().copied() {
			Some("new") => Ok(Self::New((words.len() > 1).then(rest))),
			Some("text") => Ok(Self::Text(unescape(&rest()))),
			Some("type") if words.len() > 1 => Ok(Self::Type(unescape(&rest()))),
			Some("caret") => num(1).map(Self::Caret),
			Some("select") => Ok(Self::Select(num(1)?, num(2)?)),
			Some("run") => Ok(Self::Run),
			Some("line") => Ok(Self::Line),
			Some("stop") => Ok(Self::Stop),
			Some("tab") => num(1).map(Self::Tab),
			Some("close") => Ok(Self::Close),
			Some("rename") if words.len() > 1 => Ok(Self::Rename(rest())),
			Some("duplicate") => Ok(Self::Duplicate),
			Some("move") => Ok(Self::Move(num(1)?, num(2)?)),
			Some("complete") => Ok(Self::Complete),
			Some("accept") => Ok(Self::Accept),
			Some("pick") => num(1).map(Self::Pick),
			Some("open") if words.len() > 1 => Ok(Self::Open(PathBuf::from(rest()))),
			Some("save") if words.len() > 1 => Ok(Self::Save(PathBuf::from(rest()))),
			Some("view") if words.len() > 1 => Ok(Self::View(rest())),
			Some("cell") => Ok(Self::Cell(num(1)?, num(2)?)),
			Some("copy") => match words.get(1).copied() {
				Some("plain") | None => Ok(Self::Copy(results::CopyMode::Plain)),
				Some("headers") => Ok(Self::Copy(results::CopyMode::Headers)),
				Some("sql") => Ok(Self::Copy(results::CopyMode::Sql)),
				Some(_) => Err(String::from("sqlite execute copy takes plain, headers or sql")),
			},
			Some("tiling") => match words.get(1).copied() {
				Some("on") => Ok(Self::Tiling(true)),
				Some("off") => Ok(Self::Tiling(false)),
				_ => Err(String::from("sqlite execute tiling takes on or off")),
			},
			Some("zoom") => match words.get(1).copied() {
				Some("in") => Ok(Self::Zoom(1)),
				Some("out") => Ok(Self::Zoom(-1)),
				Some("reset") => Ok(Self::Zoom(0)),
				_ => Err(String::from("sqlite execute zoom takes in, out or reset")),
			},
			Some("focus") => match words.get(1).copied() {
				Some("editor") => Ok(Self::Focus(true)),
				Some("results") => Ok(Self::Focus(false)),
				_ => Err(String::from("sqlite execute focus takes editor or results")),
			},
			Some("chord") => words
				.get(1)
				.and_then(|w| Chord::ALL.into_iter().find(|c| c.id() == *w))
				.map(Self::Chord)
				.ok_or_else(|| String::from("sqlite execute chord takes an Execute chord id")),
			Some("log-source") => match words.get(1).copied() {
				Some("user") => Ok(Self::LogSource(Source::User)),
				Some("app") => Ok(Self::LogSource(Source::App)),
				Some("error") => Ok(Self::LogSource(Source::Error)),
				_ => Err(String::from("sqlite execute log-source takes user, app or error")),
			},
			Some("log-find") if words.len() > 1 => Ok(Self::LogFind(rest())),
			_ => Err(format!(
				"unknown command: sqlite execute {} (new, text, type, caret, select, run, line, stop, \
				 tab, close, rename, duplicate, move, complete, accept, pick, open, save, view, cell, \
				 copy, tiling, zoom, focus, chord, log-source, log-find)",
				words.join(" ")
			)),
		}
	}

	/// Runs it on block `id`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let settle = Settle::Until {
			done: crate::view::sqlite::settled,
			then: crate::view::sqlite::world::SETTLE_MS,
		};
		if app.stage.sqlite(id).is_none_or(|v| !v.is_open()) {
			return Err(CommandError::Failed(String::from("the database isn't open")));
		}
		if app.stage.sqlite(id).is_some_and(|v| !v.execute.loaded) {
			tabs::load(app, id);
		}
		match self {
			Self::New(title) => tabs::new_tab(app, id, title.clone(), String::new(), None),
			Self::Text(text) => {
				let key = current_key(app, id)?;
				tabs::set_text(app, id, key, text);
			},
			Self::Type(text) => {
				for chunk in text.split_inclusive(['.', ' ', '\n']) {
					tabs::type_text(app, id, chunk);
				}
			},
			Self::Caret(at) => tabs::select_range(app, id, *at, *at),
			Self::Select(from, to) => tabs::select_range(app, id, *from, *to),
			Self::Run => run::execute(app, id, Scope::All),
			Self::Line => run::execute(app, id, Scope::Line),
			Self::Stop => run::stop(app, id),
			Self::Tab(i) => {
				let key = app
					.stage
					.sqlite(id)
					.and_then(|v| v.execute.tabs.get(*i).map(|t| t.key))
					.ok_or_else(|| CommandError::Failed(format!("no SQL tab {i}")))?;
				tabs::select_key(app, id, key);
			},
			Self::Close => tabs::ask_close(app, id, None),
			Self::Rename(title) => {
				let key = current_key(app, id)?;
				tabs::rename(app, id, key, title);
			},
			Self::Duplicate => tabs::duplicate(app, id, None),
			Self::Move(from, to) => tabs::move_tab(app, id, *from, *to),
			Self::Complete => tabs::complete(app, id, true),
			Self::Accept => complete::accept(app, id, None),
			Self::Pick(i) => complete::select(app, id, *i, true),
			Self::Open(path) => tabs::open_files(app, id, std::slice::from_ref(path)),
			Self::Save(path) => {
				let key = current_key(app, id)?;
				tabs::save_to(app, id, key, path.clone());
			},
			Self::View(name) => results::save_view_named(app, id, name),
			Self::Cell(row, col) => results::select_cell(app, id, *row, *col),
			Self::Copy(mode) => {
				if !results::copy(app, id, *mode) {
					return Err(CommandError::Failed(String::from("no results are selected")));
				}
			},
			Self::Tiling(on) => {
				app.session.settings.sqlite.horizontal_tiling = *on;
				app.session.save_settings();
			},
			Self::Zoom(by) => super::zoom(app, id, *by),
			Self::Focus(editor) => {
				if *editor {
					super::focus_editor(app, id);
				} else {
					results::focus(app, id);
				}
			},
			Self::Chord(chord) => super::chord(app, id, *chord),
			Self::LogSource(source) => log::set_source(app, id, *source),
			Self::LogFind(query) => {
				if !log::search(app, id, query) {
					return Err(CommandError::Failed(String::from("the SQL Log isn't open")));
				}
			},
		}
		app.render();
		Ok(settle)
	}
}

/// The current tab's key.
#[cfg(not(target_arch = "wasm32"))]
fn current_key(app: &Tern, id: u64) -> Result<u32, CommandError> {
	app.stage
		.sqlite(id)
		.and_then(|v| v.execute.tab().map(|t| t.key))
		.ok_or_else(|| CommandError::Failed(String::from("no SQL tab")))
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::New(None) => write!(f, "new"),
			Self::New(Some(title)) => write!(f, "new {title}"),
			Self::Text(text) => write!(f, "text {}", escape(text)),
			Self::Type(text) => write!(f, "type {}", escape(text)),
			Self::Caret(at) => write!(f, "caret {at}"),
			Self::Select(a, b) => write!(f, "select {a} {b}"),
			Self::Run => write!(f, "run"),
			Self::Line => write!(f, "line"),
			Self::Stop => write!(f, "stop"),
			Self::Tab(i) => write!(f, "tab {i}"),
			Self::Close => write!(f, "close"),
			Self::Rename(t) => write!(f, "rename {t}"),
			Self::Duplicate => write!(f, "duplicate"),
			Self::Move(a, b) => write!(f, "move {a} {b}"),
			Self::Complete => write!(f, "complete"),
			Self::Accept => write!(f, "accept"),
			Self::Pick(i) => write!(f, "pick {i}"),
			Self::Open(p) => write!(f, "open {}", p.display()),
			Self::Save(p) => write!(f, "save {}", p.display()),
			Self::View(n) => write!(f, "view {n}"),
			Self::Cell(r, c) => write!(f, "cell {r} {c}"),
			Self::Copy(results::CopyMode::Plain) => write!(f, "copy plain"),
			Self::Copy(results::CopyMode::Headers) => write!(f, "copy headers"),
			Self::Copy(results::CopyMode::Sql) => write!(f, "copy sql"),
			Self::Tiling(on) => write!(f, "tiling {}", if *on { "on" } else { "off" }),
			Self::Zoom(1) => write!(f, "zoom in"),
			Self::Zoom(-1) => write!(f, "zoom out"),
			Self::Zoom(_) => write!(f, "zoom reset"),
			Self::Focus(true) => write!(f, "focus editor"),
			Self::Focus(false) => write!(f, "focus results"),
			Self::Chord(c) => write!(f, "chord {}", c.id()),
			Self::LogSource(Source::User) => write!(f, "log-source user"),
			Self::LogSource(Source::App) => write!(f, "log-source app"),
			Self::LogSource(Source::Error) => write!(f, "log-source error"),
			Self::LogFind(query) => write!(f, "log-find {query}"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn commands_round_trip() {
		for line in [
			"new",
			"new Report",
			"text SELECT 1;\\nSELECT 2;",
			"type SELECT al",
			"caret 4",
			"select 0 9",
			"run",
			"line",
			"stop",
			"tab 1",
			"close",
			"rename My query",
			"duplicate",
			"move 0 2",
			"complete",
			"accept",
			"pick 2",
			"open /tmp/a.sql",
			"save /tmp/b.sql",
			"view top_albums",
			"cell 0 1",
			"copy headers",
			"tiling on",
			"zoom in",
			"focus results",
			"chord execute_line",
			"log-source error",
			"log-find SELECT",
		] {
			let words: Vec<&str> = line.split(' ').collect();
			let script = Script::parse(&words).unwrap_or_else(|e| panic!("{line}: {e}"));
			assert_eq!(script.to_string(), line);
		}
		assert!(Script::parse(&["bogus"]).is_err());
	}
}
