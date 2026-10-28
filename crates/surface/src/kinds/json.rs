//! `json` (`docs/src/elements/data.md`): `value` (any JSON) drawn as a
//! [`data`](super::data) `tree` whose items [`items`] builds from the value.
//!
//! - The value's top-level entries are the tree's roots (a scalar root is one
//!   row); a row reads `key: value`, array indices bare, dim and right-aligned
//!   like line numbers.
//! - A container whose one-line form fits [`INLINE`] characters is a leaf
//!   showing it whole (`0: [[3, "vt"], 98]`). A larger one is a folding row
//!   with a preview (`{name: "batch", ts: 62.5, args: {…}}`, `(30) [{…}, …]`),
//!   the first `open` levels of them expanded; a click anywhere on its row
//!   folds or unfolds it, locally, with no event to the program.
//! - A multi-line string is a folding row of its first line and line count, its
//!   lines as children.
//!
//! Item ids are the entries' JSON pointers, so folds survive a changed value.
//! [`ITEMS`] items at most; the rest of a container shows as `… N more`.

use serde_json::{Value, json};

/// Characters a container's one-line form may take to show whole on its row.
const INLINE: usize = 60;
/// Characters of a folded container's preview before `…` (the row clips the
/// rest).
const PREVIEW: usize = 100;
/// Characters a container nested in a preview may take before it reads `{…}`.
const NESTED: usize = 20;
/// Characters of a string kept in a preview.
const PREVIEW_STRING: usize = 40;
/// Characters of a string line kept on its row.
const LINE: usize = 2000;
/// Items built before the rest of a container folds into `… N more`.
const ITEMS: usize = 20_000;

/// Span styles: omp's syntax tokens, as `code` blocks color them.
const PUNCT: &str = "muted";
const KEY: &str = "muted";
const INDEX: &str = "dim";
const STRING: &str = "syntaxString";
const NUMBER: &str = "syntaxNumber";
const KEYWORD: &str = "syntaxKeyword";
const NOTE: &str = "dim";

/// The `tree` items of `value` with containers `open` levels deep expanded.
pub fn items(value: &Value, open: usize) -> Vec<Value> {
	let mut b = Builder { open, budget: ITEMS };
	match value {
		Value::Array(a) if a.is_empty() => vec![leaf("", vec![("[]".into(), NOTE)])],
		Value::Object(o) if o.is_empty() => vec![leaf("", vec![("{}".into(), NOTE)])],
		Value::Array(_) | Value::Object(_) => b.entries(value, "", 0),
		scalar => vec![b.entry(Vec::new(), scalar, String::new(), 0)],
	}
}

/// Styled runs of one row's label.
type Runs = Vec<(String, &'static str)>;

/// A label item without children.
fn leaf(id: &str, runs: Runs) -> Value {
	json!({ "id": id, "label": spans(runs) })
}

/// Runs as wire spans.
fn spans(runs: Runs) -> Value {
	runs
		.into_iter()
		.map(|(t, s)| json!({ "t": t, "s": s }))
		.collect()
}

/// Builds items depth first within the [`ITEMS`] budget.
struct Builder {
	/// Levels of containers that start expanded.
	open:   usize,
	/// Items left to build.
	budget: usize,
}

impl Builder {
	/// The items of a container's entries (`path` its pointer, `depth` the
	/// entries' level).
	fn entries(&mut self, value: &Value, path: &str, depth: usize) -> Vec<Value> {
		let total = value
			.as_array()
			.map(Vec::len)
			.or_else(|| value.as_object().map(|o| o.len()))
			.unwrap_or(0);
		let width = total.saturating_sub(1).to_string().len();
		let indexed = value
			.as_array()
			.into_iter()
			.flatten()
			.enumerate()
			.map(|(i, item)| ((format!("{i:>width$}"), INDEX), item, format!("{path}/{i}")));
		let keyed = value
			.as_object()
			.into_iter()
			.flatten()
			.map(|(k, item)| ((k.clone(), KEY), item, format!("{path}/{}", pointer(k))));
		let mut out = Vec::with_capacity(total.min(self.budget + 1));
		for (i, (key, item, id)) in indexed.chain(keyed).enumerate() {
			if self.budget == 0 {
				out.push(leaf(&format!("{path}~3"), vec![(format!("… {} more", total - i), NOTE)]));
				break;
			}
			out.push(self.entry(vec![key], item, id, depth));
		}
		out
	}

	/// The item of one entry: `key` (empty for a scalar root) and its value.
	fn entry(&mut self, key: Runs, value: &Value, id: String, depth: usize) -> Value {
		self.budget = self.budget.saturating_sub(1);
		let mut label = key;
		if !label.is_empty() {
			label.push((": ".into(), PUNCT));
		}
		if let Some(whole) = inline(value, INLINE) {
			label.extend(whole);
			return leaf(&id, label);
		}
		match value {
			Value::Array(_) | Value::Object(_) => {
				label.extend(preview(value));
				let children = self.entries(value, &id, depth + 1);
				json!({ "id": id, "label": spans(label), "open": depth < self.open, "children": children })
			},
			Value::String(s) if s.contains('\n') => {
				let lines: Vec<&str> = s.split('\n').map(|l| l.trim_end_matches('\r')).collect();
				label.push((format!("\"{}…\"", clip(lines[0], LINE)), STRING));
				label.push((format!(" {} lines", lines.len()), NOTE));
				let mut children = Vec::with_capacity(lines.len());
				for (i, line) in lines.iter().enumerate() {
					if self.budget == 0 {
						children.push(leaf(&format!("{id}~3"), vec![(
							format!("… {} more lines", lines.len() - i),
							NOTE,
						)]));
						break;
					}
					self.budget -= 1;
					children.push(leaf(&format!("{id}~2{i}"), vec![(clip(line, LINE), STRING)]));
				}
				json!({ "id": id, "label": spans(label), "open": false, "children": children })
			},
			Value::String(s) => {
				label.push((quoted(&clip(s, LINE)), STRING));
				leaf(&id, label)
			},
			scalar => {
				label.push(scalar_run(scalar));
				leaf(&id, label)
			},
		}
	}
}

/// `key` escaped as a JSON pointer token. Item ids add `~2` (a string's
/// line) and `~3` (a `… more` row), which no escaped token contains.
fn pointer(key: &str) -> String {
	key.replace('~', "~0").replace('/', "~1")
}

/// `s` cut to `max` characters, `…` marking the cut.
fn clip(s: &str, max: usize) -> String {
	match s.char_indices().nth(max) {
		Some((at, _)) => format!("{}…", &s[..at]),
		None => s.to_owned(),
	}
}

/// `s` as a JSON string literal.
fn quoted(s: &str) -> String {
	Value::from(s).to_string()
}

/// A number, boolean or null as its JSON text.
fn scalar_run(value: &Value) -> (String, &'static str) {
	let style = if value.is_number() { NUMBER } else { KEYWORD };
	(value.to_string(), style)
}

/// An object key in a one-line form: bare when ASCII word characters, `$`
/// or `-`, else quoted.
fn inline_key(key: &str) -> String {
	let bare = !key.is_empty()
		&& key
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '-'));
	if bare { key.to_owned() } else { quoted(key) }
}

