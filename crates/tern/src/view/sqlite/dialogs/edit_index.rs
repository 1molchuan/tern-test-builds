//! Edit Index / Create Index (DB4S `EditIndexDialog`): the table, the
//! index name, Unique, a partial index's `WHERE`, the table's columns
//! beside the index's columns (each a column or an expression, with its
//! order) and the statement it runs, live.
//!
//! Like DB4S it sets a savepoint of its own when it opens and reverts to it
//! when cancelled. Editing drops the old index, then creates the new one;
//! when either fails both are taken back and the dialog stays open with
//! SQLite's message. Accept needs a name, a table and at least one column
//! (the primary button says why it waits).
//!
//! Keys in the lists: ↑↓ pick a row, ⏎ adds the picked table column (or
//! removes the picked index column; an expression's ⏎ edits it), ⌫ removes,
//! ⌥↑/⌥↓ move an index column. Double-click adds or removes.
//!
//! World words (`sqlite dialogs …` while it is open) are `Verb`'s.

#[cfg(native)]
use std::num::NonZero;
use std::sync::Arc;

use stencil_db::sqlite::{
	conn::generate_savepoint_name,
	ident::ObjectId,
	ops::{Op, Reply},
	schema::{Create, Field, Index, IndexedColumn, Order, Schema, Table},
};
use stencil_i18n::tr;
use stencil_kit::{
	Checkbox, CheckboxHandle, Dialog, DialogHandle, DialogSize, Empty, EmptySize, FieldHandle,
	Select, SelectHandle, SelectOption, TextField, ToastLevel, Toolbar, form,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, Tag, Ui, ui};
#[cfg(native)]
use stencil_window::grammar::{Grammar, OnOff};

#[cfg(native)]
use super::Words;
use crate::view::Tern;

/// The open Edit Index dialog.
pub(super) struct EditIndex {
	/// The kit dialog.
	pub(super) handle: DialogHandle,
	/// The block.
	id:                u64,
	/// The index being edited (`None`: Create Index).
	original:          Option<ObjectId>,
	/// The savepoint set on opening, reverted to on cancel.
	savepoint:         String,
	/// The schema the dialog was opened on (the table columns come from
	/// it).
	schema:            Arc<Schema>,
	/// The tables offered.
	tables:            Vec<ObjectId>,
	/// The chosen table.
	table:             Option<ObjectId>,
	/// The index as it will be created (name, unique, columns, `WHERE`).
	index:             Index,
	/// The picked row of the table column list.
	picked_avail:      Option<usize>,
	/// The picked row of the index column list.
	picked_col:        Option<usize>,
	/// Its controls.
	nodes:             Nodes,
}

/// The dialog's controls and list rows.
struct Nodes {
	/// The table picker.
	table:      SelectHandle<Tern, ObjectId>,
	/// The index name.
	name:       FieldHandle,
	/// Unique.
	unique:     CheckboxHandle,
	/// The partial index condition.
	cond:       FieldHandle,
	/// The table column list (`.sq-lt`).
	avail:      NodeId,
	/// The table column count in its caption.
	avail_n:    NodeId,
	/// The index column list (`.sq-lt`).
	cols:       NodeId,
	/// The index column count in its caption.
	cols_n:     NodeId,
	/// Add (→), remove (←), move up, move down.
	tools:      [NodeId; 4],
	/// The SQL preview.
	sql:        NodeId,
	/// Why the primary action waits.
	why:        NodeId,
	/// The table column rows (or the empty line).
	avail_rows: Vec<NodeId>,
	/// The index column rows (or the empty line).
	col_rows:   Vec<NodeId>,
	/// The expression inputs of the index column rows.
	exprs:      Vec<Option<NodeId>>,
}

/// Which list a pick is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
	/// The table's columns.
	Avail,
	/// The index's columns.
	Cols,
}

// Pure logic.

/// The tables an index can go on: ordinary tables (not virtual ones, not
/// SQLite's own `sqlite_…`) of every schema, or of `only` when editing
/// (DB4S offers the current schema's tables then), by display name.
fn offered(schema: &Schema, only: Option<&str>) -> Vec<ObjectId> {
	let mut out: Vec<ObjectId> = schema
		.schemata
		.iter()
		.filter(|(s, _)| only.is_none_or(|o| s.eq_ignore_ascii_case(o)))
		.flat_map(|(s, objects)| {
			objects
				.tables
				.iter()
				.filter(|(name, t)| {
					!t.is_virtual() && !name.to_ascii_lowercase().starts_with("sqlite_")
				})
				.map(move |(name, _)| ObjectId::new(s.clone(), name.clone()))
		})
		.collect();
	out.sort_by_key(ToString::to_string);
	out
}

/// The table's columns not in the index yet (DB4S `updateColumnLists`),
/// in table order.
fn available<'a>(table: Option<&'a Table>, index: &Index) -> Vec<&'a Field> {
	table.map_or_default(|t| {
		t.fields
			.iter()
			.filter(|f| !index.columns.iter().any(|c| c.is_column(&f.name)))
			.collect()
	})
}

/// Why the index can't be created yet (DB4S `checkInput`: a name, a table,
/// a column; and no expression left empty).
fn problem(index: &Index, table: Option<&ObjectId>) -> Option<String> {
	if index.name.is_empty() {
		return Some(tr!("sqlite.dialogs_edit_index.name_the_index").into_owned());
	}
	if table.is_none() {
		return Some(tr!("sqlite.dialogs_edit_index.choose_a_table").into_owned());
	}
	if index.columns.is_empty() {
		return Some(tr!("sqlite.dialogs_edit_index.add_a_column_or_an_expression").into_owned());
	}
	index
		.columns
		.iter()
		.position(|c| c.is_expr && c.name_or_expr.trim().is_empty())
		.map(|row| {
			tr!(
				"sqlite.dialogs_edit_index.the_expression_in_row_value_is_empty",
				value = stencil_i18n::Arg::display(&(row + 1))
			)
		})
}

