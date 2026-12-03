//! Modify table / Create table on the phone (`styles/sqlite-phone-query.css`):
//! the dialog's card fills the block as a page and its desktop body hides;
//! this module draws the pages from the same model.
//!
//! ```text
//! table page    Columns · Keys · Options; column rows with flag chips
//!   column page name, type chips, constraints as switches, default, check
//!     FK page   table chips, column chips, ON DELETE / ON UPDATE, a line
//!               saying what it means
//! ```
//!
//! Columns push their page; Edit order shows ≡ handles: drag one to move its
//! column (it lifts with a medium tap, ticks at each slot it passes and
//! lands with a light one), with up/down twins (the long-press menu has
//! Move up / Move down / Remove). A swipe left on
//! a column (or Remove) takes it out with Undo in the page: nothing is
//! written until Save, which for an existing table first shows the rebuild
//! ("Rebuilds albums: 25 rows copied").

use stencil_db::sqlite::{
	ops::{Op, Reply},
	schema::{Conflict, Constraint},
};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton, Ui,
	css::{Property as P, TransformFn},
	ui,
};

use super::{EditTable, Flag, Model, Move, Tab, Text};
use crate::view::{
	Tern,
	block_pill::{self, Act, Pill},
	phone_sheet::{self, Detent, Dismiss, Spec},
	sqlite::phone_query,
	touch::{self, Haptic},
};

/// SQLite's five type affinities, as the column page's chips.
const AFFINITIES: [&str; 5] = ["INTEGER", "TEXT", "REAL", "BLOB", "NUMERIC"];
/// The ON DELETE / ON UPDATE actions a foreign key page offers.
const ACTIONS: [&str; 5] = ["NO ACTION", "CASCADE", "SET NULL", "SET DEFAULT", "RESTRICT"];
/// How far left a column row travels before it shows Remove (px).
const SWIPE: f32 = 56.0;

/// The table page's segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seg {
	/// The columns.
	#[default]
	Columns,
	/// Primary, unique and foreign keys, checks.
	Keys,
	/// Name, WITHOUT ROWID, STRICT, ON CONFLICT.
	Options,
}

/// The pages' state, beside the dialog's.
#[derive(Default)]
pub struct Ph {
	/// The page root (`.sqq-et-ph`), once mounted.
	pub root:   Option<NodeId>,
	/// The action pill.
	pill:       Option<Pill>,
	/// The segment shown.
	pub seg:    Seg,
	/// The column whose page shows.
	pub col:    Option<usize>,
	/// Its foreign key page shows.
	pub fk:     bool,
	/// Edit order: ≡ handles.
	pub order:  bool,
	/// The SQL preview is open.
	pub sql:    bool,
	/// The table page the pages were opened from (its Back level).
	pub from:   Option<String>,
	/// A removed column, until Undo or the next change: the model before
	/// and its name.
	pub undo:   Option<(Box<Model>, String)>,
	/// The column row swiped open.
	pub swiped: Option<usize>,
	/// A swipe under way: the row, where it started.
	swipe:      Option<(usize, f32, f32)>,
	/// Edit order: a column held by its ≡ handle.
	drag:       Option<ColDrag>,
}

/// A column dragged by its ≡ handle in Edit order: it follows the finger,
/// the rows it passes slide out of its way, and it lands on release.
struct ColDrag {
	/// The column held.
	from: usize,
	/// Where it would land.
	at:   usize,
	/// The finger's y as it lifted.
	y0:   f32,
	/// The column rows, in order.
	rows: Vec<NodeId>,
	/// The room one row takes (px).
	room: f32,
}

/// Mounts the pages in `d`'s card (the phone).
pub fn mount(ui: &mut Ui<Tern>, d: &mut EditTable, from: Option<String>) {
	ui.add_class(d.handle.layer, "sqq-et-layer");
	ui.add_class(d.handle.card, "sqq-et");
	let root = ui!(ui, d.handle.card => <div class="sqq-et-ph"/>).root;
	phone_query::push_in(ui, root);
	let pill = block_pill::mount(ui, d.handle.card);
	d.ph.root = Some(root);
	d.ph.pill = Some(pill);
	d.ph.from = from;
}

/// The Back levels above where the pages are, the database first.
pub fn levels(db: String, d: &EditTable) -> Vec<String> {
	let mut out = vec![db];
	if let Some(t) = &d.ph.from {
		out.push(t.clone());
	}
	if let Some(i) = d.ph.col {
		out.push(page_title(d));
		if d.ph.fk {
			out.push(
				d.model
					.table
					.fields
					.get(i)
					.map_or_default(|f| f.name.clone()),
			);
		}
	}
	out
}

/// The table page's Back label: "Modify albums" or
/// `tr!("sqlite.dialogs_edit_table_phone.create_table`").
fn page_title(d: &EditTable) -> String {
	if d.model.new {
		tr!("sqlite.dialogs_edit_table_phone.create_table").into_owned()
	} else {
		tr!(
			"sqlite.dialogs_edit_table_phone.modify_value",
			value = stencil_i18n::Arg::display(&(d.model.table.name))
		)
	}
}

/// Up one page; false at the table page (Back cancels the dialog then).
pub fn pop(app: &mut Tern, id: u64) -> bool {
	let mut popped = false;
	super::super::with::<EditTable, _>(app, id, |ui, d| {
		if d.ph.fk {
			d.ph.fk = false;
			popped = true;
		} else if d.ph.col.is_some() {
			d.ph.col = None;
			popped = true;
		}
		if popped {
			render(ui, id, d);
		}
	});
	popped
}

/// Applies `f` to the pages' state and draws them again.
fn ph(app: &mut Tern, id: u64, f: impl FnOnce(&mut EditTable)) {
	super::super::with::<EditTable, _>(app, id, |ui, d| {
		f(d);
		render(ui, id, d);
	});
	app.render();
}

