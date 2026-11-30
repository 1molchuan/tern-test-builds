//! The row page (new on the phone): the record as label/value pairs with
//! PK and FK marks, over the grid. A value opens the cell editor sheet; a
//! foreign key's link pushes the referenced row; ⌃ ⌄ step through the rows
//! in the grid's order. The pill: Duplicate · Filter like this · Delete
//! (instant, with Undo: nothing is written until Write). + Record pushes it
//! empty, with Insert.

use std::collections::HashMap;

use stencil_db::sqlite::{
	ObjectId, Value, ident,
	ops::{Op, Reply, Ticket},
	schema::Affinity,
};
use stencil_i18n::tr;
use stencil_kit::{
	MenuItem,
	grid::{Pos, SelectMode},
};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, PointerButton, Ui, ui};

use super::{
	super::{
		SqliteView,
		browse::{self, columns, edit, filters, model::RowCount, records},
		cell::{CellRef, Source},
	},
	DRAFT_ROW, Draft, Jump, RowLevel,
};
use crate::view::{
	Tern,
	block_pill::{self, Act, Pill},
	menus, phone_sheet,
	touch::{self, Haptic},
};

/// The row page.
pub struct RowPage {
	/// `.sqp-row`.
	pub root: NodeId,
	/// The title (the record's name).
	title:    NodeId,
	/// `rowid 1 · 1 of 20`.
	sub:      NodeId,
	/// ⌃ and ⌄.
	steps:    [NodeId; 2],
	/// `7 columns`.
	count:    NodeId,
	/// The fields.
	fields:   NodeId,
	/// SQLite's refusal of an Insert.
	error:    NodeId,
	/// Its action pill.
	pub pill: Pill,
	/// What the page last showed.
	shown:    Option<Shown>,
	/// Which pill it offers: a new record's (Insert) or a record's.
	new:      Option<bool>,
	/// The referenced rows' names a foreign key's link shows, by table,
	/// referenced column and key literal: the label column's value, `None`
	/// when the row has none (the link names its key).
	names:    HashMap<RowName, Option<String>>,
	/// The name lookups in flight.
	asked:    Vec<(Ticket, RowName)>,
}

/// A referenced row: its table, the referenced column and the key's SQL
/// literal.
type RowName = (ObjectId, String, String);

impl RowPage {
	/// Lands the referenced rows' names from `inbox`; whether any did (the
	/// page draws again).
	pub fn poll(&mut self, inbox: &mut super::super::Inbox) -> bool {
		let mut landed = false;
		let mut i = 0;
		while i < self.asked.len() {
			if let Some(reply) = inbox.take_ticket(self.asked[i].0) {
				let (_, key) = self.asked.swap_remove(i);
				let name = match reply {
					Reply::Value(Ok(v)) if !v.is_null() => {
						Some(v.text().chars().take(60).collect::<String>())
							.filter(|t| !t.trim().is_empty())
					},
					_ => None,
				};
				self.names.insert(key, name);
				landed = true;
			} else {
				i += 1;
			}
		}
		if landed {
			self.shown = None;
		}
		landed
	}
}

/// What the page shows, to skip unchanged syncs.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The level.
	level: RowLevel,
	/// The rows' version.
	seq:   u64,
	/// The pending changes.
	edits: usize,
	/// The draft.
	draft: Option<Draft>,
}

