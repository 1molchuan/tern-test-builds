//! The database page (the phone's Structure area): a filter field, the
//! tables with their row counts and columns, the views, then the indices,
//! triggers and attached databases. A table or view pushes its grid; a
//! table swipes left to Export and Drop (the long-press menu holds both);
//! the pill holds ⋯ (the database sheet), New and **Run SQL**.

use stencil_db::sqlite::{ObjectId, schema::Objects};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, PointerButton, Ui,
	css::{Property as P, TransformFn},
	ui,
};

use super::super::{SqliteView, dialogs, phone_query, structure, tools};
use crate::view::{
	Tern,
	block_pill::{self, Act, Pill},
	menus,
	touch::{self, Haptic},
};

/// How wide the revealed swipe actions are (two 72px buttons).
const ACTIONS_W: f32 = 144.0;
/// How far a finger must move sideways before the row follows it (px).
const SLOP: f32 = 8.0;
/// Past this share of the row's width a released swipe commits Drop.
const FULL: f32 = 0.7;

/// The database page.
pub struct DbPage {
	/// The filter field.
	filter:   NodeId,
	/// The sections.
	list:     NodeId,
	/// Its action pill.
	pub pill: Pill,
	/// What the list last showed: schema version, facts version, filter,
	/// writable.
	shown:    Option<(u64, u64, String, bool)>,
	/// The row whose swipe actions show (its key).
	open:     Option<String>,
	/// A swipe in progress.
	swipe:    Option<Swipe>,
	/// A swipe just ended: its click opens nothing.
	swiped:   bool,
	/// Each row's key and face, as last listed.
	faces:    Vec<(String, NodeId)>,
}

/// A finger on a table row.
struct Swipe {
	/// The row's key.
	key:      String,
	/// The row's face (what moves).
	face:     NodeId,
	/// Where the press was.
	at:       Vec2,
	/// The face's offset at the press (open rows start at −144).
	base:     f32,
	/// The offset now.
	dx:       f32,
	/// The row follows the finger (past the slop, sideways).
	tracking: bool,
	/// The reveal threshold was crossed (its impact played).
	revealed: bool,
	/// The full-swipe threshold was crossed.
	full:     bool,
	/// The row's width.
	width:    f32,
}

/// Mounts block `id`'s database page into the Structure area `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> DbPage {
	let r = ui!(ui, parent =>
		<div class="sqp-page sqp-db" aria-label={tr!("sqlite.phone_db.database")}>
			<div class="sqp-scroll">
				<label class="sqp-filter">
					<i:search/>
					<input ref=filter type="search" spellcheck="false" aria-label={tr!("sqlite.phone_db.filter_objects")}
						on:input={move |app: &mut Tern, _| app.render()}/>
				</label>
				<div ref=list class="sqp-list"/>
			</div>
		</div>
	);
	let pill = block_pill::mount(ui, r.root);
	block_pill::set(ui, pill, vec![
		Act::new(tr!("sqlite.phone_db.more"))
			.icon(Icon::More)
			.bare()
			.key("more")
			.on_click(move |app| phone_query::open_db_sheet(app, id)),
		Act::new(tr!("sqlite.phone_db.new"))
			.icon(Icon::Plus)
			.key("new")
			.on_click(move |app| new_menu(app, id)),
		Act::new(tr!("sqlite.phone_db.run_sql"))
			.icon(Icon::Code)
			.primary()
			.key("sql")
			.on_click(move |app| phone_query::open_sql(app, id)),
	]);
	DbPage {
		filter: r.filter,
		list: r.list,
		pill,
		shown: None,
		open: None,
		swipe: None,
		swiped: false,
		faces: Vec::new(),
	}
}

/// New in the pill: Create table… or Create index….
fn new_menu(app: &mut Tern, id: u64) {
	let Some(pill) = app.stage.sqlite(id).map(|v| v.phone.db.pill) else {
		return;
	};
	let writable = app.stage.sqlite(id).is_some_and(SqliteView::writable);
	let r = app.ui.rect(pill.pill);
	let items = vec![
		MenuItem::new(tr!("sqlite.phone_db.create_table"))
			.lead(Icon::Table)
			.disabled(!writable)
			.on_click(move |app: &mut Tern| phone_query::open_schema(app, id, None)),
		MenuItem::new(tr!("sqlite.phone_db.create_index"))
			.lead(Icon::Key)
			.disabled(!writable)
			.on_click(move |app: &mut Tern| dialogs::edit_index(app, id, None)),
	];
	menus::open_at(app, r.x + 8.0, r.y - 96.0, items);
}

