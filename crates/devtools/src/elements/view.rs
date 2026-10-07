//! The Elements panel: the virtualized DOM tree (Chrome's look: disclosure
//! triangles, syntax colors, `…` for collapsed children, badges, the
//! selected row's `== $0`), inline attribute and text editors, the context
//! menu, the search bar (⌘F) and breadcrumbs; and the sidebar's Layout,
//! Event Listeners and Properties panes.
//!
//! Keys on the tree: ↑↓ Home End PageUp PageDown move, ← / → collapse and
//! expand (or step to the parent / first child), ⌥→ expands recursively, ⏎
//! edits the first attribute, Delete / Backspace removes, H hides, ⌘Z / ⇧⌘Z
//! undo and redo, ⌥↑ / ⌥↓ move the element, ⌘F finds, Esc closes the search
//! or the editor.

use std::rc::Rc;

use stencil_icons::Icon;
use stencil_kit::{Menu, MenuItem, RowPool, RowView};
use stencil_ui::{
	Component, ElementState, Event, EventKind, Key, NodeId, PointerButton, Tag, Ui, paint,
};

use super::{Badges, Copy, Crumb, Request as R, Row, RowKind, STATES};
use crate::{
	console,
	link::{Highlight, Request, SideTab, Tab},
	view::{Devtools, Hosts},
};

/// Row pitch in CSS px.
const ROW: f32 = 20.0;

/// Indent per level in CSS px.
const INDENT: f32 = 14.0;

/// Rows kept mounted beyond each viewport edge.
const OVERSCAN: usize = 8;

/// What a pooled tree row last showed.
pub struct Slot {
	/// The disclosure triangle.
	tw:     NodeId,
	/// The markup.
	line:   NodeId,
	/// The badges.
	badges: NodeId,
	/// The row and whether it was selected, as last written.
	shown:  Option<(Row, bool, bool)>,
}

/// Fills pooled rows from the published rows.
struct Fill<'a> {
	/// The rows.
	rows:     &'a [Row],
	/// The selected node.
	selected: Option<NodeId>,
	/// Containers whose outline shows.
	overlays: &'a [NodeId],
}

impl RowView<Devtools> for Fill<'_> {
	type Slot = Slot;

	fn create(&mut self, ui: &mut Ui<Devtools>, node: NodeId) -> Slot {
		ui.add_class(node, "dt-el-row");
		ui.set_attr(node, "role", "treeitem");
		let tw = ui.create(Tag::Span);
		ui.add_class(tw, "dt-el-tw");
		ui.set_attr(tw, "aria-hidden", "true");
		ui.append(node, tw);
		Component::<Devtools>::mount(Icon::ChevR, ui, tw);
		let line = ui.create(Tag::Span);
		ui.add_class(line, "dt-el-line");
		ui.append(node, line);
		let badges = ui.create(Tag::Span);
		ui.add_class(badges, "dt-el-badges");
		ui.append(node, badges);
		let sel = ui.create(Tag::Span);
		ui.add_class(sel, "dt-el-sel");
		ui.set_attr(sel, "aria-hidden", "true");
		ui.append_text(sel, "== $0");
		ui.append(node, sel);
		Slot { tw, line, badges, shown: None }
	}

	fn fill(&mut self, ui: &mut Ui<Devtools>, node: NodeId, slot: &mut Slot, row: usize) {
		let Some(r) = self.rows.get(row) else {
			return;
		};
		let selected = self.selected == Some(r.node) && r.kind != RowKind::Close;
		let outlined = self.overlays.contains(&r.node);
		if slot
			.shown
			.as_ref()
			.is_some_and(|(s, sel, o)| s == r && *sel == selected && *o == outlined)
		{
			return;
		}
		ui.style(node)
			.set(stencil_ui::css::Property::PaddingLeft, 6.0 + f32::from(r.depth) * INDENT);
		ui.set_attr(node, "aria-level", u32::from(r.depth) + 1);
		ui.set_attr(node, "aria-selected", if selected { "true" } else { "false" });
		if r.has_children && r.kind == RowKind::Open {
			ui.set_attr(node, "aria-expanded", if r.open { "true" } else { "false" });
		} else {
			ui.remove_attr(node, "aria-expanded");
		}
		ui.toggle_class(node, "sel", selected);
		ui.toggle_class(node, "dim", r.hidden);
		ui.toggle_class(node, "close", r.kind == RowKind::Close);
		ui.toggle_class(slot.tw, "on", r.kind == RowKind::Open && r.has_children);
		ui.toggle_class(slot.tw, "open", r.open);
		if selected {
			ui.set_attr(node, "id", "dt-el-cur");
		} else {
			ui.remove_attr(node, "id");
		}
		ui.clear_children(slot.line);
		markup(ui, slot.line, r);
		ui.clear_children(slot.badges);
		if r.kind == RowKind::Open {
			for (badge, label) in Badges::ALL {
				if r.badges.contains(*badge) {
					let b = ui.create(Tag::Span);
					ui.add_class(b, "dt-badge");
					ui.set_attr(b, "data-badge", *label);
					let toggles = matches!(*label, "flex" | "grid");
					if toggles {
						ui.toggle_class(b, "on", outlined);
						ui.set_attr(b, "title", format!("Toggle the {label} overlay"));
					}
					ui.append_text(b, label);
					ui.append(slot.badges, b);
				}
			}
		}
		slot.shown = Some((r.clone(), selected, outlined));
	}
}

