//! A plugin block's view reconciled into TSP frame ops.
//!
//! `view` returns a tree per region (`main`, `dock`, `layer`) every time;
//! the worker keeps the last tree it sent and sends only the difference.
//! Node ids are `parent.(props.key or index)` under the region id, so a
//! keyed node keeps its id (and Tern its view state) across reorders; two
//! siblings with the same key are an error. The same id and kind become a
//! `set` of the changed props (removed ones `null`) and, for text kinds, a
//! `text` op (`append` when the new text extends the old); a kind change is
//! `del` + `add`; children are deleted, moved and added by id.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

/// The regions of a block's surface, in the order they are added.
const REGIONS: [&str; 3] = ["main", "dock", "layer"];

/// Kinds whose `text` prop is primary text, updated with the `text` op
/// (`stencil_term::Kind::has_text`).
const TEXT_KINDS: [&str; 8] = ["text", "md", "code", "ansi", "math", "editor", "input", "shimmer"];

/// One node of a view with its id assigned.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
	/// `parent.(key or index)`, or the region name at the top.
	id:       String,
	/// The TSP kind.
	kind:     String,
	/// Props as the view gave them.
	props:    Map<String, Value>,
	/// Children in order.
	children: Vec<Self>,
}

impl Tree {
	/// The tree of wire node `node` under id `id`.
	///
	/// # Errors
	/// When a node is not a table with a string `k`, or two siblings share
	/// an id.
	pub fn new(id: String, node: &Value) -> Result<Self, String> {
		let Some(obj) = node.as_object() else {
			return Err(format!("{id}: a node must be a table, got {node}"));
		};
		let Some(kind) = obj.get("k").and_then(Value::as_str) else {
			return Err(format!("{id}: a node needs a string `k`"));
		};
		let props = match obj.get("p") {
			None | Some(Value::Null) => Map::new(),
			Some(Value::Object(p)) => p.clone(),
			Some(other) => return Err(format!("{id}: `p` must be a table, got {other}")),
		};
		let nodes: &[Value] = match obj.get("c") {
			None | Some(Value::Null) => &[],
			Some(Value::Array(c)) => c,
			Some(Value::Object(c)) if c.is_empty() => &[],
			Some(other) => return Err(format!("{id}: `c` must be a list, got {other}")),
		};
		let mut seen = HashSet::with_capacity(nodes.len());
		let mut children = Vec::with_capacity(nodes.len());
		for (i, child) in nodes.iter().enumerate() {
			let key = match child.get("p").and_then(|p| p.get("key")) {
				Some(Value::String(k)) => k.clone(),
				Some(Value::Number(n)) => n.to_string(),
				_ => i.to_string(),
			};
			let child_id = format!("{id}.{key}");
			if !seen.insert(child_id.clone()) {
				return Err(format!("{id}: duplicate child key {key:?}"));
			}
			children.push(Self::new(child_id, child)?);
		}
		Ok(Self { id, kind: kind.to_owned(), props, children })
	}

	/// The node as a wire subtree with every id.
	fn wire(&self) -> Value {
		let mut out = Map::new();
		out.insert("id".into(), Value::String(self.id.clone()));
		out.insert("k".into(), Value::String(self.kind.clone()));
		if !self.props.is_empty() {
			out.insert("p".into(), Value::Object(self.props.clone()));
		}
		if !self.children.is_empty() {
			out.insert("c".into(), self.children.iter().map(Self::wire).collect());
		}
		Value::Object(out)
	}

	/// Whether the `text` prop is primary text.
	fn has_text(&self) -> bool {
		TEXT_KINDS.contains(&self.kind.as_str())
	}
}

/// A block's view: the tree of each region, as last sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
	/// `main`, `dock`, `layer`.
	regions: [Option<Tree>; 3],
}

impl View {
	/// The view `{main?, dock?, layer?}` a block's `view` returned (`null`
	/// shows nothing).
	///
	/// # Errors
	/// When it is not a table of regions, a node is malformed, or siblings
	/// share a key.
	pub fn new(view: &Value) -> Result<Self, String> {
		let mut regions = [None, None, None];
		match view {
			Value::Null => {},
			Value::Object(obj) => {
				if let Some(extra) = obj.keys().find(|k| !REGIONS.contains(&k.as_str())) {
					return Err(format!("view: unknown region {extra:?} (main, dock or layer)"));
				}
				for (slot, name) in regions.iter_mut().zip(REGIONS) {
					if let Some(node) = obj.get(name).filter(|n| !n.is_null()) {
						*slot = Some(Tree::new(name.to_owned(), node)?);
					}
				}
			},
			other => return Err(format!("view: expected {{main?, dock?, layer?}}, got {other}")),
		}
		Ok(Self { regions })
	}