/// The `CREATE INDEX` statement, in the chosen table's schema (DB4S
/// `updateSqlText`).
fn statement(index: &Index, table: Option<&ObjectId>) -> String {
	let schema = table.map_or("main", |t| t.schema.as_str());
	index.sql(schema, Create::Plain)
}

/// The statement dropping the index being edited (DB4S `accept`).
fn drop_sql(original: &ObjectId) -> String {
	format!("DROP INDEX IF EXISTS {};", original.qualified())
}

/// The partial index condition typed as `text`: none while blank.
fn condition(text: &str) -> Option<String> {
	(!text.trim().is_empty()).then(|| text.to_owned())
}

/// Adds an empty expression column unless one is there already (DB4S
/// `addExpressionColumn`); its row.
fn add_expression(index: &mut Index) -> usize {
	if let Some(row) = index
		.columns
		.iter()
		.position(|c| c.is_expr && c.name_or_expr.is_empty())
	{
		return row;
	}
	index
		.columns
		.push(IndexedColumn { is_expr: true, ..IndexedColumn::default() });
	index.columns.len() - 1
}

/// Moves column `row` one up or down (DB4S `moveCurrentColumn`); its new
/// row, `None` at an end.
fn shift(columns: &mut [IndexedColumn], row: usize, down: bool) -> Option<usize> {
	let to = if down {
		row.checked_add(1)?
	} else {
		row.checked_sub(1)?
	};
	if to >= columns.len() || row >= columns.len() {
		return None;
	}
	columns.swap(row, to);
	Some(to)
}

/// An index column's order as world words name it.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Sort {
	/// `ASC`.
	#[op("asc")]
	Asc,
	/// `DESC`.
	#[op("desc")]
	Desc,
	/// No order given.
	#[op("none")]
	None,
}

#[cfg(native)]
impl Sort {
	/// The order it names.
	const fn order(self) -> Option<Order> {
		match self {
			Self::Asc => Some(Order::Asc),
			Self::Desc => Some(Order::Desc),
			Self::None => None,
		}
	}
}

// Opening.

/// Opens Edit Index on `index`, or Create Index (on `table` when given).
pub(super) fn open(app: &mut Tern, id: u64, index: Option<ObjectId>, table: Option<ObjectId>) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	if !view.writable() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.dialogs_edit_index.the_database_is_read_only"),
			&tr!("sqlite.dialogs_edit_index.indices_can_t_be_created_or_changed"),
		);
		return;
	}
	let schema = Arc::clone(&view.schema);
	let (tables, current, draft) = if let Some(iid) = &index {
		let Some(found) = schema.index(iid).cloned() else {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.dialogs_edit_index.no_such_index"),
				&iid.to_string(),
			);
			return;
		};
		if found.original_sql.trim().is_empty() {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&tr!(
					"sqlite.dialogs_edit_index.value_belongs_to_a_constraint",
					value = stencil_i18n::Arg::display(&(found.name))
				),
				&tr!("sqlite.dialogs_edit_index.sqlite_made_it_for_a_unique_or"),
			);
			return;
		}
		let tables = offered(&schema, Some(&iid.schema));
		let current = tables
			.iter()
			.find(|t| t.name.eq_ignore_ascii_case(&found.table))
			.cloned();
		(tables, current, found)
	} else {
		let tables = offered(&schema, None);
		let current = table
			.and_then(|want| {
				tables
					.iter()
					.find(|t| {
						t.schema.eq_ignore_ascii_case(&want.schema)
							&& t.name.eq_ignore_ascii_case(&want.name)
					})
					.cloned()
			})
			.or_else(|| tables.first().cloned());
		let name = current.as_ref().map_or_default(|t| t.name.clone());
		(tables, current, Index::new(String::new(), name))
	};
	let editing = index.is_some();
	let subtitle = match &index {
		Some(iid) => tr!(
			"sqlite.dialogs_edit_index.iid_saving_drops_it_and_creates_it",
			iid = stencil_i18n::Arg::display(&(iid))
		),
		None => tr!("sqlite.dialogs_edit_index.speeds_up_lookups_and_sorts_on_a").into_owned(),
	};
	let dialog = Dialog::<Tern>::new(if editing {
		tr!("sqlite.dialogs_edit_index.edit_index")
	} else {
		tr!("sqlite.dialogs_edit_index.create_index")
	})
	.subtitle(subtitle)
	.icon(Icon::Key)
	.size(DialogSize::Lg)
	.primary(
		if editing {
			tr!("sqlite.dialogs_edit_index.save")
		} else {
			tr!("sqlite.dialogs_edit_index.create")
		},
		move |app: &mut Tern| accept(app, id),
	);
	let Some(handle) = super::open_dialog(app, id, dialog) else {
		return;
	};
	let nodes = mount(&mut app.ui, handle, id, &tables, current.as_ref(), &draft);
	if !draft.fully_parsed {
		let ui = &mut app.ui;
		let note = ui!(ui, handle.body =>
			<div class="sq-callout" role="note"><i:warn/>
				<span>{tr!("sqlite.dialogs_edit_index.tern_couldn_t_read_all_of_this")}</span>
			</div>
		);
		let first = ui.children(handle.body).first().copied();
		ui.insert_before(handle.body, note.root, first);
	}
	let savepoint = generate_savepoint_name("editindex");
	let name_input = nodes.name.input;
	let d = EditIndex {
		handle,
		id,
		original: index,
		savepoint: savepoint.clone(),
		schema,
		tables,
		table: current,
		index: draft,
		picked_avail: None,
		picked_col: None,
		nodes,
	};
	super::put(app, id, super::Open::Index(Box::new(d)));
	super::with::<EditIndex, _>(app, id, |ui, d| {
		controls(ui, d);
		lists(ui, d);
		paint(ui, d);
	});
	app.ui.focus(name_input);
	// DB4S sets its savepoint as the dialog opens.
	super::query(app, id, Op::Savepoint { name: savepoint }, |app: &mut Tern, id: u64, reply| {
		match landed(reply) {
			Ok(()) => super::refresh(app, id),
			Err(e) => {
				super::error(
					app,
					id,
					Some(&tr!(
						"sqlite.dialogs_edit_index.couldn_t_set_a_savepoint_to_return",
						e = stencil_i18n::Arg::display(&(e))
					)),
				);
			},
		}
	});
	app.render();
}

