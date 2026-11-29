//! `application/json` outputs as a compact collapsible tree: one mono row
//! per value, keys `--t2`, strings, numbers, booleans and null tinted; the
//! first two levels open, a click on a container row folds or unfolds it,
//! and containers list [`PAGE`] children at a time.

use std::{cell::RefCell, rc::Rc};

use serde_json::Value;
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_ui::{EventKind, InlineStyle, NodeId, Tag, Ui};

use crate::view::Tern;

/// Children a container lists before a "more" row.
pub const PAGE: usize = 100;

/// Levels open by default.
const OPEN_LEVELS: usize = 2;

/// What one row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
	/// A container's first row: open (its children follow, then a
	/// [`Row::Close`]) or folded (one row with its size).
	Open {
		/// Depth (0 for the root).
		depth: usize,
		/// Its key or index in its parent.
		key:   Option<String>,
		/// Its path (JSON pointer).
		path:  String,
		/// Whether it is an array.
		array: bool,
		/// Its children.
		count: usize,
		/// Its children follow.
		open:  bool,
	},
	/// A container's closing bracket.
	Close {
		/// Depth of the container.
		depth: usize,
		/// Whether it is an array.
		array: bool,
	},
	/// A scalar.
	Leaf {
		/// Depth.
		depth: usize,
		/// Its key or index in its parent.
		key:   Option<String>,
		/// Its JSON text.
		text:  String,
		/// Its tint: `str`, `num`, `bool` or `null`.
		class: &'static str,
	},
	/// Children of an open container not listed yet.
	More {
		/// Depth of the children.
		depth:  usize,
		/// The container's path.
		path:   String,
		/// How many are not listed.
		hidden: usize,
	},
}

/// What the viewer remembers between renders.
#[derive(Default)]
struct State {
	/// Paths folded or unfolded against the default.
	flipped: HashSet<String>,
	/// Paths listing more than [`PAGE`] children.
	limits:  HashMap<String, usize>,
}

impl State {
	/// Whether the container at `path`, `depth` deep, is open.
	fn open(&self, path: &str, depth: usize) -> bool {
		(depth < OPEN_LEVELS) != self.flipped.contains(path)
	}

	/// How many children the container at `path` lists.
	fn limit(&self, path: &str) -> usize {
		self.limits.get(path).copied().unwrap_or(PAGE)
	}
}

/// The rows of `value` with containers open as `open(path, depth)` says,
/// listing `limit(path)` children each.
pub fn flatten(
	value: &Value,
	open: &dyn Fn(&str, usize) -> bool,
	limit: &dyn Fn(&str) -> usize,
) -> Vec<Row> {
	let mut rows = Vec::new();
	walk(value, None, String::new(), 0, open, limit, &mut rows);
	rows
}

/// Appends the rows of `value` (at `path`, `depth` deep, under `key`).
fn walk(
	value: &Value,
	key: Option<String>,
	path: String,
	depth: usize,
	open: &dyn Fn(&str, usize) -> bool,
	limit: &dyn Fn(&str) -> usize,
	rows: &mut Vec<Row>,
) {
	let (array, count) = match value {
		Value::Array(a) => (true, a.len()),
		Value::Object(o) => (false, o.len()),
		_ => {
			let (text, class) = match value {
				Value::String(_) => (value.to_string(), "str"),
				Value::Number(n) => (n.to_string(), "num"),
				Value::Bool(b) => (b.to_string(), "bool"),
				_ => (String::from("null"), "null"),
			};
			rows.push(Row::Leaf { depth, key, text, class });
			return;
		},
	};
	let is_open = count > 0 && open(&path, depth);
	rows.push(Row::Open { depth, key, path: path.clone(), array, count, open: is_open });
	if !is_open {
		return;
	}
	let shown = limit(&path).min(count);
	let child = |k: &str| format!("{path}/{}", k.replace('~', "~0").replace('/', "~1"));
	match value {
		Value::Array(items) => {
			for (i, item) in items.iter().take(shown).enumerate() {
				let k = i.to_string();
				walk(item, Some(k.clone()), child(&k), depth + 1, open, limit, rows);
			}
		},
		Value::Object(map) => {
			for (k, item) in map.iter().take(shown) {
				walk(item, Some(k.clone()), child(k), depth + 1, open, limit, rows);
			}
		},
		_ => {},
	}
	if shown < count {
		rows.push(Row::More { depth: depth + 1, path, hidden: count - shown });
	}
	rows.push(Row::Close { depth, array });
}

/// Mounts the tree of `value` under `parent`; returns its root.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, value: Value) -> NodeId {
	let root = ui.create(Tag::Div);
	ui.add_class(root, "nbo-json");
	ui.set_attr(root, "role", "tree");
	ui.append(parent, root);
	let state = Rc::new(RefCell::new(State::default()));
	let value = Rc::new(value);
	render(ui, root, &value, &state.borrow());
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev| {
		let Some(row) = app.ui.closest(ev.target, ".nbo-jrow[data-path]") else {
			return;
		};
		let Some(path) = app
			.ui
			.attr(row, "data-path")
			.and_then(|v| v.text())
			.map(|p| p.to_string())
		else {
			return;
		};
		{
			let mut s = state.borrow_mut();
			if app.ui.has_class(row, "more") {
				let next = s.limit(&path) + PAGE;
				s.limits.insert(path, next);
			} else if !s.flipped.remove(&path) {
				s.flipped.insert(path);
			}
		}
		render(&mut app.ui, root, &value, &state.borrow());
		ev.stop();
	});
	root
}

