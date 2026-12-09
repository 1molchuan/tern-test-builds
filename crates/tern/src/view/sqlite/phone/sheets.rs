//! The SQLite phone sheets ([`crate::view::phone_sheet`]):
//!
//! - **Cell editor** (Large): the Edit Cell pane moved into the sheet under a
//!   type segment (Text · Number · JSON · Binary · Image, preselected by the
//!   value), NULL · Wrap · File… · **Apply** on the bar over the keyboard.
//!   Closing with an unapplied edit asks once, naming the column.
//! - **Filter**: column chips, the operator segment (the filter grammar as
//!   buttons), a typed value, a quiet "Also color matching rows" switch and the
//!   primary pill naming the count it will show ("Show 20 rows").
//! - **Columns**: a switch per column, and the pinned column's.
//! - **Go to row**: a row number (the index chip's tap).

use std::{cell::Cell, rc::Rc};

use stencil_db::sqlite::{
	Class, Value,
	ops::{Op, Reply},
};
use stencil_i18n::tr;
use stencil_kit::Segmented;
use stencil_tern_icons::Icon;
use stencil_ui::{Component as _, EventKind, NodeId, ui};

use super::super::{
	browse::{self, columns, condformats, filters},
	cell::{self, CellRef, Mode, Toggle},
};
use crate::{
	session::{Pane, sqlite::Sheet},
	view::{
		Tern,
		phone_sheet::{self, Detent, Dismiss, Row, Spec},
		touch::{self, Haptic},
	},
};

/// The phone sheets a block has open.
#[derive(Default)]
pub struct Sheets {
	/// The cell editor's cell and its line, while it shows.
	pub cell: Option<(CellRef, String)>,
	/// The filter sheet's state.
	filter:   Option<Filter>,
}

/// The filter sheet's choices and parts.
struct Filter {
	/// The grid column.
	col:   usize,
	/// The operator.
	op:    FilterOp,
	/// Also color matching rows.
	color: bool,
	/// The column chips' host.
	chips: NodeId,
	/// The value field.
	input: NodeId,
	/// The value's type.
	ty:    NodeId,
	/// The primary pill.
	go:    NodeId,
	/// Bumped by every change: a stale count is dropped.
	seq:   u32,
}

// --------------------------------------------------------------- cell editor

/// The type segment's choices, as Edit Cell modes.
const TYPES: [(&str, &str); 5] = [
	("text", "Text"),
	("number", "Number"),
	("json", "JSON"),
	("binary", "Binary"),
	("image", "Image"),
];

/// The segment's choice for `mode` and the edited `value`.
const fn type_of(mode: Mode, value: &Value) -> &'static str {
	match mode {
		Mode::Json => "json",
		Mode::Binary => "binary",
		Mode::Image | Mode::Svg => "image",
		_ if matches!(value, Value::Integer(_) | Value::Real(_)) => "number",
		_ => "text",
	}
}