/// Mounts the dialog's body into `handle.body`.
fn mount(
	ui: &mut Ui<Tern>,
	handle: DialogHandle,
	id: u64,
	tables: &[ObjectId],
	current: Option<&ObjectId>,
	draft: &Index,
) -> Nodes {
	let body = handle.body;
	ui.add_class(handle.card, "sq-ei");
	let rows = form::section(ui, body, None);
	let table_row = form::row(ui, rows, &tr!("sqlite.dialogs_edit_index.table"));
	let options = tables
		.iter()
		.map(|t| SelectOption::new(t.clone(), t.to_string()).icon(Icon::Grid))
		.collect();
	let mut select = Select::<Tern, ObjectId>::default()
		.label(tr!("sqlite.dialogs_edit_index.table"))
		.placeholder(if tables.is_empty() {
			tr!("sqlite.dialogs_edit_index.no_tables_yet")
		} else {
			tr!("sqlite.dialogs_edit_index.choose_a_table_2")
		})
		.options(options)
		.disabled(tables.is_empty())
		.on_change(move |app: &mut Tern, t: &ObjectId| set_table(app, id, t.clone()));
	if let Some(t) = current {
		select = select.value(t.clone());
	}
	let table = Component::mount(select, ui, table_row.control);
	let name_row = form::row(ui, rows, &tr!("sqlite.dialogs_edit_index.name"));
	let name = Component::mount(
		TextField::<Tern>::default()
			.label(tr!("sqlite.dialogs_edit_index.index_name"))
			.placeholder(tr!("sqlite.dialogs_edit_index.tracks_by_name"))
			.value(draft.name.clone())
			.on_input(move |app: &mut Tern, text: &str| {
				let text = text.to_owned();
				update(app, id, move |d| d.index.name = text);
			}),
		ui,
		name_row.control,
	);
	ui.set_attr(name.input, "spellcheck", "false");
	let unique = Component::mount(
		Checkbox::<Tern>::default()
			.label(tr!("sqlite.dialogs_edit_index.unique"))
			.title(tr!("sqlite.dialogs_edit_index.no_two_rows_may_have_the_same"))
			.checked(draft.unique)
			.on_change(move |app: &mut Tern, &on: &bool| {
				update(app, id, move |d| d.index.unique = on);
			}),
		ui,
		name_row.control,
	);
	let mut cond_row = form::row(ui, rows, &tr!("sqlite.dialogs_edit_index.partial_index"));
	let cond = Component::mount(
		TextField::<Tern>::default()
			.mono(true)
			.label(tr!("sqlite.dialogs_edit_index.partial_index_condition"))
			.placeholder(tr!("sqlite.dialogs_edit_index.where_optional_e_g_price_1"))
			.value(draft.where_expr.clone().unwrap_or_default())
			.on_input(move |app: &mut Tern, text: &str| {
				let text = text.to_owned();
				update(app, id, move |d| d.index.where_expr = condition(&text));
			}),
		ui,
		cond_row.control,
	);
	ui.set_attr(cond.input, "spellcheck", "false");
	cond_row.set_help(ui, Some("Only rows matching the condition are indexed (a partial index)."));

	let r = ui!(ui, body =>
		<div class="sq-ei-lists">
			<div class="sq-ei-side">
				<div class="sq-tools sq-ei-cap">
					<span class="sq-ei-cap-t">{tr!("sqlite.dialogs_edit_index.table_columns")}</span>
					<span ref=avail_n class="sq-ei-cap-n"/>
				</div>
				<div ref=avail class="sq-lt sq-ei-list" role="listbox" aria-label={tr!("sqlite.dialogs_edit_index.table_columns")} tabindex="0"
					style="--sq-cols:minmax(0,1fr) minmax(0,.8fr)"
					on:keydown={move |app: &mut Tern, ev: &mut Event| list_key(app, id, List::Avail, ev)}>
					<div class="sq-lt-head"><span>{tr!("sqlite.dialogs_edit_index.column")}</span><span>{tr!("sqlite.dialogs_edit_index.type")}</span></div>
				</div>
			</div>
			<div ref=transfer_tools class="sq-tools sq-ei-mid" aria-label={tr!("sqlite.dialogs_edit_index.move_index_columns")}>
				<button ref=add class="icon-btn" aria-label={tr!("sqlite.dialogs_edit_index.add_to_index")} title={tr!("sqlite.dialogs_edit_index.add_to_index_2")}
					on:click={move |app: &mut Tern, _| add_picked(app, id, None)}><i:chev-r/></button>
				<button ref=remove class="icon-btn flip" aria-label={tr!("sqlite.dialogs_edit_index.remove_from_index")} title={tr!("sqlite.dialogs_edit_index.remove_from_index_2")}
					on:click={move |app: &mut Tern, _| remove_picked(app, id, None)}><i:chev-r/></button>
			</div>
			<div class="sq-ei-side wide">
				<div ref=index_tools class="sq-tools sq-ei-cap" aria-label={tr!("sqlite.dialogs_edit_index.index_columns")}>
					<span class="sq-ei-cap-t">{tr!("sqlite.dialogs_edit_index.index_columns")}</span>
					<span ref=cols_n class="sq-ei-cap-n"/>
					<span class="sq-sp"/>
					<button class="icon-btn" aria-label={tr!("sqlite.dialogs_edit_index.add_expression_column")} title={tr!("sqlite.dialogs_edit_index.add_expression_column")}
						on:click={move |app: &mut Tern, _| add_expr(app, id)}><i:braces/></button>
					<span class="sq-tool-div"/>
					<button ref=up class="icon-btn" aria-label={tr!("sqlite.dialogs_edit_index.move_up")} title={tr!("sqlite.dialogs_edit_index.move_up_2")}
						on:click={move |app: &mut Tern, _| move_picked(app, id, false)}><i:chev-up/></button>
					<button ref=down class="icon-btn" aria-label={tr!("sqlite.dialogs_edit_index.move_down")} title={tr!("sqlite.dialogs_edit_index.move_down_2")}
						on:click={move |app: &mut Tern, _| move_picked(app, id, true)}><i:chev/></button>
				</div>
				<div ref=cols class="sq-lt sq-ei-list" role="listbox" aria-label={tr!("sqlite.dialogs_edit_index.index_columns")} tabindex="0"
					style="--sq-cols:20px minmax(0,1fr) 112px"
					on:keydown={move |app: &mut Tern, ev: &mut Event| list_key(app, id, List::Cols, ev)}>
					<div class="sq-lt-head"><span class="c">"#"</span><span>{tr!("sqlite.dialogs_edit_index.column_or_expression")}</span><span>{tr!("sqlite.dialogs_edit_index.order")}</span></div>
				</div>
			</div>
		</div>
	);
	Toolbar::attach(ui, r.transfer_tools);
	Toolbar::attach(ui, r.index_tools);
	let s = ui!(ui, body =>
		<div class="sq-ei-foot">
			<div class="sq-sql-label">"SQL"<span ref=why class="sq-ei-why"/></div>
			<pre ref=sql class="sq-sql" aria-label={tr!("sqlite.dialogs_edit_index.sql_to_run")}/>
		</div>
	);
	Nodes {
		table,
		name,
		unique,
		cond,
		avail: r.avail,
		avail_n: r.avail_n,
		cols: r.cols,
		cols_n: r.cols_n,
		tools: [r.add, r.remove, r.up, r.down],
		sql: s.sql,
		why: s.why,
		avail_rows: Vec::new(),
		col_rows: Vec::new(),
		exprs: Vec::new(),
	}
}

