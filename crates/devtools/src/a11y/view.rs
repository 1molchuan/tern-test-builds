//! The Accessibility panel (the full tree, virtualized, as a `role=tree`)
//! and the Elements sidebar's Accessibility pane (the selected element's
//! node and its ancestors).
//!
//! Rows: click selects the element (`$0`), the disclosure folds, hovering
//! highlights the element in the inspected window; ↑↓ move, ←→ fold and
//! unfold (← on a leaf goes to the parent), ⏎ reveals the element in the
//! Elements panel.

use stencil_kit::{RowPool, RowView};
use stencil_ui::{EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Detail, Request, Row};
use crate::{
	link::{Highlight, Request as Top, SideTab, Tab},
	view::{Devtools, Hosts},
};

/// Row pitch in CSS px.
const STRIDE: f32 = 20.0;

/// Indent per level in CSS px.
const INDENT: f32 = 12.0;

/// A pooled row's elements and what they show.
pub struct Slot {
	/// The disclosure triangle.
	tw:    NodeId,
	/// The role.
	role:  NodeId,
	/// The name.
	name:  NodeId,
	/// The states.
	state: NodeId,
	/// The row and selection shown (`None`: never filled).
	shown: Option<(Row, bool)>,
}

/// Fills pooled rows from the published rows.
struct Fill<'a> {
	/// The rows.
	rows:     &'a [Row],
	/// The selected row.
	selected: Option<usize>,
}

impl RowView<Devtools> for Fill<'_> {
	type Slot = Slot;

	fn create(&mut self, ui: &mut Ui<Devtools>, node: NodeId) -> Slot {
		ui.add_class(node, "dt-ax-row");
		ui.set_attr(node, "role", "treeitem");
		let span = |ui: &mut Ui<Devtools>, class: &str| {
			let s = ui.create(Tag::Span);
			ui.add_class(s, class);
			ui.append(node, s);
			s
		};
		let tw = span(ui, "dt-tw");
		ui.set_attr(tw, "aria-hidden", "true");
		let role = span(ui, "dt-ax-role");
		let name = span(ui, "dt-ax-name");
		let state = span(ui, "dt-ax-states");
		Slot { tw, role, name, state, shown: None }
	}

	fn fill(&mut self, ui: &mut Ui<Devtools>, node: NodeId, slot: &mut Slot, row: usize) {
		let Some(r) = self.rows.get(row) else { return };
		let sel = self.selected == Some(row);
		if slot
			.shown
			.as_ref()
			.is_some_and(|(s, on)| s == r && *on == sel)
		{
			return;
		}
		ui.toggle_class(node, "sel", sel);
		ui.set_attr(node, "aria-selected", if sel { "true" } else { "false" });
		ui.set_attr(node, "aria-level", (r.depth + 1).to_string());
		if r.kids {
			ui.set_attr(node, "aria-expanded", if r.open { "true" } else { "false" });
		} else {
			ui.remove_attr(node, "aria-expanded");
		}
		ui.toggle_class(slot.tw, "kids", r.kids);
		ui.toggle_class(slot.tw, "open", r.open);
		ui.set_style(slot.tw, format!("margin-left:{}px", f32::from(r.depth) * INDENT));
		ui.set_text(slot.role, &r.role);
		ui.toggle_class(slot.name, "none", r.name.is_empty());
		ui.set_text(slot.name, if r.name.is_empty() { "" } else { &r.name });
		ui.set_text(slot.state, &r.states);
		ui.set_attr(node, "aria-label", format!("{} {}", r.role, r.name).trim().to_owned());
		slot.shown = Some((r.clone(), sel));
	}
}

/// The mounted Accessibility panel and pane.
pub struct Panel {
	/// Its root element.
	pub root: NodeId,
	/// The row count label.
	count:    NodeId,
	/// The tree's rows.
	pool:     RowPool<Slot>,
	/// The rows shown.
	rows:     Vec<Row>,
	/// The selected row.
	selected: Option<usize>,
	/// The row under the pointer.
	hover:    Option<usize>,
	/// The pane's body.
	pane:     NodeId,
	/// The detail the pane shows.
	detail:   Option<Detail>,
	/// The pane was rendered once.
	drawn:    bool,
	/// The model version rendered.
	seen:     u64,
}

