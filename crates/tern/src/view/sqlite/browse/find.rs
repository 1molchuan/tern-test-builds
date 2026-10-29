//! Find & Replace in the grid (DB4S `TableBrowser::find`,
//! `SqliteTableModel::nextMatch`, `replaceInValue`).
//!
//! ⌘F opens the find bar (⌥⌘F with its replace row): Match case, Whole
//! cell, Regular expression; ⏎/F3/⌘G next, ⇧⏎/⇧F3/⇧⌘G previous, Esc
//! closes. The search runs on the worker over the browse query itself,
//! page by page, so rows not loaded yet are searched too; it covers the
//! shown columns (the rowid when shown), starts at the current cell and
//! wraps. Replace writes the current match; Replace All replaces in every
//! matching cell once (a cell whose new value still matches is not
//! visited again, so "1" → "10" ends) and says "N replacement(s) made."
//! A browser tab has no regex engine of its own: there Replace too runs on
//! the engine, over the current cell.

#[cfg(not(target_arch = "wasm32"))]
use stencil_db::sqlite::{
	Value,
	conn::coerce_edit,
	find::{Matcher, searchable},
};
use stencil_db::sqlite::{
	find::{Options, Search},
	ops::{Op, Reply, Ticket},
};
use stencil_kit::{FieldHandle, TextField};
use stencil_tern_icons::Icon;
use stencil_ui::{Component as _, EventKind, Key, NodeId, Ui, ui};

use super::{Chord, SqliteView, tab, title, with_current};
use crate::view::Tern;

/// The find & replace bar.
pub struct FindBar {
	/// `.sq-br-find`.
	root:        NodeId,
	/// The find field.
	field:       FieldHandle,
	/// The replace field.
	with:        FieldHandle,
	/// The replace row.
	replace_row: NodeId,
	/// Match case, Whole cell, Regular expression.
	toggles:     [NodeId; 3],
	/// "No match", the replacement count.
	status:      NodeId,
	/// The options.
	options:     Options,
	/// Shown.
	open:        bool,
	/// The replace row shows.
	replacing:   bool,
	/// The last search found nothing (or the pattern is bad): the field
	/// turns red.
	failed:      Option<String>,
	/// The search in flight.
	pending:     Option<Ticket>,
	/// What was shown, to skip unchanged syncs.
	shown:       Option<(bool, bool, Options, Option<String>)>,
}

impl FindBar {
	/// The find text.
	pub fn query(&self, ui: &Ui<Tern>) -> String {
		if self.open {
			self.field.value(ui)
		} else {
			String::new()
		}
	}

	/// Whether a search runs.
	pub const fn busy(&self) -> bool {
		self.pending.is_some()
	}

	/// The bar's `state`.
	pub fn state(&self) -> serde_json::Value {
		serde_json::json!({
			"open": self.open,
			"replacing": self.replacing,
			"case": self.options.case,
			"whole": self.options.whole,
			"regex": self.options.regex,
			"failed": self.failed,
			"searching": self.pending.is_some(),
		})
	}
}