// Painting.

/// Shows the state's name, Unique, condition and table in their controls
/// (after a world command changed them).
fn controls(ui: &mut Ui<Tern>, d: &EditIndex) {
	if d.nodes.name.value(ui) != d.index.name {
		d.nodes.name.set_value(ui, &d.index.name);
	}
	let cond = d.index.where_expr.clone().unwrap_or_default();
	if d.nodes.cond.value(ui).trim() != cond.trim() {
		d.nodes.cond.set_value(ui, &cond);
	}
	if d.nodes.unique.checked(ui) != d.index.unique {
		d.nodes.unique.set_state(ui, d.index.unique);
	}
	if d.nodes.table.value(ui) != d.table {
		d.nodes.table.set_value(ui, d.table.clone());
	}
}

/// Rebuilds both column lists from the state.
fn lists(ui: &mut Ui<Tern>, d: &mut EditIndex) {
	let id = d.id;
	for row in d
		.nodes
		.avail_rows
		.drain(..)
		.chain(d.nodes.col_rows.drain(..))
	{
		ui.remove(row);
	}
	d.nodes.exprs.clear();
	let table = d.table.as_ref().and_then(|t| d.schema.table(t));
	let avail = available(table, &d.index);
	d.picked_avail = d
		.picked_avail
		.filter(|_| !avail.is_empty())
		.map(|p| p.min(avail.len() - 1));
	if avail.is_empty() {
		let text = match (d.table.is_some(), table.is_some_and(|t| !t.fields.is_empty())) {
			(false, _) => tr!("sqlite.dialogs_edit_index.choose_a_table_first"),
			(true, true) => tr!("sqlite.dialogs_edit_index.every_column_is_in_the_index"),
			(true, false) => tr!("sqlite.dialogs_edit_index.this_table_has_no_columns"),
		};
		let r = Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(text),
			ui,
			d.nodes.avail,
		);
		d.nodes.avail_rows.push(r.root);
	}
	for (i, field) in avail.iter().enumerate() {
		let r = ui!(ui, d.nodes.avail =>
			<div class="sq-lt-row" role="option" aria-selected="false"
				on:pointerdown={move |app: &mut Tern, _| pick(app, id, List::Avail, i)}
				on:dblclick={move |app: &mut Tern, _| add_picked(app, id, Some(i))}>
				<span class="sq-ei-name">{field.name.clone()}</span>
				<span class="sq-ei-type">{field.ty.clone()}</span>
			</div>
		);
		ui.set_attr(
			r.root,
			"title",
			tr!(
				"sqlite.dialogs_edit_index.value_double_click_to_add",
				value = stencil_i18n::Arg::display(&(field.name))
			),
		);
		d.nodes.avail_rows.push(r.root);
	}
	let mut buf = std::fmt::NumBuffer::new();
	ui.set_text(d.nodes.avail_n, avail.len().format_into(&mut buf));
	let n = d.index.columns.len();
	d.picked_col = d.picked_col.filter(|_| n > 0).map(|p| p.min(n - 1));
	ui.set_text(d.nodes.cols_n, n.format_into(&mut buf));
	if n == 0 {
		let r = Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(tr!(
					"sqlite.dialogs_edit_index.double_click_a_table_column_or_press",
					braces = "{ }"
				)),
			ui,
			d.nodes.cols,
		);
		d.nodes.col_rows.push(r.root);
	}
	for (i, column) in d.index.columns.iter().enumerate() {
		let r = ui!(ui, d.nodes.cols =>
			<div class="sq-lt-row" role="option" aria-selected="false"
				on:pointerdown={move |app: &mut Tern, _| pick(app, id, List::Cols, i)}
				on:dblclick={move |app: &mut Tern, ev: &mut Event| {
					if app.ui.node(ev.target).tag() == Some(Tag::Input) {
						return;
					}
					remove_picked(app, id, Some(i));
				}}>
				<span class="c sq-ei-n">{(i + 1).to_string()}</span>
				<div ref=cell class="sq-ei-cell"/>
				<div ref=order class="sq-ei-order"/>
			</div>
		);
		let expr = if column.is_expr {
			let e = ui!(ui, r.cell =>
				<input class="sq-in mono" spellcheck="false" autocomplete="off" placeholder={tr!("sqlite.dialogs_edit_index.expression_e_g_lower_name")}
					aria-label={tr!("sqlite.dialogs_edit_index.expression_value", value = stencil_i18n::Arg::display(&(i + 1)))}
					on:input={move |app: &mut Tern, ev: &mut Event| {
						let text = app.ui.input_value(ev.current).to_owned();
						update(app, id, move |d| {
							if let Some(c) = d.index.columns.get_mut(i) {
								c.name_or_expr = text;
							}
						});
					}}/>
			);
			ui.set_input_value(e.root, &column.name_or_expr);
			ui.add_class(r.root, "expr");
			Some(e.root)
		} else {
			ui!(ui, r.cell => <span class="sq-ei-name">{column.name_or_expr.clone()}</span>);
			None
		};
		if let Some(collate) = &column.collate {
			ui!(ui, r.cell => <span class="sq-ei-coll">{tr!("sqlite.dialogs_edit_index.collate_collate", collate = stencil_i18n::Arg::display(&(collate)))}</span>);
		}
		let options = vec![
			SelectOption::new(None, tr!("sqlite.dialogs_edit_index.default"))
				.detail(tr!("sqlite.dialogs_edit_index.no_keyword")),
			SelectOption::new(Some(Order::Asc), "ASC"),
			SelectOption::new(Some(Order::Desc), "DESC"),
		];
		Component::mount(
			Select::<Tern, Option<Order>>::default()
				.sm(true)
				.label(tr!(
					"sqlite.dialogs_edit_index.order_of_row_value",
					value = stencil_i18n::Arg::display(&(i + 1))
				))
				.options(options)
				.value(column.order)
				.on_change(move |app: &mut Tern, order: &Option<Order>| {
					let order = *order;
					update(app, id, move |d| {
						if let Some(c) = d.index.columns.get_mut(i) {
							c.order = order;
						}
					});
				}),
			ui,
			r.order,
		);
		d.nodes.col_rows.push(r.root);
		d.nodes.exprs.push(expr);
	}
}