/// Brings the page up to date with the schema, the row counts and the
/// filter.
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let mut faces = Vec::new();
	let filter = ui.input_value(view.phone.db.filter).trim().to_lowercase();
	let key = (view.schema_seq, view.structure.facts(), filter.clone(), view.writable());
	if view.phone.db.shown.as_ref() == Some(&key) {
		return;
	}
	view.phone.db.shown = Some(key);
	let id = view.id;
	let page = &view.phone.db;
	let list = page.list;
	ui.clear_children(list);
	let main = view.schema.schemata.get("main");
	let total: usize = view
		.schema
		.schemata
		.values()
		.map(|o| o.tables.len() + o.views.len() + o.indices.len() + o.triggers.len())
		.sum();
	ui.set_attr(
		page.filter,
		"placeholder",
		tr!("sqlite.phone_db.filter_total_objects", total = stencil_i18n::Arg::display(&total)),
	);
	let hit = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
	let empty = Objects::default();
	let objects = main.unwrap_or(&empty);
	let tables: Vec<_> = objects.tables.values().filter(|t| hit(&t.name)).collect();
	if !tables.is_empty() {
		let group = section(ui, list, "Tables", tables.len());
		for t in tables {
			let cols: Vec<&str> = t.fields.iter().map(|f| f.name.as_str()).collect();
			let count = view.structure.row_count(&t.name);
			let obj = Obj::Table(ObjectId::main(&t.name));
			faces.push(object_row(ui, group, id, obj, &cols.join(" · "), count));
		}
	}
	let views: Vec<_> = objects.views.values().filter(|v| hit(&v.name)).collect();
	if !views.is_empty() {
		let group = section(ui, list, "Views", views.len());
		for v in views {
			let cols: Vec<&str> = v.fields.iter().map(|f| f.name.as_str()).collect();
			let count = view.structure.row_count(&v.name);
			let obj = Obj::View(ObjectId::main(&v.name));
			faces.push(object_row(ui, group, id, obj, &cols.join(" · "), count));
		}
	}
	let indices: Vec<_> = objects.indices.values().filter(|i| hit(&i.name)).collect();
	if !indices.is_empty() {
		let group = section(ui, list, "Indices", indices.len());
		for i in indices {
			let cols: Vec<&str> = i.columns.iter().map(|c| c.name_or_expr.as_str()).collect();
			let meta = format!("{} · {}", i.table, cols.join(", "));
			faces.push(object_row(ui, group, id, Obj::Index(ObjectId::main(&i.name)), &meta, None));
		}
	}
	let triggers: Vec<_> = objects.triggers.values().filter(|t| hit(&t.name)).collect();
	if !triggers.is_empty() {
		let group = section(ui, list, "Triggers", triggers.len());
		for t in triggers {
			let obj = Obj::Trigger(ObjectId::main(&t.name));
			faces.push(object_row(ui, group, id, obj, &t.table, None));
		}
	}
	let attached: Vec<&String> = view
		.schema
		.schemata
		.keys()
		.filter(|s| *s != "main" && *s != "temp" && hit(s))
		.collect();
	if !attached.is_empty() {
		let group = section(ui, list, "Attached", attached.len());
		for schema in attached {
			let file = view
				.structure
				.files()
				.get(schema)
				.cloned()
				.unwrap_or_default();
			faces.push(object_row(ui, group, id, Obj::Schema(schema.clone()), &file, None));
		}
	}
	if ui.children(list).is_empty() {
		ui!(ui, list => <div class="sqp-none">{tr!("sqlite.phone_db.no_objects_match")}</div>);
	}
	view.phone.db.open = None;
	view.phone.db.faces = faces;
}

/// A section of the list: its label and count over a rounded group.
fn section(ui: &mut Ui<Tern>, list: NodeId, label: &str, n: usize) -> NodeId {
	let label = label.to_owned();
	let r = ui!(ui, list =>
		<section class="sqp-sec" aria-label={label.clone()}>
			<div class="sqp-sec-h">{label}<span class="n">{n.to_string()}</span></div>
			<div ref=group class="sqp-group" role="list"/>
		</section>
	);
	r.group
}

