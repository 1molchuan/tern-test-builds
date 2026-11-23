//! Read-only tables with app-rendered virtual rows.

use std::{
	cell::{Cell, RefCell},
	hash::Hash,
	marker::PhantomData,
	rc::Rc,
};

use stencil_hash::HashMap;
use stencil_math::Vec2;
use stencil_ui::{EventKind, HasUi, Items, NodeId, PointerButton, Tag, Ui};

use super::{decorative_glyph, rows};

/// The direction of a column's sort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDirection {
	/// Values increase down the table.
	Ascending,
	/// Values decrease down the table.
	Descending,
}

/// The alignment of a column's contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
	/// Align at the leading edge.
	#[default]
	Start,
	/// Align at the trailing edge.
	End,
}

/// A table column and its header presentation.
pub struct Column<'a> {
	/// The visible header label.
	pub label:    &'a str,
	/// Additional header classes, separated by spaces.
	pub class:    &'a str,
	/// Fixed width in pixels, if any.
	pub width:    Option<f32>,
	/// Relative growth within available space.
	pub grow:     f32,
	/// Header and cell alignment.
	pub align:    Align,
	/// Whether the header changes the sort.
	pub sortable: bool,
}

/// The shared geometry of a table column.
#[derive(Clone, Copy)]
pub struct ColumnGeometry {
	/// Fixed width in pixels, if any.
	pub width: Option<f32>,
	/// Relative growth within available space.
	pub grow:  f32,
	/// Header and cell alignment.
	pub align: Align,
}

impl Column<'_> {
	/// Returns the geometry shared by this column's header and cells.
	pub const fn geometry(&self) -> ColumnGeometry {
		ColumnGeometry { width: self.width, grow: self.grow, align: self.align }
	}
}

/// Creates cached row contents using the table's column geometry.
pub type Create<A, S> = fn(&mut Ui<A>, NodeId, &[ColumnGeometry]) -> S;

/// Handles for a table's header, scrolling grid and virtual body.
pub struct Table<A> {
	/// The header row.
	pub head:     NodeId,
	/// The scrolling grid.
	pub scroller: NodeId,
	/// The virtual row container.
	pub body:     NodeId,
	/// Header nodes in column order.
	pub headers:  Vec<NodeId>,
	/// The geometry shared with app-rendered body cells.
	pub columns:  Rc<[ColumnGeometry]>,
	sort:         Rc<Cell<Option<(usize, SortDirection)>>>,
	sort_headers: Rc<RefCell<Vec<(NodeId, bool)>>>,
	app:          PhantomData<fn(&mut A)>,
}