/// Opens the cell editor sheet on `cell`, titled by its column over `sub`.
pub fn open_cell(app: &mut Tern, id: u64, cell: CellRef, sub: String) {
	let name = cell.name.clone();
	let value = cell.value.clone();
	cell::follow(app, id, Some(cell.clone()));
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	view.phone.sheets.cell = Some((cell, sub.clone()));
	let root = view.cell.root;
	let wrap = app.session.settings.sqlite.editor_word_wrap;
	let spec = Spec::new(name)
		.sub(sub)
		.dismiss(Dismiss::Done)
		.large_only()
		.class("sqp-cellsheet")
		.on_close(move |app| cell_closed(app, id));
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		// Edit Cell's pane loads now that it shows.
		ui.add_class(root, "on");
		let mode = app.stage.sqlite(id).map_or(Mode::Text, |v| v.cell.mode());
		let seg = Segmented::default()
			.options(
				TYPES
					.iter()
					.map(|(v, l)| ((*v).to_owned(), (*l).to_owned()))
					.collect(),
			)
			.value(type_of(mode, &value))
			.on_change(move |app: &mut Tern, v| set_type(app, id, v))
			.mount(&mut app.ui, parts.page);
		let ui = &mut app.ui;
		ui.add_class(seg.root, "mode-seg");
		ui.add_class(seg.root, "sqp-types");
		ui.set_attr(seg.root, "aria-label", tr!("sqlite.phone_sheets.type"));
		ui.append(parts.page, root);
		let bar = ui!(ui, parts.foot =>
			<div class="sqp-acc" data-keyrow="" role="toolbar" aria-label={tr!("sqlite.phone_sheets.cell")}>
				<button class="sqp-acc-b tp-press tp-btn" type="button"
					on:click={move |app: &mut Tern, _| cell::set_null(app, id)}><i:slash-circle/><span>"NULL"</span></button>
				<button ref=wrap class="sqp-acc-b tp-press tp-btn" type="button" aria-pressed="false"
					on:click={move |app: &mut Tern, ev| {
						cell::toggle(app, id, Toggle::Wrap);
						let on = app.session.settings.sqlite.editor_word_wrap;
						app.ui.toggle_class(ev.current, "on", on);
					}}><i:corner-down-right/><span>{tr!("sqlite.phone_sheets.wrap")}</span></button>
				<button class="sqp-acc-b tp-press tp-btn" type="button"
					on:click={move |app: &mut Tern, _| cell::ask_import(app, id, false)}><i:download/><span>{tr!("sqlite.phone_sheets.file")}</span></button>
				<span class="sqp-sp"/>
				<button class="sqp-acc-go tp-press tp-btn" type="button"
					on:click={move |app: &mut Tern, _| apply_cell(app, id)}>{tr!("sqlite.phone_sheets.apply")}</button>
			</div>
		);
		ui.toggle_class(bar.wrap, "on", wrap);
	});
	app.render();
	cell::focus_editor(app, id);
}

/// A type segment: the editor's mode (Number edits as text, which the
/// column's affinity stores as a number).
fn set_type(app: &mut Tern, id: u64, code: &str) {
	let mode = match code {
		"json" => Mode::Json,
		"binary" => Mode::Binary,
		"image" => Mode::Image,
		_ => Mode::Text,
	};
	touch::haptic(app, Haptic::Selection);
	cell::set_mode(app, id, mode);
}

/// Apply on the bar: the value goes to the cell (pending until Write) and
/// the sheet drops.
fn apply_cell(app: &mut Tern, id: u64) {
	cell::apply(app, id);
	if app.stage.sqlite(id).is_some_and(|v| !v.cell.pending()) {
		touch::haptic(app, Haptic::Light);
		phone_sheet::close(app);
	}
}

/// The cell editor sheet closed: Edit Cell's pane goes home; an
/// unapplied edit asks once whether to discard it.
fn cell_closed(app: &mut Tern, id: u64) {
	let desk = app
		.session
		.pane(id)
		.and_then(Pane::sqlite)
		.is_some_and(|b| b.sheet == Some(Sheet::Cell));
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let open = view.phone.sheets.cell.take();
	let (root, home) = (view.cell.root, view.sheet_body);
	let pending = view.cell.pending();
	app.ui.append(home, root);
	if !desk {
		app.ui.remove_class(root, "on");
	}
	let Some((cell, sub)) = open.filter(|_| pending) else {
		app.render();
		return;
	};
	let question = tr!(
		"sqlite.phone_sheets.discard_your_edit_to_value",
		value = stencil_i18n::Arg::display(&(cell.name))
	);
	let message = stencil_system::MessageBox {
		kind:     stencil_system::MessageKind::Question,
		title:    Some(question.clone()),
		message:  question,
		detail:   Some(tr!("sqlite.phone_sheets.the_new_value_wasn_t_applied_to").into_owned()),
		buttons:  vec![
			tr!("sqlite.phone_sheets.discard").into_owned(),
			tr!("sqlite.phone_sheets.keep_editing").into_owned(),
		],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	super::super::message_box_then(app, message, move |app, result| {
		if matches!(result, stencil_system::DialogResult::Message { button: 0, .. }) {
			cell::discard(app, id);
		} else {
			open_cell(app, id, cell, sub);
		}
	});
}

// --------------------------------------------------------------------- filter

/// An operator of the filter grammar, as the segment offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOp {
	/// `=x`.
	Eq,
	/// `<>x`.
	Ne,
	/// `<x`.
	Lt,
	/// `<=x`.
	Le,
	/// `>x`.
	Gt,
	/// `>=x`.
	Ge,
	/// `x`: containing (`x~y` a range).
	Like,
	/// `/x/`.
	Re,
}

