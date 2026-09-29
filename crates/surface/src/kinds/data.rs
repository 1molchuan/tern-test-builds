//! Data kinds (spec §8.2): `kv`, `table` and `tree`.
//!
//! - `kv`: `items [{k, v}]` as an aligned two-column grid (`layout:grid`, the
//!   default: keys in `--t3`, values as spans) or one wrapping `k v · k v` line
//!   (`layout:inline`). DOM: `div.sf-kv(.inline) > div.sf-kv-item* >
//!   [span.sf-kv-sep, div.sf-kv-k, div.sf-kv-v]` (items are `display:contents`
//!   in the grid).
//! - `table`: `cols [{id, head, align, truncate, priority, grow}]` and `rows
//!   [{id, cells:{col: text}}]` as a CSS grid with hairline rows and a small
//!   sans header. [`fit`] sizes the columns from their natural widths in cells:
//!   when they do not fit the element, the lowest `priority` columns hide first
//!   (ties: the rightmost first; a missing priority is 0) until they do or one
//!   is left ([`visible_columns`]); spare width goes to `grow` columns. Cells
//!   cut with an ellipsis per their column's `truncate` (`end` in CSS,
//!   `start`/`middle` by [`text::truncate`]). DOM: `div.sf-table >
//!   div.sf-tbl(role=table) > [div.sf-tbl-row.head > div.sf-tbl-h*] +
//!   div.sf-tbl-row(role=row) > div.sf-tbl-c(role=cell)*` (rows are
//!   `display:contents`).
//! - `tree`: `nodes [{id, label, icon, open, children}]` as a disclosure tree
//!   with 14px indents, guides and chevrons that turn. A chevron click opens or
//!   closes the item locally (remembered by item id until the program sends a
//!   different `open`) and tells the program
//!   `{"ev":"toggle","id":<tree>,"key":<item>,"collapsed":bool}`. DOM:
//!   `div.sf-tree(role=tree) > div.sf-tree-node(role=treeitem, --d depth,
//!   .shut) > [div.sf-tree-row > button.sf-tree-tw + span.sf-tree-ic +
//!   div.sf-tree-lbl] + div.sf-tree-kids(role=group) > div > items…`.
//!
//! All three patch in place: items, rows and tree nodes are kept with the
//! spans they show and only what changed is redrawn.

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};
use stencil_icons::Icon;
use stencil_term::{Kind, Node};
use stencil_ui::{EventKind, HasUi, NodeId, Tag, Ui};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	text::{self, Span, Truncate},
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// Horizontal padding of a table cell, both sides together (px; the grid
/// overhangs the element by half of it on each side, see `data.css`).
const CELL_PAD: f32 = 14.0;

/// Builds or patches a `kv`, `table` or `tree` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	match node.kind() {
		Kind::Kv => kv(cx, node, m),
		Kind::Table => table(cx, node, m, pass.first),
		Kind::Tree => tree(cx, node, m, pass.first),
		_ => {},
	}
}

/// Puts `els` under `slot` in order, moving only what is out of place and
/// detaching whatever follows them.
fn place<A: 'static>(ui: &mut Ui<A>, slot: NodeId, els: &[NodeId]) {
	for (i, &el) in els.iter().enumerate() {
		let at = ui.children(slot).get(i).copied();
		if at != Some(el) {
			ui.insert_before(slot, el, at);
		}
	}
	while let Some(&extra) = ui.children(slot).get(els.len()) {
		ui.detach(extra);
	}
}

// ---------------------------------------------------------------- kv

/// A drawn `kv`.
#[derive(Default)]
struct Kv {
	/// Items drawn, in order.
	items: Vec<KvItem>,
}

/// One drawn key/value pair.
struct KvItem {
	/// `.sf-kv-item`.
	el:  NodeId,
	/// `.sf-kv-k`.
	k:   NodeId,
	/// `.sf-kv-v`.
	v:   NodeId,
	/// Key spans drawn.
	key: Vec<Span>,
	/// Value spans drawn.
	val: Vec<Span>,
}