/// Mounts block `id`'s row page into the Browse area `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> RowPage {
	let r = ui!(ui, parent =>
		<div class="sqp-page sqp-row" aria-label={tr!("sqlite.phone_row.record")}>
			<div class="sqp-head">
				<span class="sqp-hb-w"/>
				<div class="sqp-ht-w">
					<div ref=title class="sqp-ht" role="heading" aria-level="2"/>
					<div ref=sub class="sqp-hs"/>
				</div>
				<span class="sqp-hb-w end">
					<button ref=up class="sqp-hb tp-press tp-btn" type="button" aria-label={tr!("sqlite.phone_row.previous_row")}
						on:click={move |app: &mut Tern, _| step(app, id, -1)}><i:chev-up/></button>
					<button ref=down class="sqp-hb tp-press tp-btn" type="button" aria-label={tr!("sqlite.phone_row.next_row")}
						on:click={move |app: &mut Tern, _| step(app, id, 1)}><i:chev/></button>
				</span>
			</div>
			<div class="sqp-scroll">
				<div class="sqp-sec-h row">
					<span ref=count/>
					<button class="sqp-link tp-press" type="button"
						on:click={move |app: &mut Tern, _| copy_sql(app, id)}>{tr!("sqlite.phone_row.copy_as_sql")}</button>
				</div>
				<div ref=fields class="sqp-group sqp-fields" role="list"/>
				<div ref=error class="sqp-err" role="alert"/>
			</div>
		</div>
	);
	let pill = block_pill::mount(ui, r.root);
	RowPage {
		root: r.root,
		title: r.title,
		sub: r.sub,
		steps: [r.up, r.down],
		count: r.count,
		fields: r.fields,
		error: r.error,
		pill,
		shown: None,
		new: None,
		names: HashMap::new(),
		asked: Vec::new(),
	}
}