/// Draws the page that shows.
pub fn render(ui: &mut Ui<Tern>, id: u64, d: &EditTable) {
	let Some(root) = d.ph.root else {
		return;
	};
	ui.clear_children(root);
	if let Some(i) = d.ph.col.filter(|&i| i < d.model.table.fields.len()) {
		if d.ph.fk {
			fk_page(ui, id, d, i, root);
		} else {
			column_page(ui, id, d, i, root);
		}
	} else {
		table_page(ui, id, d, root);
	}
	if let Some(n) = &d.notice {
		ui!(ui, root => <div class="sqq-et-note" role="alert">{n.clone()}</div>);
	}
	if let Some(pill) = d.ph.pill {
		let acts = if d.ph.col.is_some() {
			Vec::new()
		} else {
			let label = if d.model.new {
				tr!("sqlite.dialogs_edit_table_phone.create")
			} else {
				tr!("sqlite.dialogs_edit_table_phone.save")
			};
			vec![
				Act::new(tr!("sqlite.dialogs_edit_table_phone.sql"))
					.icon(stencil_tern_icons::Icon::Code)
					.key("sql")
					.on_click(move |app| ph(app, id, |d| d.ph.sql = !d.ph.sql)),
				Act::new(label)
					.primary()
					.key("save")
					.off(!d.model.valid())
					.on_click(move |app| ask_save(app, id)),
			]
		};
		block_pill::set(ui, pill, acts);
		ui.toggle_class(pill.root, "off", d.ph.col.is_some());
	}
}

/// The table page: its header, the segment and the segment's list.
fn table_page(ui: &mut Ui<Tern>, id: u64, d: &EditTable, root: NodeId) {
	let title = if d.model.table.name.is_empty() {
		tr!("sqlite.dialogs_edit_table_phone.new_table").into_owned()
	} else {
		d.model.table.name.clone()
	};
	let sub = if d.model.new {
		tr!("sqlite.dialogs_edit_table_phone.create_table")
	} else {
		tr!("sqlite.dialogs_edit_table_phone.modify_table")
	};
	phone_query::head(ui, root, &title, &sub);
	let seg = ui!(ui, root => <div class="sqq-seg" role="tablist" aria-label={tr!("sqlite.dialogs_edit_table_phone.table")}/>).root;
	for (s, label) in [
		(Seg::Columns, tr!("sqlite.dialogs_edit_table_phone.columns")),
		(Seg::Keys, tr!("sqlite.dialogs_edit_table_phone.keys")),
		(Seg::Options, tr!("sqlite.dialogs_edit_table_phone.options")),
	] {
		let on = d.ph.seg == s;
		ui!(ui, seg =>
			<button class="sqq-seg-b tp-press" class:on={on} type="button" role="tab"
				aria-selected={if on { "true" } else { "false" }} data-key={format!("seg-{}", label.to_lowercase())}
				on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Selection);
					ph(app, id, |d| {
						d.ph.seg = s;
						d.tab = if s == Seg::Keys { Tab::Constraints } else { Tab::Fields };
					});
				}}>{label}</button>
		);
	}
	let body = ui!(ui, root => <div class="sqq-et-body"/>).root;
	match d.ph.seg {
		Seg::Columns => columns(ui, id, d, body),
		Seg::Keys => keys(ui, id, d, body),
		Seg::Options => options(ui, id, d, body),
	}
	if d.ph.sql {
		ui!(ui, body => <pre class="sqq-et-sql" aria-label={tr!("sqlite.dialogs_edit_table_phone.create_statement")}>{d.model.sql()}</pre>);
	}
}

/// A flag chip.
fn chip(ui: &mut Ui<Tern>, parent: NodeId, text: &str, tone: &str) {
	let c = ui!(ui, parent => <span class="sqq-flag">{text.to_owned()}</span>).root;
	ui.add_class(c, tone);
}