/// What a row of the page is.
#[derive(Clone, Debug, PartialEq)]
enum Obj {
	/// A table (pushes its grid; swipes to Export and Drop).
	Table(ObjectId),
	/// A view (pushes its grid).
	View(ObjectId),
	/// An index.
	Index(ObjectId),
	/// A trigger.
	Trigger(ObjectId),
	/// An attached database's schema.
	Schema(String),
}

impl Obj {
	/// Its key (`data-key`): `table:tracks`, `view:…`, …
	fn key(&self) -> String {
		match self {
			Self::Table(o) => format!("table:{}", o.name),
			Self::View(o) => format!("view:{}", o.name),
			Self::Index(o) => format!("index:{}", o.name),
			Self::Trigger(o) => format!("trigger:{}", o.name),
			Self::Schema(s) => format!("schema:{s}"),
		}
	}

	/// What it is called.
	fn name(&self) -> &str {
		match self {
			Self::Table(o) | Self::View(o) | Self::Index(o) | Self::Trigger(o) => &o.name,
			Self::Schema(s) => s,
		}
	}

	/// Its glyph.
	const fn icon(&self) -> Icon {
		match self {
			Self::Table(_) => Icon::Table,
			Self::View(_) => Icon::Eye,
			Self::Index(_) => Icon::Key,
			Self::Trigger(_) => Icon::Bolt,
			Self::Schema(_) => Icon::Database,
		}
	}

	/// Its structure kind.
	const fn kind(&self) -> Option<(structure::Kind, &ObjectId)> {
		match self {
			Self::Table(o) => Some((structure::Kind::Table, o)),
			Self::View(o) => Some((structure::Kind::View, o)),
			Self::Index(o) => Some((structure::Kind::Index, o)),
			Self::Trigger(o) => Some((structure::Kind::Trigger, o)),
			Self::Schema(_) => None,
		}
	}
}

/// One object's row: its tile, name, detail and count; a table's
/// swipe actions lie under it.
fn object_row(
	ui: &mut Ui<Tern>,
	group: NodeId,
	id: u64,
	obj: Obj,
	detail: &str,
	count: Option<u64>,
) -> (String, NodeId) {
	let key = obj.key();
	let name = obj.name().to_owned();
	let opens = matches!(obj, Obj::Table(_) | Obj::View(_));
	let r = ui!(ui, group =>
		<div class="sqp-obj" role="listitem" data-key={key.clone()}>
			<div ref=acts class="sqp-swacts" aria-hidden="true"/>
			<div ref=face class="sqp-face tp-press" role="button" tabindex="0">
				<span ref=tile class="sqp-tile"/>
				<span class="sqp-txt">
					<span class="sqp-name">{name.clone()}</span>
					<span ref=meta class="sqp-meta">{detail.to_owned()}</span>
				</span>
				<span ref=count class="sqp-count"/>
				<span ref=chev class="sqp-chev"><i:chev-r/></span>
			</div>
		</div>
	);
	stencil_kit::decorative_icon(ui, obj.icon(), r.tile);
	ui.toggle_class(r.root, "sys", name.starts_with("sqlite_"));
	if detail.is_empty() {
		ui.remove(r.meta);
	}
	match count {
		Some(n) => ui.set_text(
			r.count,
			&super::super::browse::thousands(usize::try_from(n).unwrap_or(usize::MAX)),
		),
		None => ui.remove(r.count),
	}
	if !opens {
		ui.remove(r.chev);
	}
	let label = match count {
		Some(n) => format!("{name}, {n} rows"),
		None => name,
	};
	ui.set_attr(r.face, "aria-label", label);
	if let Obj::Table(oid) = &obj {
		let (a, b) = (oid.clone(), oid.clone());
		let exp = ui!(ui, r.acts =>
			<button class="sqp-swact exp" type="button" tabindex="-1"><i:share/><span>{tr!("sqlite.phone_db.export")}</span></button>
		)
		.root;
		ui.on(exp, EventKind::Click, move |app: &mut Tern, _| {
			close_swipe(app, id);
			export(app, id, &a);
		});
		let drop = ui!(ui, r.acts =>
			<button class="sqp-swact drop" type="button" tabindex="-1"><i:trash/><span>{tr!("sqlite.phone_db.drop")}</span></button>
		)
		.root;
		ui.on(drop, EventKind::Click, move |app: &mut Tern, _| {
			close_swipe(app, id);
			ask_drop(app, id, &b);
		});
	} else {
		ui.remove(r.acts);
	}
	let face = r.face;
	let o = obj.clone();
	ui.on(face, EventKind::Click, move |app: &mut Tern, _| tapped(app, id, &o));
	let (o, k) = (obj, key.clone());
	ui.on(face, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button == PointerButton::Secondary {
			ev.prevent();
			ev.stop();
			super::lifted(app);
			menu(app, id, &o, ev.x, ev.y);
		} else if matches!(o, Obj::Table(_)) {
			press(app, id, &k, face, ev);
		}
	});
	ui.on(face, EventKind::PointerMove, move |app: &mut Tern, ev| drag(app, id, ev));
	ui.on(face, EventKind::PointerUp, move |app: &mut Tern, _| release(app, id));
	ui.on(face, EventKind::PointerCancel, move |app: &mut Tern, _| release(app, id));
	(key, face)
}

