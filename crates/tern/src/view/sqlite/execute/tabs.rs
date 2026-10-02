//! The Execute area's SQL tabs (DB4S `tabSqlAreas`): each a code view on
//! its own document, titled `SQL n` or after the file it edits, kept in
//! the block's project (`sql_tabs`, written a moment after typing stops).
//!
//! New (⌃T), open files (⌃⇧T: the current tab is reused when it is empty
//! and shows no results), save and save as (a tab takes its file's name),
//! close (⌃W; asks to save changes, to stop statements still running; the
//! last one closing opens a fresh `SQL 1`), rename (double-click),
//! duplicate (`<base> (k)`, the lowest free k), reorder (drag a chip),
//! cycle (⌃⇥). A file-linked tab watches its file: a change on disk
//! reloads it silently when the tab follows the file and holds no edits,
//! else asks (Yes / Yes to All / No / No to All, as DB4S).

use std::{
	path::{Path, PathBuf},
	time::SystemTime,
};

use stencil_editor::{CodeView, Document, FileMeta, Kind, Layout};
use stencil_kit::ToastLevel;
use stencil_sqlite::project::{SqlSource, SqlTab};
use stencil_textbuf::{ChangeSet, EditKind, Rope, Selections, Transaction, encoding};
use stencil_ui::{Event, NodeId, PointerButton, Ui, ui};
use stencil_window::{FileFilter, MessageBox, MessageKind, OpenDialog, Pick, SaveDialog};

use super::{Applied, Asked, complete, results};
use crate::{
	session::{Pane, sqlite::SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{Tern, sqlite::SqliteView},
};

/// How long after the last keystroke the tabs go into the project (ms).
const PERSIST_MS: f64 = 600.0;
/// How often linked files are checked for changes on disk (ms).
const WATCH_MS: f64 = 1000.0;

/// One SQL tab.
pub struct Tab {
	/// Its key (the code view's slot in [`crate::view::sqlite::code_id`]).
	pub key:      u32,
	/// Its title, without the modified marker.
	pub title:    String,
	/// The file it edits.
	pub file:     Option<PathBuf>,
	/// The SQL.
	pub doc:      Document,
	/// Its editor.
	pub code:     CodeView,
	/// `.sq-x-ed`, the editor's box.
	host:         NodeId,
	/// Edited since it was opened, saved or loaded.
	pub modified: bool,
	/// What its last run returned.
	pub results:  results::Results,
	/// The message pane's text after its last run.
	pub message:  results::Message,
	/// The linked file's modification time last seen.
	mtime:        Option<SystemTime>,
	/// Reload changes on disk without asking (Yes to All).
	follow:       bool,
	/// Changes on disk are ignored until the next save (No to All).
	unwatched:    bool,
	/// A reload question is open.
	asking:       bool,
}

/// What a tab's chip shows (to skip unchanged strips).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
	/// The tab.
	key:      u32,
	/// Title.
	title:    String,
	/// Its file's path.
	file:     Option<PathBuf>,
	/// Modified.
	modified: bool,
	/// Statements run in it.
	running:  bool,
	/// Shown.
	current:  bool,
	/// Being renamed.
	renaming: bool,
	/// Close buttons show.
	close:    bool,
}

/// A new SQL document holding `text`.
fn document(app: &Tern, text: &str) -> Document {
	let mut meta = FileMeta::new(
		"query.sql",
		Kind::Code,
		u64::try_from(text.len()).unwrap_or(u64::MAX),
		encoding::Meta::default(),
		false,
	);
	meta.language = Some(String::from("SQL"));
	let s = &app.session.settings.sqlite;
	meta.indent = if s.indent_tabs {
		stencil_textbuf::encoding::Indent::Tabs
	} else {
		stencil_textbuf::encoding::Indent::Spaces(s.tab_size)
	};
	meta.tab_width = s.tab_size;
	let waker = <Tern as stencil_editor::EditorHost>::waker(app);
	Document::new(Rope::from(text), meta, &waker)
}

/// Mounts a tab for `text` into block `id`'s editors; `None` when the
/// block is gone.
fn make(
	app: &mut Tern,
	id: u64,
	title: String,
	text: &str,
	file: Option<PathBuf>,
	cursor: usize,
) -> Option<u32> {
	let doc = document(app, text);
	let mtime = file.as_deref().and_then(modified_time);
	let Tern { ui, stage, .. } = app;
	let x = &mut stage.sqlite_mut(id)?.execute;
	let key = x.next_key;
	x.next_key += 1;
	let host = ui!(ui, x.eds => <div class="sq-x-ed"/>).root;
	let mut code = CodeView::mount(ui, host, super::super::code_id(id, key), 0, Layout::Block);
	ui.set_attr(code.root(), "aria-label", format!("SQL editor {title}"));
	code.set_caret(ui, &doc, cursor.min(doc.text.len()));
	let mut tab = Tab {
		key,
		title,
		file,
		doc,
		code,
		host,
		modified: false,
		results: results::Results::default(),
		message: results::Message::default(),
		mtime,
		follow: false,
		unwatched: false,
		asking: false,
	};
	if let Some(applied) = &x.applied {
		apply_to(ui, &mut tab, applied);
	}
	x.tabs.push(tab);
	x.strip_shown = None;
	Some(key)
}

/// Applies the editor settings to `tab`.
pub fn apply_to(ui: &mut Ui<Tern>, tab: &mut Tab, applied: &Applied) {
	tab.code.set_font(ui, applied.size);
	tab.code
		.set_tab_width(ui, &tab.doc, u32::from(applied.tab.max(1)));
	tab.doc.meta.tab_width = applied.tab;
	tab.doc.meta.indent = if applied.tabs {
		stencil_textbuf::encoding::Indent::Tabs
	} else {
		stencil_textbuf::encoding::Indent::Spaces(applied.tab)
	};
	tab.code.set_wrap(ui, &tab.doc, applied.wrap);
}