/// The Columns segment: rows with their flags, Edit order, Add column.
fn columns(ui: &mut Ui<Tern>, id: u64, d: &EditTable, body: NodeId) {
	let n = d.model.table.fields.len();
	let order = d.ph.order;
	ui!(ui, body =>
		<div class="sqq-et-bar">
			<span class="sqq-et-count">{tr!("sqlite.dialogs_edit_table_phone.n_column_value", n = stencil_i18n::Arg::display(&n), value = stencil_i18n::Arg::display(&(if n == 1 { "" } else { "s" })))}</span>
			<button class="sqq-link tp-press" type="button" data-key="edit-order"
				on:click={move |app: &mut Tern, _| ph(app, id, |d| d.ph.order = !d.ph.order)}>
				{if order { tr!("sqlite.dialogs_edit_table_phone.done") } else { tr!("sqlite.dialogs_edit_table_phone.edit_order") }}
			</button>
		</div>
	);
	let g = ui!(ui, body => <div class="sqq-g" role="list" aria-label={tr!("sqlite.dialogs_edit_table_phone.columns")}/>).root;
	for (i, f) in d.model.table.fields.iter().enumerate() {
		let mut line = f.ty.clone();
		if let Some(fk) = d.model.table.foreign_key_for(&f.name) {
			let col = fk.target_columns.first().cloned().unwrap_or_default();
			line = format!("{line} → {}.{col}", fk.table);
		}
		if let Some(def) = f.default_value() {
			line = tr!(
				"sqlite.dialogs_edit_table_phone.line_default_def",
				line = stencil_i18n::Arg::display(&(line)),
				def = stencil_i18n::Arg::display(&(def))
			);
		}
		let swiped = d.ph.swiped == Some(i);
		let r = ui!(ui, g =>
			<div class="sqq-col" class:swiped={swiped} role="listitem" data-key={format!("col-{}", f.name)}>
				<div ref=main class="sqq-col-main tp-press" role="button" tabindex="0"
					aria-label={format!("{} {}", f.name, f.ty)}>
					<span ref=grip class="sqq-grip" aria-hidden="true"><i:grip/></span>
					<span class="sqq-col-l">
						<span class="sqq-col-n">{f.name.clone()}</span>
						<span class="sqq-col-t">{line}</span>
					</span>
					<span ref=flags class="sqq-flags"/>
					<span ref=trail class="sqq-col-tr"/>
				</div>
				<button class="sqq-col-rm" type="button" data-key="remove"
					on:click={move |app: &mut Tern, _| remove(app, id, i)}><i:trash/>{tr!("sqlite.dialogs_edit_table_phone.remove")}</button>
			</div>
		);
		if order {
			let grip = r.grip;
			ui.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev| {
				grip_down(app, id, i, g, ev);
			});
			ui.on(grip, EventKind::PointerMove, move |app: &mut Tern, ev| grip_move(app, id, ev));
			ui.on(grip, EventKind::PointerUp, move |app: &mut Tern, _| grip_up(app, id));
		} else {
			ui.set_attr(r.grip, "hidden", "");
		}
		let m = &d.model;
		if m.flag(i, Flag::PrimaryKey) {
			chip(ui, r.flags, "PK", "warn");
		}
		if m.flag(i, Flag::AutoIncrement) {
			chip(ui, r.flags, "AI", "warn");
		}
		if m.table.foreign_key_for(&f.name).is_some() {
			chip(ui, r.flags, "FK", "acc");
		}
		if m.flag(i, Flag::NotNull) {
			chip(ui, r.flags, "NN", "dim");
		}
		if m.flag(i, Flag::Unique) {
			chip(ui, r.flags, "U", "dim");
		}
		if order {
			for (to, label, icon_up) in [
				(Move::Up, tr!("sqlite.dialogs_edit_table_phone.move_up"), true),
				(Move::Down, tr!("sqlite.dialogs_edit_table_phone.move_down"), false),
			] {
				let b = ui!(ui, r.trail =>
					<button class="sqq-hb tp-press tp-btn" type="button" aria-label={format!("{label} {}", f.name)}
						on:click={move |app: &mut Tern, ev| { ev.stop(); move_field(app, id, i, to); }}/>
				)
				.root;
				let icon = if icon_up {
					stencil_tern_icons::Icon::ChevUp
				} else {
					stencil_tern_icons::Icon::Chev
				};
				stencil_kit::decorative_icon(ui, icon, b);
			}
		} else {
			ui!(ui, r.trail => <span class="sqq-chev" aria-hidden="true"><i:chev-r/></span>);
		}
		let main = r.main;
		ui.on(main, EventKind::PointerDown, move |app: &mut Tern, ev| row_down(app, id, i, ev));
		ui.on(main, EventKind::PointerMove, move |app: &mut Tern, ev| row_move(app, id, i, main, ev));
		ui.on(main, EventKind::PointerUp, move |app: &mut Tern, _| row_up(app, id));
		ui.on(main, EventKind::Click, move |app: &mut Tern, _| {
			let swiped = super::super::get::<EditTable>(app, id).and_then(|d| d.ph.swiped);
			if swiped.is_some() {
				ph(app, id, |d| d.ph.swiped = None);
				return;
			}
			if !order {
				ph(app, id, |d| {
					d.ph.col = Some(i);
					d.selected = Some(i);
				});
			}
		});
	}
	ui!(ui, g =>
		<button class="sqq-add tp-press" type="button" data-key="add-column"
			on:click={move |app: &mut Tern, _| add_column(app, id)}><i:plus/>{tr!("sqlite.dialogs_edit_table_phone.add_column")}</button>
	);
	if let Some((_, name)) = &d.ph.undo {
		ui!(ui, body =>
			<div class="sqq-undo" role="status">
				<span>{tr!("sqlite.dialogs_edit_table_phone.removed_name", name = stencil_i18n::Arg::display(&(name)))}</span>
				<button class="sqq-link tp-press" type="button" data-key="undo"
					on:click={move |app: &mut Tern, _| undo(app, id)}>{tr!("sqlite.dialogs_edit_table_phone.undo")}</button>
			</div>
		);
	}
}

/// A press on a column row: a long press opens its menu; a primary press
/// may become a swipe.
fn row_down(app: &mut Tern, id: u64, i: usize, ev: &mut Event) {
	if ev.button == PointerButton::Secondary {
		ev.prevent();
		ev.stop();
		touch::haptic(app, Haptic::Medium);
		column_menu(app, id, i, ev.x, ev.y);
		return;
	}
	let (x, y) = (ev.x, ev.y);
	super::super::with::<EditTable, _>(app, id, |_, d| d.ph.swipe = Some((i, x, y)));
}

/// The finger moves on a column row: left past [`SWIPE`] it shows Remove.
fn row_move(app: &mut Tern, id: u64, i: usize, main: NodeId, ev: &mut Event) {
	let Some((row, x0, y0)) = super::super::get::<EditTable>(app, id).and_then(|d| d.ph.swipe)
	else {
		return;
	};
	if row != i {
		return;
	}
	let (dx, dy) = (ev.x - x0, ev.y - y0);
	if dx.abs() > 10.0 && dx.abs() > dy.abs() * 1.5 {
		app.ui.set_pointer_capture(main);
		ev.prevent();
	}
	if dx < -SWIPE && dx.abs() > dy.abs() * 1.5 {
		ph(app, id, |d| {
			d.ph.swipe = None;
			d.ph.swiped = Some(i);
		});
		touch::haptic(app, Haptic::Light);
	}
}

