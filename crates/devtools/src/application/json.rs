//! [`JsonTree`]: a collapsible JSON viewer (Chrome's object preview).
//!
//! Objects and arrays fold (`aria-expanded`), large ones show
//! their children a page at a time ("Show 100 more"), and every row offers
//! Copy value and Copy path (`$.items[3].name`).
//!
//! It owns no handlers: its host routes clicks inside [`JsonTree::root`] to
//! [`JsonTree::click`] and applies the [`JsonAction`] it returns.

use std::{
	collections::{HashMap, HashSet},
	fmt::Write as _,
};

use serde_json::Value as Json;
use stencil_ui::{NodeId, Tag, Ui};

/// Children a folded-open object or array shows per page.
pub const PAGE: usize = 100;

/// Indent per level in CSS px.
const INDENT: f32 = 14.0;

/// Longest preview of a string value before it elides.
const PREVIEW: usize = 120;

/// What a click in the tree asks of its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonAction {
	/// Copy this text to the clipboard.
	Copy(String),
	/// The tree changed shape: render it again.
	Render,
}

/// A JSON viewer's state.
#[derive(Debug)]
pub struct JsonTree {
	/// The `role=tree` element rows go into.
	pub root: NodeId,
	/// Open containers by JSON pointer (`""` is the root, open by default).
	open:     HashSet<String>,
	/// Children shown per open container beyond the first page.
	shown:    HashMap<String, usize>,
	/// The value shown.
	value:    Json,
	/// It was rendered since the value or the folding changed.
	fresh:    bool,
}

impl JsonTree {
	/// An empty viewer: a `role=tree` labeled `label` under `parent`.
	pub fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId, label: &str) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "dt-json");
		ui.add_class(root, "dt-code");
		ui.set_attr(root, "role", "tree");
		ui.set_attr(root, "aria-label", label.to_owned());
		ui.append(parent, root);
		let mut open = HashSet::new();
		open.insert(String::new());
		Self { root, open, shown: HashMap::new(), value: Json::Null, fresh: false }
	}

	/// Shows `value` (renders only when it differs from the one shown).
	pub fn set<A: 'static>(&mut self, ui: &mut Ui<A>, value: &Json) {
		if self.fresh && self.value == *value {
			return;
		}
		value.clone_into(&mut self.value);
		self.render(ui);
	}

	/// Rebuilds the rows.
	pub fn render<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.fresh = true;
		ui.clear_children(self.root);
		let mut rows = Vec::new();
		flatten(&self.value, None, String::new(), 0, &self.open, &self.shown, &mut rows);
		for row in rows {
			row.mount(ui, self.root);
		}
	}

	/// A click on `target` inside the tree: folds, pages or copies.
	pub fn click<A: 'static>(&mut self, ui: &Ui<A>, target: NodeId) -> Option<JsonAction> {
		let row = ui.closest(target, "[data-ptr]")?;
		let ptr = ui.attr(row, "data-ptr").and_then(|v| v.text())?.to_string();
		if let Some(button) = ui.closest(target, "[data-act]") {
			let act = ui
				.attr(button, "data-act")
				.and_then(|v| v.text())?
				.to_string();
			let value = self.value.pointer(&ptr)?;
			return match act.as_str() {
				"value" => {
					Some(JsonAction::Copy(serde_json::to_string_pretty(value).unwrap_or_default()))
				},
				"path" => Some(JsonAction::Copy(path(&ptr))),
				"more" => {
					*self.shown.entry(ptr).or_insert(0) += PAGE;
					Some(JsonAction::Render)
				},
				_ => None,
			};
		}
		let value = self.value.pointer(&ptr)?;
		if !is_container(value) {
			return None;
		}
		if !self.open.remove(&ptr) {
			self.open.insert(ptr);
		}
		Some(JsonAction::Render)
	}

	/// Folds open every container down to `depth` levels.
	pub fn expand_to(&mut self, depth: usize) {
		fn walk(v: &Json, ptr: String, depth: usize, open: &mut HashSet<String>) {
			if depth == 0 || !is_container(v) {
				return;
			}
			for (key, child) in entries(v).take(PAGE) {
				walk(child, format!("{ptr}/{}", escape(&key)), depth - 1, open);
			}
			open.insert(ptr);
		}
		walk(&self.value, String::new(), depth, &mut self.open);
		self.fresh = false;
	}
}

