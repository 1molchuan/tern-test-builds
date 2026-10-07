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

use std::borrow::Cow;

use stencil_kit::{FieldHandle, TextField};
use stencil_sqlite::{
	Pending, Value,
	conn::coerce_edit,
	regex::{Flags, Regex},
};
use stencil_ui::{Component as _, EventKind, Key, NodeId, Ui, ui};

use super::{Chord, SqliteView, tab, title, with_current};
use crate::view::{Tern, sqlite::Reload};

/// Rows a search reads per page.
const PAGE: usize = 2000;

/// The find options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
	/// Match case.
	pub case:  bool,
	/// The whole cell must match.
	pub whole: bool,
	/// The text is a regular expression.
	pub regex: bool,
}

/// What a search looks for, compiled with the engine's regex (the one
/// SQL `REGEXP` runs, Perl syntax as DB4S's `QRegularExpression`).
pub struct Matcher {
	/// The pattern (escaped text unless a regular expression), anchored
	/// for whole cells.
	find:    Regex,
	/// Replacements expand Qt's `\N` groups (regular expressions only).
	expands: bool,
}

impl Matcher {
	/// Compiles `text` under `options`; a bad regular expression fails
	/// with its message.
	pub fn new(text: &str, options: Options) -> Result<Self, String> {
		let pattern = if options.regex {
			text.to_owned()
		} else {
			escape(text)
		};
		let flags = Flags { ignore_case: !options.case, anchored: options.whole };
		let find = Regex::with_flags(&pattern, flags).map_err(|e| e.to_string())?;
		Ok(Self { find, expands: options.regex })
	}

	/// Whether `text` matches.
	pub fn matches(&self, text: &str) -> bool {
		self.find.is_match(text)
	}

	/// `text` with every match replaced by `with` (DB4S `replaceInValue`):
	/// a regular expression expands Qt's `\N` back references and keeps
	/// `$` literal; plain text replaces literally.
	pub fn replace<'a>(&self, text: &'a str, with: &str) -> Cow<'a, str> {
		if self.expands {
			Cow::Owned(self.find.replace_all(text, with))
		} else {
			literal_replace(&self.find, text, with)
		}
	}
}

/// `text` as a pattern matching it literally: ASCII punctuation escaped.
fn escape(text: &str) -> String {
	let mut out = String::with_capacity(text.len() * 2);
	for c in text.chars() {
		if c.is_ascii_punctuation() {
			out.push('\\');
		}
		out.push(c);
	}
	out
}

/// Every match of `find` in `text` replaced by `with`, taken literally.
fn literal_replace<'a>(find: &Regex, text: &'a str, with: &str) -> Cow<'a, str> {
	let mut out = String::new();
	let mut done = 0;
	let mut at = 0;
	let mut replaced = false;
	while at <= text.len() {
		let Some(m) = find.find(&text[at..]) else {
			break;
		};
		replaced = true;
		let (start, end) = (at + m.start, at + m.end);
		out.push_str(&text[done..start]);
		out.push_str(with);
		done = end;
		at = if end > start {
			end
		} else {
			// An empty match: step over one character.
			end + text[end..].chars().next().map_or(1, char::len_utf8)
		};
	}
	if !replaced {
		return Cow::Borrowed(text);
	}
	out.push_str(&text[done..]);
	Cow::Owned(out)
}

/// Where to look: the query, its shown columns, the start and direction.
#[derive(Clone, Debug)]
struct Search {
	/// The browse query (rowid first).
	sql:      String,
	/// Its text encoding.
	encoding: Option<&'static encoding_rs::Encoding>,
	/// Row values searched, in order (0 is the rowid).
	cols:     Vec<usize>,
	/// Rows in the query.
	rows:     usize,
	/// The cell to start from (row, index into `cols`).
	start:    (usize, usize),
	/// Whether the start cell itself counts.
	include:  bool,
	/// Search backwards.
	back:     bool,
}

/// A value as find reads it (`None`: `NULL` or binary, never matched).
fn searchable<'a>(
	value: &'a Value,
	encoding: Option<&'static encoding_rs::Encoding>,
) -> Option<Cow<'a, str>> {
	match value {
		Value::Null => None,
		v if stencil_sqlite::data::value_is_binary(v, encoding) => None,
		v => Some(v.text()),
	}
}