/// The ≡ handle of column `i` pressed (Edit order): the row lifts.
fn grip_down(app: &mut Tern, id: u64, i: usize, list: NodeId, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.stop();
	ev.prevent();
	let ui = &mut app.ui;
	let rows: Vec<NodeId> = ui
		.children(list)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "sqq-col"))
		.collect();
	let Some(&row) = rows.get(i) else {
		return;
	};
	let room = match rows.get(1) {
		Some(&next) => ui.rect(next).y - ui.rect(rows[0]).y,
		None => ui.rect(row).h,
	};
	ui.set_pointer_capture(ev.current);
	ui.add_class(list, "reordering");
	ui.add_class(row, "lifted");
	let y0 = ev.y;
	super::super::with::<EditTable, _>(app, id, |_, d| {
		d.ph.swipe = None;
		d.ph.drag = Some(ColDrag { from: i, at: i, y0, rows, room });
	});
	touch::haptic(app, Haptic::Medium);
}

/// The held column follows the finger; the rows between its slot and the
/// one under the finger slide out of its way (a selection tick each time
/// that slot changes).
fn grip_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let mut ticked = false;
	super::super::with::<EditTable, _>(app, id, |ui, d| {
		let Some(drag) = d.ph.drag.as_mut() else {
			return;
		};
		ev.prevent();
		let me = drag.rows[drag.from];
		let zoom = ui.current_zoom(me).max(0.01);
		let dy = ev.y - drag.y0;
		ui.style(me)
			.set(P::Transform, TransformFn::translate_y(dy / zoom));
		let last = drag.rows.len().saturating_sub(1) as f32;
		let at = (drag.from as f32 + (dy / drag.room.max(1.0)).round()).clamp(0.0, last) as usize;
		if at == drag.at {
			return;
		}
		drag.at = at;
		ticked = true;
		for (j, &row) in drag.rows.iter().enumerate() {
			if j == drag.from {
				continue;
			}
			let offset = if drag.from < j && j <= at {
				-drag.room
			} else if at <= j && j < drag.from {
				drag.room
			} else {
				0.0
			};
			ui.style(row)
				.set(P::Transform, TransformFn::translate_y(offset / zoom));
		}
	});
	if ticked {
		touch::haptic(app, Haptic::Selection);
	}
}

/// The ≡ handle let go: the column lands where it was dragged.
fn grip_up(app: &mut Tern, id: u64) {
	let drag = super::super::with::<EditTable, _>(app, id, |_, d| d.ph.drag.take()).flatten();
	let Some(drag) = drag else {
		return;
	};
	app.ui.release_pointer_capture();
	for &row in &drag.rows {
		app.ui.style(row).clear(P::Transform);
		app.ui.remove_class(row, "lifted");
	}
	if let Some(list) = drag.rows.first().and_then(|&r| app.ui.parent(r)) {
		app.ui.remove_class(list, "reordering");
	}
	let (from, at) = (drag.from, drag.at);
	if from == at {
		return;
	}
	touch::haptic(app, Haptic::Light);
	super::update(app, id, move |d| {
		let mut k = from;
		while k != at {
			k = d
				.model
				.move_field(k, if at > k { Move::Down } else { Move::Up });
		}
		d.selected = Some(at);
		d.ph.undo = None;
		Ok(())
	});
}

/// The finger lifts.
fn row_up(app: &mut Tern, id: u64) {
	app.ui.release_pointer_capture();
	super::super::with::<EditTable, _>(app, id, |_, d| d.ph.swipe = None);
}

/// A column's long-press menu: Move up, Move down, Remove.
fn column_menu(app: &mut Tern, id: u64, i: usize, x: f32, y: f32) {
	let n = super::super::get::<EditTable>(app, id).map_or(0, |d| d.model.table.fields.len());
	let items = vec![
		MenuItem::new(tr!("sqlite.dialogs_edit_table_phone.edit_column")).on_click(
			move |app: &mut Tern| {
				ph(app, id, |d| {
					d.ph.col = Some(i);
					d.selected = Some(i);
				});
			},
		),
		MenuItem::new(tr!("sqlite.dialogs_edit_table_phone.move_up"))
			.disabled(i == 0)
			.on_click(move |app: &mut Tern| move_field(app, id, i, Move::Up)),
		MenuItem::new(tr!("sqlite.dialogs_edit_table_phone.move_down"))
			.disabled(i + 1 >= n)
			.on_click(move |app: &mut Tern| move_field(app, id, i, Move::Down)),
		MenuItem::separator(),
		MenuItem::new(tr!("sqlite.dialogs_edit_table_phone.remove"))
			.danger()
			.on_click(move |app: &mut Tern| remove(app, id, i)),
	];
	crate::view::menus::open_at(app, x, y, items);
}

/// Moves column `i` (Edit order's arrows, the menu).
fn move_field(app: &mut Tern, id: u64, i: usize, to: Move) {
	touch::haptic(app, Haptic::Light);
	super::update(app, id, move |d| {
		d.selected = Some(d.model.move_field(i, to));
		d.ph.undo = None;
		Ok(())
	});
}

/// Removes column `i`, keeping the model before for Undo.
fn remove(app: &mut Tern, id: u64, i: usize) {
	touch::haptic(app, Haptic::Light);
	super::update(app, id, move |d| {
		let name = d
			.model
			.table
			.fields
			.get(i)
			.map_or_default(|f| f.name.clone());
		let before = Box::new(d.model.clone());
		d.model.remove_field(i);
		d.ph.undo = Some((before, name));
		d.ph.swiped = None;
		d.ph.col = None;
		d.selected = None;
		Ok(())
	});
}

/// Undo in the page: the removed column comes back.
fn undo(app: &mut Tern, id: u64) {
	touch::haptic(app, Haptic::Selection);
	super::update(app, id, |d| {
		if let Some((model, _)) = d.ph.undo.take() {
			d.model = *model;
		}
		Ok(())
	});
}

/// + Add column: a new column, its page pushed.
fn add_column(app: &mut Tern, id: u64) {
	super::update(app, id, |d| {
		let ty = d.default_type.clone();
		let i = d.model.add_field(&ty);
		d.selected = Some(i);
		d.ph.col = Some(i);
		d.ph.undo = None;
		Ok(())
	});
}