/// One row to mount.
enum Line {
	/// A value: key, preview, pointer, depth, container state.
	Value {
		/// The key (`None` at the root).
		key:   Option<String>,
		/// Its JSON pointer.
		ptr:   String,
		/// Nesting depth.
		depth: usize,
		/// The preview text.
		text:  String,
		/// Its kind (CSS class: `str`, `num`, `bool`, `null`, `obj`).
		kind:  &'static str,
		/// Open / closed for containers.
		open:  Option<bool>,
	},
	/// "Show N more" under a container.
	More {
		/// The container's pointer.
		ptr:   String,
		/// Nesting depth of the children.
		depth: usize,
		/// Children not shown yet.
		left:  usize,
	},
}

impl Line {
	/// Appends this row's elements to `root`.
	fn mount<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "dt-json-row");
		ui.set_attr(row, "role", "treeitem");
		let span = |ui: &mut Ui<A>, parent: NodeId, class: &str, text: &str| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			if !text.is_empty() {
				ui.append_text(s, text);
			}
			ui.append(parent, s);
			s
		};
		match self {
			Self::Value { key, ptr, depth, text, kind, open } => {
				ui.set_attr(row, "data-ptr", ptr);
				ui.set_attr(row, "aria-level", (depth + 1).to_string());
				ui.set_style(row, format!("padding-left:{}px", INDENT.mul_add(precision(depth), 4.0)));
				let tw = span(ui, row, "dt-tw", "");
				ui.set_attr(tw, "aria-hidden", "true");
				if let Some(open) = open {
					ui.add_class(tw, "kids");
					ui.toggle_class(tw, "open", open);
					ui.set_attr(row, "aria-expanded", if open { "true" } else { "false" });
				}
				if let Some(key) = &key {
					span(ui, row, "dt-json-key", key);
					span(ui, row, "dt-json-colon", ":");
				}
				let v = span(ui, row, "dt-json-val", &text);
				ui.add_class(v, kind);
				span(ui, row, "dt-fill", "");
				for (act, label) in [("value", "Copy value"), ("path", "Copy path")] {
					let b = ui.create(Tag::Button);
					ui.add_class(b, "dt-json-act");
					ui.set_attr(b, "data-act", act);
					ui.set_attr(b, "title", label);
					ui.set_attr(b, "aria-label", label);
					ui.append_text(b, if act == "value" { "{}" } else { "$" });
					ui.append(row, b);
				}
			},
			Self::More { ptr, depth, left } => {
				ui.set_attr(row, "data-ptr", ptr);
				ui.set_style(row, format!("padding-left:{}px", INDENT.mul_add(precision(depth), 20.0)));
				let b = ui.create(Tag::Button);
				ui.add_class(b, "dt-json-more");
				ui.add_class(b, "dt-link");
				ui.set_attr(b, "data-act", "more");
				ui.append_text(b, &format!("Show {} more ({left} left)", left.min(PAGE)));
				ui.append(row, b);
			},
		}
		ui.append(root, row);
	}
}

/// `n` as px arithmetic (depths stay tiny).
fn precision(n: usize) -> f32 {
	u16::try_from(n).map_or(f32::MAX, f32::from)
}

/// Whether `v` is an object or array with something to unfold.
fn is_container(v: &Json) -> bool {
	match v {
		Json::Object(m) => !m.is_empty(),
		Json::Array(a) => !a.is_empty(),
		_ => false,
	}
}

/// A container's children with their keys (indices for arrays).
fn entries(v: &Json) -> Box<dyn Iterator<Item = (String, &Json)> + '_> {
	match v {
		Json::Object(map) => Box::new(map.iter().map(|(k, v)| (k.clone(), v))),
		Json::Array(items) => Box::new(items.iter().enumerate().map(|(i, v)| (i.to_string(), v))),
		_ => Box::new(std::iter::empty()),
	}
}