/// Draws `kv` items, patching the pairs that changed.
fn kv<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let el = m.el;
	cx.ui
		.toggle_class(el, "inline", p.str("layout") == Some("inline"));
	let ui = &mut *cx.ui;
	let s = m.state::<Kv>();
	let items = p.arr("items");
	for (i, item) in items.iter().enumerate() {
		let item = item.as_object().map(Props);
		let key = item.map(|o| o.text("k")).unwrap_or_default();
		let val = item.map(|o| o.text("v")).unwrap_or_default();
		if i == s.items.len() {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "sf-kv-item");
			let sep = ui.create(Tag::Span);
			ui.add_class(sep, "sf-kv-sep");
			ui.set_attr(sep, "aria-hidden", "true");
			ui.append_text(sep, "·");
			ui.append(row, sep);
			let k = ui.create(Tag::Div);
			ui.add_class(k, "sf-kv-k");
			ui.append(row, k);
			let v = ui.create(Tag::Div);
			ui.add_class(v, "sf-kv-v");
			ui.append(row, v);
			ui.append(el, row);
			s.items
				.push(KvItem { el: row, k, v, key: Vec::new(), val: Vec::new() });
		}
		let drawn = &mut s.items[i];
		if drawn.key != key {
			text::render(ui, drawn.k, &key);
			drawn.key = key;
		}
		if drawn.val != val {
			text::render(ui, drawn.v, &val);
			drawn.val = val;
		}
	}
	for gone in s.items.drain(items.len().min(s.items.len())..) {
		ui.remove(gone.el);
	}
}

// ---------------------------------------------------------------- table

/// A column as the table was drawn with it.
#[derive(Clone, Debug, PartialEq)]
struct Col {
	/// Cell key in each row's `cells`.
	id:       String,
	/// Header spans.
	head:     Vec<Span>,
	/// `start`, `center` or `end`.
	align:    String,
	/// How cells cut.
	truncate: Truncate,
	/// Lower hides first.
	priority: f64,
	/// Share of spare width.
	grow:     f64,
}

impl Col {
	/// Parses one `cols` entry (`None` without an `id`).
	fn parse(value: &Value) -> Option<Self> {
		let p = Props(value.as_object()?);
		Some(Self {
			id:       p.str("id")?.to_owned(),
			head:     p.text("head"),
			align:    p.str("align").unwrap_or("start").to_owned(),
			truncate: Truncate::parse(p.str("truncate")),
			priority: p.num("priority").unwrap_or(0.0),
			grow:     p.num("grow").filter(|g| *g > 0.0).unwrap_or(0.0),
		})
	}
}

/// A drawn `table`.
#[derive(Default)]
struct Table {
	/// `.sf-tbl`: the grid.
	grid:     Option<NodeId>,
	/// Columns drawn.
	cols:     Vec<Col>,
	/// The header row and its cells (when any column has a head).
	head:     Option<(NodeId, Vec<NodeId>)>,
	/// Rows drawn, in order.
	rows:     Vec<Row>,
	/// Natural width of each column in cells (widest head or cell).
	natural:  Vec<usize>,
	/// Which columns show.
	shown:    Vec<bool>,
	/// `grid-template-columns` set.
	template: String,
}

/// One drawn table row.
struct Row {
	/// Row id.
	id:    String,
	/// `.sf-tbl-row`.
	el:    NodeId,
	/// Cells by column.
	cells: Vec<Cell>,
}

/// One drawn cell.
struct Cell {
	/// `.sf-tbl-c`.
	el:    NodeId,
	/// Its full spans.
	spans: Vec<Span>,
	/// The width (cells) its text is cut to, `None` when shown whole.
	cut:   Option<usize>,
}

