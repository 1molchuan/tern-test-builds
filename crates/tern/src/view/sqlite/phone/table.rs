//! The table page (the phone's Browse area): a header naming the table
//! over `N of M rows`, chips for the filters, the sort and the columns in
//! place of the filter row and the toolbar, the grid with its first text
//! column pinned, a row index chip to drag through the rows (a tap goes to
//! a row), and the pill: Find · Plot · **+ Record**.
//!
//! A tap on a row pushes its row page; a tap on a header steps its sort
//! (↑ ↓ off); a long press on a header lifts the column menu.

use stencil_db::sqlite::{
	ObjectId,
	query::{Direction, OrderBy},
};
use stencil_i18n::tr;
use stencil_kit::{MenuItem, grid::Pos};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, PointerType, Ui, css::Length, ui};

use super::super::{
	SqliteView,
	browse::{self, filters, model::RowCount},
	dialogs, phone_query,
};
use crate::{
	session::sqlite::SqliteBlock,
	view::{
		Tern,
		block_pill::{self, Act, Pill},
		menus,
		touch::{self, Haptic},
	},
};

/// The grid's header height (px): the index chip stays under it.
const HEAD: f32 = 30.0;
/// The index chip's height (px).
const CHIP_H: f32 = 32.0;
/// Room the action pill keeps at the grid's foot (px).
const FOOT: f32 = 96.0;

/// The table page's parts over the grid.
pub struct TablePage {
	/// `.sqp-tbar`: the header and the chips.
	#[cfg(native)]
	pub root: NodeId,
	/// The title.
	title:    NodeId,
	/// `N of M rows`.
	sub:      NodeId,
	/// The chips.
	chips:    NodeId,
	/// The row index chip.
	idx:      NodeId,
	/// Its text.
	idx_t:    NodeId,
	/// The one-based row number currently written on the chip.
	idx_row:  usize,
	/// Its action pill.
	pub pill: Pill,
	/// What the chips last showed.
	shown:    Option<ChipsKey>,
	/// The grids whose touch input is wired (their slots).
	wired:    Vec<u32>,
	/// A finger dragging the index chip.
	drag:     Option<Drag>,
}

/// What the chips show.
#[derive(Clone, Debug, PartialEq)]
struct ChipsKey {
	/// The table.
	table:   ObjectId,
	/// Its filters.
	filters: Vec<(String, String)>,
	/// Its sort.
	sort:    Vec<(String, bool)>,
	/// Columns shown of all.
	columns: (usize, usize),
}

/// A drag of the index chip.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// The pointer's y at the press.
	y0:     f32,
	/// The scroll offset then.
	top0:   f32,
	/// It moved past a tap.
	moved:  bool,
	/// The hundred of rows last ticked.
	bucket: usize,
}

/// Mounts block `id`'s table page into the Browse area `parent`, its
/// header over the grids' `body`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, body: NodeId, id: u64) -> TablePage {
	let r = ui!(ui, parent =>
		<div class="sqp-tbar">
			<div class="sqp-head">
				<span class="sqp-hb-w"/>
				<div class="sqp-ht-w">
					<div ref=title class="sqp-ht" role="heading" aria-level="2"/>
					<div ref=sub class="sqp-hs"/>
				</div>
				<span class="sqp-hb-w end">
					<button class="sqp-hb tp-press tp-btn" type="button" aria-label={tr!("sqlite.phone_table.table_actions")}
						on:click={move |app: &mut Tern, ev| more(app, id, ev)}><i:more/></button>
				</span>
			</div>
			<div ref=chips class="sqp-chips" role="toolbar" aria-label={tr!("sqlite.phone_table.filters_and_columns")}/>
		</div>
	);
	ui.insert_before(parent, r.root, Some(body));
	let idx = ui!(ui, body =>
		<div class="sqp-idx" role="button" tabindex="0" aria-label={tr!("sqlite.phone_table.go_to_row")}
			on:pointerdown={move |app: &mut Tern, ev| idx_down(app, id, ev)}
			on:pointermove={move |app: &mut Tern, ev| idx_move(app, id, ev)}
			on:pointerup={move |app: &mut Tern, _| idx_up(app, id)}
			on:pointercancel={move |app: &mut Tern, _| idx_cancel(app, id)}>
			<span ref=t class="sqp-idx-t"/>
		</div>
	);
	let pill = block_pill::mount(ui, parent);
	block_pill::set(ui, pill, vec![
		Act::new(tr!("sqlite.phone_table.find"))
			.icon(Icon::Search)
			.bare()
			.key("find")
			.on_click(move |app| browse::find::open(app, id, false)),
		Act::new(tr!("sqlite.phone_table.plot"))
			.icon(Icon::Chart)
			.key("plot")
			.on_click(move |app| phone_query::open_plot(app, id)),
		Act::new(tr!("sqlite.phone_table.record"))
			.icon(Icon::Plus)
			.primary()
			.key("record")
			.on_click(move |app| super::row::push_new(app, id)),
	]);
	TablePage {
		#[cfg(native)]
		root: r.root,
		title: r.title,
		sub: r.sub,
		chips: r.chips,
		idx: idx.root,
		idx_t: idx.t,
		idx_row: 0,
		pill,
		shown: None,
		wired: Vec::new(),
		drag: None,
	}
}