/// Brings the page up to date with the top row level.
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let id = view.id;
	let root = view.phone.row.root;
	let Some(level) = view.phone.rows.last().cloned() else {
		ui.remove_class(root, "on");
		view.phone.row.shown = None;
		// The next row page asks again: the referenced rows may have changed.
		view.phone.row.names.clear();
		view.phone.row.asked.clear();
		return;
	};
	ui.add_class(root, "on");
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let shown = Shown {
		level: level.clone(),
		seq:   tab.model.seq(),
		edits: view.phone.edits.list.len(),
		draft: view.phone.draft.clone(),
	};
	if view.phone.row.shown.as_ref() == Some(&shown) {
		return;
	}
	view.phone.row.shown = Some(shown);
	if view.phone.row.new != Some(level.new) {
		view.phone.row.new = Some(level.new);
		block_pill::set(ui, view.phone.row.pill, acts(id, level.new));
	}
	let page = &view.phone.row;
	let (title, sub) = if level.new {
		(
			tr!("sqlite.phone_row.new_record").into_owned(),
			tr!(
				"sqlite.phone_row.value_not_inserted_yet",
				value = stencil_i18n::Arg::display(&(tab.table.name))
			),
		)
	} else {
		let rowid = tab
			.model
			.lead(level.row, 0)
			.map_or_default(|v| v.text().into_owned());
		let of = match tab.model.count() {
			RowCount::Complete(n) | RowCount::Partial(n) => browse::thousands(n),
			RowCount::Unknown => String::from("…"),
		};
		(
			title_of(tab, level.row),
			tr!(
				"sqlite.phone_row.rowid_rowid_value_of_of",
				rowid = stencil_i18n::Arg::display(&(rowid)),
				value = stencil_i18n::Arg::display(&(level.row + 1)),
				of = stencil_i18n::Arg::display(&(of))
			),
		)
	};
	ui.set_text(page.title, &title);
	ui.set_text(page.sub, &sub);
	let last = tab.model.rows().saturating_sub(1);
	let ends = [level.new || level.row == 0, level.new || level.row >= last];
	for (node, end) in page.steps.into_iter().zip(ends) {
		if end || level.jump.is_some() {
			ui.set_attr(node, "disabled", "");
		} else {
			ui.remove_attr(node, "disabled");
		}
	}
	let n = tab.meta.columns.len();
	ui.set_text(
		page.count,
		&tr!(
			"sqlite.phone_row.n_column_value",
			n = stencil_i18n::Arg::display(&n),
			value = stencil_i18n::Arg::display(&(if n == 1 { "" } else { "s" }))
		),
	);
	let error = view
		.phone
		.draft
		.as_ref()
		.and_then(|d| d.error.clone())
		.unwrap_or_default();
	ui.set_text(page.error, &error);
	ui.toggle_class(page.error, "on", !error.is_empty());
	let fields = page.fields;
	ui.clear_children(fields);
	let table = view.schema.table(&tab.table);
	let mut lookups: Vec<RowName> = Vec::new();
	for (i, meta) in tab.meta.columns.iter().enumerate() {
		let value = if level.new {
			view
				.phone
				.draft
				.as_ref()
				.and_then(|d| d.values.get(i).cloned().flatten())
		} else {
			tab.model.value(level.row, i).cloned()
		};
		let field = table.and_then(|t| t.fields.iter().find(|f| f.name == meta.name));
		let mut marks = Vec::new();
		if let Some(f) = field.filter(|f| !f.ty.is_empty()) {
			marks.push(f.ty.to_uppercase());
		}
		if meta.not_null {
			marks.push(String::from("NOT NULL"));
		}
		let key = tab.model.lead(level.row, 0);
		#[expect(
			clippy::suspicious_operation_groupings,
			reason = "an edit's column is matched against this field's name, not the edit's table"
		)]
		let pending = !level.new
			&& key.is_some_and(|k| {
				view
					.phone
					.edits
					.list
					.iter()
					.any(|e| e.table == tab.table && e.column == meta.name && e.key == *k)
			});
		let name = meta.name.clone();
		let r = ui!(ui, fields =>
			<div class="sqp-field tp-press" role="listitem" tabindex="0" data-key={name.clone()}>
				<div ref=lbl class="sqp-flbl"><span class="nm">{name.clone()}</span></div>
				<div class="sqp-fline">
					<div ref=val class="sqp-fval"/>
					<span ref=end class="sqp-fend"/>
				</div>
			</div>
		);
		if meta.pk {
			let k = ui!(ui, r.lbl => <span class="sqp-mark pk"><i:key/></span>).root;
			let first = ui.children(r.lbl).first().copied();
			ui.insert_before(r.lbl, k, first);
			ui!(ui, r.lbl => <span class="sqp-pk">"PK"</span>);
		} else if meta.fk.is_some() {
			let k = ui!(ui, r.lbl => <span class="sqp-mark fk"><i:link/></span>).root;
			let first = ui.children(r.lbl).first().copied();
			ui.insert_before(r.lbl, k, first);
		}
		if !marks.is_empty() {
			ui!(ui, r.lbl => <span class="sqp-ftype">{marks.join(" · ")}</span>);
		}
		let (text, null) = match &value {
			None if level.new => (String::from("default"), true),
			None => (String::from("…"), true),
			Some(Value::Null) => (String::from("NULL"), true),
			Some(Value::Blob(b)) => (format!("{} bytes", b.len()), true),
			Some(v) => (v.text().chars().take(400).collect(), false),
		};
		ui.set_text(r.val, &text);
		ui.toggle_class(r.val, "null", null);
		ui.toggle_class(r.root, "warn", pending);
		if let Some((ref_table, ref_col)) = meta.fk.clone().filter(|_| !level.new && !null)
			&& let Some(v) = &value
		{
			let key = (ref_table.clone(), ref_col, ident::literal(v));
			let label = match view.phone.row.names.get(&key) {
				Some(Some(name)) => name.clone(),
				found => {
					if found.is_none() && !view.phone.row.asked.iter().any(|(_, k)| *k == key) {
						lookups.push(key);
					}
					format!("{} {}", ref_table.name, v.text())
				},
			};
			let b = ui!(ui, r.end =>
				<button class="sqp-fk tp-press" type="button"
					aria-label={tr!("sqlite.phone_row.open_label_in_value", label = stencil_i18n::Arg::display(&(label)), value = stencil_i18n::Arg::display(&(ref_table.name)))}>
					<span>{label}</span><i:chev-r/>
				</button>
			)
			.root;
			ui.on(b, EventKind::Click, move |app: &mut Tern, ev| {
				ev.stop();
				follow_fk(app, id, i);
			});
		}
		let (n1, n2) = (name.clone(), name);
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			edit_field(app, id, &n1);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button == PointerButton::Secondary {
				ev.prevent();
				ev.stop();
				super::lifted(app);
				field_menu(app, id, &n2, ev.x, ev.y);
			}
		});
	}
	for key in lookups {
		ask_name(view, key);
	}
}