/// Escapes a key for a JSON pointer.
fn escape(key: &str) -> String {
	key.replace('~', "~0").replace('/', "~1")
}

/// A JSON pointer as a `JSONPath` (`/items/3/name` → `$.items[3].name`).
pub fn path(ptr: &str) -> String {
	let mut out = String::from("$");
	for seg in ptr.split('/').skip(1) {
		let seg = seg.replace("~1", "/").replace("~0", "~");
		if seg.parse::<usize>().is_ok() {
			let _ = write!(out, "[{seg}]");
		} else if !seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_') {
			out.push('.');
			out.push_str(&seg);
		} else {
			let _ = write!(out, "[{}]", Json::String(seg));
		}
	}
	out
}

/// A one-line preview of `v`.
fn preview(v: &Json) -> (String, &'static str) {
	match v {
		Json::Null => ("null".to_owned(), "null"),
		Json::Bool(b) => (b.to_string(), "bool"),
		Json::Number(n) => (n.to_string(), "num"),
		Json::String(s) => {
			let mut text: String = s.chars().take(PREVIEW).collect();
			if text.len() < s.len() {
				text.push('…');
			}
			(format!("\"{text}\""), "str")
		},
		Json::Array(items) => (format!("Array({})", items.len()), "obj"),
		Json::Object(map) => {
			let keys: Vec<&str> = map.keys().take(4).map(String::as_str).collect();
			let more = if map.len() > 4 { ", …" } else { "" };
			(format!("{{{}{more}}}", keys.join(", ")), "obj")
		},
	}
}

/// Flattens `v` into rows, children of open containers paged.
fn flatten(
	v: &Json,
	key: Option<String>,
	ptr: String,
	depth: usize,
	open: &HashSet<String>,
	shown: &HashMap<String, usize>,
	out: &mut Vec<Line>,
) {
	let (text, kind) = preview(v);
	let container = is_container(v);
	let is_open = container && open.contains(&ptr);
	out.push(Line::Value {
		key,
		ptr: ptr.clone(),
		depth,
		text,
		kind,
		open: container.then_some(is_open),
	});
	if !is_open {
		return;
	}
	let len = match v {
		Json::Object(m) => m.len(),
		Json::Array(a) => a.len(),
		_ => 0,
	};
	let limit = PAGE + shown.get(&ptr).copied().unwrap_or(0);
	for (k, child) in entries(v).take(limit) {
		let child_ptr = format!("{ptr}/{}", escape(&k));
		flatten(child, Some(k), child_ptr, depth + 1, open, shown, out);
	}
	if len > limit {
		out.push(Line::More { ptr, depth: depth + 1, left: len - limit });
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;
	use stencil_ui::Ui;

	use super::{JsonAction, JsonTree, PAGE, path};

	#[test]
	fn large_arrays_page_and_rows_fold_and_copy() {
		let mut ui = Ui::<()>::new();
		let body = ui.body();
		let mut tree = JsonTree::mount(&mut ui, body, "State");
		let items: Vec<u32> = (0..250).collect();
		tree.set(&mut ui, &json!({ "items": items, "user": { "name": "Ada" } }));
		let rows = |ui: &Ui<()>| ui.query_all(".dt-json-row").unwrap().len();
		assert_eq!(rows(&ui), 3, "root open, children folded");
		let items_row = ui.query_all("[data-ptr='/items']").unwrap()[0];
		assert_eq!(tree.click(&ui, items_row), Some(JsonAction::Render));
		tree.render(&mut ui);
		assert_eq!(rows(&ui), 3 + PAGE + 1, "a page of items and a Show more row");
		let more = ui.query_all("[data-act=more]").unwrap()[0];
		assert_eq!(tree.click(&ui, more), Some(JsonAction::Render));
		tree.render(&mut ui);
		assert_eq!(rows(&ui), 3 + 2 * PAGE + 1);
		let copy = ui
			.query_all("[data-ptr='/items/7'] [data-act=path]")
			.unwrap()[0];
		assert_eq!(tree.click(&ui, copy), Some(JsonAction::Copy("$.items[7]".to_owned())));
		assert_eq!(path("/user/full name"), "$.user[\"full name\"]");
	}
}