/// The file's modification time.
fn modified_time(path: &Path) -> Option<SystemTime> {
	std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// A file's text (UTF-8, invalid bytes replaced).
fn read_file(path: &Path) -> Result<String, String> {
	std::fs::read(path)
		.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
		.map_err(|e| e.to_string())
}

/// A file's name for a tab title.
fn file_title(path: &Path) -> String {
	path
		.file_name()
		.map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// Reads block `id`'s tabs from its project (a first `SQL 1` when it has
/// none) and starts watching their files.
pub fn load(app: &mut Tern, id: u64) {
	let (tabs, current) = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.map(|b| (b.project.sql_tabs.clone(), b.project.current_sql_tab))
		.unwrap_or_default();
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.execute.loaded = true;
	}
	let _span = tracing::debug_span!("sql_tabs_load", block = id, tabs = tabs.len()).entered();
	let mut failures = Vec::new();
	for tab in &tabs {
		let (text, file) = match &tab.source {
			SqlSource::Text(text) => (text.clone(), None),
			SqlSource::File(path) => match read_file(path) {
				Ok(text) => (text, Some(path.clone())),
				Err(e) => {
					tracing::warn!(path = %path.display(), error = %e, "cannot read a project's SQL file");
					failures.push(format!("Couldn't read file \"{}\": {e}.", path.display()));
					(String::new(), Some(path.clone()))
				},
			},
		};
		let title = if tab.title.is_empty() {
			file.as_deref().map(file_title).unwrap_or_default()
		} else {
			tab.title.clone()
		};
		make(app, id, title, &text, file, tab.cursor);
	}
	let empty = app
		.stage
		.sqlite(id)
		.is_none_or(|v| v.execute.tabs.is_empty());
	if empty {
		let title = next_title(app, id);
		make(app, id, title, "", None, 0);
	}
	if let Some(view) = app.stage.sqlite_mut(id) {
		let x = &mut view.execute;
		x.counter = x.counter.max(u32::try_from(x.tabs.len()).unwrap_or(0) + 1);
		x.current = current.min(x.tabs.len().saturating_sub(1));
	}
	show_current(app, id, false);
	if let Some(first) = failures.first() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"Couldn't open an SQL tab's file",
			first,
		);
	}
	arm_watch(app, id);
}

/// Checks linked files every [`WATCH_MS`] while block `id`'s view lives.
fn arm_watch(app: &mut Tern, id: u64) {
	app.ui.after(WATCH_MS, move |app: &mut Tern| {
		if app.stage.sqlite(id).is_none() {
			return;
		}
		if watch(app, id) {
			app.render();
		}
		arm_watch(app, id);
	});
}

/// `SQL n` for the next new tab of block `id`.
fn next_title(app: &mut Tern, id: u64) -> String {
	let Some(x) = app.stage.sqlite_mut(id).map(|v| &mut v.execute) else {
		return String::from("SQL 1");
	};
	let n = x.counter;
	x.counter += 1;
	format!("SQL {n}")
}

/// A new tab in block `id` titled `title` (`SQL n` when `None`) holding
/// `text`, linked to `file`; it shows and its editor takes focus.
pub fn new_tab(
	app: &mut Tern,
	id: u64,
	title: Option<String>,
	text: String,
	file: Option<PathBuf>,
) {
	if app.stage.sqlite(id).is_none_or(|v| !v.execute.loaded) {
		return;
	}
	let title = title.unwrap_or_else(|| next_title(app, id));
	let Some(key) = make(app, id, title, &text, file, 0) else {
		return;
	};
	select_key(app, id, key);
	persist(app, id);
}

/// Opens a new SQL tab titled `title` holding `sql` in block `id`, shows
/// the Execute area and, with `run`, executes it (Structure's checks,
/// Edit View / Trigger, Optimize, …).
pub fn open_sql(app: &mut Tern, id: u64, title: &str, sql: String, run: bool) {
	if app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.area != crate::session::sqlite::Area::Execute)
	{
		super::super::show_area(app, id, crate::session::sqlite::Area::Execute);
	}
	if app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.is_open() && !v.execute.loaded)
	{
		load(app, id);
	}
	new_tab(app, id, Some(title.to_owned()), sql, None);
	if run {
		super::run::execute(app, id, stencil_sqlite::run::Scope::All);
	}
	app.render();
}

/// Inserts `text` at the caret of block `id`'s current SQL tab (what the
/// Structure area drops or sends), as one undo step.
pub fn insert_text(app: &mut Tern, id: u64, text: &str) {
	let Some(key) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.tab())
		.map(|t| t.key)
	else {
		return;
	};
	let tx = {
		let Tern { ui, stage, .. } = app;
		let Some(tab) = stage.sqlite_mut(id).and_then(|v| v.execute.tab_mut()) else {
			return;
		};
		tab.code.focus(ui);
		tab.code.insert_text(ui, &mut tab.doc, text)
	};
	match tx {
		Some(tx) => edited(app, id, key, &tx),
		None => super::refused(app, id, key),
	}
}

/// Shows tab `key` of block `id`.
pub fn select_key(app: &mut Tern, id: u64, key: u32) {
	let Some(i) = app.stage.sqlite(id).and_then(|v| v.execute.index(key)) else {
		return;
	};
	complete::close(app, id);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.execute.current = i;
		view.execute.strip_shown = None;
	}
	show_current(app, id, true);
	persist(app, id);
	app.render();
}

/// Shows the current tab's editor and results (`focus`: the editor takes
/// keyboard focus).
fn show_current(app: &mut Tern, id: u64, focus: bool) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let x = &mut view.execute;
	for (i, tab) in x.tabs.iter_mut().enumerate() {
		ui.toggle_class(tab.host, "on", i == x.current);
	}
	x.res.shown = None;
	if let Some(tab) = x.tabs.get_mut(x.current) {
		tab.code.show(ui, &tab.doc);
		if focus {
			tab.code.focus(ui);
		}
	}
}