impl<A: HasUi> Table<A> {
	/// Builds headers and a virtual body in existing app-provided slots.
	pub fn mount(
		ui: &mut Ui<A>,
		head: NodeId,
		scroller: NodeId,
		columns: &[Column<'_>],
		stride: f32,
		items: Items<A>,
		on_sort: impl Fn(&mut A, usize, SortDirection) + 'static,
	) -> Self {
		let body = rows::container(ui, scroller, 0, stride);
		ui.set_items(body, items);
		let geometry = columns.iter().map(Column::geometry).collect::<Rc<[_]>>();
		Self::with_body(ui, head, scroller, body, columns, geometry, on_sort)
	}

	/// Builds a table around a cached virtual row list.
	pub fn mount_cached<S: 'static>(
		ui: &mut Ui<A>,
		head: NodeId,
		scroller: NodeId,
		columns: &[Column<'_>],
		stride: f32,
		class: &str,
		row_class: &str,
		get: rows::Get<A, S>,
		create: Create<A, S>,
		fill: rows::Fill<A, S>,
		on_sort: impl Fn(&mut A, usize, SortDirection) + 'static,
	) -> (Self, rows::Rows<S>) {
		let geometry = columns.iter().map(Column::geometry).collect::<Rc<[_]>>();
		let row_geometry = Rc::clone(&geometry);
		let rows = rows::Rows::mount(
			ui,
			scroller,
			stride,
			class,
			row_class,
			get,
			move |ui, node| create(ui, node, &row_geometry),
			fill,
		);
		let table = Self::with_body(ui, head, scroller, rows.el, columns, geometry, on_sort);
		(table, rows)
	}

	fn with_body(
		ui: &mut Ui<A>,
		head: NodeId,
		scroller: NodeId,
		body: NodeId,
		columns: &[Column<'_>],
		geometry: Rc<[ColumnGeometry]>,
		on_sort: impl Fn(&mut A, usize, SortDirection) + 'static,
	) -> Self {
		let mut head_branch = head;
		let mut scroller_branch = scroller;
		let mut head_ancestors = Vec::new();
		let mut at = Some(head);
		while let Some(node) = at {
			head_ancestors.push(node);
			at = ui.parent(node);
		}
		let mut common = scroller;
		while !head_ancestors.contains(&common) {
			scroller_branch = common;
			common = ui.parent(common).expect("table slots share an ancestor");
		}
		while ui.parent(head_branch) != Some(common) {
			head_branch = ui.parent(head_branch).expect("header is below grid");
		}
		let grid = ui.create(Tag::Div);
		ui.set_style(grid, "display:contents");
		ui.set_attr(grid, "role", "grid");
		let label = ui
			.attr(scroller, "aria-label")
			.and_then(|value| value.text())
			.map(|label| label.into_owned());
		if let Some(label) = label {
			ui.set_attr(grid, "aria-label", label);
		}
		ui.insert_before(common, grid, Some(head_branch));
		ui.append(grid, head_branch);
		if scroller_branch != head_branch {
			ui.append(grid, scroller_branch);
		}
		ui.remove_attr(scroller, "role");
		ui.remove_attr(scroller, "aria-label");
		let group = ui.create(Tag::Div);
		ui.set_style(group, "display:contents");
		ui.set_attr(group, "role", "rowgroup");
		let parent = ui.parent(head).expect("header belongs to grid");
		ui.insert_before(parent, group, Some(head));
		ui.append(group, head);
		ui.set_attr(head, "role", "row");
		ui.set_attr(body, "role", "rowgroup");
		let sort = Rc::new(Cell::new(None));
		let on_sort = Rc::new(on_sort);
		let all_headers = Rc::new(RefCell::new(Vec::new()));
		let headers = columns
			.iter()
			.enumerate()
			.map(|(index, col)| {
				let node = ui.create(if col.sortable { Tag::Button } else { Tag::Span });
				for class in col.class.split_ascii_whitespace() {
					ui.add_class(node, class);
				}
				ui.set_attr(node, "role", "columnheader");
				all_headers.borrow_mut().push((node, col.sortable));
				apply_geometry(ui, node, col.geometry());
				ui.append(head, node);
				let label = ui.create(Tag::Span);
				ui.add_class(label, "lbl");
				ui.append_text(label, col.label);
				ui.append(node, label);
				if col.sortable {
					ui.add_class(node, "table-column");
					ui.set_attr(node, "aria-sort", "none");
					decorative_glyph(ui, |glyphs| glyphs.chev, node);
					let sort = Rc::clone(&sort);
					let on_sort = Rc::clone(&on_sort);
					let all_headers = Rc::clone(&all_headers);
					ui.on(node, EventKind::Click, move |app: &mut A, _| {
						let direction = match sort.get() {
							Some((col, SortDirection::Ascending)) if col == index => {
								SortDirection::Descending
							},
							_ => SortDirection::Ascending,
						};
						let selected = Some((index, direction));
						sort.set(selected);
						paint_sort(app.ui(), &all_headers.borrow(), selected);
						on_sort(app, index, direction);
					});
				}
				node
			})
			.collect();
		Self {
			head,
			scroller,
			body,
			headers,
			columns: geometry,
			sort,
			sort_headers: all_headers,
			app: PhantomData,
		}
	}

	/// Inserts a slot immediately above the header for an app-provided filter
	/// field.
	pub fn filter_slot(&self, ui: &mut Ui<A>) -> Option<NodeId> {
		let group = ui.parent(self.head)?;
		let parent = ui.parent(group)?;
		let slot = ui.create(Tag::Div);
		ui.add_class(slot, "table-filter");
		ui.insert_before(parent, slot, Some(group));
		Some(slot)
	}

	/// Synchronizes the header's accessible sort state with the app's model.
	pub fn set_sort(&self, ui: &mut Ui<A>, sorted: Option<(usize, SortDirection)>) {
		self.sort.set(sorted);
		paint_sort(ui, &self.sort_headers.borrow(), sorted);
	}

	/// Invokes a callback when a virtual row is double-clicked.
	pub fn on_activate(&self, ui: &mut Ui<A>, callback: impl Fn(&mut A, usize) + 'static) {
		let body = self.body;
		ui.on(self.scroller, EventKind::DblClick, move |app: &mut A, ev| {
			if let Some(row) = app.ui().item_index(body, ev.target) {
				callback(app, row);
			}
		});
	}

	/// Invokes a callback for a secondary press on a virtual row.
	pub fn on_menu(&self, ui: &mut Ui<A>, callback: impl Fn(&mut A, usize, Vec2) + 'static) {
		let body = self.body;
		ui.on(self.scroller, EventKind::PointerDown, move |app: &mut A, ev| {
			if ev.button == PointerButton::Secondary
				&& let Some(row) = app.ui().item_index(body, ev.target)
			{
				callback(app, row, Vec2::new(ev.x, ev.y));
			}
		});
	}
}

fn paint_sort<A: 'static>(
	ui: &mut Ui<A>,
	headers: &[(NodeId, bool)],
	sorted: Option<(usize, SortDirection)>,
) {
	for (index, &(head, sortable)) in headers.iter().enumerate() {
		if !sortable {
			continue;
		}
		let on = sorted.is_some_and(|(col, _)| col == index);
		let up = sorted == Some((index, SortDirection::Ascending));
		ui.toggle_class(head, "on", on);
		ui.toggle_class(head, "up", up);
		ui.set_attr(
			head,
			"aria-sort",
			if !on {
				"none"
			} else if up {
				"ascending"
			} else {
				"descending"
			},
		);
	}
}

fn apply_geometry<A: 'static>(ui: &mut Ui<A>, node: NodeId, geometry: ColumnGeometry) {
	let width = geometry
		.width
		.map_or_else(String::new, |width| format!("width:{width}px;"));
	if geometry.width.is_some() || geometry.grow != 0.0 {
		ui.set_style(node, format!("{width}flex-grow:{}", geometry.grow));
	}
	if geometry.align == Align::End {
		ui.add_class(node, "table-end");
	}
}