impl Panel {
	/// Mounts the panel and the Elements sidebar pane into their hosts.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Accessibility);
		let r = ui!(ui, host =>
			<div class="dt-ax">
				<div class="dt-toolbar">
					<span class="dt-ax-title">"Accessibility tree"</span>
					<span class="dt-fill"/>
					<span ref=count class="dt-ax-count"/>
				</div>
				<div ref=tree class="dt-ax-tree dt-code" role="tree" tabindex="0"
					aria-label="Accessibility tree"/>
			</div>
		);
		let pool = RowPool::new(ui, r.tree, STRIDE, 8);
		ui.on(r.tree, EventKind::Scroll, |dt: &mut Devtools, _| sync(dt, false));
		ui.on(r.tree, EventKind::Click, |dt: &mut Devtools, ev| {
			let p = &dt.panels.a11y;
			let Some(row) = p.pool.row_at(&dt.ui, ev.target) else {
				return;
			};
			let Some(r) = p.rows.get(row) else { return };
			let key = r.key;
			let toggle = dt.ui.closest(ev.target, ".dt-tw").is_some() && r.kids;
			let open = !r.open;
			if toggle {
				dt.send(Top::A11y(Request::Toggle { key, open }));
			} else {
				dt.send(Top::A11y(Request::Select(key)));
			}
		});
		ui.on(r.tree, EventKind::DblClick, |dt: &mut Devtools, ev| {
			let p = &dt.panels.a11y;
			let Some(row) = p.pool.row_at(&dt.ui, ev.target) else {
				return;
			};
			if let Some(node) = p.rows.get(row).and_then(|r| r.node) {
				dt.reveal_node(node);
			}
		});
		ui.on(r.tree, EventKind::PointerMove, |dt: &mut Devtools, ev| {
			let p = &dt.panels.a11y;
			let row = p.pool.row_at(&dt.ui, ev.target);
			if row == p.hover {
				return;
			}
			let node = row.and_then(|i| p.rows.get(i)).and_then(|r| r.node);
			dt.panels.a11y.hover = row;
			dt.send(Top::Highlight(node.map(Highlight::Node)));
		});
		ui.on(r.tree, EventKind::PointerLeave, |dt: &mut Devtools, _| {
			dt.panels.a11y.hover = None;
			dt.send(Top::Highlight(None));
		});
		ui.on(r.tree, EventKind::KeyDown, |dt: &mut Devtools, ev| {
			if let Some(key) = ev.key.clone()
				&& step(dt, &key)
			{
				ev.prevent();
				ev.stop();
			}
		});
		let side = hosts.side(SideTab::Accessibility);
		let pane = ui.create(Tag::Div);
		ui.add_class(pane, "dt-ax-pane");
		ui.append(side, pane);
		ui.on(pane, EventKind::Click, |dt: &mut Devtools, ev| {
			let Some(link) = dt.ui.closest(ev.target, "[data-crumb]") else {
				return;
			};
			let at = dt
				.ui
				.attr(link, "data-crumb")
				.and_then(|v| v.text())
				.and_then(|t| t.parse().ok());
			let node = at.and_then(|i: usize| {
				dt.model()
					.a11y
					.detail
					.as_ref()
					.and_then(|d| d.path.get(i))
					.and_then(|c| c.node)
			});
			if let Some(node) = node {
				dt.send(Top::Select(Some(node)));
			}
		});
		Self {
			root: r.root,
			count: r.count,
			pool,
			rows: Vec::new(),
			selected: None,
			hover: None,
			pane,
			detail: None,
			drawn: false,
			seen: u64::MAX,
		}
	}

	/// Renders what the agent published (the tree while the panel shows,
	/// the pane while it shows).
	pub fn render(dt: &mut Devtools) {
		let view = dt.view();
		let tree = view.tab == Tab::Accessibility;
		let side = view.side_shows(SideTab::Accessibility);
		if !tree && !side {
			return;
		}
		let version = dt.model().a11y.version;
		if dt.panels.a11y.seen == version {
			return;
		}
		dt.panels.a11y.seen = version;
		let (rows, selected, detail) = {
			let m = dt.model();
			(m.a11y.rows.clone(), m.a11y.selected, m.a11y.detail.clone())
		};
		let moved = selected != dt.panels.a11y.selected;
		let p = &mut dt.panels.a11y;
		p.rows = rows;
		p.selected = selected;
		let count = format!("{} nodes", p.rows.len());
		dt.ui.set_text(p.count, &count);
		p.pool.set_len(&mut dt.ui, p.rows.len());
		p.pool.pin(selected);
		if moved && let Some(row) = selected {
			p.pool.scroll_to(&mut dt.ui, row, false);
		}
		sync(dt, true);
		let p = &mut dt.panels.a11y;
		if !p.drawn || p.detail != detail {
			render_pane(&mut dt.ui, p.pane, detail.as_ref());
			p.detail = detail;
			p.drawn = true;
		}
	}
}

/// Refills the tree's rows (every live one with `all`).
fn sync(dt: &mut Devtools, all: bool) {
	let p = &mut dt.panels.a11y;
	let mut fill = Fill { rows: &p.rows, selected: p.selected };
	p.pool.sync(&mut dt.ui, &mut fill, all);
}