/// Draws a `table`, reconciling rows by id and patching changed cells.
fn table<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, first: bool) {
	let p = Props(node.props());
	let el = m.el;
	let ui = &mut *cx.ui;
	let s = m.state::<Table>();
	if first {
		let grid = ui.create(Tag::Div);
		ui.add_class(grid, "sf-tbl");
		ui.set_attr(grid, "role", "table");
		ui.append(el, grid);
		s.grid = Some(grid);
	}
	let Some(grid) = s.grid else { return };
	let cols: Vec<Col> = p.arr("cols").iter().filter_map(Col::parse).collect();
	if cols != s.cols {
		// New columns: every row redraws.
		ui.clear_children(grid);
		s.rows.clear();
		s.head = None;
		s.shown = vec![true; cols.len()];
		s.template.clear();
		if cols.iter().any(|c| !c.head.is_empty()) {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "sf-tbl-row");
			ui.add_class(row, "head");
			ui.set_attr(row, "role", "row");
			let mut heads = Vec::with_capacity(cols.len());
			for col in &cols {
				let h = ui.create(Tag::Div);
				ui.add_class(h, "sf-tbl-h");
				ui.set_attr(h, "role", "columnheader");
				align_class(ui, h, &col.align);
				text::render(ui, h, &col.head);
				ui.append(row, h);
				heads.push(h);
			}
			s.head = Some((row, heads));
		}
		s.cols = cols;
	}
	let mut old: FxHashMap<String, Row> = s.rows.drain(..).map(|r| (r.id.clone(), r)).collect();
	let mut order = Vec::new();
	if let Some((row, _)) = &s.head {
		order.push(*row);
	}
	let mut seen = FxHashSet::default();
	for value in p.arr("rows") {
		let Some(row) = value.as_object().map(Props) else {
			continue;
		};
		let Some(id) = row.str("id") else { continue };
		if !seen.insert(id) {
			continue;
		}
		let cells = row.obj("cells");
		let mut drawn = old.remove(id).unwrap_or_else(|| {
			let el = ui.create(Tag::Div);
			ui.add_class(el, "sf-tbl-row");
			ui.set_attr(el, "role", "row");
			let cells = s
				.cols
				.iter()
				.enumerate()
				.map(|(i, col)| {
					let c = ui.create(Tag::Div);
					ui.add_class(c, "sf-tbl-c");
					ui.set_attr(c, "role", "cell");
					align_class(ui, c, &col.align);
					ui.toggle_class(c, "off", !s.shown.get(i).copied().unwrap_or(true));
					ui.append(el, c);
					Cell { el: c, spans: Vec::new(), cut: None }
				})
				.collect();
			Row { id: id.to_owned(), el, cells }
		});
		for (col, cell) in s.cols.iter().zip(&mut drawn.cells) {
			let spans = cells.map(|c| c.text(&col.id)).unwrap_or_default();
			if cell.spans != spans {
				text::render(ui, cell.el, &spans);
				cell.spans = spans;
				cell.cut = None;
			}
		}
		order.push(drawn.el);
		s.rows.push(drawn);
	}
	for gone in old.into_values() {
		ui.remove(gone.el);
	}
	place(ui, grid, &order);
	s.natural = s
		.cols
		.iter()
		.enumerate()
		.map(|(i, col)| {
			s.rows
				.iter()
				.filter_map(|r| r.cells.get(i))
				.map(|c| text::width(&c.spans))
				.fold(text::width(&col.head), usize::max)
		})
		.collect();
	m.fit = Some(FitWhen { resize: true, ..FitWhen::default() });
}

/// Sets `ta-center` / `ta-end` on a cell for `align`.
fn align_class<A: 'static>(ui: &mut Ui<A>, el: NodeId, align: &str) {
	ui.toggle_class(el, "ta-center", align == "center");
	ui.toggle_class(el, "ta-end", align == "end");
}

/// Which columns show when their widths (px, gaps included) must fit
/// `available` px: the lowest `priorities` hide first, ties from the right,
/// until the rest fit or one is left. A missing priority reads as 0.
pub fn visible_columns(widths: &[f32], priorities: &[f64], available: f32) -> Vec<bool> {
	let mut shown = vec![true; widths.len()];
	let mut total: f32 = widths.iter().sum();
	let mut order: Vec<usize> = (0..widths.len()).collect();
	let priority = |i: usize| priorities.get(i).copied().unwrap_or(0.0);
	order.sort_by(|&a, &b| priority(a).total_cmp(&priority(b)).then(b.cmp(&a)));
	let mut left = widths.len();
	for i in order {
		// Sub-pixel slack absorbs float sums.
		if total <= available + 0.01 || left <= 1 {
			break;
		}
		shown[i] = false;
		total -= widths[i];
		left -= 1;
	}
	shown
}

