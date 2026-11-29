//! The Variables sheet: the kernel's user namespace as a table (name, type,
//! size or shape, value summary), like `JupyterLab`'s variable inspector.
//!
//! ```text
//! .nb-pane.nb-vars
//!   .nb-pane-head    Variables  7                       [⟳]
//!   input.nb-vars-filter  Filter
//!   .nb-vars-table
//!     .nb-vars-row.head   Name  Type  Size  Value
//!     .nb-vars-row        df    DataFrame  4×3  city population …
//!   .nb-pane-empty   Run a cell to see its variables
//! ```
//!
//! The listing is asked for when the sheet opens and after every finished
//! run while it shows (a kernel restart counts). A row's context menu
//! copies its name or value, or inspects it in the Help sheet.
//!
//! Keyboard: ↓ in the filter goes to the rows (one Tab stop); ↑↓ Home End
//! `PgUp` `PgDn` move between them, ↑ on the first goes back to the filter, ⏎
//! or Space opens the row's menu.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_kit::{
	Empty, EmptyKind, MenuItem, SearchField, Table,
	table::{self, Align, Column},
};
use stencil_notebook::kernel::Variable;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Items, Key, NodeId, PointerButton, ScrollBlock, Ui, ui,
};

use super::{NotebookView, model::Run, sheets};
use crate::view::{
	Tern, menus,
	touch::{self, Haptic},
};

/// The longest value summary a cell shows (the full text is its title).
const SUMMARY_CHARS: usize = 160;

/// The mounted pane.
pub struct Pane {
	/// `.nb-vars`.
	pub root:      NodeId,
	/// The count.
	count:         NodeId,
	/// The filter field.
	filter:        NodeId,
	/// The rows.
	table:         NodeId,
	/// The current filtered rows shared with the virtual row renderer.
	rows:          Rc<RefCell<Vec<Variable>>>,
	/// Current row index and deferred focus for virtual rows.
	cursor:        Rc<Cell<usize>>,
	focus_pending: Rc<Cell<bool>>,
	scroller:      NodeId,
	/// The empty state's title.
	empty_t:       NodeId,
	/// Its line.
	empty_s:       NodeId,
	/// What the kernel was last asked after: its process and the latest
	/// execution count.
	asked:         Option<(Option<u32>, Option<u32>)>,
	/// What the rows show: the listing's request and the filter.
	shown:         Option<(Option<u64>, String, bool)>,
	/// The listing asked for and not answered yet.
	pending:       Option<u64>,
}

impl Pane {
	/// Whether a listing asked for hasn't landed (world commands wait for
	/// it).
	pub fn waiting(&self, view: &NotebookView) -> bool {
		self.pending.is_some_and(|r| {
			view.kernel.started()
				&& view
					.kernel
					.variables
					.as_ref()
					.is_none_or(|(got, _)| *got < r)
		})
	}
}