/// The semantic role of a cell in a read-only table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableCellRole {
	/// A body cell.
	Cell,
	/// A column header.
	ColumnHeader,
}

/// A read-only table frame with caller-owned headers, rows and chrome.
pub struct TableFrame {
	/// The table element.
	pub root: NodeId,
	/// The virtual row group.
	pub body: NodeId,
}

impl TableFrame {
	/// Appends a table and its row group, using the caller's styling classes.
	pub fn mount<A: 'static>(
		ui: &mut Ui<A>,
		parent: NodeId,
		table_class: &str,
		body_class: &str,
	) -> Self {
		let root = ui.create(Tag::Div);
		ui.add_class(root, table_class);
		ui.set_attr(root, "role", "table");
		ui.append(parent, root);
		let body = ui.create(Tag::Div);
		ui.add_class(body, body_class);
		ui.set_attr(body, "role", "rowgroup");
		ui.append(root, body);
		Self { root, body }
	}

	/// Creates a detached table row for caller-rendered content.
	pub fn row<A: 'static>(ui: &mut Ui<A>, class: &str) -> NodeId {
		let row = ui.create(Tag::Div);
		ui.add_class(row, class);
		ui.set_attr(row, "role", "row");
		row
	}

	/// Creates a detached table cell or header for caller-rendered content.
	pub fn cell<A: 'static>(ui: &mut Ui<A>, class: &str, role: TableCellRole) -> NodeId {
		let cell = ui.create(Tag::Div);
		ui.add_class(cell, class);
		ui.set_attr(cell, "role", match role {
			TableCellRole::Cell => "cell",
			TableCellRole::ColumnHeader => "columnheader",
		});
		cell
	}

	/// Finds the row under an event target and returns its stable key.
	pub fn hit_row<A: 'static>(
		ui: &Ui<A>,
		body: NodeId,
		target: NodeId,
		row_class: &str,
		key_attr: &str,
	) -> Option<(NodeId, String)> {
		let row = ui
			.inclusive_ancestors(target)
			.take_while(|&node| node != body)
			.find(|&node| ui.has_class(node, row_class))?;
		let key = ui.attr(row, key_attr)?.text()?.into_owned();
		Some((row, key))
	}
}

/// Reconciles externally rendered virtual rows by stable key.
///
/// The caller owns each row's contents and updates it through `render`; this
/// keeps rich cells and event policy outside the table while the table owns
/// row mounting, ordering and removal.
pub fn reconcile_rows<A: 'static, K: Eq + Hash, S>(
	ui: &mut Ui<A>,
	body: NodeId,
	count: usize,
	stride: f32,
	old: Vec<S>,
	key_of: impl Fn(&S) -> K,
	mut key_at: impl FnMut(usize) -> Option<K>,
	mut render: impl FnMut(&mut Ui<A>, usize, K, Option<S>) -> S,
	node_of: impl Fn(&S) -> NodeId,
) -> Vec<S> {
	let mut old: HashMap<K, S> = old.into_iter().map(|row| (key_of(&row), row)).collect();
	ui.set_uniform_items(body, count, stride);
	let range = ui.wanted_items(body);
	let mut rows = Vec::with_capacity(range.len());
	let mut nodes = Vec::with_capacity(range.len());
	for index in range.clone() {
		let Some(key) = key_at(index) else { continue };
		let previous = old.remove(&key);
		let row = render(ui, index, key, previous);
		nodes.push(node_of(&row));
		rows.push(row);
	}
	for row in old.into_values() {
		ui.remove(node_of(&row));
	}
	for (index, &node) in nodes.iter().enumerate() {
		let at = ui.children(body).get(index).copied();
		if at != Some(node) {
			ui.insert_before(body, node, at);
		}
	}
	while let Some(&extra) = ui.children(body).get(nodes.len()) {
		ui.detach(extra);
	}
	ui.set_mounted_items(body, range.start, &nodes);
	rows
}

