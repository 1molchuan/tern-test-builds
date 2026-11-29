//! The SQL Log drawer (DB4S's SQL Log dock): every statement the
//! connection ran, the user's (Execute SQL runs, as one entry each), the
//! application's (savepoints, schema reads, pages), or SQLite's own error
//! log (`(code) message`, DB4S's Error Log).
//!
//! Like DB4S's log editors, the entries show in a read-only SQL code view
//! (slot [`SLOT`] of the block's editors): every entry stays reachable
//! however long the log grows (the view lays out only what shows), the
//! text selects and copies, and ⌘F opens the editor's find bar (next,
//! previous, case, regex) while the log has focus. The view follows the
//! engine's statement log (`Engine::log`): new entries append to the
//! document and scroll into view, a switch of source or a Clear starts it
//! over.

use stencil_code::{
	CodeMut, CodeView, DocMut, Document, FileMeta, Kind, Layout, MenuContext, WrapMode,
	keys::Chord as CodeChord,
};
use stencil_db::sqlite::{
	conn::{Entry, Source},
	ops::Engine,
};
use stencil_i18n::tr;
use stencil_kit::{MenuItem, Segmented, SegmentedHandle};
use stencil_tern_icons::Icon;
use stencil_textbuf::Rope;
use stencil_ui::{Component, NodeId, Ui, ui};

use crate::{
	session::{Pane, sqlite::SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{Tern, sqlite::SqliteView},
};

/// The log's code view slot among the block's editors
/// ([`crate::view::sqlite::code_id`]; SQL tab keys count up from 1, the
/// Edit Cell sheet holds `0xffff`).
pub const SLOT: u32 = 0xfffe;

/// The SQL Log drawer.
pub struct LogView {
	/// `.sq-log`.
	pub root: NodeId,
	/// User, application or error-log entries.
	modes:    SegmentedHandle,
	/// How many entries show.
	count:    NodeId,
	/// The note while the source has no entries.
	none:     NodeId,
	/// The entries, read-only.
	code:     CodeView,
	/// Its document (made with the window's waker, [`prepare`]).
	doc:      Option<Document>,
	/// Whose entries show.
	source:   Source,
	/// What the document holds: the log's counter and the source; `None`
	/// starts it over.
	shown:    Option<(u64, Source)>,
	/// Entries in the document.
	rows:     usize,
	/// The log's counter at the last poll.
	seen:     u64,
	/// The font (size, family) the view last applied.
	applied:  Option<(u8, String)>,
	/// The phone's page header.
	ph_head:  crate::view::sqlite::phone_query::Head,
	/// The phone's entry list, newest first.
	ph_list:  NodeId,
	/// What the list last showed.
	ph_shown: Option<(u64, Source)>,
}

/// The most entries the phone's list shows.
const PHONE_ROWS: usize = 200;

/// An entry as the phone's list shows it: the statement without its `--`
/// comment lines, and the first of those (where it ran).
fn phone_entry(sql: &str) -> (String, String) {
	let mut meta = String::new();
	let mut body = Vec::new();
	for line in sql.lines() {
		let t = line.trim_start();
		if let Some(c) = t.strip_prefix("--") {
			if meta.is_empty() {
				c.trim().clone_into(&mut meta);
			}
		} else if !t.is_empty() {
			body.push(line);
		}
	}
	(body.join("\n"), meta)
}

/// The phone's list of the log's entries, newest first: a tap opens one
/// in a SQL tab; a long press offers Run again, Copy and Open in SQL.
fn sync_phone(
	ui: &mut Ui<Tern>,
	log: &mut LogView,
	entries: &[Entry],
	key: (u64, Source),
	id: u64,
) {
	if log.ph_shown == Some(key) {
		return;
	}
	log.ph_shown = Some(key);
	ui.clear_children(log.ph_list);
	let n = entries.len();
	let count = match n {
		0 => tr!("sqlite.execute_log.no_entries").into_owned(),
		1 => String::from("1 entry"),
		n => tr!("sqlite.execute_log.n_entries", n = stencil_i18n::Arg::display(&n)),
	};
	ui.set_text(log.ph_head.sub, &count);
	if n == 0 {
		ui!(ui, log.ph_list => <p class="sqq-help">{empty_text(log.source)}</p>);
		return;
	}
	for entry in entries.iter().rev().take(PHONE_ROWS) {
		let (sql, meta) = phone_entry(&entry.sql);
		if sql.is_empty() {
			continue;
		}
		let row = ui!(ui, log.ph_list =>
			<button class="sqq-log-row tp-press" type="button">
				<span class="sqq-log-sql mono">{sql.clone()}</span>
				<span class="sqq-log-meta">{meta}</span>
			</button>
		)
		.root;
		let open = sql.clone();
		ui.on(row, stencil_ui::EventKind::Click, move |app: &mut Tern, _| {
			super::tabs::open_sql(app, id, "Log", open.clone(), false);
			crate::view::sqlite::phone_query::open_sql(app, id);
		});
		ui.on(row, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != stencil_ui::PointerButton::Secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			crate::view::touch::haptic(app, crate::view::touch::Haptic::Medium);
			let (a, b, c) = (sql.clone(), sql.clone(), sql.clone());
			let items = vec![
				stencil_kit::MenuItem::new(tr!("sqlite.execute_log.run_again")).on_click(
					move |app: &mut Tern| {
						super::tabs::open_sql(app, id, "Log", a.clone(), true);
						crate::view::sqlite::phone_query::open_sql(app, id);
					},
				),
				stencil_kit::MenuItem::new(tr!("sqlite.execute_log.copy")).on_click(
					move |app: &mut Tern| {
						app.system.set_clipboard(stencil_window::ClipboardData {
							text: Some(b.clone()),
							..stencil_window::ClipboardData::default()
						});
					},
				),
				stencil_kit::MenuItem::new(tr!("sqlite.execute_log.open_in_sql")).on_click(
					move |app: &mut Tern| {
						super::tabs::open_sql(app, id, "Log", c.clone(), false);
						crate::view::sqlite::phone_query::open_sql(app, id);
					},
				),
			];
			crate::view::menus::open_at(app, ev.x, ev.y, items);
		});
	}
}

