//! Find & Replace over a browse query (DB4S `TableBrowser::find`,
//! `SqliteTableModel::nextMatch`, `replaceInValue`).
//!
//! A [`Search`] names the query, the row values searched and where to
//! start; [`order`] walks its cells from there, wrapping once. On the
//! engine's side ([`find_next`]) the query is read page by page
//! ([`Pages`]), so rows a grid hasn't loaded are searched too, and cells
//! are matched with a [`Matcher`] in the dialect SQL `REGEXP` runs.

#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;

use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
use crate::sqlite::{
	Value,
	conn::Conn,
	regex::{Flags, Regex},
};

/// Rows a search reads per page.
#[cfg(not(target_arch = "wasm32"))]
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

/// The cells in search order from `search.start`, wrapping once
/// (row-major over `cols`; the start cell last unless `include`).
pub fn order(search: &Search) -> impl Iterator<Item = (usize, usize)> + '_ {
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

/// What a search looks for, compiled with the engine's regex (the one
/// SQL `REGEXP` runs, Perl syntax as DB4S's `QRegularExpression`).
#[cfg(not(target_arch = "wasm32"))]
pub struct Matcher {
	/// The pattern (escaped text unless a regular expression), anchored
	/// for whole cells.
	find:    Regex,
	/// Replacements expand Qt's `\N` groups (regular expressions only).
	expands: bool,
}

#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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

/// Pages of a search's query, read lazily.
#[cfg(not(target_arch = "wasm32"))]
pub struct Pages<'a> {
	/// The connection.
	conn:   &'a Conn,
	/// What is searched.
	search: &'a Search,
	/// The page held: its first row and rows.
	page:   Option<(usize, Vec<Vec<Value>>)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> Pages<'a> {
	/// Nothing read yet.
	pub const fn new(conn: &'a Conn, search: &'a Search) -> Self {
		Self { conn, search, page: None }
	}

	/// Row `r`'s values.
	pub fn row(&mut self, r: usize) -> crate::sqlite::Result<Option<&[Value]>> {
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
				.fetch(&self.search.sql, offset, limit, self.search.encoding())?;
			self.page = Some((start, rows.rows));
		}
		Ok(self
			.page
			.as_ref()
			.and_then(|(s, rows)| rows.get(r - s))
			.map(Vec::as_slice))
	}
}

/// The first match in search order: (row, row value).
#[cfg(not(target_arch = "wasm32"))]
pub fn find_next(
	conn: &Conn,
	search: &Search,
	matcher: &Matcher,
) -> crate::sqlite::Result<Option<(usize, usize)>> {
	if search.cols.is_empty() || search.rows == 0 {
		return Ok(None);
	}
	let encoding = search.encoding();
	let mut pages = Pages::new(conn, search);
	for (row, i) in order(search) {
		let col = search.cols[i];
		let Some(values) = pages.row(row)? else {
			continue;
		};
		if values
			.get(col)
			.and_then(|v| searchable(v, encoding))
			.is_some_and(|t| matcher.matches(&t))
		{
			return Ok(Some((row, col)));
		}
	}
	Ok(None)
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