/// How a row click changes a multi-row selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickMode {
	/// Toggle the clicked row.
	Toggle,
	/// Add the enabled rows between the anchor and the clicked row.
	Range,
}

/// Applies a row pick while retaining insertion order and skipping disabled
/// rows.
pub fn pick_row<K: Clone + Eq>(
	picked: &mut Vec<K>,
	anchor: &mut Option<K>,
	rows: &[(K, bool)],
	item: &K,
	mode: PickMode,
) {
	let at = |key: &K| rows.iter().position(|(row, _)| row == key);
	let span = anchor
		.as_ref()
		.filter(|_| mode == PickMode::Range)
		.and_then(at)
		.zip(at(item));
	match span {
		Some((a, b)) => {
			for (row, disabled) in &rows[a.min(b)..=a.max(b)] {
				if !disabled && !picked.contains(row) {
					picked.push(row.clone());
				}
			}
		},
		None => match picked.iter().position(|row| row == item) {
			Some(i) => {
				picked.remove(i);
			},
			None => picked.push(item.clone()),
		},
	}
	*anchor = Some(item.clone());
}

/// Chooses columns to fit, dropping lowest priority first and ties from the
/// right.
pub fn visible_columns(widths: &[f32], priorities: &[f64], available: f32) -> Vec<bool> {
	let mut shown = vec![true; widths.len()];
	let mut total: f32 = widths.iter().sum();
	let mut order: Vec<usize> = (0..widths.len()).collect();
	let priority = |i: usize| priorities.get(i).copied().unwrap_or(0.0);
	order.sort_by(|&a, &b| priority(a).total_cmp(&priority(b)).then(b.cmp(&a)));
	let mut left = widths.len();
	for i in order {
		if total <= available + 0.01 || left <= 1 {
			break;
		}
		shown[i] = false;
		total -= widths[i];
		left -= 1;
	}
	shown
}

/// Width needed to show a column, limiting growable columns to `floor`.
pub fn needed_width(natural: f32, grow: f64, floor: f32) -> f32 {
	if grow > 0.0 {
		natural.min(floor)
	} else {
		natural
	}
}

/// Sizes visible tracks, distributing spare space or overflow by grow weight.
pub fn track_widths(natural: &[f32], grow: &[f64], available: f32, floor: f32) -> Vec<f32> {
	let sum: f32 = natural.iter().sum();
	let spare = available - sum;
	let weight: f64 = grow.iter().sum();
	if spare < 0.0 && sum > 0.0 {
		let room: Vec<f32> = natural
			.iter()
			.zip(grow)
			.map(|(&w, &g)| if g > 0.0 { (w - floor).max(0.0) } else { 0.0 })
			.collect();
		let elastic: f32 = room.iter().sum();
		let taken = (-spare).min(elastic);
		let widths: Vec<f32> = natural
			.iter()
			.zip(&room)
			.map(|(&w, &r)| {
				if elastic > 0.0 {
					w - taken * r / elastic
				} else {
					w
				}
			})
			.collect();
		let rest = -spare - taken;
		let left: f32 = widths.iter().sum();
		return widths
			.iter()
			.map(|&w| {
				if rest > 0.0 && left > 0.0 {
					(w - rest * w / left).max(0.0)
				} else {
					w
				}
			})
			.collect();
	}
	natural
		.iter()
		.zip(grow)
		.map(|(&w, &g)| {
			if spare > 0.0 && weight > 0.0 {
				#[expect(clippy::cast_possible_truncation, reason = "a share in 0..=1")]
				let share = (g / weight) as f32;
				w + spare * share
			} else {
				w
			}
		})
		.collect()
}

/// Marks an app-rendered node as a selectable table row.
pub fn row<A: 'static>(ui: &mut Ui<A>, node: NodeId) {
	ui.set_attr(node, "role", "row");
	ui.set_attr(node, "aria-selected", "false");
}

/// Marks a table cell and applies its column's shared geometry.
pub fn cell<A: 'static>(ui: &mut Ui<A>, node: NodeId, geometry: ColumnGeometry) {
	ui.set_attr(node, "role", "gridcell");
	apply_geometry(ui, node, geometry);
}
