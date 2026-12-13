//! A CSV file on the phone: the file page shows it as a table
//! (`stencil_editor::table`, the file view's Table mode under a finger)
//! instead of the desktop's SQLite block, and a tapped row opens here as a
//! record sheet at the Medium detent: one labelled field per column, the
//! row's first text value as its title, `row 2 of 3` under it, ↑ ↓ in the
//! header's lead stepping through the table's rows as shown (a cross-fade,
//! a selection tap). A field writes its value back as it loses the
//! keyboard, and every field as the sheet steps or closes: one undoable
//! edit of the file's text each, quoted as needed
//! (`stencil_editor::table::set_field`).

use std::{cell::RefCell, rc::Rc};

use stencil_code::Mode;
use stencil_kit::motion::{Frame, OUT, frames, timing};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, Ui, anim::Fill, css::Property as P, ui};

use crate::{
	session::Pane,
	view::{
		Tern,
		phone_sheet::{self, Detent, Spec},
		touch::{self, Haptic},
	},
};

/// The cross-fade as ↑ ↓ step rows (ms).
const STEP_MS: f64 = 200.0;

/// Whether this file offers a text table, using the bound document (never
/// a client-side read of a path on another host).
pub(super) fn offers_table(doc: &super::Doc) -> bool {
	let Some(format) = stencil_filetype::FileType::from_path(&doc.file.path)
		.filter(|ty| ty.is_text())
		.and_then(stencil_db::format::for_type)
	else {
		return false;
	};
	if !format.requires_content_check() {
		return true;
	}
	doc.text.as_ref().is_some_and(|text| {
		let text = text.borrow();
		let end = text
			.text
			.floor_char(text.text.len().min(stencil_filetype::HEAD_BYTES));
		format.matches_content(text.text.text(0..end).as_bytes())
	})
}

/// Shows file block `id` (a CSV or TSV file) as its table: the phone's
/// Table mode, which its kind does not list (the desktop puts a SQLite
/// block in its place instead).
pub(super) fn table_mode(app: &mut Tern, id: u64) {
	if app.files.doc_of_block(id).is_some_and(offers_table) {
		show_table_mode(app, id);
		app.render();
	}
}

pub(super) fn show_table_mode(app: &mut Tern, id: u64) {
	if let Some(block) = app.session.pane_mut(id).and_then(Pane::file_mut)
		&& block.mode != Mode::Table
	{
		tracing::debug!(id, "file shown as its phone table");
		block.mode = Mode::Table;
	}
}

/// Off the phone no file block shows the phone's table: back to its text
/// (the desktop's Table is the SQLite block, which the mode control
/// offers).
pub(super) fn leave_tables(app: &mut Tern) {
	let ids: Vec<u64> = app.files.blocks.iter().map(|b| b.id).collect();
	for id in ids {
		if let Some(block) = app.session.pane_mut(id).and_then(Pane::file_mut)
			&& block.mode == Mode::Table
		{
			block.mode = Mode::Text;
		}
	}
}

/// The open record sheet.
struct Rec {
	/// The file block.
	id:     u64,
	/// The record edited (0 names the columns).
	record: usize,
	/// One field per column.
	fields: Vec<NodeId>,
	/// The page holding them.
	page:   NodeId,
	/// ↑ and ↓.
	steps:  [NodeId; 2],
}

/// What the sheet shows of record `record` of block `id`'s table: the
/// columns' names, its values, where it shows among the rows and of how
/// many.
struct Shown {
	/// The columns' names.
	names:  Vec<String>,
	/// Its values, one per column.
	values: Vec<String>,
	/// Its place among the rows shown (0-based), if it shows.
	at:     Option<usize>,
	/// How many rows show.
	of:     usize,
}