/// The next (`by` 1) or previous (`-1`) tab, wrapping.
pub fn cycle(app: &mut Tern, id: u64, by: isize) {
	let Some((current, len)) = app
		.stage
		.sqlite(id)
		.map(|v| (v.execute.current, v.execute.tabs.len()))
	else {
		return;
	};
	if len < 2 {
		return;
	}
	let len_i = isize::try_from(len).unwrap_or(isize::MAX);
	let to =
		usize::try_from((isize::try_from(current).unwrap_or(0) + by).rem_euclid(len_i)).unwrap_or(0);
	if let Some(key) = app.stage.sqlite(id).map(|v| v.execute.tabs[to].key) {
		select_key(app, id, key);
	}
}

/// Moves tab `from` (index) to index `to` of block `id`.
pub fn move_tab(app: &mut Tern, id: u64, from: usize, to: usize) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let x = &mut view.execute;
	if from >= x.tabs.len() || from == to {
		return;
	}
	let to = to.min(x.tabs.len() - 1);
	let current = x.tabs[x.current].key;
	let tab = x.tabs.remove(from);
	x.tabs.insert(to, tab);
	x.current = x.index(current).unwrap_or(0);
	x.strip_shown = None;
	persist(app, id);
	app.render();
}

/// The key of tab `key`, or the current tab's.
fn key_or_current(app: &Tern, id: u64, key: Option<u32>) -> Option<u32> {
	let x = &app.stage.sqlite(id)?.execute;
	key.or_else(|| x.tab().map(|t| t.key))
}

/// Duplicates tab `key` (the current one): its SQL in a new tab named
/// `<base> (k)`.
pub fn duplicate(app: &mut Tern, id: u64, key: Option<u32>) {
	let Some(key) = key_or_current(app, id, key) else {
		return;
	};
	let Some((title, text)) = app.stage.sqlite(id).and_then(|v| {
		let x = &v.execute;
		let tab = &x.tabs[x.index(key)?];
		let titles: Vec<&str> = x.tabs.iter().map(|t| t.title.as_str()).collect();
		Some((duplicate_title(&tab.title, &titles), tab.doc.text.to_string()))
	}) else {
		return;
	};
	new_tab(app, id, Some(title), text, None);
}

/// DB4S's title for a duplicate of `title` among `taken`: `&`, `*` and an
/// old ` (n)` stripped, then ` (k)` with the lowest k not taken.
pub fn duplicate_title(title: &str, taken: &[&str]) -> String {
	let mut base = title.replace(['&', '*'], "");
	if let Some(open) = base.rfind(" (")
		&& base.ends_with(')')
		&& base[open + 2..base.len() - 1]
			.chars()
			.all(|c| c.is_ascii_digit())
		&& open + 3 < base.len()
	{
		base.truncate(open);
	}
	let base = base.trim_end().to_owned();
	(1..u32::MAX)
		.map(|k| format!("{base} ({k})"))
		.find(|t| !taken.contains(&t.as_str()))
		.unwrap_or(base)
}

/// Starts renaming tab `key` (the current one) in its chip.
pub fn start_rename(app: &mut Tern, id: u64, key: Option<u32>) {
	let Some(key) = key_or_current(app, id, key) else {
		return;
	};
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.execute.renaming = Some(key);
		view.execute.strip_shown = None;
	}
	app.render();
}

/// Renames tab `key` to `title` (blank: kept); ends renaming.
pub fn rename(app: &mut Tern, id: u64, key: u32, title: &str) {
	let title = title.trim().trim_end_matches('*').trim();
	if let Some(view) = app.stage.sqlite_mut(id) {
		let x = &mut view.execute;
		x.renaming = None;
		x.strip_shown = None;
		if let Some(i) = x.index(key)
			&& !title.is_empty()
		{
			title.clone_into(&mut x.tabs[i].title);
			let label = format!("SQL editor {title}");
			let root = x.tabs[i].code.root();
			app.ui.set_attr(root, "aria-label", label);
		}
	}
	persist(app, id);
	focus_current(app, id);
	app.render();
}

/// Gives the current editor focus.
fn focus_current(app: &mut Tern, id: u64) {
	super::focus_editor(app, id);
}

/// Closes tab `key` (the current one), asking first when its statements
/// run or its changes aren't saved.
pub fn ask_close(app: &mut Tern, id: u64, key: Option<u32>) {
	let Some(key) = key_or_current(app, id, key) else {
		return;
	};
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let x = &view.execute;
	let Some(tab) = x.index(key).map(|i| &x.tabs[i]) else {
		return;
	};
	let title = tab.title.clone();
	if x.running.as_ref().is_some_and(|r| r.tab == key) {
		super::ask(
			app,
			id,
			MessageBox {
				kind:     MessageKind::Warning,
				title:    Some(String::from("Close SQL tab?")),
				message:  format!(
					"The statements in the tab '{title}' are still executing. Closing the tab will \
					 stop the execution. This might leave the database in an inconsistent state. Are \
					 you sure you want to close the tab?"
				),
				detail:   None,
				buttons:  vec![String::from("Close Tab"), String::from("Cancel")],
				default:  1,
				cancel:   Some(1),
				checkbox: None,
			},
			Asked::CloseRunning(key),
		);
		return;
	}
	let unsaved =
		tab.modified && (tab.file.is_some() || !tab.doc.text.to_string().trim().is_empty());
	if unsaved {
		let message = match &tab.file {
			Some(path) => {
				format!("Do you want to save the changes made to the SQL file {}?", file_title(path))
			},
			None => format!("Do you want to save the SQL of the tab '{title}' to a file?"),
		};
		super::ask(
			app,
			id,
			MessageBox {
				kind: MessageKind::Warning,
				title: Some(String::from("Unsaved SQL")),
				message,
				detail: Some(String::from("Closing the tab without saving loses its changes.")),
				buttons: vec![
					String::from(if tab.file.is_some() {
						"Save"
					} else {
						"Save As…"
					}),
					String::from("Discard"),
					String::from("Cancel"),
				],
				default: 0,
				cancel: Some(2),
				checkbox: None,
			},
			Asked::CloseUnsaved(key),
		);
		return;
	}
	close(app, id, key);
}

