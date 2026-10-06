//! `notebook …` world commands.
//!
//! They open notebooks (a fixture copied from
//! `goldens/fixtures/notebook/NAME.ipynb` into the temp folder, a new one, a
//! file), move the selection and the mode, type into the edited cell, run
//! cells with the real kernel, change cells (insert, type, delete, undo,
//! redo, move, merge, split, collapse, clear), drive the kernel, save,
//! wait for the kernel to go idle and show sheets, find and replace (`find`,
//! `find-next`, `find-previous`, `replace`, `find-close`, `find-option`) and
//! complete, accept, inspect or open help. Every command acts on
//! the focused notebook block; `state.notebook_blocks` describes them.

use std::{
	fmt,
	path::{Path, PathBuf},
};

use stencil_notebook::CellKind;
use stencil_window::{CommandError, Settle};

use super::{Focus, kernel, ops};
use crate::{
	session::{file::Where, notebook::Sheet},
	view::{Tern, keymap::NotebookChord},
};

/// App time (ms) a command waits for the views to draw.
pub const SETTLE_MS: f64 = 300.0;

/// Where the committed notebook fixtures live, under the crate.
const FIXTURES: &str = "goldens/fixtures/notebook";

/// What `run` runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
	/// The selected cells.
	Selected,
	/// Every cell.
	All,
	/// Cell `n` (0-based).
	Cell(usize),
}

/// A `notebook` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `notebook fixture NAME`: a fresh copy of
	/// `goldens/fixtures/notebook/NAME.ipynb` (as
	/// `tern-fixtures/notebook/NAME.ipynb` in the temp folder), open beside
	/// the focused pane.
	Fixture(String),
	/// `notebook new`: New notebook in a fresh temp folder.
	New,
	/// `notebook open PATH`.
	Open(String),
	/// `notebook select N`: cell `N` (0-based) alone, command mode.
	Select(usize),
	/// `notebook edit`: edit mode on the active cell.
	Edit,
	/// `notebook command`: command mode.
	Command,
	/// `notebook type TEXT`: types into the edited cell (`\n` is a newline).
	Type(String),
	/// `notebook run [all|N]`: the selected cells, all, or cell N.
	Run(Runs),
	/// `notebook insert above|below [code|markdown|raw]`.
	Insert(ops::Place, CellKind),
	/// `notebook kind code|markdown|raw`.
	Kind(CellKind),
	/// `notebook delete`.
	Delete,
	/// `notebook undo`.
	Undo,
	/// `notebook redo`.
	Redo,
	/// `notebook move up|down`.
	Move(bool),
	/// `notebook merge`.
	Merge,
	/// `notebook split`: at the edited cell's caret.
	Split,
	/// `notebook collapse input|output`.
	Collapse(bool),
	/// `notebook clear [all]`.
	Clear(bool),
	/// `notebook interrupt`.
	Interrupt,
	/// `notebook restart`: without asking.
	Restart,
	/// `notebook save`.
	Save,
	/// `notebook wait`: until every notebook is loaded and its kernel idle.
	Wait,
	/// `notebook sheet NAME|none`.
	Sheet(Option<Sheet>),
	/// `notebook find TEXT [replace TEXT]`: the notebook's find bar
	/// searching for TEXT (with its replace row holding the replacement).
	Find(String, Option<String>),
	/// `notebook find-next` / `notebook find-previous`: the next or previous
	/// match.
	FindStep(bool),
	/// `notebook replace [all]`: replaces the current match, or every one.
	Replace(bool),
	/// `notebook find-close`.
	FindClose,
	/// `notebook find-option case|word|regex|outputs`: flips a find toggle.
	FindOption(usize),
	/// `notebook complete`: ⇥ in the edited cell (asks the kernel, waits
	/// for its answer).
	Complete,
	/// `notebook accept`: ⏎ in the open completion list.
	Accept,
	/// `notebook inspect`: ⇧⇥ in the edited cell (again: expanded).
	Inspect,
	/// `notebook help NAME`: the Help sheet on `NAME` (the Variables
	/// sheet's Inspect).
	Help(String),
}