	/// The ops turning this view into `next` in surface `surface`.
	#[must_use]
	pub fn ops(&self, next: &Self, surface: &str) -> Vec<Value> {
		let mut ops = Vec::new();
		for (old, new) in self.regions.iter().zip(&next.regions) {
			match (old, new) {
				(None, None) => {},
				(Some(old), None) => ops.push(json!(["del", old.id])),
				(None, Some(new)) => ops.push(json!(["add", new.id, surface, null, new.wire()])),
				(Some(old), Some(new)) if old.kind != new.kind => {
					ops.push(json!(["del", old.id]));
					ops.push(json!(["add", new.id, surface, null, new.wire()]));
				},
				(Some(old), Some(new)) => diff(old, new, &mut ops),
			}
		}
		ops
	}
}

/// Ops turning `old` into `new`, which share id and kind.
fn diff(old: &Tree, new: &Tree, ops: &mut Vec<Value>) {
	let text = new.has_text();
	let mut set = Map::new();
	for (key, value) in &new.props {
		if text && key == "text" {
			continue;
		}
		if old.props.get(key) != Some(value) {
			set.insert(key.clone(), value.clone());
		}
	}
	for key in old.props.keys() {
		let primary = text && key == "text";
		if !primary && !new.props.contains_key(key) {
			set.insert(key.clone(), Value::Null);
		}
	}
	if !set.is_empty() {
		ops.push(json!(["set", new.id, set]));
	}
	if text {
		let before = old.props.get("text");
		let after = new.props.get("text");
		if before != after {
			match (before.and_then(Value::as_str), after.and_then(Value::as_str)) {
				(Some(a), Some(b)) if !a.is_empty() && b.starts_with(a) => {
					ops.push(json!(["text", new.id, "append", &b[a.len()..]]));
				},
				(_, Some(b)) => ops.push(json!(["text", new.id, "replace", b])),
				(_, None) => ops.push(json!(["set", new.id, {"text": null}])),
			}
		}
	}
	children(old, new, ops);
}

/// Ops turning `old`'s children into `new`'s: deletions first, then from
/// the last child back each new, re-kinded or out-of-order child is placed
/// before its (already placed) next sibling, then kept children diff.
fn children(old: &Tree, new: &Tree, ops: &mut Vec<Value>) {
	let before: HashMap<&str, (usize, &Tree)> = old
		.children
		.iter()
		.enumerate()
		.map(|(i, c)| (c.id.as_str(), (i, c)))
		.collect();
	let kept: HashSet<&str> = new.children.iter().map(|c| c.id.as_str()).collect();
	for child in &old.children {
		if !kept.contains(child.id.as_str()) {
			ops.push(json!(["del", child.id]));
		}
	}
	// Children that keep id and kind; those on the longest run of rising
	// old positions stay put, the rest move.
	let same: Vec<(usize, usize)> = new
		.children
		.iter()
		.enumerate()
		.filter_map(|(at, c)| {
			before
				.get(c.id.as_str())
				.filter(|(_, o)| o.kind == c.kind)
				.map(|(i, _)| (at, *i))
		})
		.collect();
	let stay: HashSet<usize> = rising(&same.iter().map(|(_, i)| *i).collect::<Vec<_>>())
		.into_iter()
		.map(|k| same[k].0)
		.collect();
	let mut next: Option<&str> = None;
	for (at, child) in new.children.iter().enumerate().rev() {
		match before.get(child.id.as_str()) {
			None => ops.push(json!(["add", child.id, new.id, next, child.wire()])),
			Some((_, o)) if o.kind != child.kind => {
				ops.push(json!(["del", child.id]));
				ops.push(json!(["add", child.id, new.id, next, child.wire()]));
			},
			Some((_, o)) => {
				if !stay.contains(&at) {
					ops.push(json!(["move", child.id, new.id, next]));
				}
				diff(o, child, ops);
			},
		}
		next = Some(child.id.as_str());
	}
}

