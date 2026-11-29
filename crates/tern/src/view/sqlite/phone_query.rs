//! SQLite on the phone, asking and reshaping (`styles/sqlite-phone-query.css`).
//!
//! The SQL page and its results sheet, the SQL log page, the plot page, the
//! schema pages, the pragmas page and the database sheet.
//!
//! Each is a full-width page over the database page ([`super::phone`]), the
//! desktop's area, sheet, drawer or dialog restyled and given its phone
//! parts by its own module:
//!
//! - **SQL** (the Execute area, [`super::execute`]): query tabs as chips, the
//!   editor, a results sheet resting at Medium or a peek bar, the SQL key row
//!   and completion chips over the keyboard while typing, Run SQL in the action
//!   pill. Its clock pushes the **SQL log** (the log drawer as a page).
//! - **Plot** (the Plot sheet, [`super::plot`]): axis and series chips, the
//!   chart type, a label X plotted sideways with a press-and-hold readout.
//! - **Modify table / Create table** (the Edit Table dialog,
//!   [`super::dialogs`]): Columns · Keys · Options, a column page, a foreign
//!   key page, Save previewing the rebuild.
//! - **Pragmas** (the Pragmas area, [`super::pragmas`]): a settings stack,
//!   pending changes in the change capsule.
//! - **The database sheet** ([`open_db_sheet`]): every database-wide action as
//!   a row; a `…` row swaps in its own sheet ([`dialog_sheet`]).
//!
//! The pages draw their own header ([`head`]): the shell's top bar shows
//! Back named for the level above ([`crumbs`], [`pop`]). Each pushed page
//! slides in from the right on a smooth spring ([`push_in`]).

use stencil_db::sqlite::ident::ObjectId;
use stencil_i18n::tr;
use stencil_kit::DialogHandle;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, Ui, ui};

use super::super::{
	Tern,
	phone_nav::Crumb,
	phone_sheet::{self, Detent, Dismiss, Row, Spec},
	touch::{self, Haptic},
};
use crate::session::{
	Pane,
	sqlite::{Area, MEMORY_TITLE, Sheet},
};

/// Whether the phone shell shows (`html.tn-phone`), for the syncs that get
/// the UI alone.
pub fn on(ui: &Ui<Tern>) -> bool {
	ui.has_class(ui.root(), "tn-phone")
}

/// What block `id`'s database is called in Back: its file's name.
pub fn db_label(app: &Tern, id: u64) -> String {
	app.session
		.pane(id)
		.and_then(Pane::sqlite)
		.and_then(|b| b.target.path())
		.and_then(|p| p.file_name())
		.map_or_else(|| String::from(MEMORY_TITLE), |n| n.to_string_lossy().into_owned())
}

/// A page's header (`.sqq-head`): its title, a line under it, and at
/// most two icon buttons at its end.
#[derive(Clone, Copy, Debug)]
pub struct Head {
	/// `.sqq-head`.
	pub root:  NodeId,
	/// The title.
	pub title: NodeId,
	/// The line under it.
	pub sub:   NodeId,
	/// Where the icon buttons go.
	pub tail:  NodeId,
}

/// Appends a page header titled `title` over `sub` to `parent`.
pub fn head(ui: &mut Ui<Tern>, parent: NodeId, title: &str, sub: &str) -> Head {
	let r = ui!(ui, parent =>
		<div class="sqq-head">
			<span class="sqq-hb-w lead"/>
			<div class="sqq-ht-w">
				<div ref=title class="sqq-ht" role="heading" aria-level="2">{title.to_owned()}</div>
				<div ref=sub class="sqq-hs">{sub.to_owned()}</div>
			</div>
			<span ref=tail class="sqq-hb-w"/>
		</div>
	);
	Head { root: r.root, title: r.title, sub: r.sub, tail: r.tail }
}

/// An icon button labeled `label` at the end of `head`, running `f`.
pub fn head_button(
	ui: &mut Ui<Tern>,
	head: Head,
	icon: Icon,
	label: &str,
	f: impl Fn(&mut Tern, &stencil_ui::Event) + 'static,
) -> NodeId {
	let b = ui!(ui, head.tail =>
		<button class="sqq-hb tp-press tp-btn" type="button" aria-label={label.to_owned()}/>
	)
	.root;
	stencil_kit::decorative_icon(ui, icon, b);
	ui.on(b, EventKind::Click, move |app: &mut Tern, ev| f(app, ev));
	b
}

/// Lets `page` slide in when pushed ([`push_in`]): the class goes once the
/// slide ends.
pub fn pushable(ui: &mut Ui<Tern>, page: NodeId) {
	ui.on(page, EventKind::AnimationEnd, |app: &mut Tern, ev| {
		if ev.target == ev.current
			&& ev
				.animation
				.as_deref()
				.is_some_and(|a| a.starts_with("sqqPush"))
		{
			app.ui.remove_class(ev.current, "sqq-push");
		}
	});
}