/// The tree's keys; returns whether `key` was one.
fn step(dt: &mut Devtools, key: &Key) -> bool {
	let p = &dt.panels.a11y;
	let len = p.rows.len();
	if len == 0 {
		return false;
	}
	let at = p.selected.unwrap_or(0);
	let row = &p.rows[at];
	let target = match key {
		Key::Up => at.saturating_sub(1),
		Key::Down => (at + 1).min(len - 1),
		Key::Home => 0,
		Key::End => len - 1,
		Key::Right if row.kids && !row.open => {
			let key = row.key;
			dt.send(Top::A11y(Request::Toggle { key, open: true }));
			return true;
		},
		Key::Left if row.kids && row.open => {
			let key = row.key;
			dt.send(Top::A11y(Request::Toggle { key, open: false }));
			return true;
		},
		Key::Left => {
			let depth = row.depth;
			match p.rows[..at].iter().rposition(|r| r.depth < depth) {
				Some(parent) => parent,
				None => return true,
			}
		},
		Key::Enter => {
			if let Some(node) = row.node {
				dt.reveal_node(node);
			}
			return true;
		},
		_ => return false,
	};
	let key = p.rows[target].key;
	dt.send(Top::A11y(Request::Select(key)));
	true
}

/// Rebuilds the pane for `detail`.
fn render_pane(ui: &mut Ui<Devtools>, pane: NodeId, detail: Option<&Detail>) {
	ui.clear_children(pane);
	let Some(d) = detail else {
		let empty = ui.create(Tag::Div);
		ui.add_class(empty, "dt-empty");
		ui.append_text(empty, "Select an element to see its accessibility node.");
		ui.append(pane, empty);
		return;
	};
	let head = section(ui, pane, "Accessibility tree");
	let path = ui.create(Tag::Div);
	ui.add_class(path, "dt-ax-path");
	ui.set_attr(path, "role", "list");
	ui.append(head, path);
	for (i, crumb) in d.path.iter().enumerate() {
		let row = ui.create(Tag::Div);
		ui.add_class(row, "dt-ax-crumb");
		ui.add_class(row, "dt-code");
		ui.set_attr(row, "role", "listitem");
		let depth = u16::try_from(i).map_or(f32::MAX, f32::from);
		ui.set_style(row, format!("padding-left:{}px", INDENT.mul_add(depth, 6.0)));
		let last = i + 1 == d.path.len();
		let link = ui.create(if crumb.node.is_some() && !last {
			Tag::Button
		} else {
			Tag::Span
		});
		ui.add_class(link, "dt-ax-role");
		if crumb.node.is_some() && !last {
			ui.add_class(link, "dt-link");
			ui.set_attr(link, "data-crumb", i.to_string());
			ui.set_attr(link, "title", "Select this element");
		}
		ui.append_text(link, &crumb.role);
		ui.append(row, link);
		if !crumb.name.is_empty() {
			let name = ui.create(Tag::Span);
			ui.add_class(name, "dt-ax-name");
			ui.append_text(name, &crumb.name);
			ui.append(row, name);
		}
		ui.toggle_class(row, "cur", last && d.exposed);
		ui.append(path, row);
	}
	let props = section(ui, pane, "Computed properties");
	if !d.exposed {
		let note = ui.create(Tag::Div);
		ui.add_class(note, "dt-ax-note");
		ui.append_text(
			note,
			"Not exposed: assistive technology skips this element (generic, hidden or aria-hidden); \
			 its content joins the nearest exposed ancestor above.",
		);
		ui.append(props, note);
		return;
	}
	let list = ui.create(Tag::Dl);
	ui.add_class(list, "dt-ax-props");
	ui.append(props, list);
	let prop = |ui: &mut Ui<Devtools>, key: &str, value: &str, dim: bool| {
		let dt = ui.create(Tag::Dt);
		ui.append_text(dt, key);
		ui.append(list, dt);
		let dd = ui.create(Tag::Dd);
		ui.add_class(dd, "dt-code");
		ui.toggle_class(dd, "dim", dim);
		ui.append_text(dd, value);
		ui.append(list, dd);
	};
	let or_none = |s: &str| {
		if s.is_empty() {
			("—".to_owned(), true)
		} else {
			(format!("\"{s}\""), false)
		}
	};
	prop(ui, "Role", &d.role, false);
	let (name, dim) = or_none(&d.name);
	prop(ui, "Name", &name, dim);
	let (desc, dim) = or_none(&d.description);
	prop(ui, "Description", &desc, dim);
	let (value, dim) = or_none(&d.value);
	prop(ui, "Value", &value, dim);
	let states = if d.states.is_empty() {
		"—".to_owned()
	} else {
		d.states.join(", ")
	};
	prop(ui, "States", &states, d.states.is_empty());
	let actions = if d.actions.is_empty() {
		"—".to_owned()
	} else {
		d.actions.join(", ")
	};
	prop(ui, "Actions", &actions, d.actions.is_empty());
	if let Some([x, y, w, h]) = d.bounds {
		prop(ui, "Bounds", &format!("{x:.0}, {y:.0}  {w:.0} × {h:.0}"), false);
	}
}

/// A titled pane section under `pane`; returns its body.
fn section(ui: &mut Ui<Devtools>, pane: NodeId, title: &str) -> NodeId {
	let sec = ui.create(Tag::Section);
	ui.add_class(sec, "dt-ax-sec");
	ui.set_attr(sec, "aria-label", title.to_owned());
	let head = ui.create(Tag::H4);
	ui.append_text(head, title);
	ui.append(sec, head);
	ui.append(pane, sec);
	sec
}