/// Indices into `seq` of one longest strictly rising subsequence.
fn rising(seq: &[usize]) -> Vec<usize> {
	// tails[k]: index of the smallest tail of a rising run of length k + 1.
	let mut tails: Vec<usize> = Vec::new();
	let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
	for (i, &v) in seq.iter().enumerate() {
		let at = tails.partition_point(|&t| seq[t] < v);
		prev[i] = at.checked_sub(1).map(|p| tails[p]);
		if at == tails.len() {
			tails.push(i);
		} else {
			tails[at] = i;
		}
	}
	let mut out = Vec::with_capacity(tails.len());
	let mut cur = tails.last().copied();
	while let Some(i) = cur {
		out.push(i);
		cur = prev[i];
	}
	out.reverse();
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn view(v: Value) -> View {
		View::new(&v).expect("valid view")
	}

	fn ops(a: Value, b: Value) -> Vec<Value> {
		view(a).ops(&view(b), "p")
	}

	fn n(k: &str, p: Value, c: Vec<Value>) -> Value {
		json!({"k": k, "p": p, "c": c})
	}

	fn keyed(key: &str) -> Value {
		n("text", json!({"key": key, "text": key}), vec![])
	}

	#[test]
	fn first_view_adds_every_region_with_ids() {
		let next =
			json!({"main": n("col", json!({}), vec![keyed("a"), n("rule", json!({}), vec![])])});
		assert_eq!(ops(Value::Null, next), [json!(["add", "main", "p", null, {
			"id": "main", "k": "col", "c": [
				{"id": "main.a", "k": "text", "p": {"key": "a", "text": "a"}},
				{"id": "main.1", "k": "rule"},
			],
		}])]);
	}

	#[test]
	fn prop_change_and_removal() {
		let a = json!({"main": n("badge", json!({"t": "x", "tone": "accent"}), vec![])});
		let b = json!({"main": n("badge", json!({"t": "y"}), vec![])});
		assert_eq!(ops(a.clone(), b), [json!(["set", "main", {"t": "y", "tone": null}])]);
		assert!(ops(a.clone(), a).is_empty());
	}

	#[test]
	fn text_append_vs_replace() {
		let t = |s: &str| json!({"main": n("md", json!({"text": s}), vec![])});
		assert_eq!(ops(t("hel"), t("hello")), [json!(["text", "main", "append", "lo"])]);
		assert_eq!(ops(t("hello"), t("help")), [json!(["text", "main", "replace", "help"])]);
		assert_eq!(ops(t(""), t("x")), [json!(["text", "main", "replace", "x"])]);
		// `text` is an ordinary prop on other kinds.
		let r = |s: &str| json!({"main": n("row", json!({"text": s}), vec![])});
		assert_eq!(ops(r("a"), r("ab")), [json!(["set", "main", {"text": "ab"}])]);
	}

	#[test]
	fn children_insert_reorder_delete() {
		let col = |keys: &[&str]| json!({"main": n("col", json!({}), keys.iter().map(|k| keyed(k)).collect())});
		assert_eq!(ops(col(&["a", "c"]), col(&["a", "b", "c"])), [json!([
			"add", "main.b", "main", "main.c", {"id": "main.b", "k": "text", "p": {"key": "b", "text": "b"}}
		])]);
		assert_eq!(ops(col(&["a", "b", "c"]), col(&["a", "c"])), [json!(["del", "main.b"])]);
		assert_eq!(ops(col(&["a", "b", "c"]), col(&["c", "a", "b"])), [json!([
			"move", "main.c", "main", "main.a"
		])]);
		assert_eq!(ops(col(&["a", "b", "c"]), col(&["b", "c", "x"])), [
			json!(["del", "main.a"]),
			json!(["add", "main.x", "main", null, {"id": "main.x", "k": "text", "p": {"key": "x", "text": "x"}}]),
		]);
		assert_eq!(ops(col(&["a", "b", "c", "d"]), col(&["d", "c", "b", "a"])), [
			json!(["move", "main.b", "main", "main.a"]),
			json!(["move", "main.c", "main", "main.b"]),
			json!(["move", "main.d", "main", "main.c"]),
		]);
		// Unkeyed children are matched by position.
		let plain = |texts: &[&str]| json!({"main": n("col", json!({}), texts.iter().map(|t| n("text", json!({"text": t}), vec![])).collect())});
		assert_eq!(ops(plain(&["a", "b"]), plain(&["a"])), [json!(["del", "main.1"])]);
	}

	#[test]
	fn kind_change_is_del_add() {
		let a = json!({"main": n("col", json!({}), vec![n("text", json!({"text": "x"}), vec![])])});
		let b = json!({"main": n("col", json!({}), vec![n("badge", json!({"t": "x"}), vec![])])});
		assert_eq!(ops(a, b), [
			json!(["del", "main.0"]),
			json!(["add", "main.0", "main", null, {"id": "main.0", "k": "badge", "p": {"t": "x"}}]),
		]);
		let a = json!({"main": n("col", json!({}), vec![])});
		let b = json!({"main": n("row", json!({}), vec![])});
		assert_eq!(ops(a.clone(), b), [
			json!(["del", "main"]),
			json!(["add", "main", "p", null, {"id": "main", "k": "row"}]),
		]);
		assert_eq!(ops(a, json!({})), [json!(["del", "main"])]);
	}

	#[test]
	fn duplicate_key_is_an_error() {
		let dup = json!({"main": n("col", json!({}), vec![keyed("a"), keyed("a")])});
		let error = View::new(&dup).unwrap_err();
		assert!(error.contains("duplicate child key \"a\""), "{error}");
		assert!(View::new(&json!({"side": n("col", json!({}), vec![])})).is_err());
		assert!(View::new(&json!({"main": {"p": {}}})).is_err());
	}
}