/// Paints the picks, the tools, the SQL and whether the primary action can
/// run.
fn paint(ui: &mut Ui<Tern>, d: &EditIndex) {
	let picks = [(&d.nodes.avail_rows, d.picked_avail), (&d.nodes.col_rows, d.picked_col)];
	for (rows, picked) in picks {
		for (i, row) in rows.iter().enumerate() {
			let on = picked == Some(i);
			ui.toggle_class(*row, "on", on);
			if ui.attr(*row, "role").is_some() {
				ui.set_attr(*row, "aria-selected", if on { "true" } else { "false" });
			}
		}
	}
	let n = d.index.columns.len();
	let [add, remove, up, down] = d.nodes.tools;
	let can = [
		(add, d.picked_avail.is_some()),
		(remove, d.picked_col.is_some()),
		(up, d.picked_col.is_some_and(|p| p > 0)),
		(down, d.picked_col.is_some_and(|p| p + 1 < n)),
	];
	for (node, on) in can {
		ui.toggle_class(node, "dis", !on);
		ui.set_attr(node, "aria-disabled", if on { "false" } else { "true" });
	}
	let create = statement(&d.index, d.table.as_ref());
	let shown = match &d.original {
		Some(o) => format!("{}\n{create}", drop_sql(o)),
		None => create,
	};
	ui.set_text(d.nodes.sql, &shown);
	let why = problem(&d.index, d.table.as_ref());
	ui.set_text(d.nodes.why, why.as_deref().unwrap_or_default());
	d.handle.set_primary_enabled(ui, why.is_none());
	if let Some(p) = d.handle.primary {
		ui.set_attr(
			p,
			"title",
			why.unwrap_or_else(|| tr!("sqlite.dialogs_edit_index.run_it").into_owned()),
		);
	}
}

