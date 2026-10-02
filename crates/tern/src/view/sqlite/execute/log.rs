//! The SQL Log drawer (DB4S's SQL Log dock): every statement the
//! connection ran, the user's (Execute SQL runs, as one entry each) or
//! the application's (savepoints, schema reads, pages).
//!
//! The log reads the connection's shared log (`Db::log`) and redraws when
//! its counter moves.

use stencil_kit::{Segmented, SegmentedHandle};
use stencil_sqlite::{Db, conn::Source};
use stencil_ui::{Component, NodeId, ScrollBehavior, Ui, ui};

use crate::{
	session::sqlite::SqliteBlock,
	settings::sqlite::SqliteSettings,
	view::{Tern, sqlite::SqliteView},
};

/// Statements the log shows at most (the newest).
const LOG_ROWS: usize = 500;

/// The SQL Log drawer.
pub struct LogView {
	/// `.sq-log`.
	pub root: NodeId,
	/// Application or user statements.
	modes:    SegmentedHandle,
	/// The statements.
	list:     NodeId,
	/// Whose statements show.
	source:   Source,
	/// What it last showed: the log's counter and the source.
	shown:    Option<(u64, Source)>,
	/// Rows shown.
	rows:     usize,
	/// The log's counter at the last poll.
	seen:     u64,
}

impl LogView {
	/// Whether the log moved since it last showed; whether to render.
	pub fn poll(&mut self, db: Option<&Db>) -> bool {
		let Some(seq) = db.map(|d| d.log().seq()) else {
			return false;
		};
		let moved = seq != self.seen;
		self.seen = seq;
		moved
	}
}

/// `source`'s name in the switch and `state`.
const fn source_code(source: Source) -> &'static str {
	match source {
		Source::User => "user",
		Source::App => "app",
	}
}

/// The log's part of the area's `state`.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let last = view.db.as_ref().and_then(|db| {
		db.log()
			.entries(view.log.source)
			.last()
			.map(|e| e.sql.clone())
	});
	serde_json::json!({ "source": source_code(view.log.source), "rows": view.log.rows, "last": last })
}

/// Mounts block `id`'s SQL Log into the drawer's body.
pub fn mount_log(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> LogView {
	let r = ui!(ui, parent =>
		<div class="sq-log">
			<div class="sq-log-head">
				<span class="sq-log-t">"SQL Log"</span>
				<span ref=modes/>
				<span class="sq-sp"/>
				<button class="btn sm quiet" title="Clear the statements shown"
					on:click={move |app: &mut Tern, _| clear_log(app, id)}>"Clear"</button>
				<button class="icon-btn sq-hb" aria-label="Close the log"
					on:click={move |app: &mut Tern, _| crate::view::sqlite::toggle_log(app, id)}><i:x/></button>
			</div>
			<div ref=list class="sq-log-list mono" role="log" aria-label="Statements"/>
		</div>
	);
	let modes = Segmented::default()
		.option("user", "Submitted by user")
		.option("app", "Submitted by application")
		.value("user")
		.on_change(move |app: &mut Tern, value| {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.log.source = if value == "app" {
					Source::App
				} else {
					Source::User
				};
			}
			app.render();
		})
		.mount(ui, r.modes);
	ui.add_class(modes.root, "mode-seg");
	ui.set_attr(modes.root, "aria-label", "Show statements");
	LogView {
		root: r.root,
		modes,
		list: r.list,
		source: Source::User,
		shown: None,
		rows: 0,
		seen: 0,
	}
}

/// Clears the shown source's statements from block `id`'s log.
fn clear_log(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite(id)
		&& let Some(db) = &view.db
	{
		db.log().clear(view.log.source);
	}
	app.render();
}

/// Brings the SQL Log up to date with the connection's log.
pub fn sync_log(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	_block: &SqliteBlock,
	_settings: &SqliteSettings,
) {
	let Some(db) = &view.db else {
		return;
	};
	let log = &mut view.log;
	let key = (db.log().seq(), log.source);
	if log.shown == Some(key) {
		return;
	}
	log.shown = Some(key);
	log.modes.set_value(ui, source_code(log.source));
	let entries = db.log().entries(log.source);
	ui.clear_children(log.list);
	log.rows = entries.len().min(LOG_ROWS);
	if entries.is_empty() {
		ui!(ui, log.list => <div class="sq-log-none">"No statements yet."</div>);
		return;
	}
	for entry in entries.iter().skip(entries.len().saturating_sub(LOG_ROWS)) {
		ui!(ui, log.list => <div class="sq-log-row">{entry.sql.clone()}</div>);
	}
	ui.scroll_to(log.list, 0.0, f32::MAX, ScrollBehavior::Auto);
}