/// The Keys segment: keys, foreign keys and checks as rows; a key row
/// picks its columns, a foreign key row its target.
fn keys(ui: &mut Ui<Tern>, id: u64, d: &EditTable, body: NodeId) {
	let titles = [
		tr!("sqlite.dialogs_edit_table_phone.keys"),
		tr!("sqlite.dialogs_edit_table_phone.foreign_keys"),
		tr!("sqlite.dialogs_edit_table_phone.checks"),
	];
	for (kind, title) in titles.into_iter().enumerate() {
		ui!(ui, body => <h3 class="sqq-gt">{title.as_ref()}</h3>);
		let g = ui!(ui, body => <div class="sqq-g" role="list" aria-label={title.clone()}/>).root;
		for (row, ci) in d.model.of_kind(kind).into_iter().enumerate() {
			let Some(c) = d.model.table.constraints.get(ci) else {
				continue;
			};
			let label = match c {
				Constraint::PrimaryKey(_) => {
					tr!("sqlite.dialogs_edit_table_phone.primary_key").into_owned()
				},
				Constraint::Unique(_) => tr!("sqlite.dialogs_edit_table_phone.unique").into_owned(),
				Constraint::ForeignKey(fk) => format!("→ {}", fk.table),
				Constraint::Check(_) => tr!("sqlite.dialogs_edit_table_phone.check").into_owned(),
			};
			let r = ui!(ui, g =>
				<div class="sqq-key" role="listitem">
					<button ref=main class="sqq-key-main tp-press" type="button">
						<span class="sqq-col-l">
							<span class="sqq-col-n">{label}</span>
							<span class="sqq-col-t">{c.sql()}</span>
						</span>
					</button>
					<button class="sqq-hb tp-press tp-btn" type="button" aria-label={tr!("sqlite.dialogs_edit_table_phone.remove_title", title = stencil_i18n::Arg::display(&(title)))}
						on:click={move |app: &mut Tern, _| {
							super::super::with::<EditTable, _>(app, id, |_, d| d.chosen[kind] = Some(row));
							super::remove_chosen(app, id, kind);
						}}><i:minus/></button>
				</div>
			);
			let main = r.main;
			ui.on(main, EventKind::Click, move |app: &mut Tern, _| match kind {
				0 => super::open_columns(app, id, super::Target::Columns(ci), main),
				1 => super::open_fk_target(app, id, ci, main),
				_ => {},
			});
		}
		let adds = match kind {
			0 => [
				Some((tr!("sqlite.dialogs_edit_table_phone.primary_key"), 0)),
				Some((tr!("sqlite.dialogs_edit_table_phone.unique_key"), 1)),
			],
			1 => [Some((tr!("sqlite.dialogs_edit_table_phone.foreign_key"), 2)), None],
			_ => [Some((tr!("sqlite.dialogs_edit_table_phone.check"), 3)), None],
		};
		for (label, what) in adds.into_iter().flatten() {
			ui!(ui, g =>
				<button class="sqq-add tp-press" type="button"
					on:click={move |app: &mut Tern, _| match what {
						0 => super::add_key(app, id, true),
						1 => super::add_key(app, id, false),
						2 => super::add_fk(app, id),
						_ => super::add_check(app, id),
					}}><i:plus/>{label}</button>
			);
		}
	}
}

/// The Options segment: the table's name, WITHOUT ROWID, STRICT and the
/// primary key's ON CONFLICT.
fn options(ui: &mut Ui<Tern>, id: u64, d: &EditTable, body: NodeId) {
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.name")}</h3>);
	let input = ui!(ui, body =>
		<input class="sqq-field" type="text" aria-label={tr!("sqlite.dialogs_edit_table_phone.table_name")} placeholder={tr!("sqlite.dialogs_edit_table_phone.table_name_2")}
			autocapitalize="off" data-key="table-name"
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let v = app.ui.input_value(ev.current).trim().to_owned();
				super::set_table_name(app, id, &v);
				app.render();
			}}/>
	)
	.root;
	ui.set_input_value(input, &d.model.table.name);
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.options")}</h3>);
	let g = ui!(ui, body => <div class="sqq-g" role="group" aria-label={tr!("sqlite.dialogs_edit_table_phone.options")}/>).root;
	let t = &d.model.table;
	switch(
		ui,
		g,
		"sw-without-rowid",
		&tr!("sqlite.dialogs_edit_table_phone.without_rowid"),
		&tr!("sqlite.dialogs_edit_table_phone.the_primary_key_is_the_storage_key"),
		t.without_rowid,
		move |app, on| {
			super::update(app, id, move |d| d.model.set_without_rowid(on));
		},
	);
	switch(
		ui,
		g,
		"sw-strict",
		&tr!("sqlite.dialogs_edit_table_phone.strict"),
		&tr!("sqlite.dialogs_edit_table_phone.values_must_match_the_column_types"),
		t.strict,
		move |app, on| {
			super::update(app, id, move |d| {
				d.model.set_strict(on);
				Ok(())
			});
		},
	);
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.on_conflict")}</h3>);
	let current = t.primary_key().and_then(|pk| pk.conflict);
	let chips =
		ui!(ui, body => <div class="sqq-chips" role="radiogroup" aria-label={tr!("sqlite.dialogs_edit_table_phone.on_conflict")}/>).root;
	let mut all = vec![None];
	all.extend(Conflict::ALL.iter().copied().map(Some));
	for c in all {
		let on = c == current;
		let label = c.map_or("Default", Conflict::as_str);
		ui!(ui, chips =>
			<button class="sqq-tchip tp-press" class:on={on} type="button" role="radio"
				aria-checked={if on { "true" } else { "false" }}
				on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Selection);
					super::update(app, id, move |d| d.model.set_conflict(c));
				}}>{label}</button>
		);
	}
	ui!(ui, body => <p class="sqq-help">{tr!("sqlite.dialogs_edit_table_phone.the_primary_key_s_on_conflict_what")}</p>);
}