// Changes.

/// Changes the state with `f`, then repaints (no list rebuild: typing in
/// an expression keeps its field).
fn update(app: &mut Tern, id: u64, f: impl FnOnce(&mut EditIndex)) {
	super::with::<EditIndex, _>(app, id, |ui, d| {
		f(d);
		paint(ui, d);
	});
	app.render();
}

/// Changes the state with `f`, then rebuilds the lists and repaints.
fn rebuild(app: &mut Tern, id: u64, f: impl FnOnce(&mut EditIndex)) {
	super::with::<EditIndex, _>(app, id, |ui, d| {
		f(d);
		lists(ui, d);
		paint(ui, d);
	});
	app.render();
}

/// Another table: its columns, none in the index (DB4S `tableChanged`).
fn set_table(app: &mut Tern, id: u64, table: ObjectId) {
	rebuild(app, id, move |d| choose_table(d, table));
}

/// Sets the table, clearing the index's columns when it changes.
fn choose_table(d: &mut EditIndex, table: ObjectId) {
	if d.table.as_ref() == Some(&table) {
		return;
	}
	d.index.table.clone_from(&table.name);
	d.index.columns.clear();
	d.table = Some(table);
	d.picked_avail = None;
	d.picked_col = None;
}

/// Picks row `row` of `list`.
fn pick(app: &mut Tern, id: u64, list: List, row: usize) {
	update(app, id, move |d| match list {
		List::Avail => d.picked_avail = Some(row),
		List::Cols => d.picked_col = Some(row),
	});
}

/// Adds the table column at `row` (or the picked one) to the index (DB4S
/// `addToIndex`).
fn add_picked(app: &mut Tern, id: u64, row: Option<usize>) {
	rebuild(app, id, move |d| {
		let Some(row) = row.or(d.picked_avail) else {
			return;
		};
		add_column_at(d, row);
	});
}

/// Adds the `row`th available column; picks it in the index list.
fn add_column_at(d: &mut EditIndex, row: usize) {
	let table = d.table.as_ref().and_then(|t| d.schema.table(t));
	let Some(name) = available(table, &d.index).get(row).map(|f| f.name.clone()) else {
		return;
	};
	d.index.columns.push(IndexedColumn::column(name));
	d.picked_avail = Some(row);
	d.picked_col = Some(d.index.columns.len() - 1);
}

/// Removes index column `row` (or the picked one) (DB4S
/// `removeFromIndex`); a double-click on an expression edits it instead.
fn remove_picked(app: &mut Tern, id: u64, row: Option<usize>) {
	let clicked = row.is_some();
	let edit = super::get::<EditIndex>(app, id).and_then(|d| {
		let row = row.or(d.picked_col)?;
		let expr = d.index.columns.get(row)?.is_expr;
		(clicked && expr)
			.then(|| d.nodes.exprs.get(row).copied().flatten())
			.flatten()
	});
	if let Some(input) = edit {
		app.ui.focus(input);
		return;
	}
	rebuild(app, id, move |d| {
		let Some(row) = row.or(d.picked_col) else {
			return;
		};
		if row < d.index.columns.len() {
			d.index.columns.remove(row);
			d.picked_col = Some(row);
		}
	});
}

/// Adds an expression column (or goes to the empty one) and edits it.
fn add_expr(app: &mut Tern, id: u64) {
	let mut at = None;
	rebuild(app, id, |d| {
		let row = add_expression(&mut d.index);
		d.picked_col = Some(row);
		at = Some(row);
	});
	let input = at.and_then(|row| {
		super::get::<EditIndex>(app, id)?
			.nodes
			.exprs
			.get(row)
			.copied()
			.flatten()
	});
	if let Some(input) = input {
		app.ui.focus(input);
	}
}

/// Moves the picked index column up or down.
fn move_picked(app: &mut Tern, id: u64, down: bool) {
	rebuild(app, id, move |d| {
		if let Some(row) = d.picked_col
			&& let Some(to) = shift(&mut d.index.columns, row, down)
		{
			d.picked_col = Some(to);
		}
	});
}