/// A tap on a row: closes an open swipe, else pushes a table's or view's
/// grid (an index, trigger or database opens its menu).
fn tapped(app: &mut Tern, id: u64, obj: &Obj) {
	let Some(page) = app.stage.sqlite_mut(id).map(|v| &mut v.phone.db) else {
		return;
	};
	if std::mem::take(&mut page.swiped) {
		return;
	}
	if page.open.is_some() {
		close_swipe(app, id);
		return;
	}
	match obj {
		Obj::Table(oid) | Obj::View(oid) => super::open_table(app, id, oid),
		other => {
			let face = app
				.stage
				.sqlite(id)
				.and_then(|v| row_face(&app.ui, v, &other.key()));
			let (x, y) = face.map_or((24.0, 200.0), |f| {
				let r = app.ui.rect(f);
				(r.x + 16.0, r.max().y)
			});
			menu(app, id, other, x, y);
		},
	}
}

/// The face of the row keyed `key`.
fn row_face(_ui: &Ui<Tern>, view: &SqliteView, key: &str) -> Option<NodeId> {
	view
		.phone
		.db
		.faces
		.iter()
		.find(|(k, _)| k == key)
		.map(|&(_, face)| face)
}

/// A press on a table row: a swipe may start.
fn press(app: &mut Tern, id: u64, key: &str, face: NodeId, ev: &Event) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let page = &mut view.phone.db;
	let base = if page.open.as_deref() == Some(key) {
		-ACTIONS_W
	} else {
		0.0
	};
	let width = app.ui.rect(face).w.max(1.0);
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	view.phone.db.swipe = Some(Swipe {
		key: key.to_owned(),
		face,
		at: Vec2::new(ev.x, ev.y),
		base,
		dx: base,
		tracking: false,
		revealed: base != 0.0,
		full: false,
		width,
	});
}

/// The finger moves: past the slop sideways the row follows it 1:1, the
/// actions showing under it (a light impact as they're revealed, a medium
/// one past the full swipe).
fn drag(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(s) = view.phone.db.swipe.as_mut() else {
		return;
	};
	let d = Vec2::new(ev.x, ev.y) - s.at;
	if !s.tracking {
		if d.x.abs() < SLOP || d.x.abs() < d.y.abs() {
			return;
		}
		s.tracking = true;
	}
	s.dx = (s.base + d.x).clamp(-s.width, 0.0);
	let face = s.face;
	let at = s.dx;
	let reveal = at <= -ACTIONS_W * 0.5;
	let full = at <= -s.width * FULL;
	let mut feel = None;
	if reveal != s.revealed {
		s.revealed = reveal;
		if reveal {
			feel = Some(Haptic::Light);
		}
	}
	if full != s.full {
		s.full = full;
		if full {
			feel = Some(Haptic::Medium);
		}
	}
	let ui = &mut app.ui;
	ui.add_class(face, "dragging");
	ui.remove_class(face, "settle");
	ui.style(face)
		.set(P::Transform, TransformFn::translate_x(at));
	if let Some(feel) = feel {
		touch::haptic(app, feel);
	}
}

/// The finger lifts: a full swipe drops the table (asking first); past
/// half the actions they stay open; else the row springs back.
fn release(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(s) = view.phone.db.swipe.take() else {
		return;
	};
	if !s.tracking {
		return;
	}
	view.phone.db.swiped = true;
	let open = s.revealed && !s.full;
	view.phone.db.open = open.then(|| s.key.clone());
	let ui = &mut app.ui;
	ui.remove_class(s.face, "dragging");
	ui.add_class(s.face, "settle");
	ui.style(s.face)
		.set(P::Transform, TransformFn::translate_x(if open { -ACTIONS_W } else { 0.0 }));
	// The click a mouse release makes comes after this; a finger's swipe
	// clicks nothing.
	app.ui.after(0.0, move |app: &mut Tern| {
		if let Some(view) = app.stage.sqlite_mut(id) {
			view.phone.db.swiped = false;
		}
	});
	if s.full
		&& let Some(name) = s.key.strip_prefix("table:")
	{
		ask_drop(app, id, &ObjectId::main(name));
	}
}