/// A switch row labeled `label` over `sub`.
fn switch(
	ui: &mut Ui<Tern>,
	g: NodeId,
	key: &'static str,
	label: &str,
	sub: &str,
	on: bool,
	f: impl Fn(&mut Tern, bool) + 'static,
) -> NodeId {
	let row = ui!(ui, g =>
		<button class="sqq-row tp-press" type="button" role="switch"
			aria-checked={if on { "true" } else { "false" }} data-key={key}>
			<span class="sqq-col-l">
				<span class="sqq-row-l">{label.to_owned()}</span>
				<span class="sqq-row-s">{sub.to_owned()}</span>
			</span>
			<span class="sqq-sw" class:on={on} aria-hidden="true"><i/></span>
		</button>
	)
	.root;
	ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
		touch::haptic(app, Haptic::Selection);
		f(app, !on);
	});
	row
}

/// A text field row committing `what` of column `i` on blur.
fn text_row(ui: &mut Ui<Tern>, g: NodeId, id: u64, i: usize, label: &str, what: Text, value: &str) {
	let r = ui!(ui, g =>
		<label class="sqq-row sqq-trow">
			<span class="sqq-row-l">{label.to_owned()}</span>
			<input ref=input class="sqq-tin" type="text" placeholder={tr!("sqlite.dialogs_edit_table_phone.none")} autocapitalize="off"
				aria-label={label.to_owned()}
				on:blur={move |app: &mut Tern, ev: &mut Event| {
					let v = app.ui.input_value(ev.current).to_owned();
					commit(app, id, i, what, &v);
				}}/>
		</label>
	);
	ui.set_input_value(r.input, value);
}

/// A text of column `i` committed: applied, or the rule's message shows.
fn commit(app: &mut Tern, id: u64, i: usize, what: Text, value: &str) {
	let value = value.to_owned();
	let same = super::super::get::<EditTable>(app, id)
		.and_then(|d| d.model.table.fields.get(i))
		.is_some_and(|f| match what {
			Text::Name => f.name == value,
			Text::Type => f.ty == value,
			Text::Default => f.default_value().map_or_default(super::default_shown) == value,
			Text::Check => f.check_expr().unwrap_or_default() == value,
			Text::Collation => f.collation().unwrap_or_default() == value,
		});
	if same {
		return;
	}
	super::update(app, id, move |d| d.model.set_text(i, what, &value).map(|_| ()));
}

/// The column page: name, type chips, constraints, default, check and the
/// foreign key row.
fn column_page(ui: &mut Ui<Tern>, id: u64, d: &EditTable, i: usize, root: NodeId) {
	let f = &d.model.table.fields[i];
	let n = d.model.table.fields.len();
	let page = ui!(ui, root => <div class="sqq-et-page sqq-push"/>).root;
	phone_query::head(
		ui,
		page,
		&f.name,
		&tr!(
			"sqlite.dialogs_edit_table_phone.column_value_of_n",
			value = stencil_i18n::Arg::display(&(i + 1)),
			n = stencil_i18n::Arg::display(&n)
		),
	);
	let body = ui!(ui, page => <div class="sqq-et-body"/>).root;
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.name")}</h3>);
	let name = ui!(ui, body =>
		<input class="sqq-field" type="text" aria-label={tr!("sqlite.dialogs_edit_table_phone.column_name")} autocapitalize="off"
			data-key="column-name"
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let v = app.ui.input_value(ev.current).trim().to_owned();
				commit(app, id, i, Text::Name, &v);
			}}/>
	)
	.root;
	ui.set_input_value(name, &f.name);
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.type")}</h3>);
	let chips = ui!(ui, body => <div class="sqq-chips" role="radiogroup" aria-label={tr!("sqlite.dialogs_edit_table_phone.type")}/>).root;
	let mut types: Vec<String> = AFFINITIES.iter().map(|t| (*t).to_owned()).collect();
	if !f.ty.is_empty() && !types.iter().any(|t| t.eq_ignore_ascii_case(&f.ty)) {
		types.push(f.ty.clone());
	}
	for t in types {
		let on = t.eq_ignore_ascii_case(&f.ty);
		let v = t.clone();
		ui!(ui, chips =>
			<button class="sqq-tchip tp-press" class:on={on} type="button" role="radio"
				aria-checked={if on { "true" } else { "false" }} data-key={format!("type-{}", t.to_lowercase())}
				on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Selection);
					let v = v.clone();
					super::update(app, id, move |d| d.model.set_text(i, Text::Type, &v).map(|_| ()));
				}}>{t}</button>
		);
	}
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.constraints")}</h3>);
	let g = ui!(ui, body => <div class="sqq-g" role="group" aria-label={tr!("sqlite.dialogs_edit_table_phone.constraints")}/>).root;
	let m = &d.model;
	let flags = [
		(
			Flag::NotNull,
			"sw-not-null",
			tr!("sqlite.dialogs_edit_table_phone.not_null"),
			tr!("sqlite.dialogs_edit_table_phone.every_row_needs_a_value"),
		),
		(
			Flag::PrimaryKey,
			"sw-primary-key",
			tr!("sqlite.dialogs_edit_table_phone.primary_key"),
			tr!("sqlite.dialogs_edit_table_phone.identifies_each_row"),
		),
		(
			Flag::Unique,
			"sw-unique",
			tr!("sqlite.dialogs_edit_table_phone.unique"),
			tr!("sqlite.dialogs_edit_table_phone.no_two_rows_share_a_value"),
		),
	];
	for (flag, key, label, sub) in flags {
		switch(ui, g, key, &label, &sub, m.flag(i, flag), move |app, on| {
			super::set_flag(app, id, i, flag, on);
		});
	}
	if m.flag(i, Flag::PrimaryKey) {
		switch(
			ui,
			g,
			"sw-autoincrement",
			&tr!("sqlite.dialogs_edit_table_phone.autoincrement"),
			&tr!("sqlite.dialogs_edit_table_phone.new_rows_count_up_ids_never_reused"),
			m.flag(i, Flag::AutoIncrement),
			move |app, on| super::set_flag(app, id, i, Flag::AutoIncrement, on),
		);
	}
	let g = ui!(ui, body => <div class="sqq-g" role="group" aria-label={tr!("sqlite.dialogs_edit_table_phone.values")}/>).root;
	text_row(
		ui,
		g,
		id,
		i,
		"Default",
		Text::Default,
		&f.default_value().map_or_default(super::default_shown),
	);
	text_row(ui, g, id, i, "Check", Text::Check, f.check_expr().unwrap_or_default());
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.foreign_key")}</h3>);
	let fk = m.table.foreign_key_for(&f.name);
	let (target, clauses) = fk.map_or_else(
		|| {
			(
				tr!("sqlite.dialogs_edit_table_phone.none_2").into_owned(),
				tr!("sqlite.dialogs_edit_table_phone.points_at_another_table_s_row").into_owned(),
			)
		},
		|fk| {
			let col = fk.target_columns.first().cloned().unwrap_or_default();
			(format!("{}.{col}", fk.table), fk.clauses.clone())
		},
	);
	let g = ui!(ui, body => <div class="sqq-g" role="group" aria-label={tr!("sqlite.dialogs_edit_table_phone.foreign_key")}/>).root;
	ui!(ui, g =>
		<button class="sqq-row tp-press" type="button" data-key="fk"
			on:click={move |app: &mut Tern, _| ph(app, id, |d| d.ph.fk = true)}>
			<span class="sqq-col-l">
				<span class="sqq-row-l">{target}</span>
				<span class="sqq-row-s mono">{clauses}</span>
			</span>
			<span class="sqq-chev" aria-hidden="true"><i:chev-r/></span>
		</button>
	);
	if let Some(fk) = fk {
		let table = d.model.table.name.clone();
		ui!(ui, body => <p class="sqq-help">{meaning(&table, &fk.table, &fk.clauses)}</p>);
	}
	let g = ui!(ui, body => <div class="sqq-g" role="group" aria-label={tr!("sqlite.dialogs_edit_table_phone.remove")}/>).root;
	ui!(ui, g =>
		<button class="sqq-row bad tp-press" type="button" data-key="remove-column"
			on:click={move |app: &mut Tern, _| remove(app, id, i)}>
			<span class="sqq-row-l">{tr!("sqlite.dialogs_edit_table_phone.remove_column")}</span>
		</button>
	);
}