/// The unsaved-tab question's answer: 0 saves then closes, 1 closes.
pub fn answer_unsaved(app: &mut Tern, id: u64, key: u32, button: usize) {
	match button {
		0 => {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.execute.close_after_save = Some(key);
			}
			save(app, id, Some(key), false);
		},
		1 => close(app, id, key),
		_ => {},
	}
}

/// Closes tab `key` once the statements running in it stopped.
pub fn close_after_stop(app: &mut Tern, id: u64, key: u32) {
	if let Some(r) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.execute.running.as_mut())
	{
		r.close_tab = Some(key);
		return;
	}
	close(app, id, key);
}

/// Closes tab `key` of block `id` without asking; the last one leaves a
/// fresh `SQL 1`.
pub fn close(app: &mut Tern, id: u64, key: u32) {
	complete::close(app, id);
	let last = {
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.sqlite_mut(id) else {
			return;
		};
		let x = &mut view.execute;
		let Some(i) = x.index(key) else {
			return;
		};
		let tab = x.tabs.remove(i);
		ui.remove(tab.host);
		if x.current > i || x.current >= x.tabs.len() {
			x.current = x.current.saturating_sub(1);
		}
		x.strip_shown = None;
		x.res.shown = None;
		x.tabs.is_empty()
	};
	if last {
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.execute.counter = 1;
		}
		let title = next_title(app, id);
		make(app, id, title, "", None, 0);
	}
	show_current(app, id, true);
	persist(app, id);
	app.render();
}

/// Open SQL file…: asks for files (DB4S's "Select SQL file to open").
pub fn open_dialog(app: &mut Tern, id: u64) {
	let dialog = app.system.open_dialog(OpenDialog {
		title: Some(String::from("Select SQL file to open")),
		button: Some(String::from("Open")),
		directory: super::super::dialog_dir(app),
		pick: Pick::Files,
		multiple: true,
		filters: sql_filters(),
		..OpenDialog::default()
	});
	super::super::track(app, dialog, id, super::super::AreaAsk::Execute(Asked::Open));
}

/// The SQL file dialogs' filters (DB4S: SQL files, text files, all).
fn sql_filters() -> Vec<FileFilter> {
	vec![
		FileFilter {
			name:       String::from("SQL files (*.sql)"),
			extensions: vec![String::from("sql")],
		},
		FileFilter {
			name:       String::from("Text files (*.txt)"),
			extensions: vec![String::from("txt")],
		},
		FileFilter { name: String::from("All files (*)"), extensions: vec![String::from("*")] },
	]
}

/// Opens `files` into tabs: the first into the current tab when it is
/// empty and shows no results, the rest into new ones.
pub fn open_files(app: &mut Tern, id: u64, files: &[PathBuf]) {
	for path in files {
		super::super::note_dir(app, path);
		let text = match read_file(path) {
			Ok(text) => {
				tracing::info!(block = id, path = %path.display(), "SQL file opened");
				text
			},
			Err(e) => {
				tracing::warn!(path = %path.display(), error = %e, "cannot open the SQL file");
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Couldn't open the SQL file",
					&format!("Couldn't read file \"{}\": {e}.", path.display()),
				);
				continue;
			},
		};
		let reuse = app
			.stage
			.sqlite(id)
			.and_then(|v| v.execute.tab())
			.filter(|t| t.doc.text.is_empty() && t.file.is_none() && !t.results.has_rows());
		match reuse.map(|t| t.key) {
			Some(key) => {
				replace_text(app, id, key, &text);
				if let Some(tab) = app.stage.sqlite_mut(id).and_then(|v| v.execute.tab_mut()) {
					tab.file = Some(path.clone());
					tab.title = file_title(path);
					tab.modified = false;
					tab.mtime = modified_time(path);
				}
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.execute.strip_shown = None;
				}
				persist(app, id);
			},
			None => new_tab(app, id, Some(file_title(path)), text, Some(path.clone())),
		}
	}
	app.render();
}

/// A file dropped on the editor replaces the current tab's SQL with the
/// file's text (DB4S `ExtendedScintilla::dropEvent`), as one undo step.
pub fn drop_file(app: &mut Tern, id: u64, path: &Path) {
	match read_file(path) {
		Ok(text) => {
			if let Some(key) = app
				.stage
				.sqlite(id)
				.and_then(|v| v.execute.tab())
				.map(|t| t.key)
			{
				set_text(app, id, key, &text);
				super::focus_editor(app, id);
			}
		},
		Err(e) => {
			tracing::warn!(path = %path.display(), error = %e, "cannot read the dropped SQL file");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Couldn't read the dropped file",
				&format!("Couldn't read file \"{}\": {e}.", path.display()),
			);
		},
	}
}

/// Replaces tab `key`'s whole text with `text` (a file opened into it, a
/// reload): one fresh document state, the caret at the start.
fn replace_text(app: &mut Tern, id: u64, key: u32, text: &str) {
	let Tern { ui, stage, .. } = app;
	let Some(x) = stage.sqlite_mut(id).map(|v| &mut v.execute) else {
		return;
	};
	let Some(i) = x.index(key) else {
		return;
	};
	let tab = &mut x.tabs[i];
	tab.doc.reset(Rope::from(text));
	tab.code.show(ui, &tab.doc);
	tab.code.set_caret(ui, &tab.doc, 0);
}

/// Save SQL file (`as_new`: Save SQL file as…) of tab `key` (the current
/// one): a tab without a file asks where.
pub fn save(app: &mut Tern, id: u64, key: Option<u32>, as_new: bool) {
	let Some(key) = key_or_current(app, id, key) else {
		return;
	};
	let Some((file, title)) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.index(key).map(|i| &v.execute.tabs[i]))
		.map(|t| (t.file.clone(), t.title.clone()))
	else {
		return;
	};
	if let Some(path) = file.filter(|_| !as_new) {
		save_to(app, id, key, path);
	} else {
		let is_sql = Path::new(&title)
			.extension()
			.is_some_and(|e| e.eq_ignore_ascii_case("sql"));
		let name = if is_sql {
			title
		} else {
			format!("{title}.sql")
		};
		let dialog = app.system.save_dialog(SaveDialog {
			title: Some(String::from("Select file name")),
			button: Some(String::from("Save")),
			directory: super::super::dialog_dir(app),
			name: Some(name),
			filters: sql_filters(),
			..SaveDialog::default()
		});
		super::super::track(app, dialog, id, super::super::AreaAsk::Execute(Asked::SaveAs(key)));
	}
}