/// Asks for referenced row `key`'s name: its table's label column (the
/// first text column, as the phone pins it). A table without one names
/// the row by its key, unasked.
fn ask_name(view: &mut SqliteView, key: RowName) {
	let label = view
		.schema
		.table(&key.0)
		.and_then(|t| t.fields.iter().find(|f| f.affinity() == Affinity::Text))
		.map(|f| f.name.clone());
	let (Some(label), Some(db)) = (label, view.db.as_deref()) else {
		view.phone.row.names.insert(key, None);
		return;
	};
	let sql = format!(
		"SELECT {} FROM {} WHERE {} = {} LIMIT 1",
		ident::quote(&label),
		key.0.sql(),
		ident::quote(&key.1),
		key.2
	);
	let ticket = db.submit(Op::Value { sql });
	view.phone.row.asked.push((ticket, key));
}

/// The pill: Duplicate · Filter like this · Delete, or a new record's
/// Cancel · **Insert**.
fn acts(id: u64, new: bool) -> Vec<Act> {
	if new {
		return vec![
			Act::new(tr!("sqlite.phone_row.cancel"))
				.key("cancel")
				.on_click(move |app| super::phone_pop(app, id, 1)),
			Act::new(tr!("sqlite.phone_row.insert"))
				.icon(Icon::Plus)
				.primary()
				.key("insert")
				.on_click(move |app| insert(app, id)),
		];
	}
	vec![
		Act::new(tr!("sqlite.phone_row.duplicate"))
			.icon(Icon::Copy)
			.key("duplicate")
			.on_click(move |app| duplicate(app, id)),
		Act::new(tr!("sqlite.phone_row.filter_like_this"))
			.icon(Icon::Funnel)
			.key("filter")
			.on_click(move |app| filter_like(app, id)),
		Act::new(tr!("sqlite.phone_row.delete"))
			.icon(Icon::Trash)
			.bare()
			.key("delete")
			.on_click(move |app| delete(app, id)),
	]
}

/// The record's name: its pinned (first text) value, else its rowid.
fn title_of(tab: &browse::Tab, row: usize) -> String {
	let text = super::pinned(&tab.meta)
		.and_then(|col| tab.model.value(row, col - 1))
		.filter(|v| !v.is_null())
		.map(|v| v.text().chars().take(60).collect::<String>());
	text.unwrap_or_else(|| {
		tr!(
			"sqlite.phone_row.row_value",
			value = stencil_i18n::Arg::display(
				&(tab
					.model
					.lead(row, 0)
					.map_or_default(|v| v.text().into_owned()))
			)
		)
	})
}

/// Selects grid row `row` (the record ops act on the selection).
fn select(app: &mut Tern, id: u64, row: usize) {
	browse::with_current(app, id, &mut |ctx| {
		let col = ctx.grid.current().map_or(1, |p| p.col.max(1));
		ctx.grid
			.select(ctx.ui, Pos::new(row, col), SelectMode::Replace);
	});
}

/// Pushes the row page of grid row `row` (`jump`: a foreign key's).
pub fn push(app: &mut Tern, id: u64, row: usize, jump: Option<Jump>) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let title = view.browse.tab().map_or_default(|t| title_of(t, row));
	view
		.phone
		.rows
		.push(RowLevel { row, title, jump, new: false });
	let root = view.phone.row.root;
	select(app, id, row);
	super::push_in(&mut app.ui, root);
	app.render();
}

