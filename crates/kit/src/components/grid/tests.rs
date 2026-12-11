//! The grid driven like a user would: pointer and key input through the
//! document, observed through events, the selection and what is mounted.
#![expect(clippy::single_range_in_vec_init, reason = "lists of one range are the expected values")]

use std::{
	borrow::Cow,
	cell::{Cell as Counter, RefCell},
	ops::Range,
};

use stencil_math::Vec2;
use stencil_ui::{
	HasUi, InputEvent, Key, Modifiers, NodeId, Pointer, PointerButton, ScrollBehavior, Ui,
	settle_items,
};

use super::{
	Cell, CellKind, CellRange, EditMode, Grid, GridCtx, GridEvent, GridHost, GridModel, Header,
	MenuTarget, Pos,
};

/// A synthetic table: `r{row}c{col}` cells, rows outside `loaded` not yet
/// loaded, column 2 numbers, column 3 read-only, edits stored; row `wide`
/// of column 0 holds [`WIDE`].
struct Model {
	rows:         usize,
	cols:         usize,
	loaded:       Range<usize>,
	needs:        Vec<Range<usize>>,
	wide:         Option<usize>,
	cell_reads:   RefCell<Vec<(usize, usize)>>,
	header_reads: Counter<usize>,
}

/// The text of [`Model::wide`]'s cell, longer than any other.
const WIDE: &str = "the one cell wider than all the rest of its column";

impl GridModel for Model {
	fn rows(&self) -> usize {
		self.rows
	}

	fn columns(&self) -> usize {
		self.cols
	}

	fn header(&self, col: usize) -> Header<'_> {
		self.header_reads.set(self.header_reads.get() + 1);
		Header::new(format!("col {col}"))
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		self.cell_reads.borrow_mut().push((row, col));
		let kind = if col == 2 {
			CellKind::Number
		} else {
			CellKind::Plain
		};
		if !self.loaded.contains(&row) {
			return Cell::loading(kind);
		}
		if col == 0 && self.wide == Some(row) {
			return Cell::new(Cow::Borrowed(WIDE), kind);
		}
		Cell::new(Cow::Owned(format!("r{row}c{col}")), kind)
	}

	fn need(&mut self, rows: Range<usize>) {
		self.needs.push(rows);
	}

	fn edit_mode(&self, _: usize, col: usize) -> EditMode {
		if col == 3 {
			EditMode::ReadOnly
		} else {
			EditMode::Text
		}
	}
}