/// Writes tab `key`'s SQL to `path` (UTF-8); the tab then edits that file
/// and takes its name.
pub fn save_to(app: &mut Tern, id: u64, key: u32, path: PathBuf) {
	let Some(text) = app.stage.sqlite(id).and_then(|v| {
		v.execute
			.index(key)
			.map(|i| v.execute.tabs[i].doc.text.to_string())
	}) else {
		return;
	};
	match std::fs::write(&path, text.as_bytes()) {
		Ok(()) => {
			tracing::info!(block = id, path = %path.display(), "SQL file saved");
			super::super::note_dir(app, &path);
			let close_now = app.stage.sqlite_mut(id).is_some_and(|view| {
				let x = &mut view.execute;
				let close = x.close_after_save.take() == Some(key);
				if let Some(i) = x.index(key) {
					let tab = &mut x.tabs[i];
					tab.title = file_title(&path);
					tab.mtime = modified_time(&path);
					tab.file = Some(path.clone());
					tab.modified = false;
					tab.unwatched = false;
				}
				x.strip_shown = None;
				close
			});
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Success,
				&format!("Saved {}", file_title(&path)),
				&path.to_string_lossy(),
			);
			persist(app, id);
			if close_now {
				close(app, id, key);
			}
		},
		Err(e) => {
			tracing::error!(path = %path.display(), error = %e, "cannot save the SQL file");
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.execute.close_after_save = None;
			}
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Couldn't save the SQL file",
				&format!("Couldn't save file: {e}."),
			);
		},
	}
	app.render();
}

/// Saves every modified file-linked tab of block `id` (Save All); false
/// when one couldn't be written.
pub fn save_files(app: &mut Tern, id: u64) -> bool {
	let todo: Vec<(u32, PathBuf)> = app
		.stage
		.sqlite(id)
		.map(|v| {
			v.execute
				.tabs
				.iter()
				.filter(|t| t.modified)
				.filter_map(|t| t.file.clone().map(|f| (t.key, f)))
				.collect()
		})
		.unwrap_or_default();
	let mut ok = true;
	for (key, path) in todo {
		save_to(app, id, key, path);
		ok &= app
			.stage
			.sqlite(id)
			.and_then(|v| v.execute.index(key).map(|i| !v.execute.tabs[i].modified))
			.unwrap_or(false);
	}
	ok
}

/// Puts the tabs into the project soon (after typing stops).
pub fn persist(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if view.execute.persist_due {
		return;
	}
	view.execute.persist_due = true;
	app.ui
		.after(PERSIST_MS, move |app: &mut Tern| flush(app, id));
}

/// Puts block `id`'s SQL tabs into its project now (Save Project calls it
/// first): text tabs keep their text, file tabs their file.
pub fn flush(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let x = &mut view.execute;
	x.persist_due = false;
	if !x.loaded {
		return;
	}
	let tabs: Vec<SqlTab> = x
		.tabs
		.iter()
		.map(|t| SqlTab {
			title:  t.title.clone(),
			source: match &t.file {
				Some(path) => SqlSource::File(path.clone()),
				None => SqlSource::Text(t.doc.text.to_string()),
			},
			cursor: t.code.selections().primary().head,
		})
		.collect();
	let current = x.current;
	app.session.update_sqlite_project(id, move |p| {
		if p.sql_tabs != tabs || p.current_sql_tab != current {
			p.sql_tabs = tabs;
			p.current_sql_tab = current;
		}
	});
}

/// Tab `key` of block `id` was edited: it is modified, persisted soon,
/// and completion follows the typing.
pub fn edited(app: &mut Tern, id: u64, key: u32, tx: &Transaction) {
	let flipped = app.stage.sqlite_mut(id).is_some_and(|view| {
		let x = &mut view.execute;
		let Some(i) = x.index(key) else { return false };
		let was = std::mem::replace(&mut x.tabs[i].modified, true);
		!was
	});
	persist(app, id);
	let typed = matches!(tx.kind, EditKind::Insert);
	let open = app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.execute.completion.is_some());
	if open || typed {
		let inserted_dot = tx.changes.edits().iter().any(|e| e.text.ends_with('.'));
		follow_completion(app, id, key, typed, inserted_dot);
	}
	if flipped {
		app.render();
	}
}

/// Opens, narrows or closes the completion list after an edit in tab
/// `key`: it opens once [`complete::THRESHOLD`] characters are typed, or
/// after a `.` that names something.
fn follow_completion(app: &mut Tern, id: u64, key: u32, typed: bool, dot: bool) {
	if !app.session.settings.sqlite.completion {
		return;
	}
	let asked = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.completion.as_ref())
		.is_some_and(|c| c.asked);
	let open = app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.execute.completion.is_some());
	let Some((word, text)) = word_now(app, id, key) else {
		complete::close(app, id);
		return;
	};
	let enough =
		word.prefix.chars().count() >= complete::THRESHOLD || (dot && word.qualifier.is_some());
	if !(open && (asked || !word.prefix.is_empty()) || typed && enough) {
		complete::close(app, id);
		return;
	}
	show_completion(app, id, key, word, &text, asked);
}

/// The word at tab `key`'s caret and the text.
fn word_now(app: &Tern, id: u64, key: u32) -> Option<(complete::Word, String)> {
	let x = &app.stage.sqlite(id)?.execute;
	let tab = &x.tabs[x.index(key)?];
	let sel = tab.code.selections().primary();
	if !sel.is_empty() {
		return None;
	}
	let text = tab.doc.text.to_string();
	Some((complete::word_at(&text, sel.head), text))
}