/// + Record: the row page of a new record, its values waiting for Insert.
pub fn push_new(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	view.phone.draft = Some(Draft {
		table:  tab.table.clone(),
		values: vec![None; tab.meta.columns.len()],
		error:  None,
	});
	view.phone.rows.push(RowLevel {
		row:   DRAFT_ROW,
		title: tr!("sqlite.phone_row.new_record").into_owned(),
		jump:  None,
		new:   true,
	});
	let root = view.phone.row.root;
	super::push_in(&mut app.ui, root);
	app.render();
}

/// After a pop: the grid keeps the row the page showed in view.
pub fn restore(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	if !view.phone.rows.is_empty() {
		return;
	}
	let Some(p) = view.browse.tab().and_then(|t| t.grid.current()) else {
		return;
	};
	browse::with_current(app, id, &mut |ctx| {
		ctx.grid.scroll_to(ctx.ui, ctx.model, p, false);
	});
}

/// ⌃ ⌄: the previous or next row in the grid's order.
fn step(app: &mut Tern, id: u64, by: isize) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let rows = view.browse.tab().map_or(0, |t| t.model.rows());
	let Some(level) = view
		.phone
		.rows
		.last_mut()
		.filter(|l| !l.new && l.jump.is_none())
	else {
		return;
	};
	let Some(row) = level.row.checked_add_signed(by).filter(|&r| r < rows) else {
		return;
	};
	level.row = row;
	if let Some(t) = view.browse.tab() {
		level.title = title_of(t, row);
	}
	select(app, id, row);
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// The cell editor on field `name` of the top row page; whether it has
/// one.
pub fn edit_field(app: &mut Tern, id: u64, name: &str) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let Some(level) = view.phone.rows.last().cloned() else {
		return false;
	};
	let Some(tab) = view.browse.tab() else {
		return false;
	};
	let Some(i) = tab.meta.columns.iter().position(|c| c.name == name) else {
		return false;
	};
	let meta = &tab.meta.columns[i];
	let cell = if level.new {
		CellRef {
			source:   Source::Browse,
			table:    Some(tab.table.clone()),
			row:      DRAFT_ROW,
			column:   i,
			name:     meta.name.clone(),
			key:      Value::Null,
			value:    view
				.phone
				.draft
				.as_ref()
				.and_then(|d| d.values.get(i).cloned().flatten())
				.unwrap_or(Value::Null),
			editable: !meta.generated,
		}
	} else {
		let Some(key) = tab.model.lead(level.row, 0).cloned() else {
			return false;
		};
		CellRef {
			source: Source::Browse,
			table: Some(tab.table.clone()),
			row: level.row,
			column: i,
			name: meta.name.clone(),
			key,
			value: tab.model.value(level.row, i).cloned().unwrap_or_default(),
			editable: view.writable()
				&& tab.meta.editable
				&& !meta.generated
				&& !tab.query.formats.contains_key(&meta.name),
		}
	};
	let ty = view
		.schema
		.table(&tab.table)
		.and_then(|t| t.fields.iter().find(|f| f.name == name))
		.map(|f| f.ty.to_uppercase())
		.filter(|t| !t.is_empty());
	let mut sub: Vec<String> = ty.into_iter().collect();
	if meta.not_null {
		sub.push(String::from("NOT NULL"));
	}
	sub.push(tab.table.name.clone());
	if !level.new {
		sub.push(tr!(
			"sqlite.phone_row.rowid_value",
			value = stencil_i18n::Arg::display(&(cell.key.text()))
		));
	}
	let sub = sub.join(" · ");
	if !level.new && level.jump.is_none() {
		select(app, id, level.row);
	}
	super::sheets::open_cell(app, id, cell, sub);
	true
}

