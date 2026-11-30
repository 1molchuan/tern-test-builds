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
	/// An opened value needs its children fetched before rendering again.
	Expand(String),
}

/// Disclosure state for a tree row with caller-provided presentation and
/// children.
#[derive(Clone, Copy, Debug)]
pub struct JsonDisclosure {
	state: NodeId,
	head:  NodeId,
}

impl JsonDisclosure {
	/// Connects the element receiving the `open` class to its accessible row or
	/// button.
	pub const fn new(state: NodeId, head: NodeId) -> Self {
		Self { state, head }
	}

	/// Sets the disclosure state and synchronizes its accessible expanded state.
	pub fn set_open<A: 'static>(self, ui: &mut Ui<A>, open: bool) {
		ui.toggle_class(self.state, "open", open);
		ui.set_attr(self.head, "aria-expanded", if open { "true" } else { "false" });
	}

	/// Toggles the disclosure and returns whether it is now open.
	pub fn toggle<A: 'static>(self, ui: &mut Ui<A>) -> bool {
		let open = !ui.has_class(self.state, "open");
		self.set_open(ui, open);
		open
	}
}

/// Pending child loads for retained tree rows, keyed by the host's value
/// handle.
#[derive(Debug)]
pub struct JsonLoads<K> {
	pending: Vec<(NodeId, K)>,
}

impl<K> Default for JsonLoads<K> {
	fn default() -> Self {
		Self { pending: Vec::new() }
	}
}

impl<K> JsonLoads<K> {
	/// Starts a load for a children slot unless that slot is already waiting.
	pub fn start(&mut self, children: NodeId, key: K) -> bool {
		if self.pending.iter().any(|(node, _)| *node == children) {
			return false;
		}
		self.pending.push((children, key));
		true
	}

	/// Applies available results; return `true` from `ready` to finish a load.
	pub fn resolve(&mut self, mut ready: impl FnMut(NodeId, &K) -> bool) {
		self.pending.retain(|(node, key)| !ready(*node, key));
	}

	/// Forgets loads when the host clears its tree.
	pub fn clear(&mut self) {
		self.pending.clear();
	}
}

/// A value model for a foldable, lazily traversed JSON-style tree.
pub trait JsonValue: Clone + PartialEq {
	/// Looks up a value by its escaped JSON pointer.
	fn pointer(&self, ptr: &str) -> Option<&Self>;
	/// Returns this value's display text and token class.
	fn preview(&self) -> (String, &'static str);
	/// Number of children currently available; pending children may be unknown.
	fn child_count(&self) -> usize;
	/// Iterates children on demand, in display order.
	fn children(&self) -> Box<dyn Iterator<Item = (String, &Self)> + '_>;
	/// Whether opening this value requires fetching its children.
	fn children_pending(&self) -> bool {
		false
	}
	/// Formats this value for copying.
	fn copy_value(&self) -> String;
}

impl JsonValue for Json {
	fn pointer(&self, ptr: &str) -> Option<&Self> {
		Self::pointer(self, ptr)
	}

	fn preview(&self) -> (String, &'static str) {
		preview(self)
	}

	fn child_count(&self) -> usize {
		match self {
			Self::Object(map) => map.len(),
			Self::Array(items) => items.len(),
			_ => 0,
		}
	}

	fn children(&self) -> Box<dyn Iterator<Item = (String, &Self)> + '_> {
		entries(self)
	}

	fn copy_value(&self) -> String {
		serde_json::to_string_pretty(self).unwrap_or_default()
	}
}

/// A JSON viewer's state, parameterized by its value model.
#[derive(Debug)]
pub struct JsonTree<V: JsonValue = Json> {
	/// The `role=tree` element rows go into.
	pub root: NodeId,
	/// Open containers by JSON pointer (`""` is the root, open by default).
	open:     HashSet<String>,
	/// Children shown per open container beyond the first page.
	shown:    HashMap<String, usize>,
	/// The value shown.
	value:    V,
	/// It was rendered since the value or the folding changed.
	fresh:    bool,
}