impl LogView {
	/// Whether the log moved since it last showed; whether to render.
	pub fn poll(&mut self, db: Option<&dyn Engine>) -> bool {
		let Some(seq) = db.map(|d| d.log().seq()) else {
			return false;
		};
		let moved = seq != self.seen;
		self.seen = seq;
		moved
	}
}

/// `source`'s name in the switch and `state`.
const fn source_code(source: Source) -> &'static str {
	match source {
		Source::User => "user",
		Source::App => "app",
		Source::Error => "error",
	}
}

/// The source a switch value names (`user` for anything else).
fn source_of(code: &str) -> Source {
	match code {
		"app" => Source::App,
		"error" => Source::Error,
		_ => Source::User,
	}
}

/// What the log says while `source` has no entries.
fn empty_text(source: Source) -> std::borrow::Cow<'static, str> {
	match source {
		Source::User => tr!("sqlite.execute_log.no_statements_yet_what_you_execute_shows"),
		Source::App => tr!("sqlite.execute_log.no_statements_yet"),
		Source::Error => tr!("sqlite.execute_log.no_errors_logged_sqlite_reports_its_problems"),
	}
}

/// The document text of `entries`: each entry and a line break (DB4S
/// appends `sql + "\n"`).
fn text_of(entries: &[Entry]) -> String {
	let mut text = String::with_capacity(entries.iter().map(|e| e.sql.len() + 1).sum());
	for entry in entries {
		text.push_str(&entry.sql);
		text.push('\n');
	}
	text
}

/// The log's part of the area's `state`.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let last = view.db.as_ref().and_then(|db| {
		db.log()
			.entries(view.log.source)
			.last()
			.map(|e| e.sql.clone())
	});
	serde_json::json!({
		"source": source_code(view.log.source),
		"rows": view.log.rows,
		"last": last,
		"lines": view.log.doc.as_ref().map(|d| d.text.len_lines()),
	})
}