/// Shows the candidates for `word` in tab `key`.
fn show_completion(
	app: &mut Tern,
	id: u64,
	key: u32,
	word: complete::Word,
	text: &str,
	asked: bool,
) {
	let case = app.session.settings.sqlite.keyword_case;
	let Some(caret) = ({
		let Tern { ui, stage, .. } = &mut *app;
		stage.sqlite_mut(id).and_then(|v| {
			let x = &mut v.execute;
			let i = x.index(key)?;
			let tab = &mut x.tabs[i];
			tab.code.caret_box(ui, &tab.doc)
		})
	}) else {
		return;
	};
	let hits = app
		.stage
		.sqlite(id)
		.map(|v| complete::candidates(&v.schema, text, &word, case))
		.unwrap_or_default();
	complete::show(app, id, key, word, hits, asked, caret);
}

/// ⌃Space: the completion list for the word at the caret, whatever its
/// length.
pub fn complete(app: &mut Tern, id: u64, asked: bool) {
	let Some(key) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.tab())
		.map(|t| t.key)
	else {
		return;
	};
	let Some((word, text)) = word_now(app, id, key) else {
		return;
	};
	show_completion(app, id, key, word, &text, asked);
}

/// The caret moved in tab `key`: a completion list whose word it left
/// closes.
pub fn caret_moved(app: &mut Tern, id: u64, key: u32) {
	let Some((start, len)) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.completion.as_ref())
		.filter(|c| c.tab == key)
		.map(|c| (c.word.start, c.word.prefix.len()))
	else {
		return;
	};
	let head = app.stage.sqlite(id).and_then(|v| {
		v.execute
			.index(key)
			.map(|i| v.execute.tabs[i].code.selections().primary().head)
	});
	if head.is_none_or(|h| h < start || h > start + len + 4) {
		complete::close(app, id);
	}
}

/// Replaces bytes `start..caret` of tab `key` with `insert` (a chosen
/// completion), as one undo step.
pub fn replace_word(app: &mut Tern, id: u64, key: u32, start: usize, insert: &str) {
	let tx = {
		let Tern { ui, stage, .. } = app;
		let Some(x) = stage.sqlite_mut(id).map(|v| &mut v.execute) else {
			return;
		};
		let Some(i) = x.index(key) else {
			return;
		};
		let tab = &mut x.tabs[i];
		if tab.doc.read_only() {
			return;
		}
		let caret = tab.code.selections().primary().head;
		let start = start.min(caret);
		let changes = ChangeSet::replace(tab.doc.text.len(), start..caret, insert);
		let after = Selections::caret(start + insert.len());
		let tx = Transaction {
			changes,
			before: tab.code.selections().clone(),
			after,
			kind: EditKind::Replace,
			at_ms: ui.now,
		};
		tab.code.apply(ui, &mut tab.doc, &tx);
		tab.code.focus(ui);
		tx
	};
	edited(app, id, key, &tx);
}

/// Applies `changes` to tab `key` of block `id` as an edit of `kind`
/// leaving the caret at `caret`, and tells [`edited`].
fn edit(
	app: &mut Tern,
	id: u64,
	key: u32,
	kind: EditKind,
	change: impl FnOnce(&Document, stencil_textbuf::Selection) -> (ChangeSet, usize),
) {
	let tx = {
		let Tern { ui, stage, .. } = app;
		let Some(x) = stage.sqlite_mut(id).map(|v| &mut v.execute) else {
			return;
		};
		let Some(i) = x.index(key) else {
			return;
		};
		let tab = &mut x.tabs[i];
		if tab.doc.read_only() {
			return;
		}
		let (changes, caret) = change(&tab.doc, tab.code.selections().primary());
		let tx = Transaction {
			changes,
			before: tab.code.selections().clone(),
			after: Selections::caret(caret),
			kind,
			at_ms: ui.now,
		};
		tab.code.apply(ui, &mut tab.doc, &tx);
		tx
	};
	edited(app, id, key, &tx);
}

/// Replaces tab `key`'s SQL with `text` (one undo step), the caret at the
/// end.
pub fn set_text(app: &mut Tern, id: u64, key: u32, text: &str) {
	edit(app, id, key, EditKind::Replace, |doc, _| {
		(ChangeSet::replace(doc.text.len(), 0..doc.text.len(), text), text.len())
	});
}

/// Types `text` over the current tab's selection, as keys would.
pub fn type_text(app: &mut Tern, id: u64, text: &str) {
	let Some(key) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.execute.tab())
		.map(|t| t.key)
	else {
		return;
	};
	edit(app, id, key, EditKind::Insert, |doc, sel| {
		let range = sel.range();
		(ChangeSet::replace(doc.text.len(), range.clone(), text), range.start + text.len())
	});
}

/// Selects bytes `from..to` of the current tab (a caret when equal).
pub fn select_range(app: &mut Tern, id: u64, from: usize, to: usize) {
	let key = {
		let Tern { ui, stage, .. } = app;
		let Some(tab) = stage.sqlite_mut(id).and_then(|v| v.execute.tab_mut()) else {
			return;
		};
		let len = tab.doc.text.len();
		tab.code.set_selections(
			ui,
			&tab.doc,
			Selections::single(stencil_textbuf::Selection::new(from.min(len), to.min(len))),
		);
		tab.key
	};
	caret_moved(app, id, key);
}

/// Rebuilds the tab strip when what it shows changed.
pub fn sync_strip(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	_block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let id = view.id;
	let x = &mut view.execute;
	let running = x.running.as_ref().map(|r| r.tab);
	let chips: Vec<Chip> = x
		.tabs
		.iter()
		.enumerate()
		.map(|(i, t)| Chip {
			key:      t.key,
			title:    t.title.clone(),
			file:     t.file.clone(),
			// Text tabs live in the project; only a file can be unsaved.
			modified: t.modified && t.file.is_some(),
			running:  running == Some(t.key),
			current:  i == x.current,
			renaming: x.renaming == Some(t.key),
			close:    settings.close_buttons,
		})
		.collect();
	if x.strip_shown.as_ref() == Some(&chips) {
		return;
	}
	let had_focus = super::super::tabs_focused(ui, x.strip);
	ui.clear_children(x.strip);
	for chip in &chips {
		mount_chip(ui, x.strip, id, chip);
	}
	super::super::tabs_rebuilt(ui, x.strip, had_focus);
	x.strip_shown = Some(chips);
}