/// Reads record `record` of block `id`'s table.
fn shown(app: &Tern, id: u64, record: usize) -> Option<Shown> {
	let t = app.stage.file(id)?.table()?;
	let r = t.record(record)?;
	let names = t.columns();
	let values = (0..names.len()).map(|c| r.value(c).to_owned()).collect();
	Some(Shown {
		names,
		values,
		at: t.shown().iter().position(|&s| s == record),
		of: t.shown().len(),
	})
}

/// The sheet's title for `values`: the first that is text, not a number;
/// else the first value; else `New row`.
fn title(values: &[String]) -> String {
	let filled = || values.iter().map(|v| v.trim()).filter(|v| !v.is_empty());
	filled()
		.find(|v| v.parse::<f64>().is_err())
		.or_else(|| filled().next())
		.map_or_else(
			|| stencil_i18n::tr!("files_carly.file_record.new_row").into_owned(),
			|v| v.lines().next().unwrap_or(v).to_owned(),
		)
}

/// The line under the title.
fn sub(at: Option<usize>, of: usize) -> String {
	at.map_or_else(
		|| stencil_i18n::tr!("files_carly.file_record.of_rows", of = of),
		|at| stencil_i18n::tr!("files_carly.file_record.row_row_of_total", row = at + 1, total = of),
	)
}

/// Opens record `record` of file block `id`'s table as the record sheet
/// (`EditorHost::record`: a tapped row, or the `+`'s new one).
pub(super) fn open(app: &mut Tern, id: u64, record: usize) {
	let Some(s) = shown(app, id, record) else {
		return;
	};
	let read_only = app
		.files
		.doc_of_block(id)
		.and_then(|d| d.text.as_ref())
		.is_none_or(|t| t.borrow().read_only());
	touch::haptic(app, Haptic::Light);
	let st = Rc::new(RefCell::new(None::<Rec>));
	let last = Rc::clone(&st);
	let spec = Spec::new(title(&s.values))
		.sub(sub(s.at, s.of))
		.at(Detent::Medium)
		.class("fo-rec")
		.on_close(move |app: &mut Tern| {
			commit(app, &last, None);
			closed(app, id);
		});
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let (up, down) = {
			let a = Rc::clone(&st);
			let b = Rc::clone(&st);
			let r = ui!(ui, parts.lead =>
				<span class="fo-rec-steps">
					<button ref=up class="fo-rec-step tp-press tp-btn" type="button" aria-label={stencil_i18n::tr!("files_carly.file_record.previous_row")}
						on:click={move |app: &mut Tern, _| step(app, &a, false)}><i:chev-up/></button>
					<button ref=down class="fo-rec-step tp-press tp-btn" type="button" aria-label={stencil_i18n::tr!("files_carly.file_record.next_row")}
						on:click={move |app: &mut Tern, _| step(app, &b, true)}><i:chev/></button>
				</span>
			);
			(r.up, r.down)
		};
		let mut fields = Vec::with_capacity(s.names.len());
		for (c, (name, value)) in s.names.iter().zip(&s.values).enumerate() {
			let blur = Rc::clone(&st);
			let r = ui!(ui, parts.page =>
				<label class="fo-field">
					<span class="fo-field-l">{name.as_str()}</span>
					<textarea ref=input class="fo-field-in" rows="1" spellcheck="false"
						aria-label={name.clone()}
						on:blur={move |app: &mut Tern, _| commit(app, &blur, Some(c))}/>
				</label>
			);
			ui.set_input_value(r.input, value);
			if read_only {
				ui.set_attr(r.input, "readonly", true);
			}
			fields.push(r.input);
		}
		let steps = [up, down];
		paint_steps(ui, steps, s.at, s.of);
		*st.borrow_mut() = Some(Rec { id, record, fields, page: parts.page, steps });
	});
}

/// ↑ and ↓ go dim at the ends of the rows.
fn paint_steps(ui: &mut Ui<Tern>, steps: [NodeId; 2], at: Option<usize>, of: usize) {
	let first = at.is_none_or(|a| a == 0);
	let last = at.is_none_or(|a| a + 1 >= of);
	ui.set_attr(steps[0], "disabled", first);
	ui.set_attr(steps[1], "disabled", last);
}