struct App {
	ui:    Ui<Self>,
	grid:  Option<Grid>,
	model: Model,
	log:   Vec<GridEvent>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl GridHost for App {
	fn with_grid(&mut self, _: u128, f: &mut dyn FnMut(GridCtx<'_, Self>)) {
		let Self { ui, grid, model, .. } = self;
		if let Some(grid) = grid {
			f(GridCtx { ui, grid, model });
		}
	}

	fn grid_event(&mut self, _: u128, event: GridEvent) {
		self.log.push(event);
	}
}

impl App {
	fn grid(&mut self) -> &mut Grid {
		self.grid.as_mut().expect("mounted")
	}

	/// Lays out and mounts the rows the view wants, as a frame does.
	fn frame(&mut self) {
		self.ui.update(0.0);
		settle_items(self);
		self.ui.update(0.0);
	}

	/// Refreshes the grid against the model and lays out.
	fn refresh(&mut self) {
		let Self { ui, grid, model, .. } = self;
		grid.as_mut().expect("mounted").refresh(ui, model);
		self.frame();
	}

	/// The rows mounted.
	fn mounted(&self) -> Range<usize> {
		let items = self.grid.as_ref().expect("mounted").items();
		self.ui.mounted_items(items)
	}

	/// Viewport center of the element showing `p`.
	fn center(&mut self, p: Pos) -> Vec2 {
		self.frame();
		let node = self.grid().cell_node(p).expect("cell mounted");
		let r = self.ui.rect(node);
		r.center()
	}

	fn input(&mut self, event: InputEvent) {
		Ui::handle_input(self, event);
		Ui::dispatch_pending(self);
		self.frame();
	}

	fn press(&mut self, point: Vec2, button: PointerButton, mods: Modifiers, clicks: u32) {
		let (x, y) = (point.x, point.y);
		let pointer = Pointer::MOUSE;
		self.input(InputEvent::PointerDown { x, y, button, clicks, pointer, mods });
		self.input(InputEvent::PointerUp { x, y, button, pointer, mods });
	}

	fn click(&mut self, at: Vec2, mods: Modifiers) {
		self.press(at, PointerButton::Primary, mods, 1);
	}

	fn key(&mut self, key: Key, mods: Modifiers) {
		self.input(InputEvent::KeyDown { key, mods, repeat: false, physical: Default::default() });
	}

	fn focused(&self) -> Option<NodeId> {
		self.ui.focused()
	}
}

const NONE: Modifiers = Modifiers {
	shift:     false,
	secondary: false,
	alt:       false,
	primary:   false,
	alt_right: false,
};
const SHIFT: Modifiers = Modifiers { shift: true, ..NONE };
const META: Modifiers = Modifiers { primary: true, ..NONE };

/// A 600×300 grid over `rows` × `cols` with `loaded` rows loaded.
fn mount(rows: usize, cols: usize, loaded: Range<usize>) -> App {
	let mut app = App {
		ui:    Ui::new(),
		grid:  None,
		model: Model {
			rows,
			cols,
			loaded,
			needs: Vec::new(),
			wide: None,
			cell_reads: RefCell::default(),
			header_reads: Counter::default(),
		},
		log:   Vec::new(),
	};
	let errors = app
		.ui
		.add_sheet("grid.css", include_str!("../../../styles/grid.css"));
	assert!(errors.is_empty(), "{errors:?}");
	// kit's theme.css reset.
	let errors = app
		.ui
		.add_sheet("reset.css", "*,*::before,*::after{box-sizing:border-box}");
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.set_viewport(600.0, 300.0, 1.0);
	let body = app.ui.body();
	app.ui.set_style(body, "margin:0");
	let grid = Grid::mount(&mut app.ui, body, 7);
	app.ui
		.set_style(grid.root(), "position:absolute;left:0;top:0;width:600px;height:300px");
	app.grid = Some(grid);
	app.ui.update(0.0);
	app.refresh();
	app
}

#[test]
fn a_million_rows_mount_only_the_view_and_ask_for_their_pages() {
	let mut app = mount(1_000_000, 200, 0..100);
	// 300 px of view: ~11 rows plus overscan; ~5 columns plus overscan.
	let mounted = app.mounted();
	assert!(!mounted.is_empty() && mounted.len() < 40, "{mounted:?} rows mounted");
	assert!(app.grid().ring_cols() < 12, "{} columns mounted", app.grid().ring_cols());
	let items = app.grid().items();
	let wanted = app.ui.wanted_items(items);
	assert_eq!(app.model.needs.last(), Some(&wanted));
	let node = app.grid().cell_node(Pos::new(3, 1)).expect("mounted");
	assert_eq!(app.ui.text_content(node), "r3c1");

	// Jump to the far corner: the last row and column mount, unloaded rows
	// show skeletons, and the model hears which rows to load.
	let App { ui, grid, model, .. } = &mut app;
	grid
		.as_mut()
		.expect("mounted")
		.scroll_to(ui, model, Pos::new(999_999, 199), false);
	app.frame();
	let mounted = app.mounted();
	assert!(mounted.contains(&999_999), "{mounted:?}");
	assert!(mounted.len() < 40, "{mounted:?} rows mounted");
	assert!(app.grid().colwin().contains(&199));
	let node = app
		.grid()
		.cell_node(Pos::new(999_999, 199))
		.expect("corner cell mounted");
	assert!(app.ui.text_content(node).is_empty(), "the old corner value must not survive the jump");
	let row = app.ui.item_element(items, 999_999).expect("last row");
	assert!(app.ui.attr(row, "aria-busy").is_some());
	assert_eq!(app.model.needs.last().map(|r| r.end), Some(1_000_000));
	// The last row ends at the bottom of the window, where hits find it.
	let r = app.ui.rect(node);
	assert!((r.y + r.h - 300.0).abs() < 1.0, "last row at {}..{}", r.y, r.y + r.h);
	let root = app.grid().root();
	app.click(r.center(), NONE);
	assert_eq!(app.grid().current(), Some(Pos::new(999_999, 199)));
	assert_eq!(app.focused(), Some(root));
}

#[test]
fn a_jump_rebinds_cells_in_order_without_lending_the_pinned_row() {
	let mut app = mount(300, 20, 0..300);
	app.grid().set_frozen(1);
	app.refresh();
	let items = app.grid().items();
	let root = app.grid().root();
	let col = app.grid().colwin().end - 1;
	let slots: Vec<_> = app
		.mounted()
		.map(|row| {
			let el = app.ui.item_element(items, row).expect("row");
			let cell = app.grid().cell_node(Pos::new(row, 0)).expect("frozen cell");
			(el, cell)
		})
		.collect();
	app.ui.pin_item(items, Some(2));
	// Shrink the column window before recycling; its hidden ring slots
	// will show the same columns again, but on different rows.
	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:180px;height:300px");
	app.ui.update(0.0);
	let App { ui, grid, model, .. } = &mut app;
	let grid = grid.as_mut().expect("mounted");
	grid.sync(ui, model);
	assert!(!grid.colwin().contains(&col));
	grid.select(ui, Pos::new(0, 0), crate::components::SelectMode::Replace);
	grid.scroll_to(ui, model, Pos::new(150, 0), true);
	app.frame();

	let window = app.mounted();
	let mut reused = 0;
	assert_eq!(app.ui.children(items)[0], slots[2].0);
	assert_eq!(app.ui.item_index(items, slots[2].1), Some(2));
	for (k, row) in window.clone().enumerate() {
		let el = app.ui.children(items)[k + 1];
		let cell = app.grid().cell_node(Pos::new(row, 0)).expect("frozen cell");
		assert_eq!(app.ui.item_index(items, el), Some(row));
		let index = stencil_ui::AttrValue::Num(super::geom::float(row + 2));
		assert_eq!(app.ui.attr(el, "aria-rowindex"), Some(&index));
		assert_eq!(app.ui.text_content(cell), format!("r{row}c0"));
		assert!(!app.ui.has_class(cell, "cur"));
		if let Some(&(_, old_cell)) = slots.iter().find(|&&(old, _)| old == el) {
			assert_eq!(old_cell, cell);
			reused += 1;
		}
	}
	assert_eq!(reused, window.len().min(slots.len() - 1));
	assert_eq!(app.model.needs.last(), Some(&window));

	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:600px;height:300px");
	app.ui.update(0.0);
	let App { ui, grid, model, .. } = &mut app;
	grid.as_mut().expect("mounted").sync(ui, model);
	for row in window {
		let cell = app
			.grid()
			.cell_node(Pos::new(row, col))
			.expect("revealed again");
		assert_eq!(app.ui.text_content(cell), format!("r{row}c{col}"));
	}
}

#[test]
fn page_refresh_reads_only_intersecting_rows_even_when_one_is_pinned() {
	let mut app = mount(300, 20, 2..3);
	app.grid().set_frozen(1);
	app.refresh();
	let items = app.grid().items();
	app.ui.pin_item(items, Some(2));

	let App { ui, grid, model, .. } = &mut app;
	let grid = grid.as_mut().expect("mounted");
	model.cell_reads.get_mut().clear();
	model.header_reads.set(0);
	grid.scroll_to(ui, model, Pos::new(150, 0), true);
	// The engine's bind callbacks, not the scroll handler, read the new rows.
	assert!(model.cell_reads.get_mut().is_empty());
	app.frame();
	let window = app.mounted();
	assert!(!window.contains(&2));
	assert_eq!(app.model.header_reads.get(), 0);
	assert!(
		app.model
			.cell_reads
			.get_mut()
			.iter()
			.all(|&(row, _)| window.contains(&row))
	);

	let App { ui, grid, model, .. } = &mut app;
	let grid = grid.as_mut().expect("mounted");
	model.cell_reads.get_mut().clear();
	model.needs.clear();
	grid.refresh_rows(ui, model, &[60..75]);
	assert!(model.cell_reads.get_mut().is_empty());
	assert_eq!(model.needs, [window.clone()], "a truncated reply can request more");

	// Evict the held row and deliver two mounted rows. Overlapping ranges
	// must not format the same cell twice.
	let start = window.start;
	let number = grid.cell_node(Pos::new(start, 2)).expect("numeric column");
	assert!(ui.has_class(number, "num") && ui.text_content(number).is_empty());
	model.loaded = start..start + 2;
	grid.refresh_rows(ui, model, &[2..3, start..start + 2, start + 1..start + 2]);
	let expected: Vec<_> = [2, start, start + 1]
		.into_iter()
		.flat_map(|r| std::iter::once(0).chain(grid.colwin()).map(move |c| (r, c)))
		.collect();
	let reads = model.cell_reads.get_mut();
	reads.sort_unstable();
	assert_eq!(*reads, expected);
	assert_eq!(model.header_reads.get(), 0);
	let held = grid.cell_node(Pos::new(2, 0)).expect("pinned");
	assert!(ui.text_content(held).is_empty());
	assert!(ui.has_class(number, "num"));
	assert_eq!(ui.text_content(number), format!("r{start}c2"));
	for row in start..start + 2 {
		let cell = grid.cell_node(Pos::new(row, 1)).expect("loaded row");
		assert_eq!(ui.text_content(cell), format!("r{row}c1"));
		let element = ui.item_element(grid.items(), row).expect("mounted row");
		assert!(ui.attr(element, "aria-busy").is_none());
	}
}

#[test]
fn paced_jump_paints_only_missing_rows_and_resizes_to_the_right_cells() {
	let mut app = mount(1_000_000, 32, 0..1_000_000);
	let items = app.grid().items();
	let root = app.grid().root();
	app.ui.set_viewport(1500.0, 2100.0, 1.0);
	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:1120px;height:1600px;zoom:1.25");
	app.grid().set_frozen(1);
	app.ui.update(0.0);
	app.refresh();
	let finish = |app: &mut App| {
		for _ in 0..64 {
			if app.ui.mounted_items(items) == app.ui.wanted_items(items) {
				return;
			}
			app.frame();
		}
		panic!("unfinished window: {:?} of {:?}", app.mounted(), app.ui.wanted_items(items));
	};
	finish(&mut app);

	let destination = Pos::new(800_000, 18);
	app.ui.pin_item(items, Some(destination.row));
	let App { ui, grid, model, .. } = &mut app;
	let grid = grid.as_mut().expect("mounted");
	grid.scroll_to(ui, model, destination, true);
	model.cell_reads.get_mut().clear();
	app.frame();

	let wanted = app.ui.wanted_items(items);
	let ready = app.mounted();
	let visible = app.grid().visible_rows();
	assert!(ready.len() < visible.len() && !ready.contains(&destination.row));
	assert_eq!(app.model.needs.last(), Some(&wanted));
	assert!(app.ui.attr(items, "aria-busy").is_some());
	let mut ink = Vec::new();
	super::pending::gaps(&app.ui, items, |gap| ink.extend(gap));
	assert!(!ink.contains(&destination.row), "no skeleton under the held row");
	for row in visible.clone() {
		assert_eq!(ink.contains(&row), app.ui.item_element(items, row).is_none());
	}
	let reads = app.model.cell_reads.get_mut();
	reads.sort_unstable();
	assert!(reads.windows(2).all(|p| p[0] != p[1]));
	let read_count = reads.len();
	let columns = app.grid().colwin().len() + 1;
	assert_eq!(read_count, (ready.len() + 1) * columns, "only bound or held rows read data");

	let row = (visible.start + 2..visible.end - 1)
		.find(|r| ink.contains(r))
		.expect("a fully visible unbound row");
	let grid = app.grid.as_ref().expect("mounted");
	let z = grid.zoom(&app.ui);
	let x = (grid.columns.x[0] + grid.columns.w(0) * 0.5) * z;
	let y = app.ui.rect(items).y + app.ui.item_top(items, row) + grid.row_height() * z * 0.5;
	app.log.clear();
	app.click(Vec2::new(x, y), NONE);
	assert_eq!(
		app.grid().current(),
		Some(Pos::new(row, 0)),
		"select the logical row, not a parked slot"
	);
	assert!(app.log.contains(&GridEvent::Selection));

	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:940px;height:1280px;zoom:1.25");
	app.ui.update(0.0);
	let App { ui, grid, model, .. } = &mut app;
	grid.as_mut().expect("mounted").sync(ui, model);
	app.frame();
	finish(&mut app);
	assert!(app.ui.attr(items, "aria-busy").is_none());
	super::pending::gaps(&app.ui, items, |gap| panic!("settled grid still paints {gap:?}"));
	let settled = app.grid().visible_rows();
	let p = Pos::new((settled.start + settled.end) / 2, 0);
	let node = app.grid().cell_node(p).expect("frozen column");
	assert_eq!(app.ui.text_content(node), format!("r{}c0", p.row));
	let at = app.center(p);
	app.click(at, NONE);
	assert_eq!(app.grid().current(), Some(p));
	let scrolled = app.grid().colwin().end - 1;
	let node = app
		.grid()
		.cell_node(Pos::new(p.row, scrolled))
		.expect("scrolling column");
	assert_eq!(app.ui.text_content(node), format!("r{}c{scrolled}", p.row));
}

#[test]
fn a_large_late_page_reveals_its_values_across_refreshes() {
	let mut app = mount(160, 20, 0..0);
	let root = app.grid().root();
	let items = app.grid().items();
	app.ui.set_viewport(1300.0, 1900.0, 1.0);
	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:1250px;height:1800px");
	app.ui.update(0.0);
	app.refresh();
	for _ in 0..32 {
		if app.mounted() == app.ui.wanted_items(items) {
			break;
		}
		app.frame();
	}
	let visible = app.grid().visible_rows();
	assert!(visible.len() > 50);
	let busy = |app: &App| {
		visible
			.clone()
			.filter(|&i| {
				let row = app.ui.item_element(items, i).expect("mounted");
				app.ui.attr(row, "aria-busy").is_some()
			})
			.count()
	};
	assert_eq!(busy(&app), visible.len());
	app.ui.set_refresh_time(1.0);
	let window = app.mounted();
	let App { ui, grid, model, .. } = &mut app;
	model.loaded = window.clone();
	grid
		.as_mut()
		.expect("mounted")
		.refresh_rows(ui, model, std::slice::from_ref(&window));

	app.ui.set_refresh_time(2.0);
	stencil_ui::run_callbacks(&mut app);
	let remaining = busy(&app);
	assert!(remaining > 0 && remaining < visible.len(), "a band of rows received its values");
	stencil_ui::run_callbacks(&mut app);
	assert_eq!(busy(&app), remaining, "forced layout shares the same refresh budget");

	for t in 3..35 {
		app.ui.set_refresh_time(f64::from(t));
		stencil_ui::run_callbacks(&mut app);
		if !app.ui.refresh_pending() {
			break;
		}
	}
	assert_eq!(busy(&app), 0);
	for i in visible {
		let node = app.grid().cell_node(Pos::new(i, 1)).expect("visible cell");
		assert_eq!(app.ui.text_content(node), format!("r{i}c1"));
	}
}

#[test]
fn page_refresh_during_column_remap_and_resize_keeps_cells_current() {
	let mut app = mount(100, 30, 0..0);
	let App { ui, grid, model, .. } = &mut app;
	let grid = grid.as_mut().expect("mounted");
	grid.select(ui, Pos::new(1, 8), crate::components::SelectMode::Replace);
	ui.scroll_to(grid.scroller(), 900.0, 0.0, ScrollBehavior::Auto);
	model.loaded = 1..2;
	model.cell_reads.get_mut().clear();
	grid.refresh_rows(ui, model, &[1..2]);
	let columns = grid.colwin();
	let reads = model.cell_reads.get_mut();
	reads.sort_unstable();
	assert!(reads.windows(2).all(|pair| pair[0] != pair[1]), "read only once per cell");
	assert_eq!(
		reads
			.iter()
			.filter_map(|&(r, c)| (r == 1).then_some(c))
			.collect::<Vec<_>>(),
		columns.clone().collect::<Vec<_>>()
	);
	let current = grid
		.cell_node(Pos::new(1, 8))
		.expect("scrolled to the new columns");
	assert_eq!(ui.text_content(current), "r1c8");
	assert!(ui.has_class(current, "cur") && ui.has_class(current, "on"));

	// Hide the rightmost ring slot, deliver a new value for its row,
	// then grow back into the same slot without scrolling.
	let last = columns.end - 1;
	ui.set_style(grid.root(), "position:absolute;left:0;top:0;width:180px;height:300px");
	ui.update(0.0);
	model.loaded = 0..0;
	grid.refresh_rows(ui, model, &[1..2]);
	assert!(grid.cell_node(Pos::new(1, last)).is_none());
	ui.set_style(grid.root(), "position:absolute;left:0;top:0;width:600px;height:300px");
	ui.update(0.0);
	grid.sync(ui, model);
	let revealed = grid.cell_node(Pos::new(1, last)).expect("shown again");
	assert!(ui.text_content(revealed).is_empty(), "a hidden column must not keep the old page");
}

#[test]
fn clicks_extend_toggle_and_keys_move_the_current_cell() {
	let mut app = mount(50, 6, 0..50);
	let at = app.center(Pos::new(1, 1));
	app.click(at, NONE);
	assert_eq!(app.grid().current(), Some(Pos::new(1, 1)));
	assert_eq!(app.focused(), Some(app.grid().root()), "a click focuses the grid");
	let at = app.center(Pos::new(3, 2));
	app.click(at, SHIFT);
	assert_eq!(app.grid().selection().ranges(), [CellRange { rows: 1..4, cols: 1..3 }]);
	let at = app.center(Pos::new(5, 0));
	app.click(at, META);
	assert!(app.grid().selection().contains(5, 0) && app.grid().selection().contains(2, 2));

	app.key(Key::Escape, NONE);
	assert!(app.grid().selection().is_single(), "Esc collapses to the current cell");
	app.key(Key::Down, NONE);
	app.key(Key::Right, SHIFT);
	app.key(Key::Right, SHIFT);
	assert_eq!(app.grid().current(), Some(Pos::new(6, 2)));
	assert_eq!(app.grid().selection().ranges(), [CellRange { rows: 6..7, cols: 0..3 }]);
	let current = app
		.grid()
		.cell_node(Pos::new(6, 2))
		.expect("current mounted");
	assert!(app.ui.has_class(current, "cur") && app.ui.has_class(current, "on"));
	let old = app.grid().cell_node(Pos::new(5, 0)).expect("previous row");
	assert!(!app.ui.has_class(old, "on"));
	app.key(Key::Down, META);
	assert_eq!(app.grid().current(), Some(Pos::new(49, 2)));
	assert!(app.grid().visible_rows().contains(&49), "moves scroll the cell into view");
	let current = app.grid().cell_node(Pos::new(49, 2)).expect("newly bound");
	assert!(app.ui.has_class(current, "cur") && app.ui.has_class(current, "on"));
	app.key(Key::End, META);
	app.key(Key::Tab, NONE);
	assert_eq!(app.log.last(), Some(&GridEvent::TabPastEnd));
	assert!(app.log.contains(&GridEvent::Selection));
}

#[test]
fn row_numbers_select_rows_and_secondary_clicks_open_menus() {
	let mut app = mount(50, 6, 0..50);
	let cell = app.center(Pos::new(2, 0));
	let number = Vec2::new(10.0, cell.y);
	app.click(number, NONE);
	assert_eq!(app.grid().selection().full_rows(6), [2..3]);
	let below = Vec2::new(10.0, app.center(Pos::new(4, 0)).y);
	app.click(below, SHIFT);
	assert_eq!(app.grid().selection().full_rows(6), [2..5]);

	// A secondary click on an unselected cell selects it first.
	let at = app.center(Pos::new(8, 1));
	app.press(at, PointerButton::Secondary, NONE, 1);
	assert_eq!(app.grid().current(), Some(Pos::new(8, 1)));
	assert!(matches!(
		app.log.last(),
		Some(GridEvent::Menu { target: MenuTarget::Cell(Pos { row: 8, col: 1 }), .. })
	));
	app.press(number, PointerButton::Secondary, NONE, 1);
	assert!(matches!(
		app.log.last(),
		Some(GridEvent::Menu { target: MenuTarget::RowHeader(2), .. })
	));
	// ⌘⇧-click reports and leaves the selection alone.
	let at = app.center(Pos::new(3, 4));
	app.click(at, Modifiers { shift: true, primary: true, ..NONE });
	assert!(matches!(app.log.last(), Some(GridEvent::ModClick { row: 3, col: 4, .. })));
	assert_eq!(app.grid().current(), Some(Pos::new(2, 1)));
}

#[test]
fn a_row_drag_marks_its_extended_selection_after_vertical_auto_scroll() {
	let mut app = mount(100, 8, 0..100);
	let y = app.center(Pos::new(2, 0)).y;
	let (x, pointer, button, mods) = (10.0, Pointer::MOUSE, PointerButton::Primary, NONE);
	app.input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	app.input(InputEvent::PointerMove { x, y: 380.0, pointer, mods });
	let before = app.grid().current().expect("dragging").row;

	app.ui.update(50.0);
	stencil_ui::run_callbacks(&mut app);
	let current = app.grid().current().expect("drag extended");
	assert!(current.row > before);
	let cell = app.grid().cell_node(current).expect("current row");
	assert!(app.ui.has_class(cell, "cur") && app.ui.has_class(cell, "on"));
	let old = app
		.grid()
		.cell_node(Pos::new(before, 0))
		.expect("previous row still mounted");
	assert!(app.ui.has_class(old, "on") && !app.ui.has_class(old, "cur"));
	let last = app
		.grid()
		.cell_node(Pos::new(current.row, 3))
		.expect("row's other cells");
	assert!(app.ui.has_class(last, "on"));
	app.input(InputEvent::PointerUp { x, y: 380.0, button, pointer, mods });
}

#[test]
fn typing_edits_enter_commits_escape_cancels_tab_moves() {
	let mut app = mount(10, 5, 0..10);
	let at = app.center(Pos::new(1, 1));
	app.click(at, NONE);
	app.key(Key::Char('q'), SHIFT);
	let Some(GridEvent::EditOpened { input, row: 1, col: 1, .. }) = app.log.last().cloned() else {
		panic!("no editor: {:?}", app.log.last());
	};
	assert_eq!(app.ui.input_value(input), "Q");
	assert_eq!(app.focused(), Some(input));
	app.key(Key::Enter, NONE);
	assert!(
		app.log
			.contains(&GridEvent::Commit { row: 1, col: 1, text: "Q".into() })
	);
	assert_eq!(app.log.last(), Some(&GridEvent::EditClosed { row: 1, col: 1 }));
	assert_eq!(app.focused(), Some(app.grid().root()), "focus returns to the grid");

	// Enter starts from the full value; Esc drops the change.
	app.key(Key::Enter, NONE);
	assert_eq!(app.ui.input_value(input), "r1c1");
	app.log.clear();
	app.key(Key::Escape, NONE);
	assert_eq!(app.log, [GridEvent::EditClosed { row: 1, col: 1 }]);

	// Tab commits and moves right.
	app.key(Key::Enter, NONE);
	app.key(Key::Tab, NONE);
	assert!(
		app.log
			.contains(&GridEvent::Commit { row: 1, col: 1, text: "r1c1".into() })
	);
	assert_eq!(app.grid().current(), Some(Pos::new(1, 2)));

	// A click elsewhere commits through the blur.
	app.key(Key::Char('7'), NONE);
	let other = app.center(Pos::new(4, 0));
	app.click(other, NONE);
	assert!(
		app.log
			.contains(&GridEvent::Commit { row: 1, col: 2, text: "7".into() })
	);
	assert_eq!(app.grid().editing(), None);

	// Read-only cells refuse.
	let ro = app.center(Pos::new(2, 3));
	app.press(ro, PointerButton::Primary, NONE, 1);
	app.press(ro, PointerButton::Primary, NONE, 2);
	assert_eq!(app.log.last(), Some(&GridEvent::Denied { row: 2, col: 3 }));
}

#[test]
fn header_clicks_go_to_the_app_and_edges_resize_selected_columns() {
	let mut app = mount(10, 5, 0..10);
	let head = |app: &mut App, col: usize| {
		let p = app.center(Pos::new(0, col));
		Vec2::new(p.x, 15.0)
	};
	let at = head(&mut app, 1);
	app.click(at, NONE);
	assert_eq!(app.log.last(), Some(&GridEvent::HeaderClick { col: 1, mods: NONE }));

	// Select columns 1 and 2 whole, then drag column 1's right edge.
	let App { ui, grid, .. } = &mut app;
	let g = grid.as_mut().expect("mounted");
	g.select_columns(ui, 1, crate::components::SelectMode::Replace);
	g.select_columns(ui, 2, crate::components::SelectMode::Extend);
	let resized = app.grid().cell_node(Pos::new(0, 2)).expect("mounted cell");
	let old_width = app.ui.rect(resized).w;
	let edge = app.grid().columns().x[2];
	let (x, y) = (edge - 1.0, 15.0);
	let (pointer, button, mods) = (Pointer::MOUSE, PointerButton::Primary, NONE);
	app.input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	app.input(InputEvent::PointerMove { x: x + 30.0, y, pointer, mods });
	app.input(InputEvent::PointerUp { x: x + 30.0, y, button, pointer, mods });
	assert_eq!(app.log.last(), Some(&GridEvent::Resized(vec![(1, 150.0), (2, 150.0)])));
	assert_eq!(app.grid().width(2), 150.0);
	assert_eq!(app.ui.rect(resized).w - old_width, 30.0);
	let sorts = app
		.log
		.iter()
		.filter(|e| matches!(e, GridEvent::HeaderClick { .. }))
		.count();
	assert_eq!(sorts, 1, "a resize is not a sort");
}

#[test]
fn a_fit_sizes_a_column_to_its_widest_cell_wherever_the_sample_holds_it() {
	let fit = |rows: usize, wide: Option<usize>| {
		let mut app = mount(rows, 2, 0..rows);
		app.model.wide = wide;
		let App { ui, grid, model, .. } = &mut app;
		grid.as_mut().expect("mounted").fit(ui, model, &[0], None)
	};
	let alone = fit(1, Some(0));
	assert!(alone[0].1 > fit(1, None)[0].1, "the wide text measures wider");
	assert_eq!(fit(1000, Some(990)), alone, "past the first rows of the sample");
	assert_eq!(fit(1000, Some(3)), alone, "among the first rows");
}

#[test]
fn under_a_zoom_hits_resizes_and_reveals_work_in_the_grids_own_px() {
	let mut app = mount(50, 8, 0..50);
	// Half the px, twice the zoom: the same 600×300 window px.
	let root = app.grid().root();
	app.ui
		.set_style(root, "position:absolute;left:0;top:0;width:300px;height:150px;zoom:2");
	app.ui.update(0.0);
	app.refresh();
	for p in [Pos::new(1, 1), Pos::new(3, 0)] {
		let at = app.center(p);
		app.click(at, NONE);
		assert_eq!(app.grid().current(), Some(p), "the cell under the pointer");
	}
	// Dragging an edge 30 window px widens the column 15 of its px.
	let edge = app.grid().columns().x[2] * 2.0;
	let (x, y) = (edge - 1.0, 15.0);
	let (pointer, button, mods) = (Pointer::MOUSE, PointerButton::Primary, NONE);
	app.input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	app.input(InputEvent::PointerMove { x: x + 30.0, y, pointer, mods });
	app.input(InputEvent::PointerUp { x: x + 30.0, y, button, pointer, mods });
	assert_eq!(app.log.last(), Some(&GridEvent::Resized(vec![(1, 135.0)])));
	// A far row scrolls whole into the window.
	let App { ui, grid, model, .. } = &mut app;
	grid
		.as_mut()
		.expect("mounted")
		.scroll_to(ui, model, Pos::new(40, 6), false);
	ui.update(0.0);
	let Vec2 { x, y } = app.center(Pos::new(40, 6));
	assert!((0.0..600.0).contains(&x) && (0.0..300.0).contains(&y), "shown at {x},{y}");
	app.click(Vec2::new(x, y), NONE);
	assert_eq!(app.grid().current(), Some(Pos::new(40, 6)));
}

#[test]
fn frozen_columns_stay_under_the_pointer_while_the_rest_scrolls() {
	let mut app = mount(10, 30, 0..10);
	app.grid().set_frozen(1);
	app.refresh();
	let frozen = app.center(Pos::new(2, 0));
	let scroller = app.grid().scroller();
	app.ui.scroll_to(scroller, 900.0, 0.0, ScrollBehavior::Auto);
	Ui::dispatch_pending(&mut app);
	app.ui.update(0.0);
	assert!(app.grid().colwin().start > 3, "scrolled: {:?}", app.grid().colwin());
	app.click(frozen, NONE);
	assert_eq!(app.grid().current(), Some(Pos::new(2, 0)));
	assert_eq!(app.center(Pos::new(2, 0)), frozen, "the frozen cell did not move");
	// Past it, content x maps to the scrolled column under the pointer.
	let next = Vec2::new(frozen.x + 100.0, frozen.y);
	app.click(next, NONE);
	let col = app.grid().current().expect("current").col;
	assert!(col > 5, "column {col} under the pointer");
}
