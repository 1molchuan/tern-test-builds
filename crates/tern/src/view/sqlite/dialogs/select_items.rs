//! Edit Table's popovers: the ordered column picker (DB4S
//! `SelectItemsPopup`: Available and Selected lists, add/remove, move
//! up/down) and the foreign key editor (DB4S `ForeignKeyEditorDelegate`:
//! referenced table, current table first, its column and the clauses).
//!
//! Both float over the dialog card next to the control that opened them,
//! which closes them again; Esc, Cancel or input outside them
//! ([`super::set_popover`]) closes them without a change, Apply hands the
//! result to Edit Table ([`super::edit_table::picked`]). In the column lists ↑↓
//! move the highlight, ⏎/Space (or a double click) moves the item across, and
//! ⌥↑/⌥↓ reorder the selected columns.

use stencil_i18n::tr;
use stencil_kit::{Empty, EmptySize, Select, SelectHandle, SelectOption, TextField, form};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, InlineStyle, Key, NodeId, Ui, css::Property as P, ui};

use super::edit_table::{Picked, Target};
use crate::view::Tern;

/// An open popover.
pub(super) enum Popover {
	/// The column picker.
	Items(Items),
	/// The foreign key editor.
	Fk(Fk),
}

impl Popover {
	/// Its root.
	pub(super) const fn root(&self) -> NodeId {
		match self {
			Self::Items(p) => p.root,
			Self::Fk(p) => p.root,
		}
	}

	/// What opened it (focus returns there).
	pub(super) const fn anchor(&self) -> NodeId {
		match self {
			Self::Items(p) => p.anchor,
			Self::Fk(p) => p.anchor,
		}
	}

	/// Removes it; focus inside it returns to its anchor.
	pub(super) fn close(self, ui: &mut Ui<Tern>) {
		let root = self.root();
		let inside = ui
			.focused()
			.is_none_or(|f| ui.inclusive_ancestors(f).any(|n| n == root));
		ui.remove(root);
		if inside && ui.contains(self.anchor()) {
			stencil_kit::focus::focus(ui, self.anchor());
		}
	}

	/// What `state` shows of it.
	pub(super) fn state(&self) -> serde_json::Value {
		match self {
			Self::Items(p) => serde_json::json!({
				"kind": "columns",
				"available": p.available,
				"selected": p.selected,
			}),
			Self::Fk(p) => serde_json::json!({
				"kind": "foreign-key",
				"table": p.table,
				"column": p.column,
				"tables": p.tables.iter().map(|(t, _)| t).collect::<Vec<_>>(),
			}),
		}
	}
}

/// The column picker's state.
pub(super) struct Items {
	/// `.sq-pop`.
	root:      NodeId,
	/// What opened it.
	anchor:    NodeId,
	/// The available list.
	left:      NodeId,
	/// The selected list.
	right:     NodeId,
	/// Columns not chosen, in table order.
	available: Vec<String>,
	/// Chosen columns, in key order.
	selected:  Vec<String>,
	/// Every column, in table order (removed ones go back in place).
	all:       Vec<String>,
	/// The highlighted row: list (0 available, 1 selected) and index.
	hi:        Option<(usize, usize)>,
	/// What the result is for.
	target:    Target,
}

/// The foreign key editor's state.
pub(super) struct Fk {
	/// `.sq-pop`.
	root:    NodeId,
	/// What opened it.
	anchor:  NodeId,
	/// Tables to reference with their columns (the edited table first).
	tables:  Vec<(String, Vec<String>)>,
	/// The chosen table.
	table:   String,
	/// The chosen column (empty: the referenced table's primary key).
	column:  String,
	/// The column select.
	columns: SelectHandle<Tern, String>,
	/// The clauses field.
	clauses: stencil_kit::FieldHandle,
	/// What the result is for.
	target:  Target,
}

