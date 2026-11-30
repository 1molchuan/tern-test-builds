//! The Accessibility panel (the full tree, virtualized, as a `role=tree`)
//! and the Elements sidebar's Accessibility pane (the selected element's
//! node and its ancestors).
//!
//! Rows: click selects the element (`$0`), the disclosure folds, hovering
//! highlights the element in the inspected window; ↑↓ move, ←→ fold and
//! unfold (← on a leaf goes to the parent), ⏎ reveals the element in the
//! Elements panel.

use stencil_kit::{
	Empty, Selection, TreeDriver, TreeNav, TreeNavAction, TreeNavRow, TreeNodes, TreeSelectMode,
	rows::Rows,
};
use stencil_ui::{Component, EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Detail, Request, Row};
use crate::{
	link::{Highlight, Request as Top, SideTab, Tab},
	view::{Front, Hosts},
};

/// Row pitch in CSS px.
const STRIDE: f32 = 20.0;

/// Indent per level in CSS px.
const INDENT: f32 = 12.0;

/// A mounted row's elements and what they show.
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

/// The tree's rows.
const fn list(dt: &mut Front) -> &mut Rows<Slot> {
	&mut dt.panels.a11y.list
}

/// Builds a row's children.
fn create_row(ui: &mut Ui<Front>, node: NodeId) -> Slot {
	ui.add_class(node, "dt-ax-row");
	ui.set_attr(node, "role", "treeitem");
	let span = |ui: &mut Ui<Front>, class: &str| {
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

/// Shows published row `row` in `node`.
fn fill_row(dt: &mut Front, node: NodeId, slot: &mut Slot, row: usize) {
	let Front { ui, panels, .. } = dt;
	let p = &panels.a11y;
	let Some(r) = p.rows.get(row) else { return };
	let sel = p.selected == Some(row);
	ui.set_attr(node, "id", format!("tree-{:?}-{row}", p.tree));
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
	ui.set_attr(
		node,
		"aria-label",
		stencil_i18n::tr!("inspect.a11y.row_label", role = &r.role, name = &r.name)
			.trim()
			.to_owned(),
	);
	slot.shown = Some((r.clone(), sel));
}

/// The mounted Accessibility panel and pane.
pub struct Panel {
	/// Its root element.
	pub root:  NodeId,
	/// The row count label.
	count:     NodeId,
	/// The tree's rows.
	list:      Rows<Slot>,
	/// Focusable tree.
	tree:      NodeId,
	/// Shared keyboard and selection state.
	nav:       TreeNav,
	selection: Selection<u64>,
	/// The rows shown.
	rows:      Vec<Row>,
	/// The selected row.
	selected:  Option<usize>,
	/// The row under the pointer.
	hover:     Option<usize>,
	/// The pane's body.
	pane:      NodeId,
	/// The detail the pane shows.
	detail:    Option<Detail>,
	/// The pane was rendered once.
	drawn:     bool,
	/// The model version rendered.
	seen:      u64,
}

impl Panel {
	/// Mounts the panel and the Elements sidebar pane into their hosts.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Accessibility);
		let r = ui!(ui, host =>
			<div class="dt-ax">
				<div class="dt-toolbar">
					<span class="dt-ax-title">{stencil_i18n::tr!("inspect.a11y.accessibility_tree")}</span>
					<span class="dt-fill"/>
					<span ref=count class="dt-ax-count"/>
				</div>
				<div ref=tree class="dt-ax-tree dt-code" role="tree" tabindex="0"
					aria-label={stencil_i18n::tr!("inspect.a11y.accessibility_tree")}/>
			</div>
		);
		let list = Rows::mount(ui, r.tree, STRIDE, "dt-rows", "tree-row", list, create_row, fill_row);
		ui.on(r.tree, EventKind::Click, |dt: &mut Front, ev| {
			let p = &dt.panels.a11y;
			let Some(row) = p.list.row_at(&dt.ui, ev.target) else {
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
		ui.on(r.tree, EventKind::DblClick, |dt: &mut Front, ev| {
			let p = &dt.panels.a11y;
			let Some(row) = p.list.row_at(&dt.ui, ev.target) else {
				return;
			};
			if let Some(node) = p.rows.get(row).and_then(|r| r.node) {
				dt.reveal_node(node);
			}
		});
		ui.on(r.tree, EventKind::PointerMove, |dt: &mut Front, ev| {
			let p = &dt.panels.a11y;
			let row = p.list.row_at(&dt.ui, ev.target);
			if row == p.hover {
				return;
			}
			let node = row.and_then(|i| p.rows.get(i)).and_then(|r| r.node);
			dt.panels.a11y.hover = row;
			dt.send(Top::Highlight(node.map(Highlight::Node)));
		});
		ui.on(r.tree, EventKind::PointerLeave, |dt: &mut Front, _| {
			dt.panels.a11y.hover = None;
			dt.send(Top::Highlight(None));
		});
		ui.on(r.tree, EventKind::KeyDown, |dt: &mut Front, ev| {
			if !ev.mods.primary
				&& !ev.mods.secondary
				&& !ev.mods.alt
				&& let Some(key) = ev.key
				&& step(dt, key, ev.time)
			{
				ev.prevent();
				ev.stop();
			}
		});
		let side = hosts.side(SideTab::Accessibility);
		let pane = ui.create(Tag::Div);
		ui.add_class(pane, "dt-ax-pane");
		ui.append(side, pane);
		ui.on(pane, EventKind::Click, |dt: &mut Front, ev| {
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
			list,
			tree: r.tree,
			nav: TreeNav::default(),
			selection: Selection::new(),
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
	pub fn render(dt: &mut Front) {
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
		if let Some(key) = selected.and_then(|i| p.rows.get(i)).map(|r| r.key) {
			p.selection.select_only(key);
		} else {
			p.selection.clear();
		}
		let count = stencil_i18n::tr!("inspect.a11y.node_count", count = p.rows.len());
		dt.ui.set_text(p.count, &count);
		p.list.set_len(&mut dt.ui, p.rows.len());
		p.list.pin(&mut dt.ui, selected);
		if let Some(row) = selected {
			dt.ui
				.set_attr(p.tree, "aria-activedescendant", format!("tree-{:?}-{row}", p.tree));
		} else {
			dt.ui.remove_attr(p.tree, "aria-activedescendant");
		}
		if moved && let Some(row) = selected {
			p.list
				.reveal(&mut dt.ui, row, stencil_ui::ScrollBlock::Nearest);
		}
		Rows::refill(dt, list, fill_row);
		let p = &mut dt.panels.a11y;
		if !p.drawn || p.detail != detail {
			render_pane(&mut dt.ui, p.pane, detail.as_ref());
			p.detail = detail;
			p.drawn = true;
		}
	}
}

/// The tree's keys; returns whether `key` was one.
fn step(dt: &mut Front, key: Key, now: f64) -> bool {
	let p = &mut dt.panels.a11y;
	let keys: Vec<_> = p.rows.iter().map(|r| r.key).collect();
	let rows: Vec<_> = p
		.rows
		.iter()
		.map(|r| TreeNavRow {
			depth:        usize::from(r.depth),
			has_children: r.kids,
			open:         r.open,
			label:        if r.name.is_empty() { &r.role } else { &r.name },
		})
		.collect();
	let driver = TreeDriver {
		root:     p.tree,
		scroller: p.tree,
		stride:   STRIDE,
		nodes:    TreeNodes::Virtual(p.list.el),
		keys:     &keys,
		rows:     &rows,
		mode:     TreeSelectMode::Replace,
	};
	let action = p.nav.key(key, &rows, p.selected, driver.page(&dt.ui), now);
	let action = driver.apply(&mut dt.ui, &mut p.selection, action);
	let at = p.selected.unwrap_or(0);
	match action {
		TreeNavAction::Move(target) => dt.send(Top::A11y(Request::Select(keys[target]))),
		TreeNavAction::Fold(open) => {
			dt.send(Top::A11y(Request::Toggle { key: keys[at], open }));
		},
		TreeNavAction::Activate => {
			if let Some(node) = p.rows.get(at).and_then(|row| row.node) {
				dt.reveal_node(node);
			}
		},
		TreeNavAction::Handled => {},
		TreeNavAction::Ignored => return false,
	}
	true
}

/// Rebuilds the pane for `detail`.
fn render_pane(ui: &mut Ui<Front>, pane: NodeId, detail: Option<&Detail>) {
	ui.clear_children(pane);
	let Some(d) = detail else {
		Empty::<Front>::default()
			.body(stencil_i18n::tr!("inspect.a11y.select_an_element_to_see_its_accessibility_node"))
			.skin(stencil_kit::EmptySkin { root: "dt-empty", ..Default::default() })
			.mount(ui, pane);
		return;
	};
	let head = section(ui, pane, &stencil_i18n::tr!("inspect.a11y.accessibility_tree"));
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
			ui.set_attr(link, "title", stencil_i18n::tr!("inspect.a11y.select_this_element"));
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
	let props = section(ui, pane, &stencil_i18n::tr!("inspect.a11y.computed_properties"));
	if !d.exposed {
		let note = ui.create(Tag::Div);
		ui.add_class(note, "dt-ax-note");
		ui.append_text(note, &stencil_i18n::tr!("inspect.a11y.not_exposed"));
		ui.append(props, note);
		return;
	}
	let list = ui.create(Tag::Dl);
	ui.add_class(list, "dt-ax-props");
	ui.append(props, list);
	let prop = |ui: &mut Ui<Front>, key: &str, value: &str, dim: bool| {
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
	prop(ui, &stencil_i18n::tr!("inspect.a11y.role"), &d.role, false);
	let (name, dim) = or_none(&d.name);
	prop(ui, &stencil_i18n::tr!("inspect.a11y.name"), &name, dim);
	let (desc, dim) = or_none(&d.description);
	prop(ui, &stencil_i18n::tr!("inspect.a11y.description"), &desc, dim);
	let (value, dim) = or_none(&d.value);
	prop(ui, &stencil_i18n::tr!("inspect.a11y.value"), &value, dim);
	let states = if d.states.is_empty() {
		"—".to_owned()
	} else {
		d.states.join(", ")
	};
	prop(ui, &stencil_i18n::tr!("inspect.a11y.states"), &states, d.states.is_empty());
	let actions = if d.actions.is_empty() {
		"—".to_owned()
	} else {
		d.actions.join(", ")
	};
	prop(ui, &stencil_i18n::tr!("inspect.a11y.actions"), &actions, d.actions.is_empty());
	if let Some(b) = d.bounds {
		prop(
			ui,
			&stencil_i18n::tr!("inspect.a11y.bounds"),
			&format!("{:.0}, {:.0}  {:.0} × {:.0}", b.x, b.y, b.w, b.h),
			false,
		);
	}
}

/// A titled pane section under `pane`; returns its body.
fn section(ui: &mut Ui<Front>, pane: NodeId, title: &str) -> NodeId {
	let sec = ui.create(Tag::Section);
	ui.add_class(sec, "dt-ax-sec");
	ui.set_attr(sec, "aria-label", title.to_owned());
	let head = ui.create(Tag::H4);
	ui.append_text(head, title);
	ui.append(sec, head);
	ui.append(pane, sec);
	sec
}