/// Track widths (px) for the shown columns: natural widths, spare width
/// shared by `grow`, overflow (a lone column too wide) taken proportionally.
fn track_widths(natural: &[f32], grow: &[f64], available: f32) -> Vec<f32> {
	let sum: f32 = natural.iter().sum();
	let spare = available - sum;
	let weight: f64 = grow.iter().sum();
	natural
		.iter()
		.zip(grow)
		.map(|(&w, &g)| {
			if spare < 0.0 && sum > 0.0 {
				(w + spare * w / sum).max(0.0)
			} else if spare > 0.0 && weight > 0.0 {
				#[expect(clippy::cast_possible_truncation, reason = "a share in 0..=1")]
				let share = (g / weight) as f32;
				w + spare * share
			} else {
				w
			}
		})
		.collect()
}

/// Hides low-priority columns that do not fit, sizes the tracks and cuts
/// `start`/`middle` cells to their column.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let el = m.el;
	let cw = cx.env.cell.0.max(1.0);
	let available = cx.ui.box_size(el)[0] + CELL_PAD;
	let ui = &mut *cx.ui;
	let s = m.state::<Table>();
	let Some(grid) = s.grid else { return };
	#[expect(clippy::cast_precision_loss, reason = "cell counts far below 2^24")]
	let natural: Vec<f32> = s
		.natural
		.iter()
		.map(|&n| n as f32 * cw + CELL_PAD)
		.collect();
	let priorities: Vec<f64> = s.cols.iter().map(|c| c.priority).collect();
	let shown = visible_columns(&natural, &priorities, available);
	if shown != s.shown {
		for (i, &on) in shown.iter().enumerate() {
			if s.shown.get(i) == Some(&on) {
				continue;
			}
			if let Some((_, heads)) = &s.head {
				ui.toggle_class(heads[i], "off", !on);
			}
			for row in &s.rows {
				ui.toggle_class(row.cells[i].el, "off", !on);
			}
		}
		s.shown.clone_from(&shown);
	}
	let idx: Vec<usize> = (0..shown.len()).filter(|&i| shown[i]).collect();
	let nat: Vec<f32> = idx.iter().map(|&i| natural[i]).collect();
	let grow: Vec<f64> = idx.iter().map(|&i| s.cols[i].grow).collect();
	let tracks = track_widths(&nat, &grow, available);
	let template: String = tracks
		.iter()
		.map(|w| format!("{w:.1}px"))
		.collect::<Vec<_>>()
		.join(" ");
	if template != s.template {
		ui.set_style(grid, format!("grid-template-columns:{template}").as_str());
		s.template = template;
	}
	for (&i, &w) in idx.iter().zip(&tracks) {
		let mode = s.cols[i].truncate;
		if mode == Truncate::End {
			continue;
		}
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "non-negative, small"
		)]
		let room = ((w - CELL_PAD).max(0.0) / cw).floor() as usize;
		for row in &mut s.rows {
			let cell = &mut row.cells[i];
			let cut = (text::width(&cell.spans) > room).then_some(room);
			if cut == cell.cut {
				continue;
			}
			let spans = match cut {
				Some(room) => text::truncate(&cell.spans, room, mode),
				None => cell.spans.clone(),
			};
			text::render(ui, cell.el, &spans);
			cell.cut = cut;
		}
	}
}

// ---------------------------------------------------------------- tree

/// A drawn `tree`.
#[derive(Default)]
struct Tree {
	/// Items drawn, by item id.
	items: FxHashMap<String, Item>,
	/// Local open state by item id (the user's chevron clicks).
	open:  FxHashMap<String, bool>,
}

/// One drawn tree item.
struct Item {
	/// `.sf-tree-node` (treeitem).
	node:   NodeId,
	/// `.sf-tree-row`.
	row:    NodeId,
	/// The chevron button.
	tw:     NodeId,
	/// Icon holder.
	ic:     NodeId,
	/// Label.
	lbl:    NodeId,
	/// `.sf-tree-kids` (group).
	group:  NodeId,
	/// Where the children go.
	kids:   NodeId,
	/// Label spans drawn.
	label:  Vec<Span>,
	/// Icon name drawn.
	icon:   Option<String>,
	/// Depth drawn.
	depth:  usize,
	/// Whether it has children.
	parent: bool,
	/// Whether it shows open.
	open:   bool,
	/// The `open` prop last seen (a new value from the program resets the
	/// local state).
	prop:   Option<bool>,
}