/// Closes the row whose swipe actions show.
fn close_swipe(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(key) = view.phone.db.open.take() else {
		return;
	};
	if let Some(face) = app
		.stage
		.sqlite(id)
		.and_then(|v| row_face(&app.ui, v, &key))
	{
		app.ui.add_class(face, "settle");
		app.ui
			.style(face)
			.set(P::Transform, TransformFn::translate_x(0.0));
	}
}

/// Opens row `key`'s swipe actions, as a finger would (scenarios).
#[cfg(native)]
pub fn reveal(app: &mut Tern, id: u64, table: &str) -> bool {
	let key = format!("table:{table}");
	let Some(face) = app
		.stage
		.sqlite(id)
		.and_then(|v| row_face(&app.ui, v, &key))
	else {
		return false;
	};
	close_swipe(app, id);
	app.ui.add_class(face, "settle");
	app.ui
		.style(face)
		.set(P::Transform, TransformFn::translate_x(-ACTIONS_W));
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.phone.db.open = Some(key);
	}
	true
}

/// Opens object `name`'s long-press menu under its row (scenarios).
#[cfg(native)]
pub fn menu_of(app: &mut Tern, id: u64, name: &str) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let main = view.schema.schemata.get("main");
	let obj = main.and_then(|o| {
		if o.tables.contains_key(name) {
			Some(Obj::Table(ObjectId::main(name)))
		} else if o.views.contains_key(name) {
			Some(Obj::View(ObjectId::main(name)))
		} else if o.indices.contains_key(name) {
			Some(Obj::Index(ObjectId::main(name)))
		} else if o.triggers.contains_key(name) {
			Some(Obj::Trigger(ObjectId::main(name)))
		} else {
			None
		}
	});
	let Some(obj) = obj else {
		return false;
	};
	let Some(face) = row_face(&app.ui, view, &obj.key()) else {
		return false;
	};
	let r = app.ui.rect(face);
	menu(app, id, &obj, r.x + 24.0, r.center().y);
	true
}

/// The row's long-press menu: everything the desktop's structure menu,
/// toolbar and shortcuts did for it, the swipe actions among them.
fn menu(app: &mut Tern, id: u64, obj: &Obj, x: f32, y: f32) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let writable = view.writable();
	let mut items = Vec::new();
	match obj {
		Obj::Table(oid) | Obj::View(oid) => {
			let o = oid.clone();
			items.push(
				MenuItem::new(tr!("sqlite.phone_db.browse"))
					.lead(Icon::Table)
					.on_click(move |app: &mut Tern| super::open_table(app, id, &o)),
			);
		},
		_ => {},
	}
	match obj {
		Obj::Table(oid) => {
			let (a, b) = (oid.clone(), oid.clone());
			items.push(
				MenuItem::new(tr!("sqlite.phone_db.modify_table"))
					.lead(Icon::Pen)
					.disabled(!writable)
					.on_click(move |app: &mut Tern| phone_query::open_schema(app, id, Some(a.clone()))),
			);
			items.push(
				MenuItem::new(tr!("sqlite.phone_db.create_index"))
					.lead(Icon::Key)
					.disabled(!writable)
					.on_click(move |app: &mut Tern| dialogs::create_index_on(app, id, b.clone())),
			);
		},
		Obj::Index(oid) | Obj::View(oid) | Obj::Trigger(oid) => {
			if let Some((kind, _)) = obj.kind() {
				let o = oid.clone();
				let label = match kind {
					structure::Kind::Index => tr!("sqlite.phone_db.modify_index"),
					structure::Kind::View => tr!("sqlite.phone_db.edit_view_sql"),
					_ => tr!("sqlite.phone_db.edit_trigger_sql"),
				};
				items.push(
					MenuItem::new(label)
						.lead(Icon::Pen)
						.disabled(!writable)
						.on_click(move |app: &mut Tern| structure::modify_object(app, id, kind, &o)),
				);
			}
		},
		Obj::Schema(name) => items.push(tools::detach_item(app, id).title(name.clone())),
	}
	if let Some((kind, oid)) = obj.kind() {
		items.push(MenuItem::separator());
		let sql = create_sql(view, kind, oid);
		items.push(
			MenuItem::new(tr!("sqlite.phone_db.copy_create_statement"))
				.lead(Icon::Copy)
				.disabled(sql.is_empty())
				.on_click(move |app: &mut Tern| {
					app.ui.copy(sql.clone());
					stencil_kit::toast_level(
						&mut app.ui,
						stencil_kit::ToastLevel::Success,
						&tr!("sqlite.phone_db.copied_the_create_statement"),
						"",
					);
				}),
		);
		let name = oid.name.clone();
		items.push(
			MenuItem::new(tr!("sqlite.phone_db.copy_name"))
				.lead(Icon::Clipboard)
				.on_click(move |app: &mut Tern| {
					app.ui.copy(name.clone());
				}),
		);
	}
	if let Obj::Table(oid) | Obj::View(oid) = obj {
		let o = oid.clone();
		items.push(
			MenuItem::new(tr!("sqlite.phone_db.export_csv_json"))
				.lead(Icon::Share)
				.on_click(move |app: &mut Tern| export(app, id, &o)),
		);
	}
	if let Some((kind, oid)) = obj.kind() {
		let o = oid.clone();
		let label = match kind {
			structure::Kind::Table => tr!("sqlite.phone_db.drop_table_2"),
			structure::Kind::View => tr!("sqlite.phone_db.drop_view"),
			structure::Kind::Index => tr!("sqlite.phone_db.drop_index"),
			structure::Kind::Trigger => tr!("sqlite.phone_db.drop_trigger"),
		};
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(label)
				.lead(Icon::Trash)
				.disabled(!writable)
				.on_click(move |app: &mut Tern| {
					if kind == structure::Kind::Table {
						ask_drop(app, id, &o);
					} else {
						structure::ask_delete(app, id, kind, &o);
					}
				}),
		);
	}
	menus::open_at(app, x, y, items);
}