impl FilterOp {
	/// Every operator, in the segment's order.
	const ALL: [Self; 8] =
		[Self::Eq, Self::Ne, Self::Lt, Self::Le, Self::Gt, Self::Ge, Self::Like, Self::Re];

	/// Its segment and chip symbol.
	pub const fn symbol(self) -> &'static str {
		match self {
			Self::Eq => "=",
			Self::Ne => "≠",
			Self::Lt => "<",
			Self::Le => "≤",
			Self::Gt => ">",
			Self::Ge => "≥",
			Self::Like => "~",
			Self::Re => "/re/",
		}
	}

	/// Its segment value.
	const fn code(self) -> &'static str {
		match self {
			Self::Eq => "eq",
			Self::Ne => "ne",
			Self::Lt => "lt",
			Self::Le => "le",
			Self::Gt => "gt",
			Self::Ge => "ge",
			Self::Like => "like",
			Self::Re => "re",
		}
	}

	/// The filter text for `value`.
	fn text(self, value: &str) -> String {
		if value.is_empty() {
			return String::new();
		}
		match self {
			Self::Eq => format!("={value}"),
			Self::Ne => format!("<>{value}"),
			Self::Lt => format!("<{value}"),
			Self::Le => format!("<={value}"),
			Self::Gt => format!(">{value}"),
			Self::Ge => format!(">={value}"),
			Self::Like => value.to_owned(),
			Self::Re => format!("/{value}/"),
		}
	}
}

/// A filter text's operator and value (`<=4` → `≤`, `4`).
pub fn split_filter(text: &str) -> (FilterOp, &str) {
	for (prefix, op) in [
		("<>", FilterOp::Ne),
		("<=", FilterOp::Le),
		(">=", FilterOp::Ge),
		("<", FilterOp::Lt),
		(">", FilterOp::Gt),
		("=", FilterOp::Eq),
	] {
		if let Some(rest) = text.strip_prefix(prefix) {
			return (op, rest);
		}
	}
	if text.len() >= 2 && text.starts_with('/') && text.ends_with('/') {
		return (FilterOp::Re, &text[1..text.len() - 1]);
	}
	(FilterOp::Like, text)
}