/// `page` arrives as a pushed page: from the right on a smooth spring
/// (`.sqq-push`).
pub fn push_in(ui: &mut Ui<Tern>, page: NodeId) {
	ui.add_class(page, "sqq-push");
}

/// The levels above SQLite block `id` while it shows one of this module's
/// pages, root first; `None` on the other pages ([`super::phone`]).
pub fn crumbs(app: &Tern, id: u64) -> Option<Vec<Crumb>> {
	if !super::super::phone::on(app) {
		return None;
	}
	let block = app.session.pane(id).and_then(Pane::sqlite)?;
	let crumb = |label: String| Crumb { label };
	let db = db_label(app, id);
	if let Some(levels) = super::dialogs::phone_levels(app, id) {
		return Some(levels.into_iter().map(crumb).collect());
	}
	if block.log_open {
		let mut levels = vec![crumb(db)];
		if block.area == Area::Execute {
			levels.push(crumb(String::from("SQL")));
		}
		return Some(levels);
	}
	if block.sheet == Some(Sheet::Plot) {
		let over = match block.area {
			Area::Execute => String::from("SQL"),
			_ => super::plot::phone_source(app, id),
		};
		return Some(vec![crumb(db), crumb(over)]);
	}
	match block.area {
		Area::Execute => Some(vec![crumb(db)]),
		Area::Pragmas => {
			let mut levels = vec![crumb(db)];
			if super::pragmas::phone_picking(app, id) {
				levels.push(crumb(tr!("sqlite.phone_query.pragmas").into_owned()));
			}
			Some(levels)
		},
		Area::Structure | Area::Browse => None,
	}
}

/// Goes up `levels` from one of this module's pages; false when block `id`
/// shows none of them. Levels above them go to the database page's own
/// ([`super::phone::phone_pop`]).
pub fn pop(app: &mut Tern, id: u64, levels: usize) -> bool {
	if crumbs(app, id).is_none() {
		return false;
	}
	let mut left = levels;
	while left > 0 && crumbs(app, id).is_some() {
		if !pop_one(app, id) {
			break;
		}
		left -= 1;
	}
	if left > 0 && crumbs(app, id).is_none() {
		super::phone::phone_pop(app, id, left);
	}
	true
}

/// Goes up one level from this module's top page; whether it did.
fn pop_one(app: &mut Tern, id: u64) -> bool {
	if super::dialogs::phone_pop(app, id) {
		return true;
	}
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite) else {
		return false;
	};
	let (area, sheet, log) = (block.area, block.sheet, block.log_open);
	if log {
		app.session.set_sqlite_log(id, false);
		app.render();
		return true;
	}
	if sheet == Some(Sheet::Plot) {
		super::set_sheet(app, id, None);
		return true;
	}
	match area {
		Area::Pragmas if super::pragmas::phone_pop(app, id) => true,
		Area::Execute | Area::Pragmas => {
			super::show_area(app, id, Area::Structure);
			true
		},
		Area::Structure | Area::Browse => false,
	}
}

/// Run SQL (the database page's primary pill): the SQL page.
pub fn open_sql(app: &mut Tern, id: u64) {
	app.session.set_sqlite_log(id, false);
	super::show_area(app, id, Area::Execute);
	if let Some(root) = app.stage.sqlite(id).map(|v| v.execute.root) {
		push_in(&mut app.ui, root);
	}
}

/// The SQL log page, over the SQL page when that shows.
pub fn open_log(app: &mut Tern, id: u64) {
	app.session.set_sqlite_log(id, true);
	app.render();
	if let Some(root) = app.stage.sqlite(id).map(|v| v.drawer) {
		push_in(&mut app.ui, root);
	}
}

/// Plot on the table page: the plot page of the browsed rows.
pub fn open_plot(app: &mut Tern, id: u64) {
	super::set_sheet(app, id, Some(Sheet::Plot));
	if let Some(root) = app.stage.sqlite(id).map(|v| v.sheet) {
		push_in(&mut app.ui, root);
	}
}

/// Modify table `table`, or Create table (`None`): the schema pages.
pub fn open_schema(app: &mut Tern, id: u64, table: Option<ObjectId>) {
	super::dialogs::edit_table(app, id, table);
}

/// Pragmas: the settings stack page.
pub fn open_pragmas(app: &mut Tern, id: u64) {
	app.session.set_sqlite_log(id, false);
	super::show_area(app, id, Area::Pragmas);
	if let Some(root) = app.stage.sqlite(id).map(|v| v.pragmas.root) {
		push_in(&mut app.ui, root);
	}
}