/// Mounts the pane into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> Pane {
	let r = ui!(ui, parent =>
		<div class="nb-pane nb-vars" role="region" aria-label={tr!("blocks.notebook.variables")}>
			<div class="nb-pane-head">
				<span ref=count class="nb-pane-n"/>
				<span class="nb-sp"/>
				<button class="icon-btn nb-hb" aria-label={tr!("blocks.notebook.refresh_variables")} title={tr!("blocks.notebook.refresh_variables")}
					on:click={move |app: &mut Tern, _| refresh(app, id)}><i:repeat/></button>
			</div>
			<div class="nb-vars-table">
				<div ref=head class="nb-vars-row head"/>
				<div ref=scroller class="nb-vars-scroll" aria-label={tr!("blocks.notebook.variables")}/>
			</div>
			<div ref=empty/>
		</div>
	);
	let rows = Rc::new(RefCell::new(Vec::<Variable>::new()));
	let data = Rc::clone(&rows);
	let cursor = Rc::new(Cell::new(0));
	let focus_pending = Rc::new(Cell::new(false));
	let mount_cursor = Rc::clone(&cursor);
	let mount_focus = Rc::clone(&focus_pending);
	let columns = [
		Column {
			label:    &tr!("blocks.notebook.name"),
			class:    "",
			width:    None,
			grow:     1.1,
			align:    Align::Start,
			sortable: false,
		},
		Column {
			label:    &tr!("blocks.notebook.type"),
			class:    "",
			width:    None,
			grow:     1.0,
			align:    Align::Start,
			sortable: false,
		},
		Column {
			label:    &tr!("blocks.notebook.size"),
			class:    "",
			width:    None,
			grow:     0.7,
			align:    Align::Start,
			sortable: false,
		},
		Column {
			label:    &tr!("blocks.notebook.value"),
			class:    "",
			width:    None,
			grow:     2.0,
			align:    Align::Start,
			sortable: false,
		},
	];
	let geometry: Vec<_> = columns.iter().map(Column::geometry).collect();
	let table = Table::mount(
		ui,
		r.head,
		r.scroller,
		&columns,
		26.0,
		Items {
			mount:   Box::new(move |app: &mut Tern, index| {
				let data = Rc::clone(&data);
				let key_data = Rc::clone(&data);
				let press_data = Rc::clone(&data);
				let focus_cursor = Rc::clone(&mount_cursor);
				let row = app.ui.create(stencil_ui::Tag::Div);
				app.ui.add_class(row, "nb-vars-row");
				app.ui.set_attr(
					row,
					"tabindex",
					if index == mount_cursor.get() {
						"0"
					} else {
						"-1"
					},
				);
				for class in ["nb-vars-n", "nb-vars-k", "nb-vars-s", "nb-vars-v"] {
					let cell = app.ui.create(stencil_ui::Tag::Span);
					app.ui.add_class(cell, class);
					app.ui.append(row, cell);
				}
				app.ui.on(row, EventKind::Focus, move |_: &mut Tern, _| {
					focus_cursor.set(index);
				});
				app.ui
					.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
						if let Some(v) = press_data.borrow().get(index) {
							row_press(app, id, &v.name, &v.summary, ev);
						}
					});
				app.ui
					.on(row, EventKind::KeyDown, move |app: &mut Tern, ev| {
						if let Some(v) = key_data.borrow().get(index) {
							row_key(app, id, &v.name, &v.summary, ev);
						}
					});
				table::row(&mut app.ui, row);
				let cells = app.ui.children(row).to_vec();
				for (cell, geometry) in cells.iter().zip(&geometry) {
					table::cell(&mut app.ui, *cell, *geometry);
				}
				if let Some(v) = data.borrow().get(index) {
					fill_row(&mut app.ui, row, v);
				}
				if index == mount_cursor.get() && mount_focus.replace(false) {
					stencil_kit::focus::focus(&mut app.ui, row);
				}
				row
			}),
			unmount: Box::new(|app: &mut Tern, _, node| app.ui.remove(node)),
		},
		|_, _, _| {},
	);
	let slot = table.filter_slot(ui).expect("table filter slot");
	ui.add_class(slot, "nb-vars-find");
	let filter = SearchField::default()
		.label(tr!("blocks.notebook.filter_variables"))
		.on_input(|app: &mut Tern, _| app.render())
		.mount(ui, slot);
	ui.add_class(filter.input, "nb-vars-filter");
	ui.on(filter.input, EventKind::KeyDown, move |app: &mut Tern, ev| filter_key(app, id, ev));
	let empty = Empty::default()
		.icon(Icon::Braces)
		.title(" ")
		.body(" ")
		.kind(EmptyKind::Empty)
		.skin(stencil_kit::EmptySkin {
			root: "nb-pane-empty",
			icon: "nb-pane-ring",
			title: "nb-pane-empty-t",
			body: "nb-pane-empty-s",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	let empty_children = ui.children(empty.root).to_vec();
	let empty_t = empty_children[1];
	let empty_s = empty_children[2];
	Pane {
		root: r.root,
		count: r.count,
		filter: filter.input,
		table: table.body,
		rows,
		cursor,
		focus_pending,
		scroller: r.scroller,
		empty_t,
		empty_s,
		asked: None,
		shown: None,
		pending: None,
	}
}

/// Whether `v` passes filter `text` (name or type, any case).
pub fn passes(v: &Variable, text: &str) -> bool {
	let text = text.trim().to_lowercase();
	text.is_empty() || v.name.to_lowercase().contains(&text) || v.kind.to_lowercase().contains(&text)
}

/// `text` cut to `max` characters with an ellipsis.
fn truncate(text: &str, max: usize) -> String {
	let flat: String = text
		.chars()
		.map(|c| if c == '\n' { ' ' } else { c })
		.collect();
	if flat.chars().count() <= max {
		return flat;
	}
	let mut out: String = flat.chars().take(max).collect();
	out.push('…');
	out
}

/// Asks block `id`'s kernel for its variables now.
fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id)
		&& let Some(kernel) = view.kernel.kernel_mut()
	{
		let request = kernel.variables();
		if let Some(pane) = &mut view.sheets.variables {
			pane.pending = Some(request);
		}
	}
	app.render();
}