/// Appends a span with `class` and `text` to `parent`.
fn span(ui: &mut Ui<Devtools>, parent: NodeId, class: &str, text: &str) -> NodeId {
	let s = ui.create(Tag::Span);
	if !class.is_empty() {
		ui.add_class(s, class);
	}
	ui.append_text(s, text);
	ui.append(parent, s);
	s
}

/// Writes row `r`'s markup into `line`.
fn markup(ui: &mut Ui<Devtools>, line: NodeId, r: &Row) {
	match r.kind {
		RowKind::Text => {
			let t = span(ui, line, "dt-el-text", &format!("\"{}\"", r.text));
			ui.set_attr(t, "data-part", "text");
			ui.set_attr(t, "title", r.text.clone());
		},
		RowKind::Pseudo => {
			span(ui, line, "dt-el-pseudo", r.tag);
		},
		RowKind::Close => {
			span(ui, line, "dt-tag", &format!("</{}>", r.tag));
		},
		RowKind::Open => {
			span(ui, line, "dt-tag", &format!("<{}", r.tag));
			for (name, value) in &r.attrs {
				let n = span(ui, line, "dt-attr", &format!(" {name}"));
				ui.set_attr(n, "data-attr", name.clone());
				ui.set_attr(n, "data-part", "name");
				if !value.is_empty() {
					span(ui, line, "dt-tag", "=\"");
					let v = span(ui, line, "dt-value", value);
					ui.set_attr(v, "data-attr", name.clone());
					ui.set_attr(v, "data-part", "value");
					ui.set_attr(v, "title", value.clone());
					span(ui, line, "dt-tag", "\"");
				}
			}
			let end = span(ui, line, "dt-tag", ">");
			ui.set_attr(end, "data-part", "end");
			if !r.has_children {
				if !r.text.is_empty() {
					let t = span(ui, line, "dt-el-text", &r.text);
					ui.set_attr(t, "data-part", "text");
					ui.set_attr(t, "title", r.text.clone());
				}
				span(ui, line, "dt-tag", &format!("</{}>", r.tag));
			} else if !r.open {
				let more = span(ui, line, "dt-el-more", "…");
				ui.set_attr(more, "title", "Expand  →");
				span(ui, line, "dt-tag", &format!("</{}>", r.tag));
			}
		},
	}
}

/// What an inline editor edits.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Field {
	/// An attribute's value.
	Value(String),
	/// An attribute's name.
	Name(String),
	/// A new attribute (`name="value"`).
	Add,
	/// The text.
	Text,
}

/// An open inline editor.
struct Editor {
	/// The `<input>`.
	input: NodeId,
	/// The node edited.
	node:  NodeId,
	/// The row it sits on.
	row:   usize,
	/// What it edits.
	field: Field,
}

/// The search bar's elements.
struct Find {
	/// The bar.
	bar:   NodeId,
	/// The query field.
	input: NodeId,
	/// `2 of 14`.
	count: NodeId,
}

/// The mounted Elements panel.
pub struct Panel {
	/// Its root element.
	pub root:   NodeId,
	/// The tree scroller (`role=tree`).
	tree:       NodeId,
	/// Its rows.
	pool:       RowPool<Slot>,
	/// The breadcrumbs strip.
	crumbs:     NodeId,
	/// The search bar.
	find:       Find,
	/// The Layout pane.
	layout:     NodeId,
	/// The Event Listeners pane.
	listeners:  NodeId,
	/// The Properties pane.
	properties: NodeId,
	/// Versions last rendered: tree, Layout, Listeners, Properties.
	seen:       [Option<(u64, u64)>; 4],
	/// The reveal counter last honored.
	reveal:     u64,
	/// The node whose row the pointer rests on.
	hover:      Option<NodeId>,
	/// The open inline editor.
	editor:     Option<Editor>,
	/// The breadcrumbs shown.
	shown:      Vec<Crumb>,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Elements);
		let root = ui.create(Tag::Div);
		ui.add_class(root, "dt-el");
		ui.append(host, root);
		let tree = ui.create(Tag::Div);
		ui.add_class(tree, "dt-el-tree");
		ui.add_class(tree, "dt-code");
		ui.set_attr(tree, "role", "tree");
		ui.set_attr(tree, "tabindex", 0);
		ui.set_attr(tree, "aria-label", "DOM tree");
		ui.set_attr(tree, "aria-activedescendant", "dt-el-cur");
		ui.append(root, tree);
		let pool = RowPool::new(ui, tree, ROW, OVERSCAN);
		let find = mount_find(ui, root);
		let crumbs = ui.create(Tag::Nav);
		ui.add_class(crumbs, "dt-el-crumbs");
		ui.set_attr(crumbs, "aria-label", "Ancestors");
		ui.append(root, crumbs);

		ui.on(tree, EventKind::Scroll, |dt: &mut Devtools, _| sync(dt, false));
		ui.on(tree, EventKind::Click, tree_click);
		ui.on(tree, EventKind::DblClick, tree_dblclick);
		ui.on(tree, EventKind::PointerDown, tree_press);
		ui.on(tree, EventKind::PointerMove, tree_hover);
		ui.on(tree, EventKind::PointerLeave, |dt: &mut Devtools, _| {
			if dt.panels.elements.hover.take().is_some() {
				dt.send(Request::Highlight(None));
			}
		});
		ui.on(tree, EventKind::KeyDown, tree_key);
		ui.on(root, EventKind::KeyDown, panel_key);

		let pane = |ui: &mut Ui<Devtools>, side: SideTab, class: &str| {
			let node = ui.create(Tag::Div);
			ui.add_class(node, class);
			ui.append(hosts.side(side), node);
			node
		};
		let layout = pane(ui, SideTab::Layout, "dt-lay");
		let listeners = pane(ui, SideTab::Listeners, "dt-ls");
		let properties = pane(ui, SideTab::Properties, "dt-props");
		Self {
			root,
			tree,
			pool,
			crumbs,
			find,
			layout,
			listeners,
			properties,
			seen: [None; 4],
			reveal: 0,
			hover: None,
			editor: None,
			shown: Vec::new(),
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
		let view = dt.view();
		if view.tab != Tab::Elements {
			return;
		}
		let key = {
			let m = dt.model();
			(m.version, m.elements.version)
		};
		if dt.panels.elements.seen[0] != Some(key) {
			dt.panels.elements.seen[0] = Some(key);
			render_tree(dt);
		}
		let panes = [(SideTab::Layout, 1), (SideTab::Listeners, 2), (SideTab::Properties, 3)];
		for (side, i) in panes {
			if view.side_shows(side) && dt.panels.elements.seen[i] != Some(key) {
				dt.panels.elements.seen[i] = Some(key);
				match side {
					SideTab::Layout => render_layout(dt),
					SideTab::Listeners => render_listeners(dt),
					_ => render_properties(dt),
				}
			}
		}
	}
}