/// Opens the filter sheet on grid column `col` (the pinned one when
/// `None`), starting from `text` (else the column's filter).
pub fn open_filter(app: &mut Tern, id: u64, col: Option<usize>, text: Option<String>) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let col = col
		.or_else(|| super::pinned(&tab.meta))
		.unwrap_or(1)
		.clamp(1, tab.meta.columns.len().max(1));
	let rows = view
		.structure
		.row_count(&tab.table.name)
		.map_or_default(|n| format!(" · {} rows", browse::thousands(n as usize)));
	let sub = format!("{}{rows}", tab.table.name);
	let text = text
		.or_else(|| super::row::filter_text(app, id, col))
		.unwrap_or_default();
	let title = if text.is_empty() {
		tr!("sqlite.phone_sheets.new_filter")
	} else {
		tr!("sqlite.phone_sheets.filter")
	};
	let (op, value) = split_filter(&text);
	let (op, value) = (op, value.to_owned());
	let spec = Spec::new(title)
		.sub(sub)
		.dismiss(Dismiss::Done)
		.at(Detent::Medium)
		.class("sqp-filtersheet");
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		phone_sheet::section(ui, parts.page, "Column");
		let chips =
			ui!(ui, parts.page => <div class="sqp-cchips" role="radiogroup" aria-label={tr!("sqlite.phone_sheets.column")}/>)
				.root;
		phone_sheet::section(ui, parts.page, "Condition");
		let seg = Segmented::default()
			.options(
				FilterOp::ALL
					.iter()
					.map(|o| (o.code().to_owned(), o.symbol().to_owned()))
					.collect(),
			)
			.value(op.code())
			.on_change(move |app: &mut Tern, v| {
				if let Some(op) = FilterOp::ALL.iter().find(|o| o.code() == v)
					&& let Some(f) = app
						.stage
						.sqlite_mut(id)
						.and_then(|v| v.phone.sheets.filter.as_mut())
				{
					f.op = *op;
				}
				touch::haptic(app, Haptic::Selection);
				recount(app, id);
			})
			.mount(&mut app.ui, parts.page);
		let ui = &mut app.ui;
		ui.add_class(seg.root, "mode-seg");
		ui.add_class(seg.root, "sqp-ops");
		ui.set_attr(seg.root, "aria-label", tr!("sqlite.phone_sheets.condition"));
		let v = ui!(ui, parts.page =>
			<div class="sqp-vhead"><h3 class="ps-section">{tr!("sqlite.phone_sheets.value")}</h3><span ref=ty class="sqp-vty"/></div>
		);
		let input = ui!(ui, parts.page =>
			<input class="sqp-vin" type="text" spellcheck="false" autocapitalize="off" aria-label={tr!("sqlite.phone_sheets.value")}
				on:input={move |app: &mut Tern, _| recount(app, id)}/>
		)
		.root;
		ui.set_input_value(input, &value);
		let group = phone_sheet::group(ui, parts.page, "Options");
		Row::new(tr!("sqlite.phone_sheets.also_color_matching_rows"))
			.switch(false, move |app, on| {
				if let Some(f) = app
					.stage
					.sqlite_mut(id)
					.and_then(|v| v.phone.sheets.filter.as_mut())
				{
					f.color = on;
				}
			})
			.mount(ui, group);
		let go =
			phone_sheet::primary(ui, parts.foot, &tr!("sqlite.phone_sheets.show_rows"), move |app| {
				apply_filter(app, id);
			});
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.phone.sheets.filter =
				Some(Filter { col, op, color: false, chips, input, ty: v.ty, go, seq: 0 });
		}
		phone_sheet::on_leave(app, move |app| {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.phone.sheets.filter = None;
			}
		});
	});
	column_chips(app, id);
	recount(app, id);
}

/// Lists the column chips, the chosen one tinted, and the value's type.
fn column_chips(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite(id) else {
		return;
	};
	let (Some(f), Some(tab)) = (view.phone.sheets.filter.as_ref(), view.browse.tab()) else {
		return;
	};
	ui.clear_children(f.chips);
	for (i, meta) in tab.meta.columns.iter().enumerate() {
		let col = i + 1;
		let on = col == f.col;
		let b = ui!(ui, f.chips =>
			<button class="sqp-cchip tp-press tp-btn" type="button" role="radio">{meta.name.clone()}</button>
		)
		.root;
		ui.toggle_class(b, "on", on);
		ui.set_attr(b, "aria-checked", if on { "true" } else { "false" });
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(f) = app
				.stage
				.sqlite_mut(id)
				.and_then(|v| v.phone.sheets.filter.as_mut())
			{
				f.col = col;
			}
			touch::haptic(app, Haptic::Selection);
			column_chips(app, id);
			recount(app, id);
		});
	}
	let ty = view
		.schema
		.table(&tab.table)
		.and_then(|t| t.fields.get(f.col - 1))
		.map_or_default(|fd| fd.ty.to_uppercase());
	ui.set_text(f.ty, &ty);
	let numeric = tab
		.meta
		.columns
		.get(f.col - 1)
		.is_some_and(|c| matches!(c.affinity, Some(Class::Integer | Class::Real)));
	ui.set_attr(f.input, "inputmode", if numeric { "decimal" } else { "text" });
}

