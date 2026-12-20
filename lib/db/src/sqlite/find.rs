//! Find & Replace over a browse query (DB4S `TableBrowser::find`,
//! `SqliteTableModel::nextMatch`, `replaceInValue`).
//!
//! A [`Search`] names the query, the row values searched and where to
//! start; [`runs`] gives its cells in order from there, wrapping once. On
//! the engine's side ([`find_next`]) each run is read by a statement of
//! its own, row by row ([`each_match`]), so rows a grid hasn't loaded are
//! searched too and the query does not run again for every page, and
//! cells are matched with a [`Matcher`] in the dialect SQL `REGEXP` runs.

use std::ops::Range;
#[cfg(native)]
use std::{borrow::Cow, ops::ControlFlow};

use serde::{Deserialize, Serialize};

#[cfg(native)]
use crate::sqlite::{
	Value,
	conn::Conn,
	regex::{Flags, Regex},
};

/// Rows a search back reads first, nearest its start.
#[cfg(native)]
const PAGE: usize = 2000;

/// The find options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Options {
	/// Match case.
	pub case:  bool,
	/// The whole cell must match.
	pub whole: bool,
	/// The text is a regular expression.
	pub regex: bool,
}

/// Where to look: the query, its searched values, the start and direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
	/// The browse query (rowid first).
	pub sql:      String,
	/// Its text encoding's label (`encoding_rs`), when not UTF-8.
	pub encoding: Option<String>,
	/// Row values searched, in order (0 is the rowid).
	pub cols:     Vec<usize>,
	/// Rows in the query.
	pub rows:     usize,
	/// The cell to start from (row, index into `cols`).
	pub start:    (usize, usize),
	/// Whether the start cell itself counts.
	pub include:  bool,
	/// Search backwards.
	pub back:     bool,
}

impl Search {
	/// The text encoding [`Search::encoding`] names.
	pub fn encoding(&self) -> Option<&'static encoding_rs::Encoding> {
		self
			.encoding
			.as_deref()
			.and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
	}
}

/// The cells in search order from `search.start`, as two runs.
///
/// Cells are numbered row-major over `cols`. A search walks the first run,
/// then the second (the wrap), each upwards, or downwards when it goes
/// back. The start cell comes last unless `include`.
pub fn runs(search: &Search) -> [Range<usize>; 2] {
	let width = search.cols.len();
	let total = search.rows * width;
	if total == 0 {
		return [0..0, 0..0];
	}
	let at = (search.start.0 * width + search.start.1) % total;
	if search.back {
		let end = at + usize::from(search.include);
		[0..end, end..total]
	} else {
		let from = at + usize::from(!search.include);
		[from..total, 0..from]
	}
}

/// What a search looks for, compiled with the engine's regex (the one
/// SQL `REGEXP` runs, Perl syntax as DB4S's `QRegularExpression`).
#[cfg(native)]
pub struct Matcher {
	/// The pattern (escaped text unless a regular expression), anchored
	/// for whole cells.
	find:    Regex,
	/// Replacements expand Qt's `\N` groups (regular expressions only).
	expands: bool,
}

#[cfg(native)]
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
#[cfg(native)]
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
#[cfg(native)]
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

/// A value as find reads it (`None`: `NULL` or binary, never matched).
#[cfg(native)]
pub fn searchable<'a>(
	value: &'a Value,
	encoding: Option<&'static encoding_rs::Encoding>,
) -> Option<Cow<'a, str>> {
	match value {
		Value::Null => None,
		v if crate::sqlite::data::value_is_binary(v, encoding) => None,
		v => Some(v.text()),
	}
}

/// Hands `visit` each match among `cells`, lowest first, until it breaks.
///
/// `cells` are cell numbers ([`runs`]), read by one statement, a row at a
/// time. `visit` gets the match's place (row, row value), its row's values
/// and its text.
#[cfg(native)]
pub fn each_match(
	conn: &Conn,
	search: &Search,
	matcher: &Matcher,
	cells: Range<usize>,
	mut visit: impl FnMut((usize, usize), &[Value], &str) -> ControlFlow<()>,
) -> crate::sqlite::Result<()> {
	if cells.is_empty() {
		return Ok(());
	}
	let width = search.cols.len();
	let encoding = search.encoding();
	let rows = cells.start / width..cells.end.div_ceil(width);
	let (offset, limit) = (
		u64::try_from(rows.start).unwrap_or(u64::MAX),
		u64::try_from(rows.len()).unwrap_or(u64::MAX),
	);
	let mut row = rows.start;
	conn.fetch_each(&search.sql, offset, limit, encoding, &mut |values| {
		for (i, &col) in search.cols.iter().enumerate() {
			if cells.contains(&(row * width + i))
				&& let Some(text) = values.get(col).and_then(|v| searchable(v, encoding))
				&& matcher.matches(&text)
				&& visit((row, col), &values, &text).is_break()
			{
				return ControlFlow::Break(());
			}
		}
		row += 1;
		ControlFlow::Continue(())
	})
}

/// The first match in search order: (row, row value).
#[cfg(native)]
pub fn find_next(
	conn: &Conn,
	search: &Search,
	matcher: &Matcher,
) -> crate::sqlite::Result<Option<(usize, usize)>> {
	let width = search.cols.len();
	for run in runs(search) {
		// A search back wants the run's last match, which only reading the
		// run to its end tells: the `PAGE` rows nearest the end go first,
		// where the match usually is, and the rest only when they have none.
		let near = if search.back && !run.is_empty() {
			(run.end.div_ceil(width).saturating_sub(PAGE) * width).max(run.start)
		} else {
			run.start
		};
		for part in [near..run.end, run.start..near] {
			let mut found = None;
			each_match(conn, search, matcher, part, |at, _, _| {
				found = Some(at);
				if search.back {
					ControlFlow::Continue(())
				} else {
					ControlFlow::Break(())
				}
			})?;
			if found.is_some() {
				return Ok(found);
			}
		}
	}
	Ok(None)
}

#[cfg(test)]
mod tests {
	use super::{Matcher, Options, Search, runs};

	/// The cells of `search` in order, as (row, index into `cols`).
	fn order(search: &Search) -> impl Iterator<Item = (usize, usize)> {
		let width = search.cols.len();
		let mut cells = Vec::new();
		for run in runs(search) {
			if search.back {
				cells.extend(run.rev());
			} else {
				cells.extend(run);
			}
		}
		cells
			.into_iter()
			.map(move |cell| (cell / width, cell % width))
	}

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