/// Mounts block `id`'s find bar into `root`.
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, id: u64) -> FindBar {
	let r = ui!(ui, root =>
		<div class="sq-br-find-in" role="search" aria-label="Find in the table">
			<div class="sq-br-find-row">
				<span class="sq-br-find-ic"><i:search/></span>
				<span ref=field class="sq-br-find-field"/>
				<button ref=case class="sq-br-tg mono" aria-pressed="false" title="Match case"
					on:click={move |app: &mut Tern, _| toggle(app, id, 0)}>"Aa"</button>
				<button ref=whole class="sq-br-tg" aria-pressed="false" title="Whole cell"
					on:click={move |app: &mut Tern, _| toggle(app, id, 1)}>"Whole cell"</button>
				<button ref=regex class="sq-br-tg mono" aria-pressed="false" title="Regular expression"
					on:click={move |app: &mut Tern, _| toggle(app, id, 2)}>".*"</button>
				<span ref=status class="sq-br-find-status" aria-live="polite"/>
				<button ref=prev class="icon-btn sq-hb sm" aria-label="Previous match"
					on:click={move |app: &mut Tern, _| step(app, id, true)}><i:chev-up/></button>
				<button ref=next class="icon-btn sq-hb sm" aria-label="Next match"
					on:click={move |app: &mut Tern, _| step(app, id, false)}><i:chev/></button>
				<button class="icon-btn sq-hb sm" aria-label="Close find" title="Close  ⎋"
					on:click={move |app: &mut Tern, _| close(app, id)}><i:x/></button>
			</div>
			<div ref=replace_row class="sq-br-find-row rep">
				<span class="sq-br-find-ic"><i:swap/></span>
				<span ref=with class="sq-br-find-field"/>
				<button ref=one class="btn sm quiet"
					on:click={move |app: &mut Tern, _| replace(app, id)}>"Replace"</button>
				<button ref=all class="btn sm quiet"
					on:click={move |app: &mut Tern, _| replace_all(app, id)}>"Replace All"</button>
			</div>
		</div>
	);
	ui.set_attr(r.prev, "title", title(Chord::FindPrevious));
	ui.set_attr(r.next, "title", title(Chord::FindNext));
	ui.set_attr(r.one, "title", title(Chord::ReplaceNext));
	ui.set_attr(r.all, "title", title(Chord::ReplaceAll));
	let field = TextField::<Tern>::default()
		.placeholder("Find in the table")
		.sm(true)
		.on_input(move |app: &mut Tern, _| live(app, id))
		.on_commit(move |app: &mut Tern, _| step(app, id, false))
		.mount(ui, r.field);
	let with = TextField::<Tern>::default()
		.placeholder("Replace with")
		.sm(true)
		.on_commit(move |app: &mut Tern, _| replace(app, id))
		.mount(ui, r.with);
	for input in [field.input, with.input] {
		ui.set_attr(input, "spellcheck", "false");
		ui.on(input, EventKind::KeyDown, move |app: &mut Tern, ev| {
			match ev.key {
				Some(Key::Escape) => close(app, id),
				Some(Key::Enter) if ev.mods.shift => step(app, id, true),
				_ => return,
			}
			ev.prevent();
			ev.stop();
		});
	}
	ui.set_attr(field.input, "aria-label", "Find");
	ui.set_attr(with.input, "aria-label", "Replace with");
	FindBar {
		root,
		field,
		with,
		replace_row: r.replace_row,
		toggles: [r.case, r.whole, r.regex],
		status: r.status,
		options: Options::default(),
		open: false,
		replacing: false,
		failed: None,
		pending: None,
		shown: None,
	}
}

/// Brings the bar up to date.
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let bar = &mut view.browse.find;
	let key = (bar.open, bar.replacing, bar.options, bar.failed.clone());
	if bar.shown.as_ref() == Some(&key) {
		return;
	}
	ui.set_attr(bar.root, "hidden", !bar.open);
	ui.set_attr(bar.replace_row, "hidden", !bar.replacing);
	for (node, on) in
		bar.toggles
			.iter()
			.zip([bar.options.case, bar.options.whole, bar.options.regex])
	{
		ui.toggle_class(*node, "on", on);
		ui.set_attr(*node, "aria-pressed", if on { "true" } else { "false" });
	}
	bar.field.set_invalid(ui, bar.failed.is_some());
	ui.set_text(bar.status, bar.failed.as_deref().unwrap_or(""));
	bar.shown = Some(key);
}

/// Opens the bar (with its replace row) and focuses the find field.
pub fn open(app: &mut Tern, id: u64, replacing: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let bar = &mut view.browse.find;
	bar.open = true;
	bar.replacing = replacing || bar.replacing && bar.open;
	let field = bar.field;
	field.focus(&mut app.ui);
	if let Some(input) = Some(field.input) {
		let len = app.ui.input_value(input).len();
		app.ui.select_input_range(input, 0, len);
	}
	app.render();
}

/// Closes the bar; the grid takes focus back.
pub fn close(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		let bar = &mut view.browse.find;
		bar.open = false;
		bar.replacing = false;
		bar.failed = None;
		bar.pending = None;
	}
	super::focus_grid(app, id);
	app.render();
}