/// A key on one of the lists.
fn list_key(app: &mut Tern, id: u64, list: List, ev: &mut Event) {
	if ev.target != ev.current || ev.mods.primary || ev.mods.secondary {
		return;
	}
	let Some(d) = super::get::<EditIndex>(app, id) else {
		return;
	};
	let (picked, len) = match list {
		List::Avail => {
			let table = d.table.as_ref().and_then(|t| d.schema.table(t));
			(d.picked_avail, available(table, &d.index).len())
		},
		List::Cols => (d.picked_col, d.index.columns.len()),
	};
	let step = |down: bool| match (picked, down) {
		(None, _) => 0,
		(Some(p), true) => (p + 1).min(len.saturating_sub(1)),
		(Some(p), false) => p.saturating_sub(1),
	};
	match (ev.key, list) {
		(Some(Key::Up | Key::Down), List::Cols) if ev.mods.alt => {
			move_picked(app, id, ev.key == Some(Key::Down));
		},
		(Some(Key::Up | Key::Down), _) if len > 0 => {
			pick(app, id, list, step(ev.key == Some(Key::Down)));
		},
		(Some(Key::Enter), List::Avail) => add_picked(app, id, None),
		(Some(Key::Enter), List::Cols) => remove_picked(app, id, picked),
		(Some(Key::Backspace | Key::Delete), List::Cols) => remove_picked(app, id, None),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

// Accept and cancel.

/// A [`Reply::Landed`]'s result, or why the reply is another.
fn landed(reply: Reply) -> Result<(), String> {
	match reply {
		Reply::Landed(landed) => landed.result.map(|_| ()),
		other => Err(tr!(
			"sqlite.dialogs_edit_index.unexpected_reply_other",
			other = format!("{:?}", other)
		)),
	}
}

/// The primary action: creates the index (DB4S `accept`).
pub(super) fn accept(app: &mut Tern, id: u64) {
	let Some(d) = super::get::<EditIndex>(app, id) else {
		return;
	};
	if let Some(p) = problem(&d.index, d.table.as_ref()) {
		super::error(app, id, Some(&p));
		return;
	}
	let create = statement(&d.index, d.table.as_ref());
	let drop = d.original.as_ref().map(drop_sql);
	let savepoint = d.savepoint.clone();
	let name = d.index.name.clone();
	let on = d.table.as_ref().map_or_default(ToString::to_string);
	let verb = if d.original.is_some() {
		"Modified"
	} else {
		"Created"
	};
	let handle = d.handle;
	super::error(app, id, None);
	handle.set_busy(&mut app.ui, true);
	let op = Op::IndexSave { drop, create, savepoint };
	super::query(app, id, op, move |app: &mut Tern, id: u64, reply| {
		match landed(reply) {
			Ok(()) => {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Success,
					&tr!(
						"sqlite.dialogs_edit_index.verb_index_name",
						verb = stencil_i18n::Arg::display(&(verb)),
						name = stencil_i18n::Arg::display(&(name))
					),
					&tr!("sqlite.dialogs_edit_index.on_on", on = stencil_i18n::Arg::display(&(on))),
				);
				super::close(app, id);
			},
			Err(e) => super::error(app, id, Some(&e)),
		}
		super::refresh(app, id);
	});
	app.render();
}

/// Esc, Cancel or ×: back to the savepoint set on opening (DB4S `reject`).
pub(super) fn cancelled(app: &mut Tern, id: u64, d: &EditIndex) {
	let savepoint = d.savepoint.clone();
	super::query(app, id, Op::RevertTo { name: savepoint }, |app: &mut Tern, id: u64, reply| {
		if let Err(e) = landed(reply) {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.dialogs_edit_index.couldn_t_take_the_changes_back"),
				&e,
			);
		}
		super::refresh(app, id);
	});
}

// World commands and state.

/// A `sqlite dialogs …` verb for the open dialog (module docs).
#[cfg(native)]
pub(super) fn command(app: &mut Tern, id: u64, words: &Words) -> Result<(), String> {
	let verb: Verb = words.read()?;
	let done = super::with::<EditIndex, _>(app, id, |ui, d| -> Result<(), String> {
		let n = d.index.columns.len();
		match verb {
			Verb::Name(name) => d.index.name = name,
			Verb::Table(name) => {
				let t = d
					.tables
					.iter()
					.find(|t| t.to_string() == name || t.name.eq_ignore_ascii_case(&name))
					.cloned()
					.ok_or_else(|| {
						tr!(
							"sqlite.dialogs_edit_index.no_table_name_is_offered",
							name = format!("{:?}", name)
						)
					})?;
				choose_table(d, t);
			},
			Verb::Unique(on) => d.index.unique = on.on(),
			Verb::Where(expr) => d.index.where_expr = condition(&expr),
			Verb::Add(name) => {
				let table = d.table.as_ref().and_then(|t| d.schema.table(t));
				let row = available(table, &d.index)
					.iter()
					.position(|f| f.name.eq_ignore_ascii_case(&name))
					.ok_or_else(|| {
						tr!(
							"sqlite.dialogs_edit_index.no_column_name_is_left_to_add",
							name = format!("{:?}", name)
						)
					})?;
				add_column_at(d, row);
			},
			Verb::AddExpr(expr) => {
				let row = add_expression(&mut d.index);
				d.index.columns[row].name_or_expr = expr;
				d.picked_col = Some(row);
			},
			Verb::Remove(row) => {
				let row = super::row(row, n)?;
				d.index.columns.remove(row);
				d.picked_col = Some(row);
			},
			Verb::Order(row, sort) => {
				let row = super::row(row, n)?;
				d.index.columns[row].order = sort.order();
			},
			Verb::Expr(row, expr) => {
				let row = super::row(row, n)?;
				let column = &mut d.index.columns[row];
				if !column.is_expr {
					return Err(tr!(
						"sqlite.dialogs_edit_index.row_value_is_a_column_not_an",
						value = stencil_i18n::Arg::display(&(row + 1))
					));
				}
				column.name_or_expr = expr;
			},
			Verb::Up(row) => {
				let row = super::row(row, n)?;
				d.picked_col = Some(shift(&mut d.index.columns, row, false).unwrap_or(row));
			},
			Verb::Down(row) => {
				let row = super::row(row, n)?;
				d.picked_col = Some(shift(&mut d.index.columns, row, true).unwrap_or(row));
			},
		}
		controls(ui, d);
		lists(ui, d);
		paint(ui, d);
		Ok(())
	});
	done.ok_or_else(|| tr!("sqlite.dialogs_edit_index.edit_index_isn_t_open").into_owned())?
}