/// Rebuilds the rows under `root`.
fn render(ui: &mut Ui<Tern>, root: NodeId, value: &Value, state: &State) {
	ui.clear_children(root);
	let rows = flatten(value, &|p, d| state.open(p, d), &|p| state.limit(p));
	for row in rows {
		let el = ui.create(Tag::Div);
		ui.add_class(el, "nbo-jrow");
		let depth = match &row {
			Row::Open { depth, .. }
			| Row::Close { depth, .. }
			| Row::Leaf { depth, .. }
			| Row::More { depth, .. } => *depth,
		};
		ui.set_style(el, InlineStyle::new().with_var("--d", depth));
		match row {
			Row::Open { key, path, array, count, open, .. } => {
				ui.set_attr(el, "data-path", path);
				ui.set_attr(el, "role", "treeitem");
				ui.set_attr(el, "aria-expanded", if open { "true" } else { "false" });
				ui.add_class(el, "box");
				ui.toggle_class(el, "open", open);
				let caret = span(ui, el, "car", "");
				ui.set_attr(caret, "aria-hidden", "true");
				label(ui, el, key.as_deref());
				let (a, b) = if array { ("[", "]") } else { ("{", "}") };
				if open {
					span(ui, el, "p", a);
				} else {
					span(ui, el, "p", &format!("{a}{}{b}", if count > 0 { "…" } else { "" }));
					let noun = match (array, count) {
						(true, 1) => "item",
						(true, _) => "items",
						(false, 1) => "key",
						(false, _) => "keys",
					};
					span(
						ui,
						el,
						"m",
						&tr!(
							"blocks.notebook.count_noun",
							count = count,
							noun = stencil_i18n::Arg::display(&noun)
						),
					);
				}
			},
			Row::Close { array, .. } => {
				span(ui, el, "p", if array { "]" } else { "}" });
			},
			Row::Leaf { key, text, class, .. } => {
				label(ui, el, key.as_deref());
				span(ui, el, class, &text);
			},
			Row::More { path, hidden, .. } => {
				ui.set_attr(el, "data-path", path);
				ui.add_class(el, "more");
				span(ui, el, "m", &format!("{} more…", hidden.min(PAGE)));
				if hidden > PAGE {
					span(
						ui,
						el,
						"m",
						&tr!("blocks.notebook.of_hidden", hidden = stencil_i18n::Arg::display(&hidden)),
					);
				}
			},
		}
		ui.append(root, el);
	}
}

/// Appends a `span` of `class` holding `text`.
fn span(ui: &mut Ui<Tern>, parent: NodeId, class: &str, text: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	if !text.is_empty() {
		ui.append_text(el, text);
	}
	ui.append(parent, el);
	el
}

/// Appends a row's key (`key: `), when it has one.
fn label(ui: &mut Ui<Tern>, parent: NodeId, key: Option<&str>) {
	if let Some(key) = key {
		span(ui, parent, "k", key);
		span(ui, parent, "c", ":");
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn rows(value: &Value, flipped: &[&str]) -> Vec<Row> {
		let state = State {
			flipped: flipped.iter().map(|s| (*s).to_owned()).collect(),
			limits:  HashMap::default(),
		};
		flatten(value, &|p, d| state.open(p, d), &|p| state.limit(p))
	}

	#[test]
	fn first_two_levels_open() {
		let v = json!({"a": {"b": {"c": 1}}, "n": null});
		let r = rows(&v, &[]);
		assert!(matches!(&r[0], Row::Open { depth: 0, open: true, count: 2, .. }));
		assert!(matches!(&r[1], Row::Open { depth: 1, open: true, key: Some(k), .. } if k == "a"));
		assert!(
			matches!(&r[2], Row::Open { depth: 2, open: false, count: 1, path, .. } if path == "/a/b")
		);
		assert!(matches!(&r[3], Row::Close { depth: 1, array: false }));
		assert!(matches!(&r[4], Row::Leaf { class: "null", .. }));
		assert!(matches!(&r[5], Row::Close { depth: 0, .. }));
		assert_eq!(r.len(), 6);
	}

	#[test]
	fn flipping_folds_and_unfolds() {
		let v = json!({"a": {"b": {"c": "x"}}});
		assert_eq!(rows(&v, &[""]).len(), 1);
		let deep = rows(&v, &["/a/b"]);
		assert!(
			deep
				.iter()
				.any(|r| matches!(r, Row::Leaf { text, class: "str", .. } if text == "\"x\""))
		);
	}

	#[test]
	fn pointer_paths_escape_and_pages_cap() {
		let v = json!({"a/b": [0, 1]});
		let r = rows(&v, &["/a~1b"]);
		assert!(matches!(&r[1], Row::Open { path, open: false, .. } if path == "/a~1b"));
		let long = Value::Array((0..250).map(Value::from).collect());
		let r = rows(&long, &[]);
		assert_eq!(r.iter().filter(|r| matches!(r, Row::Leaf { .. })).count(), PAGE);
		assert!(matches!(&r[r.len() - 2], Row::More { hidden: 150, .. }));
		let empty = rows(&json!([]), &[]);
		assert!(matches!(&empty[..], [Row::Open { open: false, count: 0, .. }]));
	}
}