/// A one-line form being built, as styled runs.
#[derive(Default)]
struct Line {
	runs: Runs,
	len:  usize,
}

impl Line {
	/// Appends `text`, merged into the last run when `style` matches.
	fn push(&mut self, text: &str, style: &'static str) {
		self.len += text.chars().count();
		match self.runs.last_mut() {
			Some((run, last)) if *last == style => run.push_str(text),
			_ => self.runs.push((text.to_owned(), style)),
		}
	}

	/// Appends `value` whole; `None` once the line passes `max` characters.
	/// Every container pushes a bracket before descending, so the cap also
	/// bounds the depth.
	fn whole(&mut self, value: &Value, max: usize) -> Option<()> {
		match value {
			Value::Array(items) => {
				self.push("[", PUNCT);
				for (i, item) in items.iter().enumerate() {
					if i > 0 {
						self.push(", ", PUNCT);
					}
					self.whole(item, max)?;
				}
				self.push("]", PUNCT);
			},
			Value::Object(map) => {
				self.push("{", PUNCT);
				for (i, (key, item)) in map.iter().enumerate() {
					if i > 0 {
						self.push(", ", PUNCT);
					}
					self.push(&inline_key(key), KEY);
					self.push(": ", PUNCT);
					self.whole(item, max)?;
				}
				self.push("}", PUNCT);
			},
			Value::String(s) => self.push(&quoted(s), STRING),
			scalar => {
				let (text, style) = scalar_run(scalar);
				self.push(&text, style);
			},
		}
		(self.len <= max).then_some(())
	}

	/// Before a preview's entry `i`: its separator, or `…` and `false` once
	/// the line passes [`PREVIEW`].
	fn more(&mut self, i: usize) -> bool {
		if i > 0 {
			self.push(", ", PUNCT);
		}
		if self.len > PREVIEW {
			self.push("…", PUNCT);
			return false;
		}
		true
	}

	/// Appends a value nested in a preview: whole when short, `{…}`/`[…]`
	/// for a longer container, a long string cut.
	fn nested(&mut self, value: &Value) {
		match value {
			Value::Array(_) | Value::Object(_) => match inline(value, NESTED) {
				Some(runs) => runs.iter().for_each(|(t, s)| self.push(t, s)),
				None => self.push(if value.is_array() { "[…]" } else { "{…}" }, PUNCT),
			},
			Value::String(s) => self.push(&quoted(&clip(s, PREVIEW_STRING)), STRING),
			scalar => {
				let (text, style) = scalar_run(scalar);
				self.push(&text, style);
			},
		}
	}
}