/// Positions popover `root` in `card` under `anchor` (kept inside the
/// card), in the card's px: it follows the font size, so window px over
/// its zoom.
fn place(ui: &mut Ui<Tern>, card: NodeId, anchor: NodeId, root: NodeId) {
	let z = ui.zoom_of(root);
	let (c, a) = (ui.rect(card), ui.rect(anchor));
	let stencil_ui::gfx::Size { w, h } = z.local_size(ui.box_size(root));
	let d = (a.origin() - c.origin()).map(|v| z.local(v));
	let ch = z.local(c.h);
	let left = d.x.clamp(12.0, (z.local(c.w) - w - 12.0).max(12.0));
	let below = d.y + z.local(a.h) + 6.0;
	let top = if below + h > ch - 8.0 {
		(d.y - h - 6.0).max(8.0)
	} else {
		below
	};
	ui.set_style(root, InlineStyle::new().with(P::Left, left).with(P::Top, top));
}

/// The popover's keys: Tab cycles within it; Esc closes it without
/// touching the dialog.
fn popover_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if stencil_kit::focus::trap(&mut app.ui, ev.current, ev) {
		return;
	}
	if ev.key == Some(Key::Escape) {
		ev.stop();
		ev.prevent();
		super::close_popover(app, id);
		app.render();
	}
}

/// Opens the column picker over `card` under `anchor` for `target`:
/// `all` the table's columns, `selected` the current ones in order.
pub(super) fn open_items(
	app: &mut Tern,
	id: u64,
	card: NodeId,
	anchor: NodeId,
	all: Vec<String>,
	selected: Vec<String>,
	target: Target,
) {
	let ui = &mut app.ui;
	let r = ui!(ui, card =>
		<div class="sq-pop sq-items" role="dialog" aria-label={tr!("sqlite.dialogs_select_items.choose_columns")}
			on:keydown={move |app: &mut Tern, ev| popover_key(app, id, ev)}>
			<div class="sq-pop-head">{tr!("sqlite.dialogs_select_items.columns")}</div>
			<div class="sq-pick2">
				<div class="col">
					<span class="lbl">{tr!("sqlite.dialogs_select_items.available")}</span>
					<div ref=left class="list" tabindex="0" role="listbox" aria-label={tr!("sqlite.dialogs_select_items.available_columns")}
						on:keydown={move |app: &mut Tern, ev| list_key(app, id, 0, ev)}/>
				</div>
				<div class="mid">
					<button class="icon-btn" title={tr!("sqlite.dialogs_select_items.add")} aria-label={tr!("sqlite.dialogs_select_items.add_2")}
						on:click={move |app: &mut Tern, _| shift(app, id, 0)}><i:chev-r/></button>
					<button class="icon-btn" title={tr!("sqlite.dialogs_select_items.remove")} aria-label={tr!("sqlite.dialogs_select_items.remove_2")}
						on:click={move |app: &mut Tern, _| shift(app, id, 1)}><i:back/></button>
				</div>
				<div class="col">
					<span class="lbl">{tr!("sqlite.dialogs_select_items.selected")}</span>
					<div ref=right class="list" tabindex="0" role="listbox" aria-label={tr!("sqlite.dialogs_select_items.selected_columns")}
						on:keydown={move |app: &mut Tern, ev| list_key(app, id, 1, ev)}/>
				</div>
				<div class="side">
					<button class="icon-btn" title={tr!("sqlite.dialogs_select_items.move_up")} aria-label={tr!("sqlite.dialogs_select_items.move_up_2")}
						on:click={move |app: &mut Tern, _| reorder(app, id, true)}><i:chev-up/></button>
					<button class="icon-btn" title={tr!("sqlite.dialogs_select_items.move_down")} aria-label={tr!("sqlite.dialogs_select_items.move_down_2")}
						on:click={move |app: &mut Tern, _| reorder(app, id, false)}><i:chev/></button>
				</div>
			</div>
			<div class="sq-pop-foot">
				<button class="btn sm ghost" on:click={move |app: &mut Tern, _| { super::close_popover(app, id); app.render(); }}>{tr!("sqlite.dialogs_select_items.cancel")}</button>
				<button class="btn sm" on:click={move |app: &mut Tern, _| apply_items(app, id)}>{tr!("sqlite.dialogs_select_items.apply")}</button>
			</div>
		</div>
	);
	let available = all
		.iter()
		.filter(|c| !selected.iter().any(|s| s.eq_ignore_ascii_case(c)))
		.cloned()
		.collect();
	let items = Items {
		root: r.root,
		anchor,
		left: r.left,
		right: r.right,
		available,
		selected,
		all,
		hi: None,
		target,
	};
	render_items(ui, id, &items);
	ui.update(0.0);
	place(ui, card, anchor, r.root);
	ui.focus(r.left);
	super::set_popover(app, id, Popover::Items(items));
	app.render();
}