/// The find toggles' words, in the bar's order.
const FIND_OPTIONS: [&str; 4] = ["case", "word", "regex", "outputs"];

/// The cell kind a word names.
fn kind(word: &str) -> Option<CellKind> {
	match word {
		"code" => Some(CellKind::Code),
		"markdown" => Some(CellKind::Markdown),
		"raw" => Some(CellKind::Raw),
		_ => None,
	}
}

/// The word naming a cell kind.
const fn kind_word(kind: CellKind) -> &'static str {
	match kind {
		CellKind::Code => "code",
		CellKind::Markdown => "markdown",
		CellKind::Raw => "raw",
	}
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

impl Script {
	/// Parses the words after `notebook`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let arg = words.get(1).copied();
		match words.first().copied() {
			Some("fixture") if words.len() > 1 => Ok(Self::Fixture(rest(words))),
			Some("new") => Ok(Self::New),
			Some("open") if words.len() > 1 => Ok(Self::Open(rest(words))),
			Some("select") => arg
				.and_then(|n| n.parse().ok())
				.map(Self::Select)
				.ok_or_else(|| String::from("notebook select takes a cell number (0-based)")),
			Some("edit") => Ok(Self::Edit),
			Some("command") => Ok(Self::Command),
			Some("type") if words.len() > 1 => Ok(Self::Type(rest(words).replace("\\n", "\n"))),
			Some("run") => match arg {
				None => Ok(Self::Run(Runs::Selected)),
				Some("all") => Ok(Self::Run(Runs::All)),
				Some(n) => n
					.parse()
					.map(|n| Self::Run(Runs::Cell(n)))
					.map_err(|_| String::from("notebook run takes all or a cell number")),
			},
			Some("insert") => {
				let place = match arg {
					Some("above") => ops::Place::Above,
					Some("below") => ops::Place::Below,
					_ => return Err(String::from("notebook insert takes above or below [kind]")),
				};
				let kind = match words.get(2) {
					Some(w) => kind(w).ok_or_else(|| String::from("cell kinds: code, markdown, raw"))?,
					None => CellKind::Code,
				};
				Ok(Self::Insert(place, kind))
			},
			Some("kind") => arg
				.and_then(kind)
				.map(Self::Kind)
				.ok_or_else(|| String::from("notebook kind takes code, markdown or raw")),
			Some("delete") => Ok(Self::Delete),
			Some("undo") => Ok(Self::Undo),
			Some("redo") => Ok(Self::Redo),
			Some("move") => match arg {
				Some("up") => Ok(Self::Move(true)),
				Some("down") => Ok(Self::Move(false)),
				_ => Err(String::from("notebook move takes up or down")),
			},
			Some("merge") => Ok(Self::Merge),
			Some("split") => Ok(Self::Split),
			Some("collapse") => match arg {
				Some("input") => Ok(Self::Collapse(true)),
				Some("output") => Ok(Self::Collapse(false)),
				_ => Err(String::from("notebook collapse takes input or output")),
			},
			Some("clear") => Ok(Self::Clear(arg == Some("all"))),
			Some("interrupt") => Ok(Self::Interrupt),
			Some("restart") => Ok(Self::Restart),
			Some("save") => Ok(Self::Save),
			Some("wait") => Ok(Self::Wait),
			Some("find") if words.len() > 1 => {
				let at = words.iter().position(|w| *w == "replace");
				let text = |w: &[&str]| w.join(" ").trim_matches('"').replace("\\n", "\n");
				Ok(match at {
					Some(i) if i > 1 => Self::Find(text(&words[1..i]), Some(text(&words[i + 1..]))),
					_ => Self::Find(text(&words[1..]), None),
				})
			},
			Some("find-next") => Ok(Self::FindStep(false)),
			Some("find-previous") => Ok(Self::FindStep(true)),
			Some("replace") => Ok(Self::Replace(arg == Some("all"))),
			Some("find-close") => Ok(Self::FindClose),
			Some("find-option") => arg
				.and_then(|w| FIND_OPTIONS.iter().position(|o| *o == w))
				.map(Self::FindOption)
				.ok_or_else(|| String::from("notebook find-option takes case, word, regex or outputs")),
			Some("complete") => Ok(Self::Complete),
			Some("accept") => Ok(Self::Accept),
			Some("inspect") => Ok(Self::Inspect),
			Some("help") if words.len() > 1 => Ok(Self::Help(rest(words))),
			Some("sheet") => match arg {
				Some("none") => Ok(Self::Sheet(None)),
				Some(code) => Sheet::from_code(code)
					.map(|s| Self::Sheet(Some(s)))
					.ok_or_else(|| {
						String::from("notebook sheet takes contents, properties, variables, help or none")
					}),
				None => Err(String::from(
					"notebook sheet takes contents, properties, variables, help or none",
				)),
			},
			_ => Err(String::from(
				"notebook takes fixture, new, open, select, edit, command, type, run, insert, kind, \
				 delete, undo, redo, move, merge, split, collapse, clear, interrupt, restart, save, \
				 wait, sheet, find, find-next, find-previous, find-close, find-option, replace, \
				 complete, accept, inspect, help",
			)),
		}
	}

	/// Runs it on the focused notebook block (the opening commands open
	/// one).
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let _span = tracing::debug_span!("notebook_world").entered();
		let settle = Settle::Until { done: super::settled, then: SETTLE_MS };
		match self {
			Self::Fixture(name) => {
				let path = fixture(name).map_err(CommandError::Failed)?;
				super::open_path(app, &path, Where::Beside);
				return Ok(settle);
			},
			Self::New => {
				let dir = std::env::temp_dir()
					.join("tern-fixtures")
					.join("notebook")
					.join(format!("new-{}", std::process::id()));
				let _ = std::fs::remove_dir_all(&dir);
				std::fs::create_dir_all(&dir).map_err(|e| CommandError::Failed(e.to_string()))?;
				super::io::create_in(app, &dir);
				return Ok(settle);
			},
			Self::Open(path) => {
				super::open_path(app, Path::new(path), Where::Default);
				return Ok(settle);
			},
			Self::Wait => return Ok(settle),
			_ => {},
		}
		let id = super::focused(app)
			.ok_or_else(|| CommandError::Failed(String::from("no notebook block has focus")))?;
		let chord = |app: &mut Tern, chord: NotebookChord| super::chord_in(app, id, chord);
		match self {
			Self::Fixture(_) | Self::New | Self::Open(_) | Self::Wait => {},
			Self::Select(n) => {
				let view = app.stage.notebook_mut(id).ok_or_else(not_loaded)?;
				let model = view.model.as_mut().ok_or_else(not_loaded)?;
				if *n >= model.cells.len() {
					return Err(CommandError::Failed(format!(
						"the notebook has {} cells",
						model.cells.len()
					)));
				}
				model.select(*n);
				view.refocus = Some(Focus::List);
				view.reveal = true;
				app.render();
			},
			Self::Edit => chord(app, NotebookChord::Edit),
			Self::Command => chord(app, NotebookChord::Command),
			Self::Type(text) => type_text(app, id, text)?,
			Self::Run(Runs::Selected) => chord(app, NotebookChord::Run),
			Self::Run(Runs::All) => chord(app, NotebookChord::RunAll),
			Self::Run(Runs::Cell(n)) => {
				let key = app
					.stage
					.notebook(id)
					.and_then(|v| v.model.as_ref())
					.and_then(|m| m.cells.get(*n))
					.map(|c| c.key)
					.ok_or_else(|| CommandError::Failed(format!("no cell {n}")))?;
				kernel::run(app, id, &[key]);
				app.render();
			},
			Self::Insert(place, kind) => {
				ops::insert(app, id, *place, *kind, false);
				app.render();
			},
			Self::Kind(kind) => ops::set_kind(app, id, *kind),
			Self::Delete => chord(app, NotebookChord::Delete),
			Self::Undo => chord(app, NotebookChord::Undo),
			Self::Redo => chord(app, NotebookChord::Redo),
			Self::Move(up) => chord(
				app,
				if *up {
					NotebookChord::MoveUp
				} else {
					NotebookChord::MoveDown
				},
			),
			Self::Merge => chord(app, NotebookChord::Merge),
			Self::Split => chord(app, NotebookChord::Split),
			Self::Collapse(true) => chord(app, NotebookChord::CollapseInput),
			Self::Collapse(false) => chord(app, NotebookChord::CollapseOutput),
			Self::Clear(all) => chord(
				app,
				if *all {
					NotebookChord::ClearAll
				} else {
					NotebookChord::ClearOutput
				},
			),
			Self::Interrupt => chord(app, NotebookChord::Interrupt),
			Self::Restart => kernel::restart(app, id, kernel::After::Nothing),
			Self::Save => chord(app, NotebookChord::Save),
			Self::Sheet(sheet) => super::set_sheet(app, id, *sheet),
			Self::Find(text, with) => super::find::script(app, id, text, with.as_deref()),
			Self::FindStep(back) => super::find::step(app, id, *back),
			Self::Replace(all) => super::find::replace(app, id, *all),
			Self::FindClose => super::find::close(app, id),
			Self::FindOption(i) => super::find::toggle(app, id, *i),
			Self::Complete => {
				if !super::complete::wants_tab(app) {
					return Err(CommandError::Failed(String::from(
						"⇥ indents here: edit a code cell with text before the caret",
					)));
				}
				chord(app, NotebookChord::Complete);
				return Ok(Settle::Until { done: super::assisted, then: SETTLE_MS });
			},
			Self::Accept => {
				if app.stage.notebook(id).is_none_or(|v| !v.complete.is_open()) {
					return Err(CommandError::Failed(String::from("no completion list is open")));
				}
				super::complete::tab(app, id);
				app.render();
			},
			Self::Inspect => {
				if !super::inspect::applies(app) {
					return Err(CommandError::Failed(String::from(
						"edit a code cell first (notebook edit)",
					)));
				}
				chord(app, NotebookChord::Inspect);
				return Ok(Settle::Until { done: super::assisted, then: SETTLE_MS });
			},
			Self::Help(name) => {
				super::help::inspect(app, id, name);
				app.render();
				return Ok(Settle::Until { done: super::assisted, then: SETTLE_MS });
			},
		}
		Ok(Settle::After(SETTLE_MS))
	}
}