/// The table page arrives (pushed from the database page): it slides in.
pub fn arrive(app: &mut Tern, id: u64) {
	let Some(root) = app.stage.sqlite(id).map(|v| v.browse.root) else {
		return;
	};
	super::push_in(&mut app.ui, root);
}

/// Brings the page up to date with the current tab.
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView, block: &SqliteBlock) {
	let id = view.id;
	let _ = block;
	wire(ui, view);
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let name = tab.table.name.clone();
	let total = view.structure.row_count(&name);
	let shown = match tab.model.count() {
		RowCount::Complete(n) | RowCount::Partial(n) => Some(n),
		RowCount::Unknown => None,
	};
	let filtered = !tab.settings.filters.is_empty() || !tab.settings.global_filters.is_empty();
	let sub = match (shown, total) {
		(Some(n), Some(t)) if filtered && t as usize != n => {
			tr!(
				"sqlite.phone_table.value_1_of_value_2_rows",
				value_1 = stencil_i18n::Arg::display(&(browse::thousands(n))),
				value_2 = stencil_i18n::Arg::display(&(browse::thousands(t as usize)))
			)
		},
		(Some(n), _) => format!("{} rows", browse::thousands(n)),
		(None, _) => tr!("sqlite.phone_table.counting_rows").into_owned(),
	};
	let page = &view.phone.table;
	ui.set_text(page.title, &name);
	ui.set_text(page.sub, &sub);
	let cols = tab.query.columns.len();
	let hidden = (1..=cols).filter(|&c| tab.grid.is_hidden(c)).count();
	let key = ChipsKey {
		table:   tab.table.clone(),
		filters: tab
			.settings
			.filters
			.iter()
			.map(|(k, v)| (k.clone(), v.clone()))
			.collect(),
		sort:    tab
			.settings
			.sort
			.iter()
			.map(|o| (o.expr.clone(), o.direction == Direction::Descending))
			.collect(),
		columns: (cols - hidden, cols),
	};
	if view.phone.table.shown.as_ref() != Some(&key) {
		chips(ui, view.phone.table.chips, id, &key);
		view.phone.table.shown = Some(key);
	}
	place_idx(ui, view);
}

/// Rebuilds the chips: Filter, each filter (✕ clears it), the sort (✕
/// clears it), Columns.
fn chips(ui: &mut Ui<Tern>, host: NodeId, id: u64, key: &ChipsKey) {
	ui.clear_children(host);
	let f = ui!(ui, host =>
		<button class="sqp-chip tp-press tp-btn" type="button" data-key="filter"
			on:click={move |app: &mut Tern, _| super::open_filter(app, id, None)}>
			<i:funnel/><span>{tr!("sqlite.phone_table.filter")}</span>
		</button>
	);
	let _ = f;
	for (column, text) in &key.filters {
		let (c1, c2, t) = (column.clone(), column.clone(), text.clone());
		let r = ui!(ui, host =>
			<span class="sqp-chip on" data-key="filter-on">
				<button ref=body class="sqp-chip-b" type="button"
					on:click={move |app: &mut Tern, _| {
						let col = column_of(app, id, &c1);
						super::sheets::open_filter(app, id, col, Some(t.clone()));
					}}>{chip_text(column, text)}</button>
				<button class="sqp-chip-x" type="button" aria-label={tr!("sqlite.phone_table.clear_the_filter_on_column", column = stencil_i18n::Arg::display(&(column)))}
					on:click={move |app: &mut Tern, _| {
						if let Some(col) = column_of(app, id, &c2) {
							filters::set_filter(app, id, col, "");
							touch::haptic(app, Haptic::Light);
						}
					}}><i:x/></button>
			</span>
		);
		let _ = r.body;
	}
	if let Some((column, desc)) = key.sort.first() {
		let label = format!("{} {column}", if *desc { "↓" } else { "↑" });
		let flip = column.clone();
		ui!(ui, host =>
			<span class="sqp-chip on" data-key="sort">
				<button class="sqp-chip-b" type="button"
					on:click={move |app: &mut Tern, _| {
						if let Some(col) = column_of(app, id, &flip) {
							header_tap(app, id, col);
						}
					}}>{label}</button>
				<button class="sqp-chip-x" type="button" aria-label={tr!("sqlite.phone_table.clear_the_sort")}
					on:click={move |app: &mut Tern, _| set_sort(app, id, Vec::new())}><i:x/></button>
			</span>
		);
	}
	let (shown, all) = key.columns;
	ui!(ui, host =>
		<button class="sqp-chip tp-press tp-btn" type="button" data-key="columns"
			on:click={move |app: &mut Tern, _| super::sheets::open_columns(app, id)}>
			<i:columns/><span>{tr!("sqlite.phone_table.columns")}</span><span class="n">{if shown == all { all.to_string() } else { format!("{shown}/{all}") }}</span>
		</button>
	);
}