/// The action foreign key `clauses` take `ON <what>` (`NO ACTION` without
/// one).
fn action(clauses: &str, what: &str) -> &'static str {
	let up = clauses.to_uppercase();
	let key =
		tr!("sqlite.dialogs_edit_table_phone.on_what", what = stencil_i18n::Arg::display(&(what)));
	up.find(&key)
		.map(|at| &up[at + key.len()..])
		.and_then(|rest| ACTIONS.iter().find(|a| rest.starts_with(**a)).copied())
		.unwrap_or("NO ACTION")
}

/// What a foreign key from `table` to `parent` does, in a line.
fn meaning(table: &str, parent: &str, clauses: &str) -> String {
	let rows = capitalized(table);
	match action(clauses, "DELETE") {
		"CASCADE" => tr!(
			"sqlite.dialogs_edit_table_phone.rows_rows_are_deleted_with_their_parent",
			rows = stencil_i18n::Arg::display(&(rows)),
			parent = stencil_i18n::Arg::display(&(parent))
		),
		"SET NULL" => {
			tr!(
				"sqlite.dialogs_edit_table_phone.deleting_a_parent_row_leaves_its_table",
				parent = stencil_i18n::Arg::display(&(parent)),
				table = stencil_i18n::Arg::display(&(table))
			)
		},
		"SET DEFAULT" => {
			tr!(
				"sqlite.dialogs_edit_table_phone.deleting_a_parent_row_sets_its_table",
				parent = stencil_i18n::Arg::display(&(parent)),
				table = stencil_i18n::Arg::display(&(table))
			)
		},
		"RESTRICT" => tr!(
			"sqlite.dialogs_edit_table_phone.a_parent_row_can_t_be_deleted",
			parent = stencil_i18n::Arg::display(&(parent)),
			table = stencil_i18n::Arg::display(&(table))
		),
		_ => tr!(
			"sqlite.dialogs_edit_table_phone.deleting_a_parent_row_that_table_rows",
			parent = stencil_i18n::Arg::display(&(parent)),
			table = stencil_i18n::Arg::display(&(table))
		),
	}
}

/// `s` with its first letter upper case.
fn capitalized(s: &str) -> String {
	let mut c = s.chars();
	c.next()
		.map_or_default(|f| f.to_uppercase().chain(c).collect())
}

