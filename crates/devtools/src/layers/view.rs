//! The Layers panel.
//!
//! The layer tree (indented by depth, with why each is a layer and its
//! size), a minimap of every layer's viewport rect and the selected layer's
//! details. Hovering a row highlights the layer in the inspected window;
//! ↑↓ move the selection.

use std::{cell::RefCell, rc::Rc};

use stencil_icons::Icon;
use stencil_kit::{
	Empty, Selection, TreeDriver, TreeNav, TreeNavAction, TreeNavRow, TreeNodes, TreeSelectMode,
};
use stencil_ui::{
	Event, EventKind, NodeId, PaintCx, Painted, Tag, Ui, VarColor,
	color::Rgba,
	gfx::{Paint, Radii, Rect, Size},
	ui,
};

use super::{Layer, Request};
use crate::{
	link::{Highlight, Request as Top, Tab},
	perf::view::{el, set_hidden, text},
	view::{Front, Hosts},
};

/// What the minimap painter draws.
#[derive(Default)]
struct Map {
	/// The viewport in CSS px.
	viewport: Size,
	/// Every layer's viewport rect.
	rects:    Vec<[f32; 4]>,
	/// The selected layer.
	selected: Option<usize>,
	/// The hovered layer.
	hovered:  Option<usize>,
	/// Viewport, outline and selection colors.
	colors:   [VarColor; 3],
}

/// One pooled tree row.
struct Row {
	/// The row.
	row:   NodeId,
	/// Name, reasons, size.
	cells: [NodeId; 3],
}