/// The dialog's world words: the words after `sqlite dialogs` while it is
/// open. Index columns are numbered from 1.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum Verb {
	/// Names the index (the rest of the line).
	#[op("name {name...}")]
	Name(String),
	/// Picks the table, by its name as offered or its bare name.
	#[op("table {table...}")]
	Table(String),
	/// Turns Unique on or off.
	#[op("unique {on}")]
	Unique(OnOff),
	/// Sets a partial index's `WHERE` (the rest of the line; none: no
	/// condition).
	#[op("where {expr...}")]
	Where(String),
	/// Adds a table column to the index, by name.
	#[op("add {column...}")]
	Add(String),
	/// Adds an expression to the index.
	#[op("add-expr {expr...}")]
	AddExpr(String),
	/// Removes an index column.
	#[op("remove {row}")]
	Remove(NonZero<usize>),
	/// Sets an index column's order.
	#[op("order {row} {order}")]
	Order(NonZero<usize>, Sort),
	/// Rewrites an expression index column.
	#[op("expr {row} {expr...}")]
	Expr(NonZero<usize>, String),
	/// Moves an index column one up.
	#[op("up {row}")]
	Up(NonZero<usize>),
	/// Moves an index column one down.
	#[op("down {row}")]
	Down(NonZero<usize>),
}

/// What `state.sqlite_blocks.blocks[].dialogs.dialog` shows of it.
pub(super) fn state(d: &EditIndex) -> serde_json::Value {
	let table = d.table.as_ref().and_then(|t| d.schema.table(t));
	let order = |o: Option<Order>| o.map(Order::as_str);
	serde_json::json!({
		"mode": if d.original.is_some() { "edit" } else { "create" },
		"editing": d.original.as_ref().map(ToString::to_string),
		"name": d.index.name,
		"table": d.table.as_ref().map(|t| t.name.clone()),
		"schema": d.table.as_ref().map(|t| t.schema.clone()),
		"tables": d.tables.iter().map(ToString::to_string).collect::<Vec<_>>(),
		"unique": d.index.unique,
		"where": d.index.where_expr,
		"columns": d.index.columns.iter().map(|c| serde_json::json!({
			"name": c.name_or_expr,
			"expr": c.is_expr,
			"order": order(c.order),
			"collate": c.collate,
		})).collect::<Vec<_>>(),
		"available": available(table, &d.index).iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
		"picked": d.picked_col.map(|p| p + 1),
		"sql": statement(&d.index, d.table.as_ref()),
		"drop": d.original.as_ref().map(drop_sql),
		"valid": problem(&d.index, d.table.as_ref()).is_none(),
		"problem": problem(&d.index, d.table.as_ref()),
	})
}

#[cfg(test)]
mod tests {
	use stencil_db::sqlite::{
		ident::ObjectId,
		schema::{Field, Index, IndexedColumn, Order, Table},
	};

	use super::{add_expression, available, condition, drop_sql, problem, shift, statement};

	/// `tracks (id, name, price)`.
	fn tracks() -> Table {
		let mut t = Table::new("tracks");
		t.fields =
			vec![Field::new("id", "INTEGER"), Field::new("name", "TEXT"), Field::new("price", "REAL")];
		t
	}

	#[test]
	fn index_sql_has_order_unique_and_partial_condition() {
		let mut index = Index::new("tracks_name", "tracks");
		index
			.columns
			.push(IndexedColumn { order: Some(Order::Desc), ..IndexedColumn::column("name") });
		index.where_expr = condition("price > 1");
		let main = ObjectId::main("tracks");
		assert_eq!(
			statement(&index, Some(&main)),
			"CREATE INDEX \"tracks_name\" ON \"tracks\" (\n\t\"name\" DESC\n) WHERE price > 1;"
		);
		index.unique = true;
		index.where_expr = condition("   ");
		index
			.columns
			.push(IndexedColumn { is_expr: true, ..IndexedColumn::column("lower(name)") });
		let aux = ObjectId::new("aux", "tracks");
		assert_eq!(
			statement(&index, Some(&aux)),
			"CREATE UNIQUE INDEX \"aux\".\"tracks_name\" ON \"tracks\" (\n\t\"name\" \
			 DESC,\n\tlower(name)\n);"
		);
		assert_eq!(drop_sql(&ObjectId::main("old")), "DROP INDEX IF EXISTS \"main\".\"old\";");
	}

	#[test]
	fn index_needs_name_table_and_filled_columns() {
		let t = ObjectId::main("tracks");
		let mut index = Index::new("", "tracks");
		assert_eq!(problem(&index, Some(&t)).as_deref(), Some("Name the index"));
		index.name = String::from("i");
		assert_eq!(problem(&index, None).as_deref(), Some("Choose a table"));
		assert_eq!(problem(&index, Some(&t)).as_deref(), Some("Add a column or an expression"));
		let row = add_expression(&mut index);
		assert_eq!(problem(&index, Some(&t)).as_deref(), Some("The expression in row 1 is empty"));
		// A second empty expression column reuses the first (DB4S).
		assert_eq!(add_expression(&mut index), row);
		index.columns[row].name_or_expr = String::from("length(name)");
		assert_eq!(problem(&index, Some(&t)), None);
	}

	#[test]
	fn table_columns_leave_out_indexed_ones_and_columns_move() {
		let table = tracks();
		let mut index = Index::new("i", "tracks");
		index.columns.push(IndexedColumn::column("NAME"));
		index
			.columns
			.push(IndexedColumn { is_expr: true, ..IndexedColumn::column("price") });
		let names: Vec<&str> = available(Some(&table), &index)
			.iter()
			.map(|f| f.name.as_str())
			.collect();
		assert_eq!(names, ["id", "price"]);
		assert_eq!(shift(&mut index.columns, 0, false), None);
		assert_eq!(shift(&mut index.columns, 1, true), None);
		assert_eq!(shift(&mut index.columns, 0, true), Some(1));
		assert_eq!(index.columns[0].name_or_expr, "price");
		assert!(available(None, &index).is_empty());
	}
}