/// A container's one-line form when it fits `max` characters.
fn inline(value: &Value, max: usize) -> Option<Runs> {
	if !value.is_array() && !value.is_object() {
		return None;
	}
	let mut line = Line::default();
	line.whole(value, max)?;
	Some(line.runs)
}

/// A folded container's preview: its entries with nested containers and
/// strings shortened, `…` after [`PREVIEW`] characters; arrays lead with
/// their length.
fn preview(value: &Value) -> Runs {
	let mut line = Line::default();
	match value {
		Value::Array(items) => {
			line.push(&format!("({}) ", items.len()), NOTE);
			line.push("[", PUNCT);
			for (i, item) in items.iter().enumerate() {
				if !line.more(i) {
					break;
				}
				line.nested(item);
			}
			line.push("]", PUNCT);
		},
		Value::Object(map) => {
			line.push("{", PUNCT);
			for (i, (key, item)) in map.iter().enumerate() {
				if !line.more(i) {
					break;
				}
				line.push(&inline_key(key), KEY);
				line.push(": ", PUNCT);
				line.nested(item);
			}
			line.push("}", PUNCT);
		},
		_ => {},
	}
	line.runs
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The top-level rows: label text, whether they fold, and whether open.
	fn rows(value: &Value, open: usize) -> Vec<(String, bool, bool)> {
		items(value, open)
			.iter()
			.map(|item| {
				let text = item["label"]
					.as_array()
					.expect("spans")
					.iter()
					.filter_map(|s| s["t"].as_str())
					.collect();
				let folds = item.get("children").is_some();
				(text, folds, item["open"].as_bool() == Some(true))
			})
			.collect()
	}

	#[test]
	fn small_containers_show_whole_with_bare_aligned_indices() {
		let counts: Vec<Value> = (0..11).map(|i| json!([[i, "vt"], 98])).collect();
		let rows = rows(&Value::Array(counts), 0);
		assert_eq!(rows[0], (r#" 0: [[0, "vt"], 98]"#.to_owned(), false, false));
		assert_eq!(rows[10].0, r#"10: [[10, "vt"], 98]"#);
		assert_eq!(
			self::rows(&json!({"args": {"stream": 0, "line count": 70, "empty": []}}), 0)[0].0,
			r#"args: {stream: 0, "line count": 70, empty: []}"#
		);
	}

	#[test]
	fn a_container_past_the_inline_budget_folds_to_a_preview() {
		let fits = "x".repeat(INLINE - 4);
		let rows = rows(&json!([[fits], [format!("{fits}x")]]), 0);
		assert_eq!(rows[0], (format!(r#"0: ["{fits}"]"#), false, false));
		assert_eq!(rows[1], (format!(r#"1: (1) ["{}…"]"#, &fits[..PREVIEW_STRING]), true, false));
		let span = json!({"name": "highlight_batch", "args": {"stream": 0, "start": 0, "lines": 70}, "ts": 62.5});
		assert_eq!(
			self::rows(&json!({"span": span}), 0)[0].0,
			r#"span: {name: "highlight_batch", args: {…}, ts: 62.5}"#
		);
	}

	#[test]
	fn open_levels_expand_containers_and_ids_are_pointers() {
		let wide = "y".repeat(INLINE);
		let value = json!({"a/b": {"c": {"d": wide, "e": wide}, "f": wide}});
		assert!(!rows(&value, 0)[0].2);
		let items = items(&value, 1);
		assert_eq!(items[0]["id"], "/a~1b");
		assert_eq!(items[0]["open"], true);
		let c = &items[0]["children"][0];
		assert_eq!((c["id"].as_str(), c["open"].as_bool()), (Some("/a~1b/c"), Some(false)));
	}

	#[test]
	fn multi_line_strings_fold_into_their_lines() {
		let rows = rows(&json!({"log": "one\ntwo\nthree"}), 0);
		assert_eq!(rows[0], (r#"log: "one…" 3 lines"#.to_owned(), true, false));
		let items = items(&json!("a\nb"), 0);
		let lines: Vec<_> = items[0]["children"]
			.as_array()
			.expect("lines")
			.iter()
			.map(|l| l["label"][0]["t"].as_str().unwrap_or(""))
			.collect();
		assert_eq!(lines, ["a", "b"]);
	}

	#[test]
	fn scalars_and_empty_roots_are_one_row() {
		assert_eq!(rows(&json!(3), 0), [("3".to_owned(), false, false)]);
		assert_eq!(rows(&json!([]), 0), [("[]".to_owned(), false, false)]);
		assert_eq!(rows(&json!({}), 0), [("{}".to_owned(), false, false)]);
	}

	#[test]
	fn the_item_budget_folds_the_rest_into_more() {
		let big = Value::Array((0..ITEMS + 5).map(|i| json!(i)).collect());
		let rows = rows(&big, 0);
		assert_eq!(rows.len(), ITEMS + 1);
		assert_eq!(rows[ITEMS].0, "… 5 more");
	}
}