/// What the listing follows: the kernel process and the latest count;
/// `None` while it isn't running or something runs.
pub(super) fn stamp(view: &NotebookView) -> Option<(Option<u32>, Option<u32>)> {
	let model = view.model.as_ref()?;
	if view.busy() || model.cells.iter().any(|c| c.run != Run::Idle) {
		return None;
	}
	let pid = view.kernel.info.as_ref().map(|i| i.pid)?;
	Some((Some(pid), model.cells.iter().filter_map(|c| c.count).max()))
}

/// Brings the pane up to date (`opened`: the sheet just showed): asks for
/// the listing on opening and after runs, then draws it.
pub fn sync(ui: &mut Ui<Tern>, pane: &mut Pane, view: &mut NotebookView, opened: bool) {
	if let Some(now) = stamp(view)
		&& (opened || pane.asked != Some(now))
	{
		pane.asked = Some(now);
		if let Some(kernel) = view.kernel.kernel_mut() {
			pane.pending = Some(kernel.variables());
		}
	}
	let started = view.kernel.kernel_mut().is_some();
	let filter = ui.input_value(pane.filter).to_owned();
	let listing = view.kernel.variables.as_ref();
	let shown = (listing.map(|(r, _)| *r), filter.clone(), started);
	if pane.shown.as_ref() == Some(&shown) {
		return;
	}
	pane.shown = Some(shown);
	// The row focus was on, found again by name among the new rows.
	let was = ui
		.focused()
		.and_then(|f| ui.closest(f, ".nb-vars-row"))
		.and_then(|r| {
			ui.attr(r, "data-name")
				.and_then(|v| v.text().map(String::from))
		});
	let mut refocus = None;
	let vars: Vec<Variable> =
		listing.map_or_default(|(_, v)| v.iter().filter(|v| passes(v, &filter)).cloned().collect());
	let total = listing.map_or_default(|(_, v)| v.len());
	ui.set_text(
		pane.count,
		&if total == 0 {
			String::new()
		} else {
			tr!("blocks.notebook.count_plural_one_variable_other_variables", count = total)
		},
	);
	let (title, line) = if !started {
		(tr!("blocks.notebook.no_kernel_yet"), tr!("blocks.notebook.run_a_cell_to_see_its_variables"))
	} else if listing.is_none() {
		(tr!("blocks.notebook.loading_variables"), std::borrow::Cow::Borrowed(""))
	} else if total == 0 {
		(
			tr!("blocks.notebook.no_variables_yet"),
			tr!("blocks.notebook.run_a_cell_to_see_its_variables"),
		)
	} else if vars.is_empty() {
		(
			tr!("blocks.notebook.no_matches"),
			tr!("blocks.notebook.no_variable_s_name_or_type_has_that_text"),
		)
	} else {
		(std::borrow::Cow::Borrowed(""), std::borrow::Cow::Borrowed(""))
	};
	ui.set_text(pane.empty_t, &title);
	ui.set_text(pane.empty_s, &line);
	ui.toggle_class(pane.root, "none", vars.is_empty());
	*pane.rows.borrow_mut() = vars;
	let rows = pane.rows.borrow();
	let cursor = was
		.as_deref()
		.and_then(|name| rows.iter().position(|v| v.name == name))
		.unwrap_or_else(|| pane.cursor.get().min(rows.len().saturating_sub(1)));
	pane.cursor.set(cursor);
	ui.set_uniform_items_css(pane.table, rows.len(), 26.0);
	for node in ui.children(pane.table).to_vec() {
		if let Some(index) = ui.item_index(pane.table, node)
			&& let Some(v) = rows.get(index)
		{
			fill_row(ui, node, v);
			ui.set_attr(node, "tabindex", if index == cursor { "0" } else { "-1" });
			if was.as_deref() == Some(v.name.as_str()) {
				refocus = Some(node);
			}
		}
	}
	if rows.is_empty() {
		if was.is_some() {
			ui.focus(pane.filter);
		}
		return;
	}
	let selected = ui.item_element(pane.table, cursor);
	sheets::rove_to(ui, pane.table, ROW, selected);
	match (refocus, was) {
		(Some(row), _) => sheets::focus_row(ui, pane.table, ROW, row),
		// The focused variable is gone: the first row takes focus.
		(None, Some(_)) => {
			if let Some(&row) = ui
				.children(pane.table)
				.iter()
				.find(|&&n| ui.has_class(n, ROW) && !ui.has_class(n, "head"))
			{
				sheets::focus_row(ui, pane.table, ROW, row);
			}
		},
		(None, None) => {},
	}
}