/// Draws a `tree`, reconciling items by id.
fn tree<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, first: bool) {
	let el = m.el;
	if first {
		cx.ui.set_attr(el, "role", "tree");
		let tree_id = node.id().to_owned();
		cx.on(el, EventKind::Click, move |st: &mut State, ui, ev| {
			let tw = ui
				.inclusive_ancestors(ev.target)
				.find(|&n| ui.has_class(n, "sf-tree-tw"));
			let Some(key) = tw
				.and_then(|n| ui.attr(n, "data-key"))
				.and_then(|v| v.text())
				.map(|v| v.into_owned())
			else {
				return;
			};
			let Some(m) = st.nodes.get_mut(&tree_id) else {
				return;
			};
			let t = m.state::<Tree>();
			let Some(item) = t.items.get_mut(&key).filter(|i| i.parent) else {
				return;
			};
			let open = !item.open;
			show_open(ui, item, open);
			t.open.insert(key.clone(), open);
			ev.stop();
			st.event(json!({ "ev": "toggle", "id": tree_id, "key": key, "collapsed": !open }));
			st.dirty = true;
		});
	}
	let ui = &mut *cx.ui;
	let t = m.state::<Tree>();
	let mut seen = FxHashSet::default();
	let roots = items(ui, t, Props(node.props()).arr("nodes"), 0, &mut seen);
	place(ui, el, &roots);
	let gone: Vec<String> = t
		.items
		.keys()
		.filter(|k| !seen.contains(k.as_str()))
		.cloned()
		.collect();
	for id in gone {
		if let Some(item) = t.items.remove(&id)
			&& ui.contains(item.node)
		{
			ui.remove(item.node);
		}
		t.open.remove(&id);
	}
}

/// Draws the tree items `nodes` at `depth` and returns their elements in
/// order; records every id drawn in `seen`.
fn items<A: 'static>(
	ui: &mut Ui<A>,
	t: &mut Tree,
	nodes: &[Value],
	depth: usize,
	seen: &mut FxHashSet<String>,
) -> Vec<NodeId> {
	let mut els = Vec::with_capacity(nodes.len());
	for value in nodes {
		let Some(p) = value.as_object().map(Props) else {
			continue;
		};
		let Some(id) = p.str("id") else { continue };
		if !seen.insert(id.to_owned()) {
			continue;
		}
		if !t.items.contains_key(id) {
			let item = new_item(ui, id);
			t.items.insert(id.to_owned(), item);
		}
		let children = p.arr("children");
		let kids = items(ui, t, children, depth + 1, seen);
		let prop = p.bool("open");
		let Some(item) = t.items.get_mut(id) else {
			continue;
		};
		place(ui, item.kids, &kids);
		let label = p.text("label");
		if label != item.label {
			text::render(ui, item.lbl, &label);
			item.label = label;
		}
		let icon = p.str("icon");
		if icon != item.icon.as_deref() {
			ui.toggle_class(item.ic, "sf-hidden", icon.is_none());
			chips::set_icon(ui, item.ic, icon.and_then(icons::named));
			item.icon = icon.map(str::to_owned);
		}
		if depth != item.depth {
			item.depth = depth;
			ui.set_style_prop(item.node, "--d", &depth.to_string());
			ui.set_attr(item.node, "aria-level", (depth + 1).to_string());
		}
		let parent = !kids.is_empty();
		if parent != item.parent {
			item.parent = parent;
			ui.toggle_class(item.row, "leaf", !parent);
			ui.toggle_class(item.group, "sf-hidden", !parent);
			if parent {
				ui.remove_attr(item.tw, "tabindex");
				ui.remove_attr(item.tw, "aria-hidden");
			} else {
				ui.set_attr(item.tw, "tabindex", "-1");
				ui.set_attr(item.tw, "aria-hidden", "true");
				ui.remove_attr(item.node, "aria-expanded");
			}
		}
		if prop != item.prop {
			item.prop = prop;
			t.open.remove(id);
		}
		let open = t
			.open
			.get(id)
			.copied()
			.unwrap_or_else(|| prop.unwrap_or(false));
		if parent {
			show_open(ui, item, open);
		}
		els.push(item.node);
	}
	els
}