/// Writes `text` into field `name` of the top row page as typed for its
/// column (scenarios); whether it has one.
#[cfg(native)]
pub fn set_field(app: &mut Tern, id: u64, name: &str, text: &str) -> bool {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return false;
	};
	let Some(level) = view.phone.rows.last().cloned() else {
		return false;
	};
	let Some(i) = view
		.browse
		.tab()
		.and_then(|t| t.meta.columns.iter().position(|c| c.name == name))
	else {
		return false;
	};
	if level.new {
		if let Some(slot) = view.phone.draft.as_mut().and_then(|d| d.values.get_mut(i)) {
			*slot = Some(Value::Text(text.to_owned()));
		}
	} else {
		edit::commit(app, id, level.row, i + 1, text);
	}
	app.render();
	true
}

/// A foreign key's link on field `i`: the referenced row, through a Data
/// Browser tab filtered to it.
fn follow_fk(app: &mut Tern, id: u64, i: usize) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(level) = view.phone.rows.last() else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let Some((table, column)) = tab.meta.columns.get(i).and_then(|c| c.fk.clone()) else {
		return;
	};
	let Some(value) = tab
		.model
		.value(level.row, i)
		.cloned()
		.filter(|v| !v.is_null())
	else {
		return;
	};
	let from = view.browse.current;
	let title = view
		.phone
		.row
		.names
		.get(&(table.clone(), column.clone(), ident::literal(&value)))
		.cloned()
		.flatten()
		.unwrap_or_else(|| table.name.clone());
	let before = super::super::block_of(&app.session, id)
		.and_then(|b| b.project.settings(&table))
		.and_then(|s| s.filters.get(&column).cloned());
	let filter = format!("={}", value.text());
	app.session.update_sqlite_project(id, |p| {
		p.settings_mut(&table)
			.filters
			.insert(column.clone(), filter.clone());
	});
	browse::new_tab(app, id, Some(table.clone()));
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	view.phone.rows.push(RowLevel {
		row: 0,
		title,
		jump: Some(Jump { from, table, column, before }),
		new: false,
	});
	let root = view.phone.row.root;
	super::push_in(&mut app.ui, root);
	app.render();
}

/// A value's long-press menu: Edit, Copy, Set to NULL, Use as filter.
fn field_menu(app: &mut Tern, id: u64, name: &str, x: f32, y: f32) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(level) = view.phone.rows.last().filter(|l| !l.new) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let Some(i) = tab.meta.columns.iter().position(|c| c.name == name) else {
		return;
	};
	let value = tab.model.value(level.row, i).cloned().unwrap_or_default();
	let can = view.writable() && tab.meta.editable && !tab.meta.columns[i].generated;
	let row = level.row;
	let (n1, v1, v2) = (name.to_owned(), value.clone(), value);
	let items = vec![
		MenuItem::section(name.to_owned()),
		MenuItem::new(tr!("sqlite.phone_row.edit"))
			.lead(Icon::Pen)
			.disabled(!can)
			.on_click(move |app: &mut Tern| {
				edit_field(app, id, &n1);
			}),
		MenuItem::new(tr!("sqlite.phone_row.copy"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| app.ui.copy(v1.text().into_owned())),
		MenuItem::new(tr!("sqlite.phone_row.set_to_null"))
			.lead(Icon::SlashCircle)
			.disabled(!can)
			.on_click(move |app: &mut Tern| {
				if let Some(key) = app
					.stage
					.sqlite(id)
					.and_then(|v| v.browse.tab())
					.and_then(|t| t.model.lead(row, 0).cloned())
				{
					edit::write_cell(app, id, row, i + 1, &key, Value::Null);
				}
			}),
		MenuItem::new(tr!("sqlite.phone_row.use_as_filter"))
			.lead(Icon::Funnel)
			.on_click(move |app: &mut Tern| {
				let text = match &v2 {
					Value::Null => String::from("=NULL"),
					v => format!("={}", v.text()),
				};
				super::sheets::open_filter(app, id, Some(i + 1), Some(text));
			}),
	];
	menus::open_at(app, x, y, items);
}