/// ⋯ on the database page: the database sheet. `›` rows push their page
/// (Pragmas, the SQL log); `…` rows swap in their own sheet (Import CSV,
/// Export data, Export SQL, Attach database, Compact).
pub fn open_db_sheet(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let writable = view.writable();
	let open = view.is_open();
	let pending = view.status.dirty;
	let pragmas = super::pragmas::phone_pending(view);
	let logged = view.db.as_ref().map_or(0, |db| {
		db.log()
			.entries(stencil_db::sqlite::conn::Source::User)
			.len()
	});
	let sub = db_sub(app, id);
	let title = db_label(app, id);
	phone_sheet::open(
		app,
		Spec::new(title)
			.sub(sub)
			.at(Detent::Medium)
			.class("sqq-dbs"),
		move |app, parts| {
			let ui = &mut app.ui;
			let g = phone_sheet::group(ui, parts.page, &tr!("sqlite.phone_query.database"));
			let changed = match pragmas {
				0 => String::new(),
				n => tr!("sqlite.phone_query.n_changed", n = stencil_i18n::Arg::display(&n)),
			};
			Row::new(tr!("sqlite.phone_query.pragmas"))
				.icon(Icon::Sliders)
				.value(changed)
				.chevron()
				.key("pragmas")
				.disabled(!open)
				.on_click(move |app| {
					phone_sheet::close(app);
					open_pragmas(app, id);
				})
				.mount(ui, g);
			Row::new(tr!("sqlite.phone_query.sql_log"))
				.icon(Icon::History)
				.value(if logged == 0 {
					String::new()
				} else {
					logged.to_string()
				})
				.chevron()
				.key("log")
				.disabled(!open)
				.on_click(move |app| {
					phone_sheet::close(app);
					open_log(app, id);
				})
				.mount(ui, g);
			let g = phone_sheet::group(ui, parts.page, &tr!("sqlite.phone_query.import_and_export"));
			Row::new(tr!("sqlite.phone_query.import_csv"))
				.icon(Icon::Download)
				.key("import-csv")
				.disabled(!writable)
				.on_click(move |app| super::dialogs::phone_import_csv(app, id))
				.mount(ui, g);
			Row::new(tr!("sqlite.phone_query.export_data"))
				.icon(Icon::Share)
				.key("export-data")
				.disabled(!open)
				.title(tr!("sqlite.phone_query.csv_or_json_tables_and_views"))
				.on_click(move |app| {
					super::dialogs::phone_export_data(app, id, super::dialogs::DataKind::Csv);
				})
				.mount(ui, g);
			Row::new(tr!("sqlite.phone_query.export_sql"))
				.icon(Icon::Code)
				.key("export-sql")
				.disabled(!open)
				.on_click(move |app| super::dialogs::phone_export_sql(app, id))
				.mount(ui, g);
			let g = phone_sheet::group(ui, parts.page, &tr!("sqlite.phone_query.file"));
			Row::new(tr!("sqlite.phone_query.attach_database"))
				.icon(Icon::Link)
				.key("attach")
				.disabled(!open)
				.on_click(move |app| {
					phone_sheet::close(app);
					super::tools::ask_attach(app, id);
				})
				.mount(ui, g);
			Row::new(tr!("sqlite.phone_query.compact"))
				.icon(Icon::Database)
				.value(if pending {
					tr!("sqlite.phone_query.writes_changes")
				} else {
					std::borrow::Cow::Borrowed("")
				})
				.key("compact")
				.disabled(!writable)
				.title(tr!("sqlite.phone_query.vacuum_rebuilds_main_and_scratch"))
				.on_click(move |app| compact_sheet(app, id))
				.mount(ui, g);
		},
	);
}

/// The database sheet's line: where the file is and what it holds.
fn db_sub(app: &Tern, id: u64) -> String {
	let Some(block) = app.session.pane(id).and_then(Pane::sqlite) else {
		return String::new();
	};
	let dir = block
		.target
		.path()
		.and_then(|p| p.parent())
		.and_then(|p| p.file_name())
		.map(|n| n.to_string_lossy().into_owned());
	let schemata = app.stage.sqlite(id).map_or_default(|v| {
		let mut names: Vec<String> = v.schema.schemata.keys().cloned().collect();
		names.sort_by_key(|n| (n != "main", n.clone()));
		names.join(" · ")
	});
	match dir {
		Some(dir) => format!("{dir} · {schemata}"),
		None => schemata,
	}
}