/// The mounted Layers panel.
pub struct Panel {
	/// Its root element.
	pub root:  NodeId,
	/// The toolbar's count.
	count:     NodeId,
	/// The empty state.
	empty:     NodeId,
	/// The layers' split.
	body:      NodeId,
	/// The tree.
	tree:      NodeId,
	/// Pooled rows.
	rows:      Vec<Row>,
	/// The minimap element.
	map:       NodeId,
	/// Its data.
	map_data:  Rc<RefCell<Map>>,
	/// The detail pane's list.
	detail:    NodeId,
	/// The detail pane's title.
	title:     NodeId,
	/// The selected layer.
	selected:  Option<usize>,
	/// Shared keyboard and selection state.
	nav:       TreeNav,
	selection: Selection<usize>,
	/// The hovered layer.
	hovered:   Option<usize>,
	/// The model version last rendered.
	seen:      u64,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Layers);
		let r = ui!(ui, host =>
			<div class="dt-layers">
				<div class="dt-toolbar lyr-bar" role="toolbar" aria-label="Layers">
					<button class="dt-tool" title="Refresh layers" aria-label="Refresh layers"
						on:click={|dt: &mut Front, _| dt.send(Top::Layers(Request::Refresh))}><i:repeat/></button>
					<span class="dt-sep" aria-hidden="true"/>
					<span ref=count class="lyr-count" role="status"/>
				</div>
				<div ref=empty/>
				<div ref=body class="lyr-body" hidden="true">
					<div ref=tree class="lyr-tree" role="tree" aria-label="Layers" tabindex="0"/>
					<aside class="lyr-side">
						<div ref=map class="lyr-map" role="img" aria-label="Layer rects over the viewport"/>
						<h3 ref=title class="lyr-title">"No layer selected"</h3>
						<dl ref=detail class="lyr-detail"/>
					</aside>
				</div>
			</div>
		);
		Empty::<Front>::default()
			.body("No compositing layers: everything paints straight into the window.")
			.skin(stencil_kit::EmptySkin { root: "dt-empty", ..Default::default() })
			.mount_into(ui, r.empty);
		let map_data = Rc::new(RefCell::new(Map::default()));
		ui.set_painted(r.map, MapPainted(Rc::clone(&map_data)));
		ui.on(r.tree, EventKind::PointerLeave, |dt: &mut Front, _| hover(dt, None));
		ui.on(r.tree, EventKind::KeyDown, |dt: &mut Front, ev| key(dt, ev));
		Self {
			root: r.root,
			count: r.count,
			empty: r.empty,
			body: r.body,
			tree: r.tree,
			rows: Vec::new(),
			map: r.map,
			map_data,
			detail: r.detail,
			title: r.title,
			selected: None,
			nav: TreeNav::default(),
			selection: Selection::new(),
			hovered: None,
			seen: u64::MAX,
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Front) {
		if dt.view().tab != Tab::Layers {
			return;
		}
		let version = dt.model().layers.version;
		if dt.panels.layers.seen == version {
			return;
		}
		dt.panels.layers.seen = version;
		let Front { ui, panels, link, .. } = dt;
		let link = link.borrow();
		let model = &link.model.layers;
		let p = &mut panels.layers;
		let n = model.layers.len();
		let label = match n {
			1 => "1 layer".to_owned(),
			n => format!("{n} layers"),
		};
		ui.set_text(p.count, &label);
		set_hidden(ui, p.empty, n > 0);
		set_hidden(ui, p.body, n == 0);
		p.selected = p.selected.filter(|i| *i < n);
		p.selection.retain(|i| *i < n);
		p.hovered = p.hovered.filter(|i| *i < n);
		while p.rows.len() < n {
			let row = el(ui, p.tree, Tag::Div, "lyr-row");
			ui.set_attr(row, "role", "treeitem");
			let i = p.rows.len();
			let cells = [
				el(ui, row, Tag::Span, "lyr-name"),
				el(ui, row, Tag::Span, "lyr-why"),
				el(ui, row, Tag::Span, "lyr-size"),
			];
			ui.on(row, EventKind::PointerEnter, move |dt: &mut Front, _| hover(dt, Some(i)));
			ui.on(row, EventKind::Click, move |dt: &mut Front, _| select(dt, i));
			p.rows.push(Row { row, cells });
		}
		for (i, row) in p.rows.iter().enumerate() {
			let Some(layer) = model.layers.get(i) else {
				set_hidden(ui, row.row, true);
				continue;
			};
			set_hidden(ui, row.row, false);
			ui.set_attr(row.row, "id", format!("tree-{:?}-{i}", p.tree));
			ui.set_attr(row.row, "aria-level", (layer.depth + 1).to_string());
			ui.set_style(row.row, format!("--d:{}", layer.depth).as_str());
			ui.set_text(row.cells[0], &format!("Layer {}", i + 1));
			ui.set_text(row.cells[1], &layer.reasons());
			let [_, _, w, h] = layer.rect;
			ui.set_text(row.cells[2], &format!("{} × {}", w.round(), h.round()));
			ui.set_attr(
				row.row,
				"aria-label",
				format!("{}, {} × {}", layer.label(i), w.round(), h.round()),
			);
		}
		{
			let mut map = p.map_data.borrow_mut();
			map.viewport = model.viewport;
			map.rects.clear();
			map.rects.extend(model.layers.iter().map(|l| l.rect));
		}
		p.show_selection(ui, &model.layers);
	}

	/// Marks the selected row and fills the detail pane.
	fn show_selection(&self, ui: &mut Ui<Front>, layers: &[Layer]) {
		if let Some(i) = self.selected {
			ui.set_attr(self.tree, "aria-activedescendant", format!("tree-{:?}-{i}", self.tree));
		} else {
			ui.remove_attr(self.tree, "aria-activedescendant");
		}
		for (i, row) in self.rows.iter().enumerate() {
			let on = self.selected == Some(i);
			ui.toggle_class(row.row, "on", on);
			ui.set_attr(row.row, "aria-selected", if on { "true" } else { "false" });
			ui.toggle_class(row.row, "hover", self.hovered == Some(i));
		}
		{
			let mut map = self.map_data.borrow_mut();
			map.selected = self.selected;
			map.hovered = self.hovered;
		}
		ui.mark_paint(self.map);
		ui.clear_children(self.detail);
		let Some((i, layer)) = self.selected.and_then(|i| layers.get(i).map(|l| (i, l))) else {
			ui.set_text(self.title, "Select a layer to see its details");
			return;
		};
		ui.set_text(self.title, &layer.label(i));
		let rect = |r: [f32; 4]| format!("{} × {} at {}, {}", n(r[2]), n(r[3]), n(r[0]), n(r[1]));
		let children = layers.iter().filter(|l| l.parent == Some(i)).count();
		let none = || "none".to_owned();
		let rows = [
			("Size", rect(layer.rect)),
			("Local bounds", rect(layer.bounds)),
			("Depth", layer.depth.to_string()),
			(
				"Parent",
				layer
					.parent
					.map_or_else(|| "the window".to_owned(), |p| format!("Layer {}", p + 1)),
			),
			("Children", children.to_string()),
			("Opacity", n(layer.opacity)),
			("Transform", layer.transform.clone().unwrap_or_else(none)),
			(
				"Clip",
				layer.clip.map_or_else(
					|| {
						if layer.shape {
							"shape".to_owned()
						} else {
							none()
						}
					},
					|(r, radius)| format!("{}, radius {}", rect(r), n(radius)),
				),
			),
			("Mask", layer.mask.clone().unwrap_or_else(none)),
			("Filters", list(&layer.filters)),
			("Backdrop", list(&layer.backdrop)),
			("Blend", layer.blend.clone()),
			("Raster scale", layer.raster_scale.map_or_else(|| "inherited".to_owned(), n)),
		];
		for (label, value) in rows {
			text(ui, self.detail, "lyr-dt", label);
			let dd = text(ui, self.detail, "lyr-dd", &value);
			ui.toggle_class(dd, "dim", value == "none");
		}
	}
}