/// Mounts block `id`'s SQL Log into the drawer's body.
pub fn mount_log(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> LogView {
	let r = ui!(ui, parent =>
		<div class="sq-log empty">
			<div ref=head class="sq-log-head">
				<span class="sq-log-t">{tr!("sqlite.execute_log.sql_log")}</span>
				<span ref=modes/>
				<span class="sq-sp"/>
				<span ref=count class="sq-log-n"/>
				<button class="icon-btn sq-hb" aria-label={tr!("sqlite.execute_log.find_in_the_log")} title={tr!("sqlite.execute_log.find_in_the_log_f")}
					on:click={move |app: &mut Tern, _| {
						find(app, id);
					}}><i:search/></button>
				<button class="btn sm quiet" title={tr!("sqlite.execute_log.clear_the_entries_shown")}
					on:click={move |app: &mut Tern, _| clear_log(app, id)}>{tr!("sqlite.execute_log.clear")}</button>
				<button class="icon-btn sq-hb" aria-label={tr!("sqlite.execute_log.close_the_log")}
					on:click={move |app: &mut Tern, _| crate::view::sqlite::toggle_log(app, id)}><i:x/></button>
			</div>
			<div class="sq-log-body">
				<div ref=host class="sq-log-ed" role="log" aria-label={tr!("sqlite.execute_log.log_entries")}/>
				<div ref=none class="sq-log-none"/>
			</div>
		</div>
	);
	stencil_kit::Toolbar::attach(ui, r.head);
	ui.set_attr(r.head, "aria-label", tr!("sqlite.execute_log.sql_log"));
	let ph_head = crate::view::sqlite::phone_query::head(ui, r.root, "SQL log", "");
	let first = ui.children(r.root).first().copied();
	ui.insert_before(r.root, ph_head.root, first);
	let ph_list =
		ui!(ui, r.root => <div class="sqq-log-list" role="list" aria-label={tr!("sqlite.execute_log.log_entries")}/>).root;
	let modes = Segmented::default()
		.option("user", tr!("sqlite.execute_log.user"))
		.option("app", tr!("sqlite.execute_log.application"))
		.option("error", tr!("sqlite.execute_log.error_log"))
		.value("user")
		.on_change(move |app: &mut Tern, value| {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.log.source = source_of(value);
				tracing::debug!(block = id, source = source_code(view.log.source), "sql log source");
			}
			app.render();
		})
		.mount(ui, r.modes);
	ui.add_class(modes.root, "mode-seg");
	ui.set_attr(modes.root, "aria-label", tr!("sqlite.execute_log.submitted_by"));
	ui.set_attr(
		modes.root,
		"title",
		tr!("sqlite.execute_log.show_what_the_user_or_the_application"),
	);
	stencil_kit::Empty::<Tern>::default()
		.body(empty_text(Source::User))
		.skin(stencil_kit::EmptySkin {
			root: "sq-log-none",
			body: "sq-log-none-text",
			..Default::default()
		})
		.mount_into(ui, r.none);
	let none = ui
		.children(r.none)
		.iter()
		.copied()
		.find(|&node| ui.has_class(node, "sq-log-none-text"))
		.expect("log empty text");
	let mut code =
		CodeView::mount(ui, r.host, crate::view::sqlite::code_id(id, SLOT), 0, Layout::Block);
	code.set_line_numbers(ui, false);
	ui.set_attr(code.root(), "aria-label", tr!("sqlite.execute_log.sql_log"));
	LogView {
		root: r.root,
		modes,
		count: r.count,
		none,
		code,
		doc: None,
		source: Source::User,
		shown: None,
		rows: 0,
		seen: 0,
		applied: None,
		ph_head,
		ph_list,
		ph_shown: None,
	}
}

/// Makes every view's log document once the window's waker is known (the
/// document's highlighter wakes the window with it).
pub fn prepare(app: &mut Tern) {
	if app.stage.sqlite_views_ref().all(|v| v.log.doc.is_some()) {
		return;
	}
	let waker = <Tern as stencil_editor::EditorHost>::waker(app);
	let Tern { ui, stage, .. } = app;
	for view in stage.sqlite_views() {
		let log = &mut view.log;
		if log.doc.is_some() {
			continue;
		}
		let mut meta = FileMeta::new("sql-log.sql", Kind::Code, 0, Default::default(), false);
		meta.language = Some(String::from("SQL"));
		meta.read_only = Some(tr!("sqlite.execute_log.the_sql_log_is_read_only").into_owned());
		let doc = Document::new(Rope::from(""), meta, &waker);
		log.code.set_wrap(ui, &doc, WrapMode::Word);
		log.code.show(ui, &doc);
		log.doc = Some(doc);
		log.shown = None;
	}
}