/// The filter the sheet spells now: its column and text.
fn spelled(app: &Tern, id: u64) -> Option<(usize, String)> {
	let f = app.stage.sqlite(id)?.phone.sheets.filter.as_ref()?;
	let value = app.ui.input_value(f.input).trim().to_owned();
	Some((f.col, f.op.text(&value)))
}

/// Counts the rows the filter would show; the primary pill names them.
fn recount(app: &mut Tern, id: u64) {
	let Some((col, text)) = spelled(app, id) else {
		return;
	};
	let escape = browse::escape(&app.session.settings.sqlite);
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let Some(name) = tab.query.columns.get(col - 1).cloned() else {
		return;
	};
	let mut query = tab.query.clone();
	query.set_filter(&name, &text, escape);
	let sql = query.count_sql();
	let Some(f) = view.phone.sheets.filter.as_mut() else {
		return;
	};
	f.seq = f.seq.wrapping_add(1);
	let (seq, go) = (f.seq, f.go);
	app.ui.set_text(go, &tr!("sqlite.phone_sheets.show_rows"));
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	columns::submit(view, Op::Value { sql }, move |app: &mut Tern, reply: Reply| {
		let current = app
			.stage
			.sqlite(id)
			.and_then(|v| v.phone.sheets.filter.as_ref())
			.is_some_and(|f| f.seq == seq);
		if !current {
			return;
		}
		let label = match reply {
			Reply::Value(Ok(Value::Integer(1))) => tr!("sqlite.phone_sheets.show_1_row").into_owned(),
			Reply::Value(Ok(Value::Integer(n))) => {
				tr!(
					"sqlite.phone_sheets.show_value_rows",
					value =
						stencil_i18n::Arg::display(&(browse::thousands(usize::try_from(n).unwrap_or(0))))
				)
			},
			_ => tr!("sqlite.phone_sheets.show_rows").into_owned(),
		};
		app.ui.set_text(go, &label);
		app.render();
	});
	app.render();
}

/// The primary pill: the filter lands as a chip (and, asked, as a
/// conditional format), the sheet drops.
fn apply_filter(app: &mut Tern, id: u64) {
	let Some((col, text)) = spelled(app, id) else {
		return;
	};
	let color = app
		.stage
		.sqlite(id)
		.and_then(|v| v.phone.sheets.filter.as_ref())
		.is_some_and(|f| f.color);
	phone_sheet::close(app);
	// Back on the grid, where the chip shows.
	while app
		.stage
		.sqlite(id)
		.is_some_and(|v| !v.phone.rows.is_empty())
	{
		super::phone_pop(app, id, 1);
	}
	filters::set_filter(app, id, col, &text);
	if color && !text.is_empty() {
		condformats::add_from_filter(app, id, col, &text);
	}
	touch::haptic(app, Haptic::Light);
	app.render();
}

// -------------------------------------------------------------------- columns