/// The column picker of block `id`, mutably.
fn items_mut(app: &mut Tern, id: u64) -> Option<(&mut Ui<Tern>, &mut Items)> {
	let Tern { ui, stage, .. } = app;
	match stage.sqlite_mut(id)?.dialogs.popover.as_mut()? {
		Popover::Items(p) => Some((ui, p)),
		Popover::Fk(_) => None,
	}
}

/// Redraws both lists.
fn render_items(ui: &mut Ui<Tern>, id: u64, p: &Items) {
	for (side, list) in [(0, p.left), (1, p.right)] {
		ui.clear_children(list);
		let names = if side == 0 { &p.available } else { &p.selected };
		if names.is_empty() {
			Component::mount(
				Empty::<Tern>::default()
					.size(EmptySize::Inline)
					.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
					.body(if side == 0 {
						"All columns chosen"
					} else {
						"None yet"
					}),
				ui,
				list,
			);
		}
		for (i, name) in names.iter().enumerate() {
			let on = p.hi == Some((side, i));
			let row = ui!(ui, list =>
				<div class="it" class:on={on} role="option" aria-selected={if on { "true" } else { "false" }}
					on:click={move |app: &mut Tern, _| highlight(app, id, side, i)}
					on:dblclick={move |app: &mut Tern, _| { highlight(app, id, side, i); shift(app, id, side); }}>
					<span>{name.clone()}</span>
				</div>
			);
			if side == 1 {
				ui!(ui, row.root => <span class="n">{(i + 1).to_string()}</span>);
			}
		}
	}
}

/// Highlights row `i` of list `side`.
fn highlight(app: &mut Tern, id: u64, side: usize, i: usize) {
	if let Some((ui, p)) = items_mut(app, id) {
		p.hi = Some((side, i));
		render_items(ui, id, p);
	}
	app.render();
}

/// Moves the highlighted item of list `side` to the other list.
fn shift(app: &mut Tern, id: u64, side: usize) {
	if let Some((ui, p)) = items_mut(app, id) {
		let at = match p.hi {
			Some((s, i)) if s == side => Some(i),
			_ => None,
		};
		let from_len = if side == 0 {
			p.available.len()
		} else {
			p.selected.len()
		};
		if let Some(i) = at.filter(|&i| i < from_len) {
			if side == 0 {
				let name = p.available.remove(i);
				p.selected.push(name);
			} else {
				let name = p.selected.remove(i);
				// Back where the table has it.
				let order = |n: &String| p.all.iter().position(|a| a == n).unwrap_or(usize::MAX);
				let at = p
					.available
					.iter()
					.position(|a| order(a) > order(&name))
					.unwrap_or(p.available.len());
				p.available.insert(at, name);
			}
			let left = if side == 0 {
				p.available.len()
			} else {
				p.selected.len()
			};
			p.hi = (left > 0).then(|| (side, i.min(left - 1)));
			render_items(ui, id, p);
		}
	}
	app.render();
}