/// The cells in search order from `search.start`, wrapping once
/// (row-major over `cols`; the start cell last unless `include`).
fn order(search: &Search) -> impl Iterator<Item = (usize, usize)> + '_ {
	let width = search.cols.len();
	let total = search.rows * width;
	let at = search.start.0 * width + search.start.1;
	let (first, steps) = if search.include {
		(0, total)
	} else {
		(1, total)
	};
	(first..first + steps).map(move |k| {
		let i = if search.back {
			(at + total * 2 - k) % total
		} else {
			(at + k) % total
		};
		(i / width, i % width)
	})
}

/// Pages of the query read lazily on the worker.
struct Pages<'a> {
	/// The connection.
	conn:   &'a stencil_sqlite::conn::Conn,
	/// What is searched.
	search: &'a Search,
	/// The page held: its first row and rows.
	page:   Option<(usize, Vec<Vec<Value>>)>,
}

impl Pages<'_> {
	/// Row `r`'s values.
	fn row(&mut self, r: usize) -> stencil_sqlite::Result<Option<&[Value]>> {
		let held = self
			.page
			.as_ref()
			.is_some_and(|(s, rows)| r >= *s && r < s + rows.len());
		if !held {
			let start = if self.search.back {
				(r + 1).saturating_sub(PAGE)
			} else {
				r
			};
			let (offset, limit) =
				(u64::try_from(start).unwrap_or(u64::MAX), u64::try_from(PAGE).unwrap_or(u64::MAX));
			let rows = self
				.conn
				.fetch(&self.search.sql, offset, limit, self.search.encoding)?;
			self.page = Some((start, rows.rows));
		}
		Ok(self
			.page
			.as_ref()
			.and_then(|(s, rows)| rows.get(r - s))
			.map(Vec::as_slice))
	}
}

/// The first match in search order: (row, grid column).
fn find_next(
	conn: &stencil_sqlite::conn::Conn,
	search: &Search,
	matcher: &Matcher,
) -> stencil_sqlite::Result<Option<(usize, usize)>> {
	if search.cols.is_empty() || search.rows == 0 {
		return Ok(None);
	}
	let mut pages = Pages { conn, search, page: None };
	for (row, i) in order(search) {
		let col = search.cols[i];
		let Some(values) = pages.row(row)? else {
			continue;
		};
		if values
			.get(col)
			.and_then(|v| searchable(v, search.encoding))
			.is_some_and(|t| matcher.matches(&t))
		{
			return Ok(Some((row, col)));
		}
	}
	Ok(None)
}

/// A search's result: the match, or none, or SQLite's message.
type Found = Result<Option<(usize, usize)>, String>;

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
	pending:     Option<Pending<Found>>,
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
		encoding: source.encoding,
		cols,
		rows: tab.model.rows(),
		start: (current.row.min(tab.model.rows().saturating_sub(1)), start_col),
		include,
		back,
	})
}