/// The Columns sheet: which columns the grid shows.
pub fn open_columns(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = view.browse.tab() else {
		return;
	};
	let table = tab.table.clone();
	let pin = super::pinned(&tab.meta);
	let pinned = pin.is_some() && !view.phone.lead_shown.contains(&table);
	let cols: Vec<(usize, String, bool)> = tab
		.meta
		.columns
		.iter()
		.enumerate()
		.map(|(i, c)| {
			let hidden = tab.settings.hidden_columns.get(&(i as i32 + 1)) == Some(&true);
			(i + 1, c.name.clone(), !hidden)
		})
		.collect();
	let spec = Spec::new(tr!("sqlite.phone_sheets.columns"))
		.sub(table.name.clone())
		.dismiss(Dismiss::Done)
		.at(Detent::Medium);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		if let Some(p) = pin {
			let name = cols.get(p - 1).map_or_default(|c| c.1.clone());
			let group = phone_sheet::group(ui, parts.page, "Pinned");
			let t = table.clone();
			Row::new(tr!(
				"sqlite.phone_sheets.pin_name_first",
				name = stencil_i18n::Arg::display(&(name))
			))
			.switch(pinned, move |app, on| set_pinned(app, id, &t, on))
			.mount(ui, group);
		}
		phone_sheet::section(ui, parts.page, "Shown");
		let group = phone_sheet::group(ui, parts.page, "Shown");
		for (col, name, shown) in cols {
			let lead = pinned && pin.is_some_and(|p| col < p);
			let t = table.clone();
			Row::new(name)
				.switch(shown && !lead, move |app, on| show_column(app, id, &t, col, on, lead))
				.mount(ui, group);
		}
	});
}

/// The pinned-column switch: the columns before it show again, or hide.
fn set_pinned(app: &mut Tern, id: u64, table: &stencil_db::sqlite::ObjectId, on: bool) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.phone.lead_shown.retain(|t| t != table);
		if !on {
			view.phone.lead_shown.push(table.clone());
		}
	}
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// A column's switch: it shows or hides (a column before the pinned one
/// shows by unpinning).
fn show_column(
	app: &mut Tern,
	id: u64,
	table: &stencil_db::sqlite::ObjectId,
	col: usize,
	on: bool,
	lead: bool,
) {
	if lead && on {
		set_pinned(app, id, table, false);
	}
	let Ok(c) = i32::try_from(col) else {
		return;
	};
	app.session.update_sqlite_project(id, |p| {
		p.settings_mut(table).hidden_columns.insert(c, !on);
	});
	touch::haptic(app, Haptic::Selection);
	app.render();
}

// ------------------------------------------------------------------ go to row

/// Go to row (the index chip's tap): a row number, then the grid there.
pub fn open_goto(app: &mut Tern, id: u64) {
	let rows = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.tab())
		.map_or(0, |t| t.model.rows());
	let field: Rc<Cell<NodeId>> = Rc::default();
	let at = Rc::clone(&field);
	let spec = Spec::new(tr!("sqlite.phone_sheets.go_to_row"))
		.sub(format!("1 – {}", browse::thousands(rows)))
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let input = ui!(ui, parts.page =>
			<input class="sqp-vin" type="text" inputmode="numeric" aria-label={tr!("sqlite.phone_sheets.row_number")}/>
		)
		.root;
		at.set(input);
		phone_sheet::primary(ui, parts.foot, "Go", move |app| {
			let text = app.ui.input_value(field.get()).trim().replace(',', "");
			let Ok(n) = text.parse::<usize>() else {
				return;
			};
			phone_sheet::close(app);
			goto(app, id, n.saturating_sub(1));
		});
		ui.focus(input);
	});
}

/// Scrolls the grid to row `row` and selects it.
fn goto(app: &mut Tern, id: u64, row: usize) {
	browse::with_current(app, id, &mut |ctx| {
		let rows = ctx.model.rows();
		if rows == 0 {
			return;
		}
		let p =
			stencil_kit::grid::Pos::new(row.min(rows - 1), ctx.grid.current().map_or(1, |p| p.col));
		ctx.grid.select(ctx.ui, p, stencil_kit::SelectMode::Replace);
		ctx.grid.scroll_to(ctx.ui, ctx.model, p, true);
	});
	touch::haptic(app, Haptic::Selection);
	app.render();
}