/// Compact…: the schemas to `VACUUM` as switches, its real scope spelled
/// out (pending changes are written first), Cancel and Compact.
fn compact_sheet(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.writable()) else {
		return;
	};
	let mut names: Vec<String> = view
		.schema
		.schemata
		.keys()
		.filter(|n| n.as_str() != "temp")
		.cloned()
		.collect();
	names.sort_by_key(|n| (n != "main", n.clone()));
	let pending = view.status.dirty;
	let picks = std::rc::Rc::new(std::cell::RefCell::new(vec![String::from("main")]));
	phone_sheet::open(
		app,
		Spec::new(tr!("sqlite.phone_query.compact_database"))
			.sub(tr!("sqlite.phone_query.vacuum_rebuilds_each_file_reclaiming_free_space"))
			.dismiss(Dismiss::Cancel)
			.at(Detent::Medium)
			.class("sqq-compact"),
		move |app, parts| {
			let ui = &mut app.ui;
			phone_sheet::section(ui, parts.page, &tr!("sqlite.phone_query.databases_to_compact"));
			let g =
				phone_sheet::group(ui, parts.page, &tr!("sqlite.phone_query.databases_to_compact"));
			let note = ui!(ui, parts.page => <p class="sqq-note" role="status"/>).root;
			let say = move |ui: &mut Ui<Tern>, picks: &[String]| {
				let what = match picks {
					[] => tr!("sqlite.phone_query.choose_a_database_to_compact").into_owned(),
					[one] => {
						tr!("sqlite.phone_query.compact_one", one = stencil_i18n::Arg::display(&(one)))
					},
					many => tr!(
						"sqlite.phone_query.compact_value",
						value = stencil_i18n::Arg::display(&(many.join(" and ")))
					),
				};
				let text = if pending && !picks.is_empty() {
					tr!(
						"sqlite.phone_query.what_your_pending_changes_are_written_first",
						what = stencil_i18n::Arg::display(&(what))
					)
				} else {
					what
				};
				ui.set_text(note, &text);
			};
			say(ui, &picks.borrow());
			for name in names {
				let on = name == "main";
				let p = std::rc::Rc::clone(&picks);
				let n = name.clone();
				Row::new(name)
					.switch(on, move |app, on| {
						let mut picks = p.borrow_mut();
						picks.retain(|x| *x != n);
						if on {
							picks.push(n.clone());
						}
						say(&mut app.ui, &picks);
					})
					.mount(ui, g);
			}
			let p = std::rc::Rc::clone(&picks);
			phone_sheet::primary(ui, parts.foot, "Compact", move |app| {
				let schemas = p.borrow().clone();
				if schemas.is_empty() {
					touch::haptic(app, Haptic::Warning);
					return;
				}
				phone_sheet::close(app);
				if let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) {
					super::tools::run(
						view,
						tr!("sqlite.phone_query.compacted_the_database").into_owned(),
						tr!("sqlite.phone_query.couldn_t_compact_the_database").into_owned(),
						super::Reload::Schema,
						stencil_db::sqlite::ops::Op::Vacuum { schemas },
						super::tools::Then::Nothing,
					);
				}
				app.render();
			});
		},
	);
}

/// A dialog shown as a phone sheet.
///
/// Kit dialog `handle`'s card moves into
/// the sheet (its header and buttons hide, its body and error banner stay),
/// the dim it left hides, the sheet's white pill saying `go` presses the
/// dialog's primary button and closing the sheet cancels it. The sheet goes
/// when the dialog closes ([`dialog_closed`]).
pub fn dialog_sheet(app: &mut Tern, handle: DialogHandle, title: &str, sub: &str, go: &str) {
	app.ui.add_class(handle.layer, "sqq-held");
	let go = go.to_owned();
	phone_sheet::open(
		app,
		Spec::new(title)
			.sub(sub)
			.dismiss(Dismiss::Cancel)
			.large_only()
			.class("sqq-dlg")
			.on_close(move |app| {
				// Closed from the sheet (Cancel, a swipe, the scrim): the dialog
				// cancels as its own Cancel would.
				if handle.is_open(&app.ui)
					&& let Some(cancel) = find(&app.ui, handle.card, "mdl-cancel")
						.or_else(|| find(&app.ui, handle.card, "mdl-x"))
				{
					Ui::<Tern>::click(app, cancel);
				}
			}),
		move |app, parts| {
			let ui = &mut app.ui;
			ui.append(parts.page, handle.card);
			if let Some(primary) = handle.primary {
				let pill = phone_sheet::primary(ui, parts.foot, &go, move |app| {
					Ui::<Tern>::click(app, primary);
				});
				ui.set_attr(pill, "data-key", "go");
			}
		},
	);
}

/// A dialog closed by itself (it did its work): the phone sheet
/// showing it goes too.
pub fn dialog_closed(app: &mut Tern, handle: DialogHandle) {
	if phone_sheet::is_open(app) && app.ui.contains(handle.card) && !handle.is_open(&app.ui) {
		phone_sheet::close(app);
	}
}

/// The first node under `root` with `class`.
fn find(ui: &Ui<Tern>, root: NodeId, class: &str) -> Option<NodeId> {
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if ui.has_class(n, class) {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	None
}