/// A filter as its chip reads: `album_id < 4`, `name ~ salt`.
pub fn chip_text(column: &str, text: &str) -> String {
	let (op, rest) = super::sheets::split_filter(text);
	format!("{column} {} {rest}", op.symbol())
}

/// Grid column of `name` in block `id`'s current tab.
fn column_of(app: &Tern, id: u64, name: &str) -> Option<usize> {
	app.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.and_then(|t| t.meta.columns.iter().position(|c| c.name == name))
		.map(|i| i + 1)
}

/// Replaces the current table's sort.
fn set_sort(app: &mut Tern, id: u64, sort: Vec<OrderBy>) {
	let Some(table) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map(|t| t.table.clone())
	else {
		return;
	};
	app.session
		.update_sqlite_project(id, |p| p.settings_mut(&table).sort = sort);
	browse::requery(app, id);
}

/// A tap on header `col`: sorts ascending, then descending, then not at
/// all, with a selection tick per step.
pub fn header_tap(app: &mut Tern, id: u64, col: usize) {
	let Some(name) = filters::column_name(app, id, col) else {
		return;
	};
	let now = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.and_then(|t| match t.settings.sort.as_slice() {
			[only] if only.expr == name => Some(only.direction),
			_ => None,
		});
	let next = match now {
		None => vec![OrderBy::column(name, Direction::Ascending)],
		Some(Direction::Ascending) => vec![OrderBy::column(name, Direction::Descending)],
		Some(Direction::Descending) => Vec::new(),
	};
	touch::haptic(app, Haptic::Selection);
	set_sort(app, id, next);
}

/// Opens column `name`'s long-press menu under its header (scenarios).
#[cfg(native)]
pub fn column_menu(app: &mut Tern, id: u64, name: &str) -> bool {
	let Some(col) = column_of(app, id, name) else {
		return false;
	};
	let Some(bar) = app.stage.sqlite(id).map(|v| v.phone.table.root) else {
		return false;
	};
	let r = app.ui.rect(bar);
	super::lifted(app);
	browse::columns::header_menu(app, id, Some(col), r.x + r.w * 0.4, r.y + r.h + HEAD);
	true
}

/// ⋯ in the header: the table's other actions.
fn more(app: &mut Tern, id: u64, ev: &Event) {
	let Some(tab) = app.stage.sqlite(id).and_then(|v| v.browse.tab()) else {
		return;
	};
	let table = tab.table.clone();
	let is_view = tab.meta.is_view;
	let (t1, t2) = (table.clone(), table);
	let items = vec![
		MenuItem::new(tr!("sqlite.phone_table.columns_2"))
			.lead(Icon::Columns)
			.on_click(move |app: &mut Tern| super::sheets::open_columns(app, id)),
		MenuItem::new(tr!("sqlite.phone_table.clear_filters"))
			.lead(Icon::FunnelX)
			.on_click(move |app: &mut Tern| filters::clear(app, id)),
		MenuItem::new(tr!("sqlite.phone_table.refresh"))
			.lead(Icon::Repeat)
			.on_click(move |app: &mut Tern| browse::refresh(app, id)),
		MenuItem::separator(),
		MenuItem::new(tr!("sqlite.phone_table.export_csv_json"))
			.lead(Icon::Share)
			.on_click(move |app: &mut Tern| {
				dialogs::export_data(app, id, dialogs::DataKind::Csv, vec![t1.clone()]);
			}),
		MenuItem::new(tr!("sqlite.phone_table.modify_table"))
			.lead(Icon::Pen)
			.disabled(is_view)
			.on_click(move |app: &mut Tern| phone_query::open_schema(app, id, Some(t2.clone()))),
	];
	menus::toggle_below(app, ev.current, items);
}