/// Starts a search; its match is selected when it lands.
fn search(app: &mut Tern, id: u64, back: bool, include: bool) {
	let Some(matcher) = matcher(app, id) else {
		set_failed(app, id, None);
		return;
	};
	let matcher = match matcher {
		Ok(m) => m,
		Err(e) => {
			set_failed(app, id, Some(format!("Bad pattern: {e}")));
			return;
		},
	};
	let Some(search) = prepare(app, id, back, include) else {
		return;
	};
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = &view.db else {
		return;
	};
	let pending = db.call(move |c| {
		let _span = tracing::debug_span!("find", back = search.back, rows = search.rows).entered();
		find_next(c, &search, &matcher).map_err(|e| e.to_string())
	});
	view.browse.find.pending = Some(pending);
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
	let Some(found) = view.browse.find.pending.as_mut().and_then(Pending::take) else {
		return false;
	};
	view.browse.find.pending = None;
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
		.map(|v| v.browse.find.with.value(&app.ui))
		.unwrap_or_default();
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

/// Replace All: every matching cell of the shown columns, once.
pub fn replace_all(app: &mut Tern, id: u64) {
	let matcher = match matcher(app, id) {
		Some(Ok(m)) => m,
		Some(Err(e)) => {
			set_failed(app, id, Some(format!("Bad pattern: {e}")));
			return;
		},
		None => return,
	};
	let Some(mut search) = prepare(app, id, false, true) else {
		return;
	};
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if !view.writable() {
		return;
	}
	let with = view.browse.find.with.value(&app.ui);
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
	let columns: Vec<(String, Option<stencil_sqlite::conn::EditColumn>)> = tab
		.meta
		.columns
		.iter()
		.map(|c| (c.name.clone(), c.edit))
		.collect();
	let table = tab.table.clone();
	let pseudo = tab.meta.pseudo_pk.clone();
	view.exec("Replace All", Reload::Status, move |c| {
		let _span = tracing::debug_span!("replace all", rows = search.rows).entered();
		let mut writes = Vec::new();
		{
			let mut pages = Pages { conn: c, search: &search, page: None };
			for (row, i) in order(&search) {
				let col = search.cols[i];
				let Some(values) = pages.row(row)? else {
					continue;
				};
				let Some(text) = values.get(col).and_then(|v| searchable(v, search.encoding)) else {
					continue;
				};
				if !matcher.matches(&text) {
					continue;
				}
				let new = matcher.replace(&text, &with).into_owned();
				let (name, edit) = &columns[col - 1];
				let value = edit.map_or(Value::Text(new.clone()), |e| coerce_edit(&new, e));
				writes.push((values[0].clone(), name.clone(), value));
			}
		}
		if writes.is_empty() {
			return Err(stencil_sqlite::Error::Message(String::from("No match")));
		}
		for (rowid, column, value) in &writes {
			c.update_record(&table, column, rowid, value, &pseudo, search.encoding)?;
		}
		tracing::debug!(writes = writes.len(), "replace all done");
		Ok(format!("{} replacement(s) made.", writes.len()))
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

#[cfg(test)]
mod tests {
	use super::{Matcher, Options, Search, order};

	fn opts(case: bool, whole: bool, regex: bool) -> Options {
		Options { case, whole, regex }
	}

	#[test]
	fn matching_follows_case_whole_cell_and_regex() {
		let m = Matcher::new("rock", opts(false, false, false)).unwrap();
		assert!(m.matches("Hard Rock"));
		let m = Matcher::new("rock", opts(true, false, false)).unwrap();
		assert!(!m.matches("Hard Rock"));
		let m = Matcher::new("rock", opts(false, true, false)).unwrap();
		assert!(!m.matches("Hard Rock") && m.matches("ROCK"));
		let m = Matcher::new("a.c", opts(false, false, false)).unwrap();
		assert!(!m.matches("abc"), "plain text escapes regex syntax");
		let m = Matcher::new("^a.c$", opts(false, false, true)).unwrap();
		assert!(m.matches("abc"));
		assert!(Matcher::new("(", opts(false, false, true)).is_err());
	}

	#[test]
	fn replacing_covers_every_occurrence_and_qt_groups() {
		let m = Matcher::new("o", opts(false, false, false)).unwrap();
		assert_eq!(m.replace("Foo Bar", "0"), "F00 Bar");
		let m = Matcher::new("$", opts(false, false, false)).unwrap();
		assert_eq!(m.replace("a$b", "$1"), "a$1b", "plain text replacements are literal");
		let m = Matcher::new("(\\w+)@(\\w+)", opts(false, false, true)).unwrap();
		assert_eq!(m.replace("me@host", "\\2 at \\1"), "host at me");
		let m = Matcher::new("foo", opts(false, false, true)).unwrap();
		assert_eq!(m.replace("a foo", "$5"), "a $5", "a regex replacement keeps `$` literal");
		let m = Matcher::new("a.b", opts(false, false, false)).unwrap();
		assert_eq!(m.replace("a.b axb", "\\0"), "\\0 axb", "plain text replaces literally");
		let m = Matcher::new("x", opts(false, true, false)).unwrap();
		assert_eq!(m.replace("X", "y"), "y", "a whole-cell match replaces the cell");
		assert_eq!(m.replace("xx", "y"), "xx");
	}

	#[test]
	fn search_order_wraps_from_the_start_cell() {
		let s = |start, include, back| Search {
			sql: String::new(),
			encoding: None,
			cols: vec![1, 2],
			rows: 2,
			start,
			include,
			back,
		};
		let next: Vec<_> = order(&s((0, 1), false, false)).collect();
		assert_eq!(next, [(1, 0), (1, 1), (0, 0), (0, 1)]);
		let with: Vec<_> = order(&s((0, 1), true, false)).collect();
		assert_eq!(with[0], (0, 1));
		assert_eq!(with.len(), 4);
		let back: Vec<_> = order(&s((0, 1), false, true)).collect();
		assert_eq!(back, [(0, 0), (1, 1), (1, 0), (0, 1)]);
	}
}