/// Updates a mounted row after the listing or filter changes.
fn fill_row(ui: &mut Ui<Tern>, row: NodeId, v: &Variable) {
	let cells = ui.children(row).to_vec();
	if cells.len() != 4 {
		return;
	}
	ui.set_attr(row, "data-name", v.name.clone());
	ui.set_text(cells[0], &v.name);
	ui.set_attr(cells[0], "title", v.name.clone());
	ui.set_text(cells[1], &v.kind);
	ui.set_attr(cells[1], "title", v.kind.clone());
	ui.set_text(cells[2], v.size.as_deref().unwrap_or("—"));
	ui.set_text(cells[3], &truncate(&v.summary, SUMMARY_CHARS));
	ui.set_attr(cells[3], "title", v.summary.clone());
}

/// A variable row's class.
const ROW: &str = "nb-vars-row";

/// ↓ in block `id`'s filter: focus goes to the first row.
fn filter_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let m = ev.mods;
	if ev.key != Some(Key::Down) || m.primary || m.secondary || m.alt || m.shift {
		return;
	}
	move_cursor(app, id, ev, true);
}

/// Keys on a variable's row: ↑↓ Home End `PgUp` `PgDn` move (↑ on the first
/// row: the filter), ⏎ or Space opens its menu.
fn row_key(app: &mut Tern, id: u64, name: &str, value: &str, ev: &mut Event) {
	let Some((cursor, filter)) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.variables.as_ref())
		.map(|p| (p.cursor.get(), p.filter))
	else {
		return;
	};
	let m = ev.mods;
	if m.primary || m.secondary || m.alt || m.shift {
		return;
	}
	match ev.key {
		Some(Key::Up) if cursor == 0 => {
			ev.prevent();
			ev.stop();
			stencil_kit::focus::focus(&mut app.ui, filter);
		},
		Some(Key::Enter | Key::Space) => {
			ev.prevent();
			ev.stop();
			let r = app.ui.rect(ev.current);
			row_menu(app, id, name, value, r.x + 12.0, r.y + r.h);
		},
		_ => {
			move_cursor(app, id, ev, false);
		},
	}
}