/// Clears the shown source's entries from block `id`'s log.
fn clear_log(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id)
		&& let Some(db) = &view.db
	{
		db.log().clear(view.log.source);
		view.log.shown = None;
		tracing::debug!(block = id, source = source_code(view.log.source), "sql log cleared");
	}
	app.render();
}

/// Brings the SQL Log up to date with the connection's log: new entries
/// append (and scroll into view), another source or a Clear starts over.
pub fn sync_log(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	_block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	let view_id = view.id;
	let SqliteView { db, log, .. } = view;
	let font = (settings.results_font_size.max(6), settings.editor_font.clone());
	if log.applied.as_ref() != Some(&font) {
		log.code.set_font(ui, super::super::code_font_px(font.0));
		if font.1.is_empty() {
			ui.style(log.root)
				.var("--sq-ed-font", "var(--code-font, var(--tv-font, var(--mono)))");
		} else {
			ui.style(log.root)
				.var("--sq-ed-font", &format!("\"{}\", var(--mono)", font.1));
		}
		log.applied = Some(font);
	}
	if let Some(db) = db.as_ref()
		&& crate::view::sqlite::phone_query::on(ui)
	{
		let key = (db.log().seq(), log.source);
		let entries = db.log().entries(log.source);
		sync_phone(ui, log, &entries, key, view_id);
	}
	let (Some(db), Some(doc)) = (db.as_ref(), log.doc.as_mut()) else {
		return;
	};
	let key = (db.log().seq(), log.source);
	if log.shown == Some(key) {
		return;
	}
	let _span = tracing::trace_span!("sql_log_sync", source = source_code(log.source)).entered();
	let restart = log.shown.is_none_or(|(_, source)| source != log.source);
	log.shown = Some(key);
	log.modes.set_value(ui, source_code(log.source));
	let entries = db.log().entries(log.source);
	let grew = if restart || entries.len() < log.rows {
		doc.reset(Rope::from(text_of(&entries)));
		true
	} else if entries.len() > log.rows {
		doc.append(Rope::from(text_of(&entries[log.rows..])));
		true
	} else {
		false
	};
	log.rows = entries.len();
	ui.toggle_class(log.root, "empty", entries.is_empty());
	ui.set_text(log.none, &empty_text(log.source));
	let count = match entries.len() {
		0 => String::new(),
		1 => String::from("1 entry"),
		n => tr!("sqlite.execute_log.n_entries", n = stencil_i18n::Arg::display(&n)),
	};
	ui.set_text(log.count, &count);
	log.code.show(ui, doc);
	if grew {
		log.code.reveal(ui, doc, doc.text.len(), false);
	}
}

/// Whether block `id`'s log drawer is open.
fn log_open(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.log_open)
}

/// Every frame while block `id`'s log shows: its code view (highlighting,
/// caret, wrap); whether frames are still needed.
pub fn tick(app: &mut Tern, id: u64, window: bool) -> bool {
	if !log_open(app, id) {
		return false;
	}
	let now = app.ui.now;
	let Tern { ui, stage, .. } = app;
	let Some(log) = stage.sqlite_mut(id).map(|v| &mut v.log) else {
		return false;
	};
	let Some(doc) = log.doc.as_mut() else {
		return false;
	};
	log.code.tick(ui, doc, now, window)
}

/// Whether keyboard focus is anywhere in `view`'s SQL Log (its find goes
/// to the log).
pub fn focused(app: &Tern, view: &SqliteView) -> bool {
	let root = view.log.root;
	app.ui
		.focused()
		.is_some_and(|f| f == root || app.ui.ancestors(f).any(|a| a == root))
}

/// Whether keyboard focus is in `view`'s log text (the editor chords
/// apply there: copy, select all, find steps).
pub fn editor_focused(app: &Tern, view: &SqliteView) -> bool {
	view.log.code.focused(&app.ui)
}