/// Flips option `i` (case, whole, regex) and searches again from the
/// current cell.
fn toggle(app: &mut Tern, id: u64, i: usize) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		let o = &mut view.browse.find.options;
		match i {
			0 => o.case = !o.case,
			1 => o.whole = !o.whole,
			_ => o.regex = !o.regex,
		}
	}
	live(app, id);
}

/// Typing in the field: finds from the current cell, itself included.
fn live(app: &mut Tern, id: u64) {
	search(app, id, false, true);
}

/// Next (`back`: previous) match after the current cell.
pub fn step(app: &mut Tern, id: u64, back: bool) {
	search(app, id, back, false);
}

/// The matcher for the bar's text, or the reason it can't be built.
#[cfg(not(target_arch = "wasm32"))]
fn matcher(app: &Tern, id: u64) -> Option<Result<Matcher, String>> {
	let bar = &app.stage.sqlite(id)?.browse.find;
	let text = bar.field.value(&app.ui);
	(!text.is_empty()).then(|| Matcher::new(&text, bar.options))
}

/// The search of block `id`'s current tab from its current cell.
fn prepare(app: &Tern, id: u64, back: bool, include: bool) -> Option<Search> {
	let tab = app.stage.sqlite(id).and_then(tab)?;
	let source = tab.model.source()?;
	let cols: Vec<usize> = (0..=tab.meta.columns.len())
		.filter(|&c| !tab.grid.is_hidden(c))
		.collect();
	let current = tab.grid.current().unwrap_or_default();
	let start_col = cols.iter().position(|&c| c >= current.col).unwrap_or(0);
	Some(Search {
		sql: source.sql.clone(),
		encoding: source.encoding.map(|e| e.name().to_owned()),
		cols,
		rows: tab.model.rows(),
		start: (current.row.min(tab.model.rows().saturating_sub(1)), start_col),
		include,
		back,
	})
}

/// Starts a search; its match is selected when it lands (the engine
/// compiles the pattern: a bad one comes back as the failure).
fn search(app: &mut Tern, id: u64, back: bool, include: bool) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let pattern = view.browse.find.field.value(&app.ui);
	if pattern.is_empty() {
		set_failed(app, id, None);
		return;
	}
	let options = view.browse.find.options;
	let Some(search) = prepare(app, id, back, include) else {
		return;
	};
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = &view.db else {
		return;
	};
	let ticket = db.submit(Op::Find { search, pattern, options });
	view.browse.find.pending = Some(ticket);
	app.render();
}

/// Sets the bar's failure note (`None` clears it).
fn set_failed(app: &mut Tern, id: u64, failed: Option<String>) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.find.failed = failed;
	}
	app.render();
}

/// Takes a landed search: selects its match or turns the field red.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let Some(reply) = view.inbox.take(&mut view.browse.find.pending) else {
		return false;
	};
	let found = match reply {
		Reply::Found(found) => found,
		other => Err(format!("unexpected reply: {other:?}")),
	};
	match found {
		Ok(Some((row, col))) => {
			view.browse.find.failed = None;
			let p = stencil_kit::grid::Pos::new(row, col);
			with_current(app, id, &mut |ctx| {
				ctx.grid
					.select(ctx.ui, p, stencil_kit::grid::SelectMode::Replace);
				ctx.grid.scroll_to(ctx.ui, ctx.model, p, true);
			});
			super::selection_changed(app, id);
		},
		Ok(None) => view.browse.find.failed = Some(String::from("No match")),
		Err(e) => view.browse.find.failed = Some(e),
	}
	app.render();
	true
}

/// Replace: the current cell when it matches (else the next match is
/// found first, as DB4S's replace-next includes the start cell).
#[cfg(not(target_arch = "wasm32"))]
pub fn replace(app: &mut Tern, id: u64) {
	let Some(Ok(matcher)) = matcher(app, id) else {
		return;
	};
	let Some(tab) = app.stage.sqlite(id).and_then(tab) else {
		return;
	};
	let with = app
		.stage
		.sqlite(id)
		.map_or_default(|v| v.browse.find.with.value(&app.ui));
	let Some(p) = tab.grid.current().filter(|p| p.col > 0) else {
		search(app, id, false, true);
		return;
	};
	let encoding = tab.model.source().and_then(|s| s.encoding);
	let hit = tab
		.model
		.value(p.row, p.col - 1)
		.and_then(|v| searchable(v, encoding))
		.filter(|t| matcher.matches(t))
		.map(|t| matcher.replace(&t, &with).into_owned());
	let (Some(new), Some(rowid), Some(meta)) =
		(hit, tab.model.lead(p.row, 0).cloned(), tab.meta.column(p.col))
	else {
		search(app, id, false, true);
		return;
	};
	let value = meta
		.edit
		.map_or_else(|| Value::Text(new.clone()), |e| coerce_edit(&new, e));
	super::edit::write_many(
		app,
		id,
		vec![(p.row, p.col, rowid, value)],
		Some(String::from("1 replacement made.")),
	);
	search(app, id, false, false);
}