/// The foreign key page of column `i`: table chips, column chips, ON
/// DELETE and ON UPDATE segments, what it means.
fn fk_page(ui: &mut Ui<Tern>, id: u64, d: &EditTable, i: usize, root: NodeId) {
	let f = &d.model.table.fields[i];
	let (cur_table, cur_col, clauses) = super::current_of(d.model.table.foreign_key_for(&f.name));
	let page = ui!(ui, root => <div class="sqq-et-page sqq-push"/>).root;
	phone_query::head(ui, page, &tr!("sqlite.dialogs_edit_table_phone.foreign_key"), &f.name);
	let body = ui!(ui, page => <div class="sqq-et-body"/>).root;
	let tables = super::editor_tables(d);
	let set = move |app: &mut Tern, target: Option<(String, String, String)>| {
		touch::haptic(app, Haptic::Selection);
		super::update(app, id, move |d| {
			d.model.set_field_fk(i, target);
			Ok(())
		});
	};
	ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.table")}</h3>);
	let chips = ui!(ui, body => <div class="sqq-chips" role="radiogroup" aria-label={tr!("sqlite.dialogs_edit_table_phone.table")}/>).root;
	for (t, _) in &tables {
		let on = *t == cur_table;
		let (t2, cl) = (t.clone(), clauses.clone());
		ui!(ui, chips =>
			<button class="sqq-tchip tp-press" class:on={on} type="button" role="radio"
				aria-checked={if on { "true" } else { "false" }}
				on:click={move |app: &mut Tern, _| set(app, Some((t2.clone(), String::new(), cl.clone())))}>{t.clone()}</button>
		);
	}
	if let Some((_, cols)) = tables.iter().find(|(t, _)| *t == cur_table) {
		ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.column")}</h3>);
		let chips =
			ui!(ui, body => <div class="sqq-chips" role="radiogroup" aria-label={tr!("sqlite.dialogs_edit_table_phone.column")}/>).root;
		for c in cols {
			let on = *c == cur_col;
			let (t2, c2, cl) = (cur_table.clone(), c.clone(), clauses.clone());
			ui!(ui, chips =>
				<button class="sqq-tchip tp-press" class:on={on} type="button" role="radio"
					aria-checked={if on { "true" } else { "false" }}
					on:click={move |app: &mut Tern, _| set(app, Some((t2.clone(), c2.clone(), cl.clone())))}>{c.clone()}</button>
			);
		}
		for what in ["DELETE", "UPDATE"] {
			ui!(ui, body => <h3 class="sqq-gt">{tr!("sqlite.dialogs_edit_table_phone.on_value", value = stencil_i18n::Arg::display(&(what.to_lowercase())))}</h3>);
			let seg = ui!(ui, body => <div class="sqq-chips" role="radiogroup"/>).root;
			let now = action(&clauses, what);
			for a in ACTIONS {
				let on = a == now;
				let other = if what == "DELETE" { "UPDATE" } else { "DELETE" };
				let keep = action(&clauses, other);
				let (t2, c2) = (cur_table.clone(), cur_col.clone());
				ui!(ui, seg =>
					<button class="sqq-tchip tp-press" class:on={on} type="button" role="radio"
						aria-checked={if on { "true" } else { "false" }}
						on:click={move |app: &mut Tern, _| {
							let mut parts = Vec::new();
							for (w, v) in [(what, a), (other, keep)] {
								if v != "NO ACTION" {
									parts.push(tr!("sqlite.dialogs_edit_table_phone.on_w_v", w = stencil_i18n::Arg::display(&(w)), v = stencil_i18n::Arg::display(&(v))));
								}
							}
							set(app, Some((t2.clone(), c2.clone(), parts.join(" "))));
						}}>{a}</button>
				);
			}
		}
		let table = d.model.table.name.clone();
		ui!(ui, body => <p class="sqq-help" role="status">{meaning(&table, &cur_table, &clauses)}</p>);
		let g = ui!(ui, body => <div class="sqq-g"/>).root;
		ui!(ui, g =>
			<button class="sqq-row bad tp-press" type="button"
				on:click={move |app: &mut Tern, _| set(app, None)}>
				<span class="sqq-row-l">{tr!("sqlite.dialogs_edit_table_phone.remove_foreign_key")}</span>
			</button>
		);
	}
}

/// Save / Create: an existing table first shows its rebuild with the rows
/// it copies, then saves.
fn ask_save(app: &mut Tern, id: u64) {
	let Some(d) = super::super::get::<EditTable>(app, id) else {
		return;
	};
	let Some(original) = d.original.clone() else {
		super::accept(app, id);
		return;
	};
	let sql = format!("SELECT * FROM {}", original.sql());
	let count_sql = Some(format!("SELECT count(*) FROM {}", original.sql()));
	let op = Op::Count { model: u32::MAX, generation: 0, sql, count_sql, whole: None };
	super::super::query(app, id, op, move |app: &mut Tern, id: u64, reply| {
		let rows = match reply {
			Reply::Counted(Ok(n)) => Some(n),
			_ => None,
		};
		confirm_rebuild(app, id, &original.name, rows);
	});
}

/// The rebuild plan: what Save does to the table, then Save.
fn confirm_rebuild(app: &mut Tern, id: u64, table: &str, rows: Option<u64>) {
	let Some(d) = super::super::get::<EditTable>(app, id) else {
		return;
	};
	let copied = match rows {
		Some(1) => tr!("sqlite.dialogs_edit_table_phone.1_row_copied").into_owned(),
		Some(n) => {
			tr!("sqlite.dialogs_edit_table_phone.n_rows_copied", n = stencil_i18n::Arg::display(&n))
		},
		None => tr!("sqlite.dialogs_edit_table_phone.its_rows_copied").into_owned(),
	};
	let sql = d.model.sql();
	let title = tr!(
		"sqlite.dialogs_edit_table_phone.rebuilds_table_copied",
		table = stencil_i18n::Arg::display(&(table)),
		copied = stencil_i18n::Arg::display(&(copied))
	);
	phone_sheet::open(
		app,
		Spec::new(tr!("sqlite.dialogs_edit_table_phone.save_table"))
			.sub(title.clone())
			.dismiss(Dismiss::Cancel)
			.at(Detent::Medium)
			.class("sqq-plan"),
		move |app, parts| {
			let ui = &mut app.ui;
			ui!(ui, parts.page =>
				<p class="sqq-note" role="status">{tr!("sqlite.dialogs_edit_table_phone.title_sqlite_recreates_the_table_with_the", title = stencil_i18n::Arg::display(&(title)))}</p>
			);
			ui!(ui, parts.page => <pre class="sqq-et-sql">{sql}</pre>);
			phone_sheet::primary(ui, parts.foot, "Save", move |app| {
				phone_sheet::close(app);
				super::accept(app, id);
			});
		},
	);
}