/// The error of a command on a notebook still loading (or failed).
fn not_loaded() -> CommandError {
	CommandError::Failed(String::from("the notebook isn't loaded"))
}

/// Types `text` at the edited cell's carets of block `id`.
fn type_text(app: &mut Tern, id: u64, text: &str) -> Result<(), CommandError> {
	let key = app
		.stage
		.notebook(id)
		.and_then(|v| v.editing(&app.ui))
		.ok_or_else(|| {
			CommandError::Failed(String::from("no cell is being edited (notebook edit)"))
		})?;
	let code = super::code_id(id, key);
	let tx = {
		let stencil_editor::CodeMut { ui, view, mut doc } =
			super::code(app, code).ok_or_else(not_loaded)?;
		view.insert_text(ui, &mut doc, text)
	};
	if let Some(tx) = tx {
		<Tern as stencil_editor::EditorHost>::edited(app, code, &tx);
	}
	app.render();
	Ok(())
}

/// Copies fixture `name` (`goldens/fixtures/notebook/NAME.ipynb`) to a
/// fresh `NAME.ipynb` under the temp folder (its checkpoints gone).
fn fixture(name: &str) -> Result<PathBuf, String> {
	let source = stencil_window::fixture_root!()
		.map_err(|e| e.to_string())?
		.join(FIXTURES)
		.join(format!("{name}.ipynb"));
	let dir = std::env::temp_dir().join("tern-fixtures").join("notebook");
	std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
	let path = dir.join(format!("{name}.ipynb"));
	let _ = std::fs::remove_dir_all(dir.join(".ipynb_checkpoints"));
	std::fs::copy(&source, &path).map_err(|e| format!("{}: {e}", source.display()))?;
	Ok(path)
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Fixture(name) => write!(f, "notebook fixture {name}"),
			Self::New => write!(f, "notebook new"),
			Self::Open(path) => write!(f, "notebook open {path:?}"),
			Self::Select(n) => write!(f, "notebook select {n}"),
			Self::Edit => write!(f, "notebook edit"),
			Self::Command => write!(f, "notebook command"),
			Self::Type(text) => write!(f, "notebook type {}", text.replace('\n', "\\n")),
			Self::Run(Runs::Selected) => write!(f, "notebook run"),
			Self::Run(Runs::All) => write!(f, "notebook run all"),
			Self::Run(Runs::Cell(n)) => write!(f, "notebook run {n}"),
			Self::Insert(place, kind) => write!(
				f,
				"notebook insert {} {}",
				if *place == ops::Place::Above {
					"above"
				} else {
					"below"
				},
				kind_word(*kind)
			),
			Self::Kind(kind) => write!(f, "notebook kind {}", kind_word(*kind)),
			Self::Delete => write!(f, "notebook delete"),
			Self::Undo => write!(f, "notebook undo"),
			Self::Redo => write!(f, "notebook redo"),
			Self::Move(up) => write!(f, "notebook move {}", if *up { "up" } else { "down" }),
			Self::Merge => write!(f, "notebook merge"),
			Self::Split => write!(f, "notebook split"),
			Self::Collapse(input) => {
				write!(f, "notebook collapse {}", if *input { "input" } else { "output" })
			},
			Self::Clear(true) => write!(f, "notebook clear all"),
			Self::Clear(false) => write!(f, "notebook clear"),
			Self::Interrupt => write!(f, "notebook interrupt"),
			Self::Restart => write!(f, "notebook restart"),
			Self::Save => write!(f, "notebook save"),
			Self::Wait => write!(f, "notebook wait"),
			Self::Sheet(Some(sheet)) => write!(f, "notebook sheet {}", sheet.code()),
			Self::Sheet(None) => write!(f, "notebook sheet none"),
			Self::Find(text, None) => write!(f, "notebook find {}", text.replace('\n', "\\n")),
			Self::Find(text, Some(with)) => {
				write!(
					f,
					"notebook find {} replace {}",
					text.replace('\n', "\\n"),
					with.replace('\n', "\\n")
				)
			},
			Self::FindStep(false) => write!(f, "notebook find-next"),
			Self::FindStep(true) => write!(f, "notebook find-previous"),
			Self::Replace(true) => write!(f, "notebook replace all"),
			Self::Replace(false) => write!(f, "notebook replace"),
			Self::FindClose => write!(f, "notebook find-close"),
			Self::FindOption(i) => write!(f, "notebook find-option {}", FIND_OPTIONS[*i]),
			Self::Complete => write!(f, "notebook complete"),
			Self::Accept => write!(f, "notebook accept"),
			Self::Inspect => write!(f, "notebook inspect"),
			Self::Help(name) => write!(f, "notebook help {name}"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn notebook_world_commands_print_back_as_they_parse() {
		for text in [
			"notebook fixture tour",
			"notebook new",
			"notebook open \"/tmp/a b.ipynb\"",
			"notebook select 3",
			"notebook edit",
			"notebook command",
			"notebook type x = 1\\nprint(x)",
			"notebook run",
			"notebook run all",
			"notebook run 2",
			"notebook insert below markdown",
			"notebook kind raw",
			"notebook move up",
			"notebook collapse output",
			"notebook clear all",
			"notebook sheet contents",
			"notebook sheet none",
			"notebook wait",
			"notebook find df",
			"notebook find total population replace count",
			"notebook find-next",
			"notebook find-previous",
			"notebook replace all",
			"notebook find-close",
			"notebook find-option regex",
			"notebook complete",
			"notebook accept",
			"notebook inspect",
			"notebook help os.path.join",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
	}
}