/// Replace on the engine (a browser tab): the current cell, replaced when it
/// matches (the engine says "No match" otherwise, and a bad pattern), then
/// the next match is found.
#[cfg(target_arch = "wasm32")]
pub fn replace(app: &mut Tern, id: u64) {
	let Some(tab) = app.stage.sqlite(id).and_then(tab) else {
		return;
	};
	let (Some(p), Some(source)) = (tab.grid.current().filter(|p| p.col > 0), tab.model.source())
	else {
		search(app, id, false, true);
		return;
	};
	let sql = format!("SELECT * FROM ({}) LIMIT 1 OFFSET {}", source.sql, p.row);
	submit_replace(app, id, Some((sql, p.col)), "Replace");
	search(app, id, false, false);
}

/// Replace All: every matching cell of the shown columns, once.
pub fn replace_all(app: &mut Tern, id: u64) {
	#[cfg(not(target_arch = "wasm32"))]
	match matcher(app, id) {
		Some(Ok(_)) => {},
		Some(Err(e)) => {
			set_failed(app, id, Some(format!("Bad pattern: {e}")));
			return;
		},
		None => return,
	}
	submit_replace(app, id, None, "Replace All");
}

/// Replaces matches on the engine: in the shown editable columns, or with
/// `cell` (a query of its row, and its grid column) in that cell only;
/// `done` is the job's toast.
fn submit_replace(app: &mut Tern, id: u64, cell: Option<(String, usize)>, done: &str) {
	let Some(mut search) = prepare(app, id, false, true) else {
		return;
	};
	if let Some((sql, col)) = cell {
		search.sql = sql;
		search.cols = vec![col];
		search.rows = 1;
		search.start = (0, 0);
	}
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if !view.writable() {
		return;
	}
	let with = view.browse.find.with.value(&app.ui);
	let pattern = view.browse.find.field.value(&app.ui);
	if pattern.is_empty() {
		return;
	}
	let options = view.browse.find.options;
	let Some(tab) = view.browse.tab() else {
		return;
	};
	if !super::editable(view, tab) {
		return;
	}
	// Only editable data columns are written.
	search.cols.retain(|&c| {
		tab.meta
			.column(c)
			.is_some_and(|m| !m.generated && !tab.query.formats.contains_key(&m.name))
	});
	let columns: Vec<(String, Option<stencil_db::sqlite::conn::EditColumn>)> = tab
		.meta
		.columns
		.iter()
		.map(|c| (c.name.clone(), c.edit))
		.collect();
	let table = tab.table.clone();
	let pseudo = tab.meta.pseudo_pk.clone();
	view.submit(done, true, Op::ReplaceAll {
		search,
		pattern,
		options,
		with,
		columns,
		table,
		pseudo,
	});
	app.render();
}

/// Opens the bar and finds `text` with `options` (`sqlite browse find`).
pub fn run(app: &mut Tern, id: u64, text: &str, options: Options) {
	open(app, id, false);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.find.options = options;
		let field = view.browse.find.field;
		field.set_value(&mut app.ui, text);
	}
	search(app, id, false, true);
}

/// Replaces the match, or every match with `all`, by `with` in the open bar
/// (`sqlite browse replace`).
pub fn run_replace(app: &mut Tern, id: u64, with: &str, all: bool) {
	open(app, id, true);
	if let Some(view) = app.stage.sqlite_mut(id) {
		let field = view.browse.find.with;
		field.set_value(&mut app.ui, with);
	}
	if all {
		replace_all(app, id);
	} else {
		replace(app, id);
	}
}