/// Mounts the search bar (hidden until ⌘F).
fn mount_find(ui: &mut Ui<Devtools>, root: NodeId) -> Find {
	let bar = ui.create(Tag::Div);
	ui.add_class(bar, "dt-el-find");
	ui.add_class(bar, "dt-toolbar");
	ui.set_attr(bar, "hidden", true);
	ui.set_attr(bar, "role", "search");
	ui.append(root, bar);
	let input = ui.create(Tag::Input);
	ui.set_attr(input, "type", "search");
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "placeholder", "Find by string, selector, or tag");
	ui.set_attr(input, "aria-label", "Find in DOM tree");
	ui.append(bar, input);
	let count = span(ui, bar, "dt-el-count", "");
	let button = |ui: &mut Ui<Devtools>, icon: Icon, label: &str, keys: &str| {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "dt-tool");
		ui.add_class(b, "sm");
		ui.set_attr(b, "title", format!("{label}  {keys}"));
		ui.set_attr(b, "aria-label", label.to_owned());
		Component::<Devtools>::mount(icon, ui, b);
		ui.append(bar, b);
		b
	};
	let prev = button(ui, Icon::ChevUp, "Previous match", "⇧⏎");
	let next = button(ui, Icon::Chev, "Next match", "⏎");
	let close = button(ui, Icon::X, "Close search", "Esc");
	ui.on(prev, EventKind::Click, |dt: &mut Devtools, _| {
		dt.send(Request::Elements(R::SearchStep(false)))
	});
	ui.on(next, EventKind::Click, |dt: &mut Devtools, _| {
		dt.send(Request::Elements(R::SearchStep(true)))
	});
	ui.on(close, EventKind::Click, |dt: &mut Devtools, _| close_find(dt));
	ui.on(input, EventKind::Input, move |dt: &mut Devtools, _| {
		let q = dt.ui.input_value(input).to_owned();
		dt.send(Request::Elements(R::Search(q)));
	});
	ui.on(input, EventKind::KeyDown, |dt: &mut Devtools, ev| match ev.key {
		Some(Key::Enter) => {
			dt.send(Request::Elements(R::SearchStep(!ev.mods.shift)));
			ev.prevent();
			ev.stop();
		},
		Some(Key::Escape) => {
			close_find(dt);
			ev.prevent();
			ev.stop();
		},
		_ => {},
	});
	Find { bar, input, count }
}

/// Shows the search bar and focuses its field.
fn open_find(dt: &mut Devtools) {
	let f = &dt.panels.elements.find;
	let (bar, input) = (f.bar, f.input);
	dt.ui.remove_attr(bar, "hidden");
	dt.ui.focus(input);
}

/// Hides the search bar, clears the search and returns to the tree.
fn close_find(dt: &mut Devtools) {
	let (bar, input, tree) = {
		let p = &dt.panels.elements;
		(p.find.bar, p.find.input, p.tree)
	};
	dt.ui.set_attr(bar, "hidden", true);
	dt.ui.set_input_value(input, "");
	dt.send(Request::Elements(R::Search(String::new())));
	dt.ui.focus(tree);
}

/// Refills the pooled rows from the model (`all`: content changed).
fn sync(dt: &mut Devtools, all: bool) {
	let link = Rc::clone(&dt.link);
	let link = link.borrow();
	let m = &link.model;
	let mut fill =
		Fill { rows: &m.elements.rows, selected: m.selected, overlays: &m.elements.overlays };
	dt.panels.elements.pool.sync(&mut dt.ui, &mut fill, all);
}

/// Renders the tree, the breadcrumbs, the search count and reveals the
/// selection when asked.
fn render_tree(dt: &mut Devtools) {
	let (len, reveal, target, crumbs, search) = {
		let m = dt.model();
		let e = &m.elements;
		let target = e.reveal_node.and_then(|n| {
			e.rows
				.iter()
				.position(|r| r.node == n && r.kind != RowKind::Close)
		});
		(e.rows.len(), e.reveal, target, e.crumbs.clone(), e.search.clone())
	};
	let panel = &mut dt.panels.elements;
	panel.pool.set_len(&mut dt.ui, len);
	if panel.reveal != reveal {
		panel.reveal = reveal;
		if let Some(row) = target {
			panel.pool.scroll_to(&mut dt.ui, row, false);
		}
	}
	sync(dt, true);
	let count = dt.panels.elements.find.count;
	let text = match (search.query.is_empty(), search.count, search.current) {
		(true, ..) => String::new(),
		(false, 0, _) => "No matches".to_owned(),
		(false, n, Some(c)) => format!("{} of {n}", c + 1),
		(false, n, None) => format!("{n} matches"),
	};
	dt.ui.set_text(count, &text);
	if dt.panels.elements.shown != crumbs {
		render_crumbs(dt, &crumbs);
		dt.panels.elements.shown = crumbs;
	}
}