impl JsonTree<Json> {
	/// An empty JSON viewer labeled `label` under `parent`.
	pub fn mount<A: 'static>(ui: &mut Ui<A>, parent: NodeId, label: &str) -> Self {
		Self::mount_value(ui, parent, label, Json::Null)
	}

	/// Wraps a caller-rendered nested tree whose root and children are retained
	/// by the host.
	pub fn retained(root: NodeId) -> Self {
		Self { root, open: HashSet::new(), shown: HashMap::new(), value: Json::Null, fresh: false }
	}

	/// Toggles a retained tree's root, using `head` as its accessible disclosure
	/// control.
	pub fn toggle_retained<A: 'static>(&self, ui: &mut Ui<A>, head: NodeId) -> bool {
		JsonDisclosure::new(self.root, head).toggle(ui)
	}

	/// Toggles a retained row and starts a lazy load if its children slot is
	/// empty.
	///
	/// Returns `true` only when the host should fetch or supply the children.
	pub fn toggle_retained_load<A: 'static, K>(
		&self,
		ui: &mut Ui<A>,
		head: NodeId,
		children: NodeId,
		loads: &mut JsonLoads<K>,
		key: K,
	) -> bool {
		self.toggle_retained(ui, head)
			&& ui.children(children).is_empty()
			&& loads.start(children, key)
	}
}

impl<V: JsonValue> JsonTree<V> {
	/// Creates a viewer with an initial model.
	pub fn mount_value<A: 'static>(ui: &mut Ui<A>, parent: NodeId, label: &str, value: V) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "dt-json");
		ui.add_class(root, "dt-code");
		ui.set_attr(root, "role", "tree");
		ui.set_attr(root, "aria-label", label.to_owned());
		ui.append(parent, root);
		let mut open = HashSet::new();
		open.insert(String::new());
		Self { root, open, shown: HashMap::new(), value, fresh: false }
	}

	/// Shows `value` (renders only when it differs from the one shown).
	pub fn set<A: 'static>(&mut self, ui: &mut Ui<A>, value: &V) {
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
				"value" => Some(JsonAction::Copy(value.copy_value())),
				"path" => Some(JsonAction::Copy(path(&ptr))),
				"more" => {
					*self.shown.entry(ptr).or_insert(0) += PAGE;
					Some(JsonAction::Render)
				},
				_ => None,
			};
		}
		let value = self.value.pointer(&ptr)?;
		if value.child_count() == 0 && !value.children_pending() {
			return None;
		}
		if !self.open.remove(&ptr) {
			let pending = value.children_pending();
			self.open.insert(ptr.clone());
			if pending {
				return Some(JsonAction::Expand(ptr));
			}
		}
		Some(JsonAction::Render)
	}

	/// Folds open every container down to `depth` levels.
	pub fn expand_to(&mut self, depth: usize) {
		fn walk<V: JsonValue>(v: &V, ptr: String, depth: usize, open: &mut HashSet<String>) {
			if depth == 0 || v.child_count() == 0 {
				return;
			}
			for (key, child) in v.children().take(PAGE) {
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
					JsonDisclosure::new(tw, row).set_open(ui, open);
				}
				if let Some(key) = &key {
					span(ui, row, "dt-json-key", key);
					span(ui, row, "dt-json-colon", ":");
				}
				let v = span(ui, row, "dt-json-val", &text);
				ui.add_class(v, kind);
				span(ui, row, "dt-fill", "");
				for (act, label) in [
					("value", stencil_i18n::tr!("json_tree.copy_value")),
					("path", stencil_i18n::tr!("json_tree.copy_path")),
				] {
					let b = ui.create(Tag::Button);
					ui.add_class(b, "dt-json-act");
					ui.set_attr(b, "data-act", act);
					ui.set_attr(b, "title", label.clone());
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
				ui.append_text(
					b,
					&stencil_i18n::tr!("json_tree.show_more", count = left.min(PAGE), left = left),
				);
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
		Json::Array(items) => (stencil_i18n::tr!("json_tree.array", count = items.len()), "obj"),
		Json::Object(map) => {
			let keys: Vec<&str> = map.keys().take(4).map(String::as_str).collect();
			let more = if map.len() > 4 { ", …" } else { "" };
			(format!("{{{}{more}}}", keys.join(", ")), "obj")
		},
	}
}

/// Flattens `v` into rows, children of open containers paged.
fn flatten<V: JsonValue>(
	v: &V,
	key: Option<String>,
	ptr: String,
	depth: usize,
	open: &HashSet<String>,
	shown: &HashMap<String, usize>,
	out: &mut Vec<Line>,
) {
	let (text, kind) = v.preview();
	let container = v.child_count() != 0 || v.children_pending();
	let is_open = container && open.contains(&ptr);
	out.push(Line::Value {
		key,
		ptr: ptr.clone(),
		depth,
		text,
		kind,
		open: container.then_some(is_open),
	});
	if !is_open || v.children_pending() {
		return;
	}
	let len = v.child_count();
	let limit = PAGE + shown.get(&ptr).copied().unwrap_or(0);
	for (k, child) in v.children().take(limit) {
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