/// Writes field `col` back (every field for `None`) into the file.
fn commit(app: &mut Tern, st: &Rc<RefCell<Option<Rec>>>, col: Option<usize>) {
	let Some((id, record, fields)) = st
		.borrow()
		.as_ref()
		.map(|r| (r.id, r.record, r.fields.clone()))
	else {
		return;
	};
	for (c, node) in fields.into_iter().enumerate() {
		if col.is_some_and(|col| col != c) {
			continue;
		}
		let value = app.ui.input_value(node).to_owned();
		stencil_editor::table::set_field(app, id, record, c, &value);
	}
	// The table reads the edited text.
	app.render();
}

/// ↑ (`down` false) or ↓: the fields write back, then show the row above
/// or below as the table shows them.
fn step(app: &mut Tern, st: &Rc<RefCell<Option<Rec>>>, down: bool) {
	commit(app, st, None);
	let Some((id, record)) = st.borrow().as_ref().map(|r| (r.id, r.record)) else {
		return;
	};
	let Some(next) = app.stage.file(id).and_then(|v| v.table()).and_then(|t| {
		let shown = t.shown();
		let at = shown.iter().position(|&r| r == record)?;
		let to = if down { at + 1 } else { at.checked_sub(1)? };
		shown.get(to).copied()
	}) else {
		return;
	};
	let Some(s) = shown(app, id, next) else {
		return;
	};
	tracing::debug!(id, from = record, to = next, "record stepped");
	let Some((fields, page, steps)) = st.borrow_mut().as_mut().map(|r| {
		r.record = next;
		(r.fields.clone(), r.page, r.steps)
	}) else {
		return;
	};
	{
		let Tern { ui, stage, .. } = app;
		for (node, value) in fields.iter().zip(&s.values) {
			ui.set_input_value(*node, value);
		}
		paint_steps(ui, steps, s.at, s.of);
		let sheet = ui.ancestors(page).find(|&a| ui.has_class(a, "ps-sheet"));
		if let Some(sheet) = sheet {
			if let Some(t) = find_class(ui, sheet, "ps-title") {
				ui.set_text(t, &title(&s.values));
			}
			if let Some(t) = find_class(ui, sheet, "ps-sub") {
				ui.set_text(t, &sub(s.at, s.of));
			}
		}
		let keys = frames([Frame::new().set(P::Opacity, "0"), Frame::new().set(P::Opacity, "1")]);
		ui.animate(page, keys, timing(STEP_MS, OUT, Fill::None));
		if let Some(t) = stage.file_mut(id).and_then(|v| v.table_mut()) {
			t.set_open(ui, Some(next));
		}
	}
	touch::haptic(app, Haptic::Selection);
}

/// The sheet closed (its fields wrote back): the row's mark goes.
fn closed(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	if let Some(t) = stage.file_mut(id).and_then(|v| v.table_mut()) {
		t.set_open(ui, None);
	}
}

/// The first node under `root` (itself included) with class `class`.
fn find_class(ui: &Ui<Tern>, root: NodeId, class: &str) -> Option<NodeId> {
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if ui.has_class(n, class) {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn titles_take_the_first_text_value() {
		let v = |s: &[&str]| s.iter().map(|&x| x.to_owned()).collect::<Vec<_>>();
		assert_eq!(title(&v(&["1", "Ada Lovelace", "London"])), "Ada Lovelace");
		assert_eq!(title(&v(&["1", "2"])), "1");
		assert_eq!(title(&v(&["", ""])), "New row");
		assert_eq!(title(&v(&["Analyst, poet\nand engineer"])), "Analyst, poet");
		assert_eq!(sub(Some(0), 3), "row 1 of 3");
	}
}