/// Rebuilds the breadcrumbs.
fn render_crumbs(dt: &mut Devtools, crumbs: &[Crumb]) {
	let strip = dt.panels.elements.crumbs;
	let ui = &mut dt.ui;
	ui.clear_children(strip);
	let last = crumbs.len().saturating_sub(1);
	for (i, c) in crumbs.iter().enumerate() {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "dt-crumb");
		ui.toggle_class(b, "cur", i == last);
		if i == last {
			ui.set_attr(b, "aria-current", "true");
		}
		let (tag, rest) = c
			.label
			.find(['#', '.'])
			.map_or((c.label.as_str(), ""), |at| c.label.split_at(at));
		span(ui, b, "dt-tag", tag);
		if !rest.is_empty() {
			span(ui, b, "dt-attr", rest);
		}
		ui.set_attr(b, "title", c.label.clone());
		ui.append(strip, b);
		node_link(ui, b, c.node, true);
	}
}

/// Hovering `link` highlights `node` in the inspected window; a click
/// selects it (`select`) or reveals it in the tree.
fn node_link(ui: &mut Ui<Devtools>, link: NodeId, node: NodeId, select: bool) {
	ui.on(link, EventKind::PointerEnter, move |dt: &mut Devtools, _| {
		dt.send(Request::Highlight(Some(Highlight::Node(node))));
	});
	ui.on(link, EventKind::PointerLeave, |dt: &mut Devtools, _| dt.send(Request::Highlight(None)));
	ui.on(link, EventKind::Click, move |dt: &mut Devtools, ev| {
		if select {
			dt.send(Request::Select(Some(node)));
		} else {
			dt.reveal_node(node);
		}
		ev.stop();
	});
}

/// The published row `i`.
fn row(dt: &Devtools, i: usize) -> Option<Row> {
	dt.model().elements.rows.get(i).cloned()
}

/// The row under event target `target`.
fn row_at(dt: &Devtools, target: NodeId) -> Option<(usize, Row)> {
	let i = dt.panels.elements.pool.row_at(&dt.ui, target)?;
	Some((i, row(dt, i)?))
}

/// A click on the tree: disclosure, `…`, a flex/grid badge, or the row.
fn tree_click(dt: &mut Devtools, ev: &mut Event) {
	let Some((_, r)) = row_at(dt, ev.target) else {
		return;
	};
	let ui = &dt.ui;
	if ui.closest(ev.target, ".dt-el-tw, .dt-el-more").is_some() && r.has_children {
		let req = if ev.mods.alt {
			R::ExpandRecursive(r.node)
		} else {
			R::Expand(r.node, !r.open)
		};
		dt.send(Request::Elements(req));
		return;
	}
	if let Some(b) = ui.closest(ev.target, ".dt-badge[data-badge=flex], .dt-badge[data-badge=grid]")
	{
		let on = !ui.has_class(b, "on");
		dt.send(Request::Elements(R::LayoutOverlay(r.node, on)));
		return;
	}
	dt.send(Request::Select(Some(r.node)));
	let tree = dt.panels.elements.tree;
	if dt.panels.elements.editor.is_none() {
		dt.ui.focus(tree);
	}
}

/// A double click: edits the attribute name or value, or the text, under
/// the pointer; else toggles the row open.
fn tree_dblclick(dt: &mut Devtools, ev: &mut Event) {
	let Some((i, r)) = row_at(dt, ev.target) else {
		return;
	};
	let part = dt.ui.closest(ev.target, "[data-part]");
	let field = part.and_then(|p| {
		let name = dt
			.ui
			.attr(p, "data-attr")
			.and_then(|v| v.text())
			.map(|t| t.into_owned());
		match dt.ui.attr(p, "data-part").and_then(|v| v.text()).as_deref() {
			Some("value") => name.map(Field::Value),
			Some("name") => name.map(Field::Name),
			Some("text") => Some(Field::Text),
			Some("end") => Some(Field::Add),
			_ => None,
		}
	});
	match field {
		Some(field) => edit(dt, i, field),
		None if r.has_children && r.kind == RowKind::Open => {
			dt.send(Request::Elements(R::Expand(r.node, !r.open)));
		},
		None => {},
	}
}

/// A secondary press opens the context menu for the row.
fn tree_press(dt: &mut Devtools, ev: &mut Event) {
	if ev.button != PointerButton::Secondary {
		return;
	}
	let Some((i, r)) = row_at(dt, ev.target) else {
		return;
	};
	dt.send(Request::Select(Some(r.node)));
	ev.prevent();
	context_menu(dt, i, &r, ev.x, ev.y);
}

/// The pointer rests on a row: highlight its node.
fn tree_hover(dt: &mut Devtools, ev: &mut Event) {
	let node = row_at(dt, ev.target).map(|(_, r)| r.node);
	if dt.panels.elements.hover != node {
		dt.panels.elements.hover = node;
		dt.send(Request::Highlight(node.map(Highlight::Node)));
	}
}