/// `oid`'s stored `CREATE` statement.
fn create_sql(view: &SqliteView, kind: structure::Kind, oid: &ObjectId) -> String {
	let Some(o) = view.schema.schemata.get(&oid.schema) else {
		return String::new();
	};
	let sql = match kind {
		structure::Kind::Table => o.tables.get(&oid.name).map(|t| &t.original_sql),
		structure::Kind::Index => o.indices.get(&oid.name).map(|i| &i.original_sql),
		structure::Kind::View => o.views.get(&oid.name).map(|v| &v.original_sql),
		structure::Kind::Trigger => o.triggers.get(&oid.name).map(|t| &t.original_sql),
	};
	sql.cloned().unwrap_or_default()
}

/// Export (the swipe action): the table's data as CSV or JSON.
fn export(app: &mut Tern, id: u64, oid: &ObjectId) {
	dialogs::export_data(app, id, dialogs::DataKind::Csv, vec![oid.clone()]);
}

/// Drop (the swipe action): asks with the exact scope ("Drop table
/// invoices (60 rows) from main?"); nothing is written until Write.
fn ask_drop(app: &mut Tern, id: u64, oid: &ObjectId) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.writable()) else {
		return;
	};
	let rows = view
		.structure
		.row_count(&oid.name)
		.map_or_default(|n| format!(" ({n} rows)"));
	let question = tr!(
		"sqlite.phone_db.drop_table_value_1_rows_from_value",
		value_1 = stencil_i18n::Arg::display(&(oid.name)),
		rows = stencil_i18n::Arg::display(&(rows)),
		value_2 = stencil_i18n::Arg::display(&(oid.schema))
	);
	let message = stencil_system::MessageBox {
		kind:     stencil_system::MessageKind::Warning,
		title:    Some(question.clone()),
		message:  question,
		detail:   Some(tr!("sqlite.phone_db.undo_takes_it_back_until_you_write").into_owned()),
		buttons:  vec![
			tr!("sqlite.phone_db.drop_table").into_owned(),
			tr!("sqlite.phone_db.cancel").into_owned(),
		],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	let oid = oid.clone();
	tools::confirm(app, message, move |app| {
		structure::drop_object(app, id, structure::Kind::Table, &oid);
		if let Some(view) = app.stage.sqlite_mut(id) {
			super::noted_change(
				view,
				&oid,
				tr!("sqlite.phone_db.dropped_value", value = stencil_i18n::Arg::display(&(oid.name))),
			);
		}
	});
}