/// One tab chip.
fn mount_chip(ui: &mut Ui<Tern>, strip: NodeId, id: u64, chip: &Chip) {
	let key = chip.key;
	let r = ui!(ui, strip =>
		<div class="sq-x-tab" role="tab" aria-selected={if chip.current { "true" } else { "false" }}
			on:click={move |app: &mut Tern, _| select_key(app, id, key)}
			on:dblclick={move |app: &mut Tern, _| start_rename(app, id, Some(key))}
			on:pointerdown={move |app: &mut Tern, ev| chip_down(app, id, key, ev)}
			on:pointermove={move |app: &mut Tern, ev| chip_move(app, id, ev)}
			on:pointerup={move |app: &mut Tern, ev| chip_up(app, id, ev)}>
			<span ref=ic class="sq-x-tab-ic"/>
			<span ref=label class="sq-x-tab-t"/>
		</div>
	);
	ui.toggle_class(r.root, "on", chip.current);
	ui.toggle_class(r.root, "running", chip.running);
	ui.set_attr(r.root, "title", match &chip.file {
		Some(path) => path.to_string_lossy().into_owned(),
		None => chip.title.clone(),
	});
	if chip.running {
		ui!(ui, r.ic => <span class="sq-x-live" aria-label="Executing"/>);
	} else if chip.file.is_some() {
		ui!(ui, r.ic => <i:file-code/>);
	} else {
		ui!(ui, r.ic => <i:code/>);
	}
	if chip.renaming {
		let title = chip.title.clone();
		let input = ui!(ui, r.label =>
			<input class="sq-x-rename" spellcheck="false" aria-label="Tab name" value={title}
				on:keydown={move |app: &mut Tern, ev| rename_keys(app, id, key, ev)}
				on:blur={move |app: &mut Tern, ev| {
					let value = app.ui.input_value(ev.current).to_owned();
					if app.stage.sqlite(id).is_some_and(|v| v.execute.renaming == Some(key)) {
						rename(app, id, key, &value);
					}
				}}/>
		)
		.root;
		ui.focus(input);
		ui.select_input(input);
	} else {
		ui.set_text(r.label, &chip.title);
	}
	if chip.modified {
		ui!(ui, r.root => <span class="sq-x-dot" role="img" aria-label="Modified"/>);
	}
	if chip.close {
		ui!(ui, r.root =>
			<button class="sq-x-close" aria-label="Close SQL tab" title="Close SQL tab  ⌃W"
				on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
				on:click={move |app: &mut Tern, ev| { ev.stop(); ask_close(app, id, Some(key)); }}><i:x/></button>
		);
	}
}

/// The rename field's keys: ⏎ renames, Esc cancels.
fn rename_keys(app: &mut Tern, id: u64, key: u32, ev: &mut Event) {
	match ev.key {
		Some(stencil_ui::Key::Enter) => {
			let value = app.ui.input_value(ev.current).to_owned();
			ev.prevent();
			rename(app, id, key, &value);
		},
		Some(stencil_ui::Key::Escape) => {
			ev.prevent();
			ev.stop();
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.execute.renaming = None;
				view.execute.strip_shown = None;
			}
			focus_current(app, id);
			app.render();
		},
		_ => {},
	}
}

/// A drag of a chip under way: the tab and where the press was.
#[derive(Clone, Copy, Debug)]
pub struct ChipDrag {
	/// The tab dragged.
	key:   u32,
	/// The press's x.
	x:     f32,
	/// It moved far enough to be a drag.
	moved: bool,
}

/// A press on tab `key`'s chip: the secondary button opens its menu, the
/// middle one closes it, the primary may start a drag that reorders.
fn chip_down(app: &mut Tern, id: u64, key: u32, ev: &mut Event) {
	app.session.focus(id);
	match ev.button {
		PointerButton::Secondary => {
			ev.prevent();
			ev.stop();
			chip_menu(app, id, key, ev.x, ev.y);
		},
		PointerButton::Auxiliary => {
			ev.prevent();
			ask_close(app, id, Some(key));
		},
		PointerButton::Primary => {
			if app
				.stage
				.sqlite(id)
				.is_some_and(|v| v.execute.renaming == Some(key))
			{
				return;
			}
			app.ui.set_pointer_capture(ev.current);
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.execute.chip_drag = Some(ChipDrag { key, x: ev.x, moved: false });
			}
		},
		_ => {},
	}
}

/// A chip dragged: past a few px, the tab moves to the slot under the
/// pointer.
fn chip_move(app: &mut Tern, id: u64, ev: &Event) {
	let Some(drag) = app.stage.sqlite(id).and_then(|v| v.execute.chip_drag) else {
		return;
	};
	if !drag.moved && (ev.x - drag.x).abs() < 6.0 {
		return;
	}
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let strip = view.execute.strip;
	let chips = app.ui.children(strip).to_vec();
	let from = view.execute.index(drag.key);
	let to = chips
		.iter()
		.position(|&c| {
			let r = app.ui.rect(c);
			ev.x < r.x + r.w
		})
		.unwrap_or_else(|| chips.len().saturating_sub(1));
	if let Some(view) = app.stage.sqlite_mut(id)
		&& let Some(d) = view.execute.chip_drag.as_mut()
	{
		d.moved = true;
	}
	if let Some(from) = from
		&& from != to
	{
		move_tab(app, id, from, to);
	}
}

/// The chip drag ends.
fn chip_up(app: &mut Tern, id: u64, ev: &mut Event) {
	let moved = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.execute.chip_drag.take())
		.is_some_and(|d| d.moved);
	app.ui.release_pointer_capture();
	if moved {
		ev.prevent();
		ev.stop();
	}
}