/// Whether `ev` is ⌘ (Ctrl off macOS).
fn cmd(ev: &Event) -> bool {
	if cfg!(target_os = "macos") {
		ev.mods.meta
	} else {
		ev.mods.ctrl
	}
}

/// Keys anywhere in the panel: ⌘F, ⌘Z, ⇧⌘Z.
fn panel_key(dt: &mut Devtools, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if !cmd(ev) {
		return;
	}
	let typing = dt.ui.closest(ev.target, "input,textarea").is_some();
	let handled = match key {
		Key::Char(c) if c.eq_ignore_ascii_case(&'f') => {
			open_find(dt);
			true
		},
		Key::Char(c) if c.eq_ignore_ascii_case(&'z') && !typing => {
			let req = if ev.mods.shift { R::Redo } else { R::Undo };
			dt.send(Request::Elements(req));
			true
		},
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Navigable rows (closing tags are skipped).
fn navigable(r: &Row) -> bool {
	r.kind != RowKind::Close
}

/// The tree's keys.
fn tree_key(dt: &mut Devtools, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if dt.ui.closest(ev.target, "input,textarea").is_some() || cmd(ev) {
		return;
	}
	let (rows, selected) = {
		let m = dt.model();
		(m.elements.rows.clone(), m.selected)
	};
	let cursor = selected.and_then(|s| rows.iter().position(|r| r.node == s && navigable(r)));
	let page = dt.panels.elements.pool.visible().len().max(2) - 1;
	let step = |from: usize, by: isize| -> Option<usize> {
		let mut at = from;
		let mut left = by.unsigned_abs();
		loop {
			at = if by < 0 { at.checked_sub(1)? } else { at + 1 };
			if navigable(rows.get(at)?) {
				left -= 1;
				if left == 0 {
					return Some(at);
				}
			}
		}
	};
	let select = |dt: &mut Devtools, i: Option<usize>| {
		if let Some(r) = i.and_then(|i| rows.get(i)) {
			dt.send(Request::Select(Some(r.node)));
		}
	};
	let alt = ev.mods.alt;
	let first = rows.iter().position(navigable);
	let last = rows.iter().rposition(navigable);
	let cur = cursor.map(|i| rows[i].clone());
	match key {
		Key::Up if alt => send_on(dt, cur.as_ref(), |n| R::Move(n, true)),
		Key::Down if alt => send_on(dt, cur.as_ref(), |n| R::Move(n, false)),
		Key::Up => select(dt, cursor.map_or(last, |c| step(c, -1).or(Some(c)))),
		Key::Down => select(dt, cursor.map_or(first, |c| step(c, 1).or(Some(c)))),
		Key::Home => select(dt, first),
		Key::End => select(dt, last),
		Key::PageUp => {
			select(dt, cursor.map(|c| step(c, -page.cast_signed()).or(first).unwrap_or(c)))
		},
		Key::PageDown => {
			select(dt, cursor.map(|c| step(c, page.cast_signed()).or(last).unwrap_or(c)))
		},
		Key::Left => {
			let Some((c, r)) = cursor.zip(cur) else {
				return;
			};
			if r.open && r.kind == RowKind::Open {
				dt.send(Request::Elements(R::Expand(r.node, false)));
			} else {
				let parent = rows[..c]
					.iter()
					.rposition(|p| p.depth < r.depth && navigable(p));
				select(dt, parent);
			}
		},
		Key::Right => {
			let Some((c, r)) = cursor.zip(cur) else {
				return;
			};
			if alt && r.has_children {
				dt.send(Request::Elements(R::ExpandRecursive(r.node)));
			} else if r.has_children && !r.open {
				dt.send(Request::Elements(R::Expand(r.node, true)));
			} else if r.open {
				select(dt, step(c, 1));
			}
		},
		Key::Enter => {
			let Some((c, r)) = cursor.zip(cur) else {
				return;
			};
			let field = match r.kind {
				RowKind::Text => Field::Text,
				RowKind::Open => r
					.attrs
					.first()
					.map_or(Field::Add, |(n, _)| Field::Value(n.clone())),
				_ => return,
			};
			edit(dt, c, field);
		},
		Key::Delete | Key::Backspace => send_on(dt, cur.as_ref(), R::Remove),
		Key::Char(c) if c.eq_ignore_ascii_case(&'h') && !alt => {
			send_on(dt, cur.as_ref(), R::ToggleHidden)
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Sends `make(node)` for row `r`'s node, when there is one.
fn send_on(dt: &mut Devtools, r: Option<&Row>, make: impl FnOnce(NodeId) -> R) {
	if let Some(r) = r {
		dt.send(Request::Elements(make(r.node)));
	}
}

/// The span of row `i` showing `field`, while the row is mounted.
fn part_span(dt: &Devtools, i: usize, field: &Field) -> Option<NodeId> {
	let slot = dt.panels.elements.pool.node(i)?;
	let line = dt.ui.children(slot).get(1).copied()?;
	let want = match field {
		Field::Value(n) => ("value", Some(n.as_str())),
		Field::Name(n) => ("name", Some(n.as_str())),
		Field::Text => ("text", None),
		Field::Add => ("end", None),
	};
	dt.ui.children(line).iter().copied().find(|&s| {
		let part = dt.ui.attr(s, "data-part").and_then(|v| v.text());
		let attr = dt.ui.attr(s, "data-attr").and_then(|v| v.text());
		part.as_deref() == Some(want.0) && (want.1.is_none() || attr.as_deref() == want.1)
	})
}

/// Opens an inline editor for `field` on row `i`.
fn edit(dt: &mut Devtools, i: usize, field: Field) {
	close_editor(dt, false);
	let Some(r) = row(dt, i) else {
		return;
	};
	let value = match &field {
		Field::Value(n) => r
			.attrs
			.iter()
			.find(|(k, _)| k == n)
			.map(|(_, v)| v.clone())
			.unwrap_or_default(),
		Field::Name(n) => n.clone(),
		Field::Add => String::new(),
		Field::Text => r.text.clone(),
	};
	let panel = &dt.panels.elements;
	let anchor = part_span(dt, i, &field);
	let spacer = panel.pool.spacer();
	let origin = paint::client_rect(&dt.ui, spacer);
	let (left, width) = anchor.map_or((24.0, 160.0), |a| {
		let r = paint::client_rect(&dt.ui, a);
		let left = if field == Field::Add { r.x + r.w } else { r.x };
		(left - origin.x, r.w.max(60.0) + 24.0)
	});
	let ui = &mut dt.ui;
	let input = ui.create(Tag::Input);
	ui.add_class(input, "dt-el-edit");
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "aria-label", match &field {
		Field::Value(_) => "Attribute value",
		Field::Name(_) => "Attribute name",
		Field::Add => "New attribute",
		Field::Text => "Text",
	});
	if field == Field::Add {
		ui.set_attr(input, "placeholder", "name=\"value\"");
	}
	#[expect(clippy::cast_precision_loss, reason = "row indices stay far below 2^24")]
	let top = i as f32 * ROW;
	ui.set_style(input, format!("top:{top}px;left:{left}px;min-width:{width}px"));
	ui.append(spacer, input);
	ui.set_input_value(input, &value);
	ui.focus(input);
	ui.on(input, EventKind::KeyDown, |dt: &mut Devtools, ev| {
		match ev.key {
			Some(Key::Enter) => close_editor(dt, true),
			Some(Key::Escape) => close_editor(dt, false),
			Some(Key::Tab) => tab_editor(dt, ev.mods.shift),
			_ => return,
		}
		ev.prevent();
		ev.stop();
	});
	ui.on(input, EventKind::Blur, |dt: &mut Devtools, _| close_editor(dt, true));
	dt.panels.elements.editor = Some(Editor { input, node: r.node, row: i, field });
}

/// Closes the inline editor, committing its value when `commit`.
fn close_editor(dt: &mut Devtools, commit: bool) {
	let Some(e) = dt.panels.elements.editor.take() else {
		return;
	};
	let text = dt.ui.input_value(e.input).to_owned();
	dt.ui.remove(e.input);
	let tree = dt.panels.elements.tree;
	dt.ui.focus(tree);
	if !commit {
		return;
	}
	let node = e.node;
	match e.field {
		Field::Value(name) => dt.send(Request::Elements(R::SetAttr { node, name, value: text })),
		Field::Name(from) => {
			let to = text.trim().to_owned();
			if to.is_empty() {
				dt.send(Request::Elements(R::RemoveAttr { node, name: from }));
			} else if to != from {
				dt.send(Request::Elements(R::RenameAttr { node, from, to }));
			}
		},
		Field::Add => {
			for (name, value) in parse_attrs(&text) {
				dt.send(Request::Elements(R::SetAttr { node, name, value }));
			}
		},
		Field::Text => dt.send(Request::Elements(R::SetText { node, text })),
	}
}

/// Commits the editor and opens the next (or previous) attribute field.
fn tab_editor(dt: &mut Devtools, back: bool) {
	let Some((i, field)) = dt
		.panels
		.elements
		.editor
		.as_ref()
		.map(|e| (e.row, e.field.clone()))
	else {
		return;
	};
	let names: Vec<String> = row(dt, i)
		.map(|r| r.attrs.into_iter().map(|(k, _)| k).collect())
		.unwrap_or_default();
	let at = |n: &str| names.iter().position(|k| k == n);
	let next = match (&field, back) {
		(Field::Name(n), false) => Some(Field::Value(n.clone())),
		(Field::Value(n), false) => Some(
			at(n)
				.and_then(|j| names.get(j + 1))
				.map_or(Field::Add, |k| Field::Name(k.clone())),
		),
		(Field::Value(n), true) => Some(Field::Name(n.clone())),
		(Field::Name(n), true) => at(n)
			.and_then(|j| j.checked_sub(1))
			.map(|j| Field::Value(names[j].clone())),
		_ => None,
	};
	close_editor(dt, true);
	if let Some(next) = next {
		edit(dt, i, next);
	}
}

/// `a="1" b=2 c` as name/value pairs.
fn parse_attrs(text: &str) -> Vec<(String, String)> {
	let mut out = Vec::new();
	let mut rest = text.trim();
	while !rest.is_empty() {
		let end = rest
			.find(|c: char| c == '=' || c.is_whitespace())
			.unwrap_or(rest.len());
		let name = rest[..end].to_owned();
		rest = rest[end..].trim_start();
		let value = if let Some(v) = rest.strip_prefix('=') {
			let v = v.trim_start();
			if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
				let body = &v[1..];
				let close = body.find(q).unwrap_or(body.len());
				rest = body.get(close + 1..).unwrap_or("").trim_start();
				body[..close].to_owned()
			} else {
				let close = v.find(char::is_whitespace).unwrap_or(v.len());
				rest = v[close..].trim_start();
				v[..close].to_owned()
			}
		} else {
			String::new()
		};
		if !name.is_empty() {
			out.push((name, value));
		}
	}
	out
}

/// The row's context menu.
fn context_menu(dt: &mut Devtools, i: usize, r: &Row, x: f32, y: f32) {
	let node = r.node;
	let element = r.kind == RowKind::Open;
	let forced = dt
		.model()
		.elements
		.forced
		.iter()
		.find(|(n, _)| *n == node)
		.map_or_else(ElementState::default, |(_, f)| *f);
	let checked = r.attrs.iter().any(|(k, _)| k == "checked");
	let first = r.attrs.first().map(|(k, _)| k.clone());
	let send =
		move |req: fn(NodeId) -> R| move |dt: &mut Devtools| dt.send(Request::Elements(req(node)));
	let mut states: Vec<MenuItem<Devtools>> = STATES
		.iter()
		.map(|&(flag, name)| {
			let on = forced.contains(flag);
			MenuItem::new(name)
				.checked(on)
				.on_click(move |dt: &mut Devtools| {
					dt.send(Request::Elements(R::ForceState { node, flag, on: !on }));
				})
		})
		.collect();
	states.push(MenuItem::separator());
	states.push(
		MenuItem::new("checked")
			.checked(checked)
			.on_click(move |dt: &mut Devtools| {
				let name = "checked".to_owned();
				let req = if checked {
					R::RemoveAttr { node, name }
				} else {
					R::SetAttr { node, name, value: String::new() }
				};
				dt.send(Request::Elements(req));
			}),
	);
	let copy = |label: &str, what: Copy| {
		MenuItem::new(label)
			.on_click(move |dt: &mut Devtools| dt.send(Request::Elements(R::Copy(node, what))))
	};
	let menu = Menu::<Devtools>::default()
		.label("Element")
		.item(
			MenuItem::new("Add attribute")
				.disabled(!element)
				.on_click(move |dt: &mut Devtools| edit(dt, i, Field::Add)),
		)
		.item(
			MenuItem::new("Edit attribute")
				.sub("⏎")
				.disabled(first.is_none())
				.on_click(move |dt: &mut Devtools| {
					if let Some(n) = first.clone() {
						edit(dt, i, Field::Value(n));
					}
				}),
		)
		.item(
			MenuItem::new("Edit text")
				.disabled(r.kind != RowKind::Text && (r.has_children || !element))
				.on_click(move |dt: &mut Devtools| edit(dt, i, Field::Text)),
		)
		.item(
			MenuItem::new("Duplicate element")
				.disabled(!element)
				.on_click(send(R::Duplicate)),
		)
		.item(
			MenuItem::new("Hide element")
				.sub("H")
				.disabled(!element)
				.on_click(send(R::ToggleHidden)),
		)
		.item(
			MenuItem::new("Delete element")
				.sub("⌫")
				.danger()
				.on_click(send(R::Remove)),
		)
		.item(MenuItem::separator())
		.item(MenuItem::submenu("Force state", states).disabled(!element))
		.item(MenuItem::separator())
		.item(
			MenuItem::new("Expand recursively")
				.sub("⌥→")
				.disabled(!r.has_children)
				.on_click(send(R::ExpandRecursive)),
		)
		.item(
			MenuItem::new("Collapse children")
				.disabled(!r.has_children)
				.on_click(send(R::CollapseChildren)),
		)
		.item(MenuItem::new("Scroll into view").on_click(send(R::ScrollIntoView)))
		.item(
			MenuItem::new("Focus")
				.disabled(!element)
				.on_click(send(R::Focus)),
		)
		.item(MenuItem::separator())
		.item(MenuItem::submenu("Copy", vec![
			copy("Copy element", Copy::Element),
			copy("Copy selector", Copy::Selector),
			copy("Copy Lua path", Copy::LuaPath),
		]))
		.item(MenuItem::new("Store as global variable").on_click(move |dt: &mut Devtools| {
			dt.send(Request::Console(console::Request::Store(node)));
		}))
		.item(MenuItem::new("Reveal in Accessibility panel").on_click(move |dt: &mut Devtools| {
			dt.send(Request::Select(Some(node)));
			dt.show(Tab::Accessibility);
		}));
	menu.open(&mut dt.ui, x, y);
}

/// Appends an empty-state line to `pane`.
fn empty(ui: &mut Ui<Devtools>, pane: NodeId, text: &str) {
	span(ui, pane, "dt-empty", text);
}

/// Appends a section title to `pane`.
fn heading(ui: &mut Ui<Devtools>, pane: NodeId, text: &str) {
	let h = ui.create(Tag::H4);
	ui.add_class(h, "dt-pane-head");
	ui.append_text(h, text);
	ui.append(pane, h);
}

/// Appends a `name  value` row to `pane`; `copy` adds a copy button.
fn kv(ui: &mut Ui<Devtools>, pane: NodeId, name: &str, value: &str, copy: bool) {
	let row = ui.create(Tag::Div);
	ui.add_class(row, "dt-kv");
	ui.append(pane, row);
	span(ui, row, "k", name);
	let v = span(ui, row, "v", value);
	ui.add_class(v, "dt-code");
	ui.set_attr(v, "title", value.to_owned());
	if copy {
		let b = ui.create(Tag::Button);
		ui.add_class(b, "dt-tool");
		ui.add_class(b, "sm");
		ui.add_class(b, "dt-kv-copy");
		ui.set_attr(b, "title", format!("Copy {name}"));
		ui.set_attr(b, "aria-label", format!("Copy {name}"));
		Component::<Devtools>::mount(Icon::Copy, ui, b);
		ui.append(row, b);
		let value = value.to_owned();
		ui.on(b, EventKind::Click, move |dt: &mut Devtools, _| dt.copy(value.clone()));
	}
}

/// Renders the Layout pane.
fn render_layout(dt: &mut Devtools) {
	let layout = dt.model().elements.layout.clone();
	let has_selection = dt.model().selected.is_some();
	let pane = dt.panels.elements.layout;
	let ui = &mut dt.ui;
	ui.clear_children(pane);
	heading(ui, pane, "Selected element");
	if has_selection && !layout.facts.is_empty() {
		for (k, v) in &layout.facts {
			kv(ui, pane, k, v, false);
		}
	} else {
		empty(ui, pane, "Select an element to see its layout");
	}
	for (grid, title) in [(true, "Grid"), (false, "Flexbox")] {
		heading(ui, pane, title);
		let list: Vec<_> = layout
			.containers
			.iter()
			.filter(|c| c.grid == grid)
			.collect();
		if list.is_empty() {
			let none = if grid {
				"No grid containers"
			} else {
				"No flex containers"
			};
			empty(ui, pane, none);
			continue;
		}
		for c in list {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "dt-lay-row");
			ui.append(pane, row);
			let check = ui.create(Tag::Button);
			ui.add_class(check, "dt-check");
			ui.set_attr(check, "role", "checkbox");
			ui.set_attr(check, "aria-checked", if c.color.is_some() { "true" } else { "false" });
			ui.set_attr(
				check,
				"aria-label",
				format!("Show the {} overlay of {}", if grid { "grid" } else { "flex" }, c.label),
			);
			ui.set_attr(check, "title", "Show overlay");
			if let Some(color) = c.color {
				ui.set_style(check, format!("--sw:{color}"));
			}
			ui.append(row, check);
			let (node, on) = (c.node, c.color.is_none());
			ui.on(check, EventKind::Click, move |dt: &mut Devtools, _| {
				dt.send(Request::Elements(R::LayoutOverlay(node, on)));
			});
			let link = span(ui, row, "dt-link", &c.label);
			ui.add_class(link, "dt-code");
			node_link(ui, link, node, false);
		}
	}
}

/// Renders the Event Listeners pane.
fn render_listeners(dt: &mut Devtools) {
	let ls = dt.model().elements.listeners.clone();
	let has_selection = dt.model().selected.is_some();
	let pane = dt.panels.elements.listeners;
	let ui = &mut dt.ui;
	ui.clear_children(pane);
	let bar = ui.create(Tag::Div);
	ui.add_class(bar, "dt-toolbar");
	ui.append(pane, bar);
	let check = ui.create(Tag::Button);
	ui.add_class(check, "dt-check-label");
	ui.set_attr(check, "role", "checkbox");
	ui.set_attr(check, "aria-checked", if ls.ancestors { "true" } else { "false" });
	ui.set_attr(check, "title", "List the ancestors' listeners too");
	span(ui, check, "dt-check", "");
	ui.append_text(check, "Ancestors");
	ui.append(bar, check);
	let on = !ls.ancestors;
	ui.on(check, EventKind::Click, move |dt: &mut Devtools, _| {
		dt.send(Request::Elements(R::ListenerAncestors(on)));
	});
	if !has_selection {
		empty(ui, pane, "Select an element to see its listeners");
		return;
	}
	if ls.groups.is_empty() {
		empty(ui, pane, "No event listeners");
		return;
	}
	for g in &ls.groups {
		let head = ui.create(Tag::Div);
		ui.add_class(head, "dt-ls-kind");
		ui.set_attr(head, "role", "heading");
		ui.set_attr(head, "aria-level", 4);
		span(ui, head, "dt-code", &g.name);
		span(ui, head, "n", &g.listeners.len().to_string());
		ui.append(pane, head);
		for l in &g.listeners {
			let row = ui.create(Tag::Div);
			ui.add_class(row, "dt-ls-row");
			ui.append(pane, row);
			let link = span(ui, row, "dt-link", &l.label);
			ui.add_class(link, "dt-code");
			node_link(ui, link, l.node, false);
			span(ui, row, "dt-ls-phase", if l.capture { "capture" } else { "bubble" });
			let b = ui.create(Tag::Button);
			ui.add_class(b, "dt-tool");
			ui.add_class(b, "sm");
			let label = format!("Remove {} listeners from {}", g.name, l.label);
			ui.set_attr(b, "title", label.clone());
			ui.set_attr(b, "aria-label", label);
			Component::<Devtools>::mount(Icon::Trash, ui, b);
			ui.append(row, b);
			let (node, kind) = (l.node, g.kind);
			ui.on(b, EventKind::Click, move |dt: &mut Devtools, _| {
				dt.send(Request::Elements(R::RemoveListeners(node, kind)));
			});
		}
	}
}

/// Renders the Properties pane.
fn render_properties(dt: &mut Devtools) {
	let sections = dt.model().elements.properties.clone();
	let pane = dt.panels.elements.properties;
	let ui = &mut dt.ui;
	ui.clear_children(pane);
	if sections.is_empty() {
		empty(ui, pane, "Select an element to see its properties");
		return;
	}
	for s in &sections {
		heading(ui, pane, s.title);
		for (k, v) in &s.rows {
			kv(ui, pane, k, v, true);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::parse_attrs;

	#[test]
	fn parses_new_attributes() {
		let got = parse_attrs("title=\"a b\" data-x=1 hidden role='tab'");
		let want = [("title", "a b"), ("data-x", "1"), ("hidden", ""), ("role", "tab")];
		assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
	}
}