/// Moves by model index, revealing and focusing rows even outside the viewport.
fn move_cursor(app: &mut Tern, id: u64, ev: &mut Event, from_filter: bool) {
	let Some(pane) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.variables.as_ref())
	else {
		return;
	};
	let len = pane.rows.borrow().len();
	if len == 0 {
		return;
	}
	let current = pane.cursor.get().min(len - 1);
	let Some(mut next) = stencil_kit::list_jump(ev, current, len, stencil_kit::ListboxQuery::Empty)
	else {
		return;
	};
	let page = (app.ui.client_size(pane.scroller).h / app.ui.zoom_of(pane.scroller).window(26.0))
		.ceil()
		.max(1.0) as usize;
	next = match ev.key {
		Some(Key::PageUp) => current.saturating_sub(page),
		Some(Key::PageDown) => current.saturating_add(page).min(len - 1),
		Some(Key::Down) if from_filter => current,
		Some(Key::Down) if current + 1 == len => current,
		_ => next,
	};
	pane.cursor.set(next);
	pane.focus_pending.set(true);
	let table = pane.table;
	let pending = Rc::clone(&pane.focus_pending);
	ev.prevent();
	ev.stop();
	app.ui.pin_item(table, Some(next));
	app.ui.reveal_item(table, next, ScrollBlock::Nearest);
	for node in app.ui.children(table).to_vec() {
		let selected = app.ui.item_index(table, node) == Some(next);
		app.ui
			.set_attr(node, "tabindex", if selected { "0" } else { "-1" });
		if selected {
			pending.set(false);
			stencil_kit::focus::focus(&mut app.ui, node);
		}
	}
}

/// A press on a variable's row: the secondary button opens its menu (Copy
/// name, Copy value, Inspect).
fn row_press(app: &mut Tern, id: u64, name: &str, value: &str, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if !secondary {
		return;
	}
	ev.prevent();
	ev.stop();
	touch::haptic(app, Haptic::Medium);
	row_menu(app, id, name, value, ev.x, ev.y);
}

/// A variable's context menu at (`x`, `y`).
fn row_menu(app: &mut Tern, id: u64, name: &str, value: &str, x: f32, y: f32) {
	let copy = |label: std::borrow::Cow<'static, str>, text: String| {
		MenuItem::new(label).on_click(move |app: &mut Tern| {
			app.system.set_clipboard(stencil_window::ClipboardData {
				text: Some(text.clone()),
				..stencil_window::ClipboardData::default()
			});
		})
	};
	let inspect = name.to_owned();
	let items = vec![
		copy(tr!("blocks.notebook.copy_name"), name.to_owned()),
		copy(tr!("blocks.notebook.copy_value"), value.to_owned()),
		MenuItem::separator(),
		MenuItem::new(tr!("blocks.notebook.inspect"))
			.sub(crate::view::menus::glyphs("⇧Tab"))
			.on_click(move |app: &mut Tern| {
				super::help::inspect(app, id, &inspect);
			}),
	];
	menus::open_at(app, x, y, items);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn var(name: &str, kind: &str) -> Variable {
		Variable {
			name:    name.to_owned(),
			kind:    kind.to_owned(),
			size:    None,
			summary: String::new(),
		}
	}

	#[test]
	fn the_filter_matches_names_and_types_in_any_case() {
		let df = var("sales_df", "DataFrame");
		assert!(passes(&df, ""));
		assert!(passes(&df, "SALES"));
		assert!(passes(&df, "frame"));
		assert!(!passes(&df, "int"));
		assert_eq!(truncate("ab\ncdef", 4), "ab c…");
	}
}