/// Wires the touch input of grids not wired yet: a finger pressed on a
/// cell pans rather than drags a selection, and a tap pushes its row.
fn wire(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let id = view.id;
	for tab in &view.browse.tabs {
		if view.phone.table.wired.contains(&tab.uid) {
			continue;
		}
		view.phone.table.wired.push(tab.uid);
		let root = tab.grid.root();
		ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			let phone = app.stage.sqlite(id).is_some_and(|v| v.phone.on);
			if phone && ev.pointer.kind == PointerType::Touch && ev.button == PointerButton::Primary {
				// The grid captured the press for a selection drag: a
				// finger pans instead.
				app.ui.release_pointer_capture();
			}
		});
		ui.on(root, EventKind::Click, move |app: &mut Tern, ev| {
			let phone = app.stage.sqlite(id).is_some_and(|v| v.phone.on);
			if !phone
				|| ev.button != PointerButton::Primary
				|| app.ui.closest(ev.target, ".gr-row").is_none()
			{
				return;
			}
			let row = app
				.stage
				.sqlite(id)
				.and_then(|v| v.browse.tab())
				.and_then(|t| t.grid.current())
				.map(|p: Pos| p.row);
			if let Some(row) = row {
				super::open_row(app, id, row);
			}
		});
	}
}

/// Puts the index chip beside the rows in view, at the scroll's share of
/// the grid's height, naming the first row in view.
fn place_idx(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let idx = view.phone.table.idx;
	let Some(tab) = view.browse.tab() else {
		ui.add_class(idx, "off");
		return;
	};
	let scroller = tab.grid.scroller();
	let client = ui.client_size(scroller).h;
	let full = ui.scroll_size(scroller).h;
	let max = (full - client).max(0.0);
	if max < 1.0 || tab.model.rows() == 0 {
		ui.add_class(idx, "off");
		return;
	}
	ui.remove_class(idx, "off");
	let top = ui.node(scroller).scroll[1];
	let room = (client - HEAD - CHIP_H - FOOT).max(0.0);
	let y = HEAD + 6.0 + room * (top / max).clamp(0.0, 1.0);
	ui.style(idx).var("--sqp-idx-y", Length::Px(y));
	let first = tab.grid.visible_rows().start + 1;
	let page = &mut view.phone.table;
	if page.idx_row != first {
		ui.set_text(page.idx_t, &browse::thousands(first));
		page.idx_row = first;
	}
}

/// The grid followed its viewport. Move the chip and, while a finger
/// scrubs it, tick on the hundred the grid actually reached.
pub(in crate::view::sqlite) fn follow_idx(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	place_idx(&mut app.ui, view);
	let page = &mut view.phone.table;
	let bucket = page.idx_row.saturating_sub(1) / 100;
	if let Some(d) = page.drag.as_mut()
		&& d.moved
		&& d.bucket != bucket
	{
		d.bucket = bucket;
		touch::haptic(app, Haptic::Selection);
	}
}

/// A press on the index chip: it may drag.
fn idx_down(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(scroller) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map(|t| t.grid.scroller())
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	let top0 = app.ui.node(scroller).scroll[1];
	app.ui.set_pointer_capture(ev.current);
	let first = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map_or(0, |t| t.grid.visible_rows().start);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.phone.table.drag = Some(Drag { y0: ev.y, top0, moved: false, bucket: first / 100 });
	}
}

/// The chip follows the finger 1:1; the rows scroll by the same share,
/// with a selection tick every hundred rows.
fn idx_move(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(d) = view.phone.table.drag.as_mut() else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let scroller = tab.grid.scroller();
	let dy = ev.y - d.y0;
	if !d.moved && dy.abs() < 4.0 {
		return;
	}
	let client = app.ui.client_size(scroller).h;
	let max = (app.ui.scroll_size(scroller).h - client).max(0.0);
	let room = (client - HEAD - CHIP_H - FOOT).max(1.0);
	let top = (d.top0 + dy / room * max).clamp(0.0, max);
	let left = app.ui.node(scroller).scroll[0];
	d.moved = true;
	app.ui
		.scroll_to(scroller, left, top, stencil_ui::ScrollBehavior::Auto);
}

/// The finger lifts: a tap opens Go to row.
fn idx_up(app: &mut Tern, id: u64) {
	let drag = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.phone.table.drag.take());
	if drag.is_some_and(|d| !d.moved) {
		super::sheets::open_goto(app, id);
	}
}

/// The press was cancelled.
fn idx_cancel(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.phone.table.drag = None;
	}
}