/// Copy as SQL: the record as an `INSERT`.
fn copy_sql(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(level) = view.phone.rows.last().filter(|l| !l.new) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let names: Vec<String> = tab
		.meta
		.columns
		.iter()
		.map(|c| ident::quote(&c.name))
		.collect();
	let values: Vec<String> = (0..tab.meta.columns.len())
		.map(|i| {
			tab.model
				.value(level.row, i)
				.map_or_else(|| String::from("NULL"), ident::literal)
		})
		.collect();
	let sql = format!(
		"INSERT INTO {} ({}) VALUES ({});",
		ident::quote(&tab.table.name),
		names.join(", "),
		values.join(", ")
	);
	app.ui.copy(sql);
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		&tr!("sqlite.phone_row.copied_as_sql"),
		"",
	);
}

/// Duplicate: a copy of the record (pending until Write).
fn duplicate(app: &mut Tern, id: u64) {
	let Some(row) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.phone.rows.last())
		.map(|l| l.row)
	else {
		return;
	};
	select(app, id, row);
	records::duplicate(app, id);
	touch::haptic(app, Haptic::Light);
}

/// Filter like this: the filter sheet on the record's name, set to it.
fn filter_like(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(level) = view.phone.rows.last() else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let col = super::pinned(&tab.meta).unwrap_or(1);
	let text = match tab.model.value(level.row, col - 1) {
		Some(Value::Null) | None => String::from("=NULL"),
		Some(v) => format!("={}", v.text()),
	};
	super::sheets::open_filter(app, id, Some(col), Some(text));
}

/// Delete: at once, with Undo (nothing is written until Write).
fn delete(app: &mut Tern, id: u64) {
	let Some(row) = app
		.stage
		.sqlite(id)
		.filter(|v| v.writable())
		.and_then(|v| v.phone.rows.last())
		.map(|l| l.row)
	else {
		return;
	};
	select(app, id, row);
	records::delete(app, id);
	super::phone_pop(app, id, 1);
	touch::haptic(app, Haptic::Light);
	phone_sheet::undo_toast(app, &tr!("sqlite.phone_row.deleted_a_record"), move |app| {
		super::super::undo(app, id);
	});
}

/// Insert: the new record's values go in (pending until Write); SQLite's
/// refusal stays under the fields.
fn insert(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(draft) = view.phone.draft.clone() else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let set: Vec<(String, String)> = tab
		.meta
		.columns
		.iter()
		.zip(&draft.values)
		.filter_map(|(c, v)| Some((ident::quote(&c.name), ident::literal(v.as_ref()?))))
		.collect();
	let table = ident::quote(&draft.table.name);
	let sql = if set.is_empty() {
		format!("INSERT INTO {table} DEFAULT VALUES;")
	} else {
		let (names, values): (Vec<String>, Vec<String>) = set.into_iter().unzip();
		format!("INSERT INTO {table} ({}) VALUES ({});", names.join(", "), values.join(", "))
	};
	let oid = draft.table;
	columns::submit(view, Op::Insert { sql }, move |app: &mut Tern, reply: Reply| {
		let failed = match reply {
			Reply::Landed(landed) => landed.result.err(),
			other => {
				Some(tr!("sqlite.phone_row.unexpected_reply_other", other = format!("{:?}", other)))
			},
		};
		let Some(view) = app.stage.sqlite_mut(id) else {
			return;
		};
		match failed {
			None => {
				view.submit("", true, Op::Refresh { schema: false });
				super::noted_change(view, &oid, tr!("sqlite.phone_row.inserted_a_record"));
				super::phone_pop(app, id, 1);
				touch::haptic(app, Haptic::Light);
			},
			Some(message) => {
				if let Some(d) = view.phone.draft.as_mut() {
					d.error = Some(message);
				}
				touch::haptic(app, Haptic::Error);
				app.render();
			},
		}
	});
	app.render();
}

/// Grid column `col`'s filter text (a filter chip's sheet).
pub fn filter_text(app: &Tern, id: u64, col: usize) -> Option<String> {
	let name = filters::column_name(app, id, col)?;
	app.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.and_then(|t| t.settings.filters.get(&name).cloned())
}