/// Tab `key`'s menu: rename, duplicate, save, close.
fn chip_menu(app: &mut Tern, id: u64, key: u32, x: f32, y: f32) {
	use super::super::super::keymap::sqlite::execute::Key as Chord;
	let row = |label: &str, chord: Option<Chord>, f: fn(&mut Tern, u64, u32)| {
		let mut item =
			stencil_kit::MenuItem::new(label).on_click(move |app: &mut Tern| f(app, id, key));
		if let Some(chord) = chord {
			item = item.sub(super::chord_sub(chord));
		}
		item
	};
	let items = vec![
		row("Rename Tab…", None, |app, id, key| start_rename(app, id, Some(key))),
		row("Duplicate Tab", None, |app, id, key| duplicate(app, id, Some(key))),
		stencil_kit::MenuItem::separator(),
		row("Save SQL File", None, |app, id, key| save(app, id, Some(key), false)),
		row("Save SQL File As…", None, |app, id, key| save(app, id, Some(key), true)),
		stencil_kit::MenuItem::separator(),
		row("Close Tab", Some(Chord::CloseTab), |app, id, key| ask_close(app, id, Some(key))),
	];
	super::super::super::menus::open_at(app, x, y, items);
}

/// Checks block `id`'s linked files for changes on disk (at most every
/// [`WATCH_MS`]); whether anything changed.
pub fn watch(app: &mut Tern, id: u64) -> bool {
	let now = app.ui.now;
	let due: Vec<(u32, PathBuf, bool)> = {
		let Some(view) = app.stage.sqlite_mut(id) else {
			return false;
		};
		let x = &mut view.execute;
		if now - x.watched_at < WATCH_MS * 0.9 {
			return false;
		}
		x.watched_at = now;
		x.tabs
			.iter_mut()
			.filter(|t| !t.unwatched && !t.asking)
			.filter_map(|t| {
				let path = t.file.clone()?;
				let seen = modified_time(&path);
				(seen.is_some() && seen != t.mtime).then(|| {
					t.mtime = seen;
					(t.key, path, t.follow && !t.modified)
				})
			})
			.collect()
	};
	let changed = !due.is_empty();
	for (key, path, silent) in due {
		if silent {
			reload(app, id, key, &path);
			continue;
		}
		let modified = app
			.stage
			.sqlite(id)
			.and_then(|v| v.execute.index(key).map(|i| v.execute.tabs[i].modified))
			.unwrap_or(false);
		if let Some(tab) = app.stage.sqlite_mut(id).and_then(|v| {
			let i = v.execute.index(key)?;
			v.execute.tabs.get_mut(i)
		}) {
			tab.asking = true;
		}
		let lost = if modified {
			" Your changes will be lost when reloading it!"
		} else {
			""
		};
		super::ask(
			app,
			id,
			MessageBox {
				kind:     MessageKind::Question,
				title:    Some(String::from("File changed")),
				message:  format!(
					"The file \"{}\" was modified by another program. Do you want to reload it?{lost}",
					path.display()
				),
				detail:   Some(String::from(
					"Answer \"Yes to All\" to reload the file on any external update without further \
					 prompting.\nAnswer \"No to All\" to ignore any external update without further \
					 prompting.\nModifying and saving the file will restore prompting.",
				)),
				buttons:  vec![
					String::from("Yes"),
					String::from("Yes to All"),
					String::from("No"),
					String::from("No to All"),
				],
				default:  0,
				cancel:   Some(2),
				checkbox: None,
			},
			Asked::Reload(key),
		);
	}
	changed
}

/// Reloads tab `key` from `path`.
fn reload(app: &mut Tern, id: u64, key: u32, path: &Path) {
	match read_file(path) {
		Ok(text) => {
			replace_text(app, id, key, &text);
			if let Some(tab) = app.stage.sqlite_mut(id).and_then(|v| {
				let i = v.execute.index(key)?;
				v.execute.strip_shown = None;
				v.execute.tabs.get_mut(i)
			}) {
				tab.modified = false;
			}
		},
		Err(e) => {
			tracing::warn!(path = %path.display(), error = %e, "cannot reload the SQL file");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				"Couldn't reload the SQL file",
				&format!("Couldn't read file \"{}\": {e}.", path.display()),
			);
		},
	}
}

/// The reload question's answer: Yes (0), Yes to All (1), No (2), No to
/// All (3).
pub fn reload_answer(app: &mut Tern, id: u64, key: u32, button: usize) {
	let Some(path) = app.stage.sqlite_mut(id).and_then(|v| {
		let i = v.execute.index(key)?;
		let tab = &mut v.execute.tabs[i];
		tab.asking = false;
		tab.file.clone()
	}) else {
		return;
	};
	match button {
		0 | 1 => {
			reload(app, id, key, &path);
			if button == 1
				&& let Some(tab) = app.stage.sqlite_mut(id).and_then(|v| {
					let i = v.execute.index(key)?;
					v.execute.tabs.get_mut(i)
				}) {
				tab.follow = true;
			}
		},
		_ => {
			if let Some(view) = app.stage.sqlite_mut(id)
				&& let Some(i) = view.execute.index(key)
			{
				let tab = &mut view.execute.tabs[i];
				tab.modified = true;
				tab.unwatched = button == 3;
				view.execute.strip_shown = None;
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use super::duplicate_title;

	#[test]
	fn duplicates_take_the_lowest_free_number_on_the_bare_base() {
		assert_eq!(duplicate_title("SQL 1", &["SQL 1"]), "SQL 1 (1)");
		assert_eq!(duplicate_title("SQL 1 (1)", &["SQL 1", "SQL 1 (1)"]), "SQL 1 (2)");
		assert_eq!(duplicate_title("Re&port*", &["Report (1)"]), "Report (2)");
		assert_eq!(duplicate_title("x (a)", &[]), "x (a) (1)", "only a number suffix is stripped");
	}
}