/// Moves the highlighted selected column up or down.
fn reorder(app: &mut Tern, id: u64, up: bool) {
	if let Some((ui, p)) = items_mut(app, id)
		&& let Some((1, i)) = p.hi
	{
		let to = if up {
			i.checked_sub(1)
		} else {
			Some(i + 1).filter(|&t| t < p.selected.len())
		};
		if let Some(to) = to {
			p.selected.swap(i, to);
			p.hi = Some((1, to));
			render_items(ui, id, p);
		}
	}
	app.render();
}

/// Keys in list `side`: ↑↓ highlight, ⏎/Space move across, ⌥↑/⌥↓
/// reorder.
fn list_key(app: &mut Tern, id: u64, side: usize, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let alt = ev.mods.alt;
	let Some((_, p)) = items_mut(app, id) else {
		return;
	};
	let len = if side == 0 {
		p.available.len()
	} else {
		p.selected.len()
	};
	let at = match p.hi {
		Some((s, i)) if s == side => Some(i),
		_ => None,
	};
	match key {
		Key::Up if alt && side == 1 => reorder(app, id, true),
		Key::Down if alt && side == 1 => reorder(app, id, false),
		Key::Up if len > 0 => highlight(app, id, side, at.map_or_default(|i| i.saturating_sub(1))),
		Key::Down if len > 0 => highlight(app, id, side, at.map_or_default(|i| (i + 1).min(len - 1))),
		Key::Enter | Key::Space => shift(app, id, side),
		_ => return,
	}
	ev.stop();
	ev.prevent();
}

/// Apply: hands the selected columns to Edit Table.
fn apply_items(app: &mut Tern, id: u64) {
	let picked = items_mut(app, id).map(|(_, p)| (p.target, p.selected.clone()));
	super::close_popover(app, id);
	if let Some((target, columns)) = picked {
		super::edit_table::picked(app, id, target, Picked::Columns(columns));
	}
	app.render();
}

/// Opens the foreign key editor over `card` under `anchor` for `target`:
/// `tables` to choose from (the edited table first) and the key's current
/// table, column and clauses.
pub(super) fn open_fk(
	app: &mut Tern,
	id: u64,
	card: NodeId,
	anchor: NodeId,
	tables: Vec<(String, Vec<String>)>,
	current: (String, String, String),
	target: Target,
) {
	let (table, column, clauses) = current;
	let ui = &mut app.ui;
	let r = ui!(ui, card =>
		<div class="sq-pop sq-fk" role="dialog" aria-label={tr!("sqlite.dialogs_select_items.foreign_key")}
			on:keydown={move |app: &mut Tern, ev| popover_key(app, id, ev)}>
			<div class="sq-pop-head"><i:link/>{tr!("sqlite.dialogs_select_items.foreign_key")}</div>
			<div ref=rows class="fm-rows"/>
			<div class="sq-pop-foot">
				<button class="btn sm ghost lead" title={tr!("sqlite.dialogs_select_items.no_foreign_key")}
					on:click={move |app: &mut Tern, _| apply_fk(app, id, true)}>{tr!("sqlite.dialogs_select_items.clear")}</button>
				<button class="btn sm ghost" on:click={move |app: &mut Tern, _| { super::close_popover(app, id); app.render(); }}>{tr!("sqlite.dialogs_select_items.cancel")}</button>
				<button class="btn sm" on:click={move |app: &mut Tern, _| apply_fk(app, id, false)}>{tr!("sqlite.dialogs_select_items.apply")}</button>
			</div>
		</div>
	);
	let first = tables.first().map_or_default(|(t, _)| t.clone());
	let table_options: Vec<SelectOption<String>> = tables
		.iter()
		.map(|(t, _)| {
			let o = SelectOption::new(t.clone(), t.clone());
			if *t == first {
				o.detail(tr!("sqlite.dialogs_select_items.this_table"))
					.icon(Icon::Grid)
			} else {
				o.icon(Icon::Grid)
			}
		})
		.collect();
	let rows = form::section(ui, r.rows, None);
	let t_row = form::row(ui, rows, &tr!("sqlite.dialogs_select_items.table"));
	let mut t_select = Select::<Tern, String>::default()
		.options(table_options)
		.placeholder(tr!("sqlite.dialogs_select_items.none"))
		.on_change(move |app: &mut Tern, t: &String| fk_table(app, id, t));
	if !table.is_empty() {
		t_select = t_select.value(table.clone());
	}
	Component::mount(t_select, ui, t_row.control);
	let c_row = form::row(ui, rows, &tr!("sqlite.dialogs_select_items.column"));
	let columns = Component::mount(
		Select::<Tern, String>::default()
			.options(column_options(&tables, &table))
			.value(column.clone())
			.on_change(move |app: &mut Tern, c: &String| {
				if let Some(Popover::Fk(p)) = app
					.stage
					.sqlite_mut(id)
					.and_then(|v| v.dialogs.popover.as_mut())
				{
					p.column.clone_from(c);
				}
			}),
		ui,
		c_row.control,
	);
	let k_row = form::row(ui, rows, &tr!("sqlite.dialogs_select_items.clauses"));
	let clauses_field = Component::mount(
		TextField::<Tern>::default()
			.mono(true)
			.value(clauses)
			.placeholder("ON DELETE CASCADE")
			.on_commit(move |app: &mut Tern, _| apply_fk(app, id, false)),
		ui,
		k_row.control,
	);
	ui.update(0.0);
	place(ui, card, anchor, r.root);
	if let Some(&first) = stencil_kit::focus::focusables(ui, r.root).first() {
		stencil_kit::focus::focus(ui, first);
	}
	let fk =
		Fk { root: r.root, anchor, tables, table, column, columns, clauses: clauses_field, target };
	super::set_popover(app, id, Popover::Fk(fk));
	app.render();
}