/// Highlights layer `i` in the inspected window (or nothing).
fn hover(dt: &mut Front, i: Option<usize>) {
	if dt.panels.layers.hovered == i {
		return;
	}
	dt.panels.layers.hovered = i;
	let highlight = {
		let model = dt.model();
		i.and_then(|i| {
			model
				.layers
				.layers
				.get(i)
				.map(|l| Highlight::Rect { rect: l.rect, label: l.label(i) })
		})
	};
	dt.send(Top::Highlight(highlight));
	refresh_selection(dt);
}

/// Selects layer `i`.
fn select(dt: &mut Front, i: usize) {
	dt.panels.layers.selected = Some(i);
	dt.panels.layers.selection.select_only(i);
	refresh_selection(dt);
}

/// Shows the selection and the hover after they changed.
fn refresh_selection(dt: &mut Front) {
	let Front { ui, panels, link, .. } = dt;
	let link = link.borrow();
	panels.layers.show_selection(ui, &link.model.layers.layers);
}

/// Navigates the visible layer tree.
fn key(dt: &mut Front, ev: &mut Event) {
	let Some(key) = ev.key else { return };
	let action = {
		let Front { ui, panels, link, .. } = dt;
		let link = link.borrow();
		let layers = &link.model.layers.layers;
		let p = &mut panels.layers;
		let keys: Vec<_> = (0..layers.len()).collect();
		let labels: Vec<_> = layers.iter().enumerate().map(|(i, l)| l.label(i)).collect();
		let rows: Vec<_> = layers
			.iter()
			.zip(&labels)
			.map(|(layer, label)| TreeNavRow {
				depth: layer.depth,
				has_children: false,
				open: true,
				label,
			})
			.collect();
		let nodes: Vec<_> = p
			.rows
			.iter()
			.take(layers.len())
			.map(|row| row.row)
			.collect();
		let driver = TreeDriver {
			root:     p.tree,
			scroller: p.tree,
			stride:   20.0,
			nodes:    TreeNodes::Active(&nodes),
			keys:     &keys,
			rows:     &rows,
			mode:     TreeSelectMode::Replace,
		};
		let action = p.nav.key(key, &rows, p.selected, driver.page(ui), ev.time);
		driver.apply(ui, &mut p.selection, action)
	};
	match action {
		TreeNavAction::Move(next) => {
			select(dt, next);
			let rect = dt
				.model()
				.layers
				.layers
				.get(next)
				.map(|l| (l.rect, l.label(next)));
			if let Some((rect, label)) = rect {
				dt.send(Top::Highlight(Some(Highlight::Rect { rect, label })));
			}
		},
		TreeNavAction::Ignored => return,
		_ => {},
	}
	ev.prevent();
	ev.stop();
}

/// The minimap's painted content: the viewport scaled into the element,
/// every layer's outline, the hovered and selected ones filled.
struct MapPainted(Rc<RefCell<Map>>);

impl Painted for MapPainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let mut map = self.0.borrow_mut();
		let map = &mut *map;
		for (color, var) in map
			.colors
			.iter_mut()
			.zip(["--lyr-vp", "--lyr-line", "--lyr-sel"])
		{
			color.sync(cx.style, var);
		}
		let r = cx.content;
		let Size { w: vw, h: vh } = map.viewport;
		if vw <= 0.0 || vh <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
			return;
		}
		let s = (r.w / vw).min(r.h / vh);
		let (ox, oy) = (r.x + (r.w - vw * s) / 2.0, r.y + (r.h - vh * s) / 2.0);
		let gray = Rgba::new(0.5, 0.5, 0.5, 1.0);
		let [vp, line, sel] = [0, 1, 2].map(|i| map.colors[i].get(gray));
		let frame = Rect::new(ox, oy, vw * s, vh * s);
		cx.scene.fill(frame, Radii::all(2.0), &Paint::Solid(vp));
		cx.scene.push_clip(frame, Radii::all(2.0));
		let scaled = |q: &[f32; 4]| {
			Rect::new(
				q[0].mul_add(s, ox),
				q[1].mul_add(s, oy),
				(q[2] * s).max(1.0),
				(q[3] * s).max(1.0),
			)
		};
		let line = Paint::Solid(line);
		for q in &map.rects {
			cx.scene.ring(scaled(q), Radii::ZERO, 1.0, &line);
		}
		for (i, alpha) in [(map.hovered, 0.18), (map.selected, 0.32)] {
			if let Some(q) = i.and_then(|i| map.rects.get(i)) {
				let rect = scaled(q);
				cx.scene
					.fill(rect, Radii::ZERO, &Paint::Solid(sel.with_alpha(sel.a() * alpha)));
				cx.scene.ring(rect, Radii::ZERO, 1.5, &Paint::Solid(sel));
			}
		}
		cx.scene.pop_clip();
	}
}

/// `v` rounded to two decimals, without trailing zeros.
fn n(v: f32) -> String {
	let s = format!("{v:.2}");
	s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A list's items, comma-separated (`none` when empty).
fn list(items: &[String]) -> String {
	if items.is_empty() {
		"none".to_owned()
	} else {
		items.join(", ")
	}
}