/// ⌘F in the log: its find bar (in the editor showing the log); whether
/// the log took it.
pub fn find(app: &mut Tern, id: u64) -> bool {
	if !log_open(app, id) {
		return false;
	}
	let Tern { ui, stage, .. } = app;
	let Some(log) = stage.sqlite_mut(id).map(|v| &mut v.log) else {
		return false;
	};
	let Some(doc) = log.doc.as_ref() else {
		return false;
	};
	log.code
		.open_find(ui, doc, stencil_code::find::Mode::Find, false);
	tracing::debug!(block = id, "sql log find");
	true
}

/// Opens block `id`'s log find bar searching for `query` (world
/// commands); false when the log isn't open.
#[cfg(native)]
pub fn search(app: &mut Tern, id: u64, query: &str) -> bool {
	if !log_open(app, id) {
		return false;
	}
	let Tern { ui, stage, .. } = app;
	let Some(log) = stage.sqlite_mut(id).map(|v| &mut v.log) else {
		return false;
	};
	let Some(doc) = log.doc.as_ref() else {
		return false;
	};
	log.code.search(ui, doc, query, false, false);
	true
}

/// Shows `source`'s entries in block `id`'s log (world commands).
#[cfg(native)]
pub fn set_source(app: &mut Tern, id: u64, source: Source) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.log.source = source;
	}
	app.render();
}

/// The log's code view with its document (`CodeHost::code` for
/// [`SLOT`]).
pub fn code(app: &mut Tern, id: u64) -> Option<CodeMut<'_, Tern>> {
	let Tern { ui, stage, .. } = app;
	let log = &mut stage.sqlite_mut(id)?.log;
	let doc = log.doc.as_mut()?;
	Some(CodeMut { ui, view: &mut log.code, doc: DocMut::Ref(doc) })
}

/// The log's context menu (`CodeHost::menu` for [`SLOT`]): copy,
/// select all, find, clear.
pub fn menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &MenuContext) {
	let MenuContext::Text { selection, .. } = *at else {
		return;
	};
	let code_id = crate::view::sqlite::code_id(id, SLOT);
	let empty = app.stage.sqlite(id).is_none_or(|v| v.log.rows == 0);
	let items = vec![
		MenuItem::new(tr!("sqlite.execute_log.copy"))
			.sub(crate::view::menus::glyphs("⌘C"))
			.disabled(!selection)
			.on_click(move |app: &mut Tern| {
				stencil_code::command(app, code_id, 0, stencil_ui::EditCommand::Copy);
			}),
		MenuItem::new(tr!("sqlite.execute_log.select_all"))
			.sub(crate::view::menus::glyphs("⌘A"))
			.disabled(empty)
			.on_click(move |app: &mut Tern| {
				stencil_code::command(app, code_id, 0, stencil_ui::EditCommand::SelectAll);
			}),
		MenuItem::separator(),
		MenuItem::new(tr!("sqlite.execute_log.find"))
			.sub(crate::view::menus::glyphs("⌘F"))
			.on_click(move |app: &mut Tern| {
				stencil_code::run_chord(app, code_id, 0, CodeChord::Find(false));
			}),
		MenuItem::separator(),
		MenuItem::new(tr!("sqlite.execute_log.clear"))
			.disabled(empty)
			.on_click(move |app: &mut Tern| clear_log(app, id)),
	];
	crate::view::menus::open_at(app, x, y, items);
}

#[cfg(test)]
mod tests {
	use stencil_db::sqlite::conn::{Entry, Source};

	use super::{source_code, source_of, text_of};

	#[test]
	fn entries_read_one_after_another_like_db4s() {
		let entries = [Entry { source: Source::User, sql: String::from("SELECT 1;") }, Entry {
			source: Source::User,
			sql:    String::from("-- EXECUTING ALL\nSELECT 2;"),
		}];
		assert_eq!(text_of(&entries), "SELECT 1;\n-- EXECUTING ALL\nSELECT 2;\n");
		assert_eq!(text_of(&entries[1..]), "-- EXECUTING ALL\nSELECT 2;\n", "an appended tail");
		assert_eq!(text_of(&[]), "");
	}

	#[test]
	fn the_switch_names_every_source() {
		for source in [Source::User, Source::App, Source::Error] {
			assert_eq!(source_of(source_code(source)), source);
		}
	}
}