/// Column choices of `table` among `tables`: the primary key (no column),
/// then its columns.
fn column_options(tables: &[(String, Vec<String>)], table: &str) -> Vec<SelectOption<String>> {
	let mut out = vec![
		SelectOption::new(String::new(), tr!("sqlite.dialogs_select_items.primary_key"))
			.detail("default"),
	];
	if let Some((_, columns)) = tables.iter().find(|(t, _)| t == table) {
		out.extend(
			columns
				.iter()
				.map(|c| SelectOption::new(c.clone(), c.clone())),
		);
	}
	out
}

/// The editor's table changed: its columns become the choices.
fn fk_table(app: &mut Tern, id: u64, table: &str) {
	let Tern { ui, stage, .. } = app;
	let Some(Popover::Fk(p)) = stage
		.sqlite_mut(id)
		.and_then(|v| v.dialogs.popover.as_mut())
	else {
		return;
	};
	table.clone_into(&mut p.table);
	p.column.clear();
	p.columns.set_options(ui, column_options(&p.tables, table));
	p.columns.set_value(ui, Some(String::new()));
	app.render();
}

/// Apply (or Clear): hands the key to Edit Table.
fn apply_fk(app: &mut Tern, id: u64, clear: bool) {
	let picked = {
		let Tern { ui, stage, .. } = &*app;
		match stage.sqlite(id).and_then(|v| v.dialogs.popover.as_ref()) {
			Some(Popover::Fk(p)) => {
				let clauses = p
					.clauses
					.value(ui)
					.split_whitespace()
					.collect::<Vec<_>>()
					.join(" ");
				let key = (!clear && !p.table.is_empty())
					.then(|| (p.table.clone(), p.column.clone(), clauses));
				Some((p.target, key))
			},
			_ => None,
		}
	};
	super::close_popover(app, id);
	if let Some((target, key)) = picked {
		super::edit_table::picked(app, id, target, Picked::Fk(key));
	}
	app.render();
}

/// What a world command can do to the open popover: Apply with these
/// columns (picker) or this key (editor).
#[cfg(native)]
pub(super) fn apply_columns(app: &mut Tern, id: u64, columns: Vec<String>) -> bool {
	let Some((_, p)) = items_mut(app, id) else {
		return false;
	};
	p.selected = columns;
	apply_items(app, id);
	true
}