/// Mounts an empty tree item.
fn new_item<A: 'static>(ui: &mut Ui<A>, id: &str) -> Item {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "sf-tree-node");
	ui.set_attr(node, "role", "treeitem");
	ui.set_attr(node, "aria-level", "1");
	ui.set_style_prop(node, "--d", "0");
	let row = ui.create(Tag::Div);
	ui.add_class(row, "sf-tree-row");
	ui.add_class(row, "leaf");
	ui.append(node, row);
	let tw = ui.create(Tag::Button);
	ui.add_class(tw, "sf-tree-tw");
	ui.set_attr(tw, "data-key", id.to_owned());
	ui.set_attr(tw, "tabindex", "-1");
	ui.set_attr(tw, "aria-hidden", "true");
	chips::append_icon(ui, tw, Icon::Chev);
	ui.append(row, tw);
	let ic = ui.create(Tag::Span);
	ui.add_class(ic, "sf-tree-ic");
	ui.add_class(ic, "sf-hidden");
	ui.set_attr(ic, "aria-hidden", "true");
	ui.append(row, ic);
	let lbl = ui.create(Tag::Div);
	ui.add_class(lbl, "sf-tree-lbl");
	ui.append(row, lbl);
	let group = ui.create(Tag::Div);
	ui.add_class(group, "sf-tree-kids");
	ui.add_class(group, "sf-hidden");
	ui.set_attr(group, "role", "group");
	ui.append(node, group);
	let kids = ui.create(Tag::Div);
	ui.append(group, kids);
	Item {
		node,
		row,
		tw,
		ic,
		lbl,
		group,
		kids,
		label: Vec::new(),
		icon: None,
		depth: 0,
		parent: false,
		open: false,
		prop: None,
	}
}

/// Shows `item` open or closed: chevron, children, ARIA and tooltip.
fn show_open<A: 'static>(ui: &mut Ui<A>, item: &mut Item, open: bool) {
	item.open = open;
	ui.toggle_class(item.node, "shut", !open);
	ui.set_attr(item.node, "aria-expanded", if open { "true" } else { "false" });
	let label = if open { "Collapse" } else { "Expand" };
	ui.set_attr(item.tw, "title", label);
	ui.set_attr(item.tw, "aria-label", label);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn columns_that_fit_exactly_all_show() {
		assert_eq!(visible_columns(&[10.0, 20.0, 30.0], &[0.0, 0.0, 0.0], 60.0), [true, true, true]);
	}

	#[test]
	fn lowest_priority_hides_first_until_the_rest_fit() {
		// 100 over by 10: the priority-1 column goes, priority 2 stays.
		let shown = visible_columns(&[40.0, 30.0, 30.0], &[5.0, 1.0, 2.0], 90.0);
		assert_eq!(shown, [true, false, true]);
		// Over by more: priority 2 goes next.
		let shown = visible_columns(&[40.0, 30.0, 30.0], &[5.0, 1.0, 2.0], 45.0);
		assert_eq!(shown, [true, false, false]);
	}

	#[test]
	fn equal_priorities_hide_from_the_right() {
		let shown = visible_columns(&[20.0, 20.0, 20.0, 20.0], &[1.0, 1.0, 1.0, 1.0], 50.0);
		assert_eq!(shown, [true, true, false, false]);
		// A missing priority reads as 0, below explicit ones.
		let shown = visible_columns(&[20.0, 20.0, 20.0], &[3.0], 45.0);
		assert_eq!(shown, [true, true, false]);
	}

	#[test]
	fn the_highest_priority_column_stays_when_nothing_fits() {
		let shown = visible_columns(&[50.0, 50.0, 50.0], &[1.0, 3.0, 2.0], 10.0);
		assert_eq!(shown, [false, true, false]);
		assert_eq!(visible_columns(&[], &[], 0.0), Vec::<bool>::new());
	}

	#[test]
	fn spare_width_goes_to_grow_columns_and_overflow_shrinks_proportionally() {
		assert_eq!(track_widths(&[20.0, 30.0], &[0.0, 1.0], 100.0), [20.0, 80.0]);
		assert_eq!(track_widths(&[20.0, 30.0], &[0.0, 0.0], 100.0), [20.0, 30.0]);
		assert_eq!(track_widths(&[200.0], &[0.0], 100.0), [100.0]);
	}
}
