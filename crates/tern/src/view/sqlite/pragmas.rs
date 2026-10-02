//! The Edit Pragmas area (DB4S's fourth tab).
//!
//! The main database's 18
//! pragmas DB4S edits, as a form in four groups, each with a line on what
//! it does. Edits wait in the form (changed rows marked, a count in the
//! foot) until Save (⌘⏎), which sets each changed pragma in DB4S's order
//! (`PRAGMA name = 'value'`, committing pending changes first: it asks
//! while there are any; `page_size` and `auto_vacuum` rebuild the file
//! with `VACUUM`) and reads them all back; Reset (⎋) drops the edits.
//! Read-only databases show the values with the controls off.
//!
//! The values are read when the area first shows, whenever the schema or
//! data changed (a `PRAGMA` in Execute SQL), after Save, and on Refresh
//! (F5 / ⌘R); `case_sensitive_like` can't be read, so the engine probes
//! it.

use std::{collections::HashMap, fmt, hash::BuildHasher};

use stencil_kit::{
	CheckState, Checkbox, CheckboxHandle, NumberField, NumberHandle, NumberRange, Select,
	SelectHandle, SelectOption,
};
use stencil_sqlite::{
	Pending, Value,
	conn::{JOURNAL_MODES, LOCKING_MODES},
};
use stencil_ui::{Component, NodeId, Ui, ui};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};
use stencil_window::{MessageBox, MessageKind};

use super::{Reload, SqliteView, tools};
use crate::{
	session::sqlite::{Area, SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{
		Tern,
		keymap::{self, SqliteChord, sqlite::pragmas::Key as Chord},
	},
};

/// How a pragma is edited.
#[derive(Clone, Copy)]
enum Control {
	/// On (`1`) or off (`0`).
	Check,
	/// One of these values (value, label).
	Choice(&'static [(&'static str, &'static str)]),
	/// A whole number in a range.
	Number {
		/// Smallest.
		min:  i64,
		/// Largest.
		max:  i64,
		/// Its unit.
		unit: &'static str,
	},
}

/// One pragma of the form.
struct Pragma {
	/// Its name in `PRAGMA name`.
	name:    &'static str,
	/// Its label.
	label:   &'static str,
	/// What it does, in a line.
	help:    &'static str,
	/// Its control.
	control: Control,
}

/// The largest 32-bit integer, where SQLite stores these pragmas.
const I32_MAX: i64 = 2_147_483_647;

/// `auto_vacuum`'s choices.
const AUTO_VACUUM: &[(&str, &str)] = &[("0", "None"), ("1", "Full"), ("2", "Incremental")];
/// `journal_mode`'s choices, in [`JOURNAL_MODES`] order.
const JOURNAL: &[(&str, &str)] = &[
	(JOURNAL_MODES[0], "Delete"),
	(JOURNAL_MODES[1], "Truncate"),
	(JOURNAL_MODES[2], "Persist"),
	(JOURNAL_MODES[3], "Memory"),
	(JOURNAL_MODES[4], "WAL"),
	(JOURNAL_MODES[5], "Off"),
];
/// `locking_mode`'s choices, in [`LOCKING_MODES`] order.
const LOCKING: &[(&str, &str)] = &[(LOCKING_MODES[0], "Normal"), (LOCKING_MODES[1], "Exclusive")];
/// `page_size`'s choices.
const PAGE_SIZES: &[(&str, &str)] = &[
	("512", "512 bytes"),
	("1024", "1 KiB"),
	("2048", "2 KiB"),
	("4096", "4 KiB"),
	("8192", "8 KiB"),
	("16384", "16 KiB"),
	("32768", "32 KiB"),
	("65536", "64 KiB"),
];
/// `synchronous`'s choices.
const SYNCHRONOUS: &[(&str, &str)] =
	&[("0", "Off"), ("1", "Normal"), ("2", "Full"), ("3", "Extra")];
/// `temp_store`'s choices.
const TEMP_STORE: &[(&str, &str)] = &[("0", "Default"), ("1", "File"), ("2", "Memory")];

/// The form's groups: a title and its pragmas, in the order they show.
const GROUPS: [(&str, &[Pragma]); 4] = [
	("Storage", &[
		Pragma {
			name:    "page_size",
			label:   "Page size",
			help:    "The size of each database page. Changing it rebuilds the file (VACUUM).",
			control: Control::Choice(PAGE_SIZES),
		},
		Pragma {
			name:    "auto_vacuum",
			label:   "Auto vacuum",
			help:    "Whether freed pages go back to the file system: never, at every commit, or \
			          when incremental_vacuum runs. Changing it rebuilds the file (VACUUM).",
			control: Control::Choice(AUTO_VACUUM),
		},
		Pragma {
			name:    "max_page_count",
			label:   "Max page count",
			help:    "The most pages the database file may grow to.",
			control: Control::Number { min: 0, max: 4_294_967_294, unit: "pages" },
		},
		Pragma {
			name:    "temp_store",
			label:   "Temp store",
			help:    "Where temporary tables and indices live: as SQLite was built, in files, or in \
			          memory.",
			control: Control::Choice(TEMP_STORE),
		},
		Pragma {
			name:    "secure_delete",
			label:   "Secure delete",
			help:    "Overwrite deleted content with zeros.",
			control: Control::Check,
		},
	]),
	("Journal and durability", &[
		Pragma {
			name:    "journal_mode",
			label:   "Journal mode",
			help:    "How transactions stay atomic: a rollback journal kept one of several ways, a \
			          write-ahead log (WAL), or none.",
			control: Control::Choice(JOURNAL),
		},
		Pragma {
			name:    "journal_size_limit",
			label:   "Journal size limit",
			help:    "The most a journal or WAL file keeps after a transaction; −1 for no limit.",
			control: Control::Number { min: -1, max: I32_MAX, unit: "bytes" },
		},
		Pragma {
			name:    "wal_autocheckpoint",
			label:   "WAL auto checkpoint",
			help:    "Checkpoint the write-ahead log once it holds this many pages; 0 turns it off.",
			control: Control::Number { min: 0, max: I32_MAX, unit: "pages" },
		},
		Pragma {
			name:    "synchronous",
			label:   "Synchronous",
			help:    "How often SQLite waits for data to reach the disk: Off is fastest, Extra the \
			          most durable.",
			control: Control::Choice(SYNCHRONOUS),
		},
		Pragma {
			name:    "locking_mode",
			label:   "Locking mode",
			help:    "Exclusive keeps the file locked from the first read or write until the \
			          database closes.",
			control: Control::Choice(LOCKING),
		},
		Pragma {
			name:    "fullfsync",
			label:   "Full FSYNC",
			help:    "Use F_FULLFSYNC for every sync on macOS: slower, safer.",
			control: Control::Check,
		},
		Pragma {
			name:    "checkpoint_fullfsync",
			label:   "Checkpoint full FSYNC",
			help:    "Use F_FULLFSYNC while checkpointing on macOS.",
			control: Control::Check,
		},
	]),
	("Behavior", &[
		Pragma {
			name:    "foreign_keys",
			label:   "Foreign keys",
			help:    "Enforce FOREIGN KEY constraints.",
			control: Control::Check,
		},
		Pragma {
			name:    "recursive_triggers",
			label:   "Recursive triggers",
			help:    "Let triggers fire other triggers, themselves included.",
			control: Control::Check,
		},
		Pragma {
			name:    "ignore_check_constraints",
			label:   "Ignore check constraints",
			help:    "Skip CHECK constraints when writing.",
			control: Control::Check,
		},
		Pragma {
			name:    "case_sensitive_like",
			label:   "Case sensitive LIKE",
			help:    "Make LIKE match letter case exactly.",
			control: Control::Check,
		},
		Pragma {
			name:    "automatic_index",
			label:   "Automatic index",
			help:    "Let SQLite build temporary indices for queries that lack one.",
			control: Control::Check,
		},
	]),
	("Application", &[Pragma {
		name:    "user_version",
		label:   "User version",
		help:    "A number for the application's own use, such as its schema version.",
		control: Control::Number { min: -I32_MAX - 1, max: I32_MAX, unit: "" },
	}]),
];

/// The order Save sets changed pragmas in (DB4S `savePragmas`).
pub const SAVE_ORDER: [&str; 18] = [
	"auto_vacuum",
	"automatic_index",
	"checkpoint_fullfsync",
	"foreign_keys",
	"fullfsync",
	"ignore_check_constraints",
	"journal_mode",
	"journal_size_limit",
	"locking_mode",
	"max_page_count",
	"page_size",
	"recursive_triggers",
	"secure_delete",
	"synchronous",
	"temp_store",
	"user_version",
	"wal_autocheckpoint",
	"case_sensitive_like",
];

/// Every pragma, in form order.
fn every() -> impl Iterator<Item = &'static Pragma> {
	GROUPS.iter().flat_map(|(_, p)| p.iter())
}

/// The pragma called `name`.
fn pragma(name: &str) -> Option<&'static Pragma> {
	every().find(|p| p.name == name)
}

/// A pragma's value as the form compares it: integers as digits,
/// journal and locking modes upper case, `NULL` empty.
fn normalize(name: &str, value: &Value) -> String {
	match value {
		Value::Integer(i) => i.to_string(),
		Value::Real(f) => f.to_string(),
		Value::Text(t) if name == "journal_mode" || name == "locking_mode" => t.to_uppercase(),
		Value::Text(t) => t.clone(),
		Value::Null | Value::Blob(_) => String::new(),
	}
}

/// The changed pragmas in Save's order: `(name, value)`.
pub fn ordered<S: BuildHasher>(
	edits: &HashMap<&'static str, String, S>,
) -> Vec<(&'static str, String)> {
	SAVE_ORDER
		.iter()
		.filter_map(|n| edits.get(n).map(|v| (*n, v.clone())))
		.collect()
}

/// A pragma's mounted control.
enum Handle {
	/// A checkbox.
	Check(CheckboxHandle),
	/// A choice.
	Choice(SelectHandle<Tern, String>),
	/// A number.
	Number(NumberHandle),
}

/// A pragma's row.
struct RowUi {
	/// The pragma.
	name:   &'static str,
	/// `.sq-pr-row`.
	root:   NodeId,
	/// Its control.
	handle: Handle,
}

/// Values read from the database.
type Read = Result<Vec<(&'static str, String)>, String>;

/// The Edit Pragmas area.
pub struct PragmasView {
	/// `.sq-area.sq-pragmas`.
	pub root: NodeId,
	/// The form (hidden until values land).
	form:     NodeId,
	/// The skeleton while the first read runs.
	skeleton: NodeId,
	/// The error card and its message.
	error:    (NodeId, NodeId),
	/// The read-only note.
	ro_note:  NodeId,
	/// The foot: count, Reset, Save.
	foot:     (NodeId, NodeId, NodeId),
	/// The rows.
	rows:     Vec<RowUi>,
	/// The values last read.
	loaded:   HashMap<&'static str, String>,
	/// Whether anything was read.
	read:     bool,
	/// Edits not saved yet.
	edits:    HashMap<&'static str, String>,
	/// The read's error.
	failed:   Option<String>,
	/// The schema and data sequences last read at.
	at:       Option<(u64, u64)>,
	/// Read again at the next sync.
	stale:    bool,
	/// The read in flight.
	pending:  Option<Pending<Read>>,
	/// Bumped when values or edits change (the form repaints).
	version:  u64,
	/// What the form last showed: version, writable.
	shown:    Option<(u64, bool)>,
}

impl PragmasView {
	/// Whether it waits for a job of its own.
	pub const fn busy(&self) -> bool {
		self.pending.is_some()
	}

	/// Takes its jobs' results; whether any landed.
	pub fn poll(&mut self) -> bool {
		let Some(read) = self.pending.as_mut().and_then(Pending::take) else {
			return false;
		};
		self.pending = None;
		match read {
			Ok(values) => {
				self.loaded = values.into_iter().collect();
				self.read = true;
				self.failed = None;
				let loaded = &self.loaded;
				self.edits.retain(|n, v| loaded.get(n) != Some(v));
			},
			Err(e) => self.failed = Some(e),
		}
		self.version += 1;
		true
	}
}

/// Mounts block `id`'s Edit Pragmas area into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> PragmasView {
	let r = ui!(ui, parent =>
		<section class="sq-area sq-pragmas" aria-label="Edit Pragmas">
			<div class="sq-pr-scroll">
				<div class="sq-pr-page">
					<div class="sq-pr-top">
						<div class="sq-pr-title">"Pragmas"</div>
						<div class="sq-pr-sub">"Settings of the main database. Changes apply when you save."</div>
					</div>
					<div ref=ro class="sq-note">
						<i:lock/><span>"Opened read-only: pragmas can't be changed."</span>
					</div>
					<div ref=skeleton class="sq-pr-skel" aria-hidden="true"/>
					<div ref=err class="sq-pr-err">
						<span class="sq-ring bad"><i:warn/></span>
						<div class="sq-empty-t">"Couldn't read the pragmas"</div>
						<div ref=err_msg class="sq-err-msg mono"/>
						<button class="btn sm" on:click={move |app: &mut Tern, _| refresh(app, id)}>"Try again"</button>
					</div>
					<div ref=form class="sq-pr-form"/>
				</div>
			</div>
			<div class="sq-pr-foot">
				<span ref=count class="sq-pr-count"/>
				<span class="sq-sp"/>
				<button ref=reset class="btn sm quiet" on:click={move |app: &mut Tern, _| reset(app, id)}>"Reset"</button>
				<button ref=save class="btn sm" on:click={move |app: &mut Tern, _| save(app, id)}>
					"Save"<span ref=save_k class="kbd"/>
				</button>
			</div>
		</section>
	);
	for _ in 0..8 {
		ui!(ui, r.skeleton => <div class="sq-pr-skrow"><span class="sk a"/><span class="sk b"/></div>);
	}
	let save_caps = keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(
		SqliteChord::Pragmas(Chord::Save),
	)));
	ui.set_text(r.save_k, &save_caps);
	ui.toggle_class(r.save_k, "off", save_caps.is_empty());
	ui.set_attr(r.reset, "title", chord_title(Chord::Reset));
	ui.set_attr(r.save, "title", chord_title(Chord::Save));
	let mut rows = Vec::new();
	for (title, pragmas) in GROUPS {
		let g = ui!(ui, r.form =>
			<div class="sq-pr-group">
				<div class="sq-pr-gt">{title}</div>
				<div ref=list class="sq-pr-list"/>
			</div>
		);
		for p in pragmas {
			rows.push(mount_row(ui, g.list, p, id));
		}
	}
	PragmasView {
		root: r.root,
		form: r.form,
		skeleton: r.skeleton,
		error: (r.err, r.err_msg),
		ro_note: r.ro,
		foot: (r.count, r.reset, r.save),
		rows,
		loaded: HashMap::new(),
		read: false,
		edits: HashMap::new(),
		failed: None,
		at: None,
		stale: false,
		pending: None,
		version: 0,
		shown: None,
	}
}

/// A chord's tooltip.
fn chord_title(chord: Chord) -> String {
	let caps =
		keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(SqliteChord::Pragmas(chord))));
	if caps.is_empty() {
		chord.label().to_owned()
	} else {
		format!("{}  {caps}", chord.label())
	}
}

/// One pragma's row: label, its name and what it does; the control.
fn mount_row(ui: &mut Ui<Tern>, list: NodeId, p: &'static Pragma, id: u64) -> RowUi {
	let r = ui!(ui, list =>
		<div class="sq-pr-row">
			<div class="sq-pr-l">
				<div class="sq-pr-lt"><span class="sq-pr-dot"/><span>{p.label}</span><span class="sq-pr-n mono">{p.name}</span></div>
				<div class="sq-pr-help">{p.help}</div>
			</div>
			<div ref=ctl class="sq-pr-c"/>
		</div>
	);
	let name = p.name;
	let handle = match p.control {
		Control::Check => Handle::Check(Component::mount(
			Checkbox::<Tern>::default()
				.aria_label(p.label)
				.on_change(move |app: &mut Tern, on| {
					edit(app, id, name, String::from(if on { "1" } else { "0" }));
				}),
			ui,
			r.ctl,
		)),
		Control::Choice(choices) => Handle::Choice(Component::mount(
			Select::<Tern, String>::default()
				.sm(true)
				.label(p.label)
				.placeholder("—")
				.options(options(choices, None))
				.on_change(move |app: &mut Tern, v: &String| edit(app, id, name, v.clone())),
			ui,
			r.ctl,
		)),
		Control::Number { min, max, unit } => Handle::Number(Component::mount(
			NumberField::<Tern>::default()
				.sm(true)
				.label(p.label)
				.empty()
				.unit(unit)
				.range(NumberRange { min, max, step: 1 })
				.on_change(move |app: &mut Tern, n| edit(app, id, name, n.to_string())),
			ui,
			r.ctl,
		)),
	};
	RowUi { name, root: r.root, handle }
}

/// `choices` as options, plus `extra` when the database reports a value
/// they don't list.
fn options(choices: &[(&str, &str)], extra: Option<&str>) -> Vec<SelectOption<String>> {
	let mut out: Vec<SelectOption<String>> = choices
		.iter()
		.map(|(v, l)| SelectOption::new((*v).to_owned(), *l))
		.collect();
	if let Some(extra) = extra.filter(|e| !e.is_empty() && !choices.iter().any(|(v, _)| v == e)) {
		out.push(SelectOption::new(extra.to_owned(), extra.to_owned()));
	}
	out
}

/// Brings the area up to date: reads the pragmas when needed, then shows
/// the values, the edits and the foot.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	_block: &SqliteBlock,
	_settings: &SqliteSettings,
) {
	let at = (view.schema_seq, view.data_seq);
	let p = &mut view.pragmas;
	if (p.stale || p.at != Some(at))
		&& p.pending.is_none()
		&& let Some(db) = &view.db
	{
		p.stale = false;
		p.at = Some(at);
		p.pending = Some(db.call(|c| {
			SAVE_ORDER
				.iter()
				.map(|&name| c.pragma("main", name).map(|v| (name, normalize(name, &v))))
				.collect::<stencil_sqlite::Result<Vec<_>>>()
				.map_err(|e| e.to_string())
		}));
	}
	let writable = view.writable();
	let p = &mut view.pragmas;
	let key = (p.version, writable);
	if p.shown == Some(key) {
		return;
	}
	let first = p.shown.is_none_or(|(v, _)| v != p.version);
	p.shown = Some(key);
	ui.toggle_class(p.skeleton, "off", p.read || p.failed.is_some());
	ui.toggle_class(p.error.0, "on", p.failed.is_some() && !p.read);
	ui.set_text(p.error.1, p.failed.as_deref().unwrap_or_default());
	ui.toggle_class(p.form, "off", !p.read);
	ui.toggle_class(p.ro_note, "on", !writable);
	for row in &p.rows {
		let value = p
			.edits
			.get(row.name)
			.or_else(|| p.loaded.get(row.name))
			.cloned()
			.unwrap_or_default();
		ui.toggle_class(row.root, "changed", p.edits.contains_key(row.name));
		if !first {
			continue;
		}
		match &row.handle {
			Handle::Check(c) => {
				c.set_state(
					ui,
					if value == "1" {
						CheckState::On
					} else {
						CheckState::Off
					},
				);
				c.set_disabled(ui, !writable);
			},
			Handle::Choice(s) => {
				if let Some(Control::Choice(choices)) = pragma(row.name).map(|p| p.control) {
					s.set_options(ui, options(choices, Some(&value)));
				}
				s.set_value(ui, (!value.is_empty()).then(|| value.clone()));
				s.set_disabled(ui, !writable);
			},
			Handle::Number(n) => {
				if let Ok(v) = value.parse::<i64>() {
					n.set_number(ui, v);
				}
				n.field.set_disabled(ui, !writable);
			},
		}
	}
	let (count, reset, save) = p.foot;
	let n = p.edits.len();
	ui.set_text(count, &match n {
		0 if writable => String::from("No changes"),
		0 => String::new(),
		1 => String::from("1 change"),
		n => format!("{n} changes"),
	});
	ui.toggle_class(count, "on", n > 0);
	for b in [reset, save] {
		ui.toggle_class(b, "off", !writable);
		if n > 0 && writable {
			ui.remove_attr(b, "disabled");
		} else {
			ui.set_attr(b, "disabled", "");
		}
	}
}

/// The form changed pragma `name` to `value`.
fn edit(app: &mut Tern, id: u64, name: &'static str, value: String) {
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) else {
		return;
	};
	let p = &mut view.pragmas;
	if p.loaded.get(name) == Some(&value) {
		p.edits.remove(name);
	} else {
		p.edits.insert(name, value);
	}
	p.version += 1;
	// The edited control shows what was typed: only marks and the foot
	// repaint.
	p.shown = Some((p.version, true));
	let (count, reset, save) = p.foot;
	let n = p.edits.len();
	let marks: Vec<(NodeId, bool)> = p
		.rows
		.iter()
		.map(|r| (r.root, p.edits.contains_key(r.name)))
		.collect();
	for (node, on) in marks {
		app.ui.toggle_class(node, "changed", on);
	}
	app.ui.set_text(count, &match n {
		0 => String::from("No changes"),
		1 => String::from("1 change"),
		n => format!("{n} changes"),
	});
	app.ui.toggle_class(count, "on", n > 0);
	for b in [reset, save] {
		if n > 0 {
			app.ui.remove_attr(b, "disabled");
		} else {
			app.ui.set_attr(b, "disabled", "");
		}
	}
	app.render();
}

/// Reset (DB4S Cancel): drops the edits, back to the values read.
pub fn reset(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.pragmas.edits.clear();
		view.pragmas.version += 1;
	}
	app.render();
}

/// Refresh: reads every pragma again (edits stay where they still
/// differ).
pub fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.pragmas.stale = true;
		view.pragmas.failed = None;
	}
	app.render();
}

/// Save: asks first while changes are pending (setting a pragma commits
/// them), then saves.
pub fn save(app: &mut Tern, id: u64) {
	let Some(view) = app
		.stage
		.sqlite(id)
		.filter(|v| v.writable() && !v.pragmas.edits.is_empty())
	else {
		return;
	};
	if !view.status.dirty {
		save_now(app, id);
		return;
	}
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Commit your changes?")),
		message:  String::from(
			"Setting PRAGMA values will commit your current transaction. Are you sure?",
		),
		detail:   Some(String::from(
			"Every change since the last write is written first; Undo can't take them back.",
		)),
		buttons:  vec![String::from("Commit and save"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	tools::track(app, dialog, id, tools::Asked::CommitPragmas);
}

/// Sets each edited pragma in DB4S's order, then reads them all back.
pub fn save_now(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id).filter(|v| v.writable()) else {
		return;
	};
	let changes = ordered(&view.pragmas.edits);
	if changes.is_empty() {
		return;
	}
	tracing::debug!(id, count = changes.len(), "saving pragmas");
	view.pragmas.stale = true;
	tools::run(
		view,
		String::from("Saved pragmas"),
		String::from("Couldn't save the pragmas"),
		Reload::Schema,
		move |c| {
			let mut done = Vec::new();
			for (name, value) in &changes {
				c.set_pragma("main", name, value)
					.map_err(|e| stencil_sqlite::Error::Message(format!("{name} = {value}: {e}")))?;
				done.push(format!("{name} = {value}"));
			}
			Ok(done.join(", "))
		},
		tools::Then::Nothing,
	);
	app.render();
}

/// Whether the area shows in block `view` and keys are its: focus isn't
/// in the right sheet (Edit Cell's ⌘⏎ and ⎋ are its own).
fn shown(app: &Tern, view: &SqliteView) -> bool {
	let in_sheet = app.ui.focused().is_some_and(|f| {
		f == view.sheet
			|| app.ui.ancestors(f).any(|a| a == view.sheet)
			|| app.ui.closest(f, ".mdl-layer").is_some()
	});
	super::block_of(&app.session, view.id).is_some_and(|b| b.area == Area::Pragmas)
		&& view.is_open()
		&& !in_sheet
}

/// Whether `chord` can run.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	let p = &view.pragmas;
	let menu_open = p
		.rows
		.iter()
		.any(|r| matches!(&r.handle, Handle::Choice(s) if s.is_open(&app.ui)));
	match chord {
		Chord::Save => shown(app, view) && view.writable() && !p.edits.is_empty(),
		Chord::Reset => shown(app, view) && !p.edits.is_empty() && !menu_open,
		Chord::Refresh => shown(app, view),
	}
}

/// Runs `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	match chord {
		Chord::Save => save(app, id),
		Chord::Reset => reset(app, id),
		Chord::Refresh => refresh(app, id),
	}
}

/// The area's `state`: the values read, the edits, whether it reads.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let p = &view.pragmas;
	let mut values: Vec<(&&str, &String)> = p.loaded.iter().collect();
	values.sort();
	let mut edits: Vec<(&&str, &String)> = p.edits.iter().collect();
	edits.sort();
	serde_json::json!({
		"read": p.read,
		"reading": p.pending.is_some(),
		"error": p.failed,
		"values": values.into_iter().map(|(k, v)| ((*k).to_owned(), serde_json::json!(v))).collect::<serde_json::Map<_, _>>(),
		"edits": edits.into_iter().map(|(k, v)| ((*k).to_owned(), serde_json::json!(v))).collect::<serde_json::Map<_, _>>(),
	})
}

/// A `sqlite pragmas …` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `sqlite pragmas set NAME VALUE`: edit a pragma as its control would.
	Set(String, String),
	/// `sqlite pragmas save`.
	Save,
	/// `sqlite pragmas reset`.
	Reset,
	/// `sqlite pragmas refresh`.
	Refresh,
}

impl Script {
	/// Parses the words after `sqlite pragmas`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		match words {
			["set", name, value] => {
				Ok(Self::Set((*name).to_owned(), (*value).trim_matches('"').to_owned()))
			},
			["save"] => Ok(Self::Save),
			["reset"] => Ok(Self::Reset),
			["refresh"] => Ok(Self::Refresh),
			_ => Err(format!(
				"unknown command: sqlite pragmas {} (takes set NAME VALUE, save, reset, refresh)",
				words.join(" ")
			)),
		}
	}

	/// Runs it on block `id`.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Set(name, value) => {
				let p = pragma(name)
					.ok_or_else(|| CommandError::Failed(format!("no pragma {name} in the form")))?;
				if !app.stage.sqlite(id).is_some_and(SqliteView::writable) {
					return Err(CommandError::Failed(String::from("the database is read-only")));
				}
				let value = match p.control {
					Control::Choice(choices) => choices
						.iter()
						.find(|(v, l)| v.eq_ignore_ascii_case(value) || l.eq_ignore_ascii_case(value))
						.map(|(v, _)| (*v).to_owned())
						.ok_or_else(|| {
							CommandError::Failed(format!("{name} takes one of its choices"))
						})?,
					Control::Check => String::from(if matches!(value.as_str(), "1" | "on" | "true") {
						"1"
					} else {
						"0"
					}),
					Control::Number { .. } => value.clone(),
				};
				// Show the value in the control as a person setting it would.
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.pragmas.shown = None;
				}
				edit(app, id, p.name, value);
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.pragmas.version += 1;
				}
			},
			Self::Save => save(app, id),
			Self::Reset => reset(app, id),
			Self::Refresh => refresh(app, id),
		}
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Set(name, value) => write!(f, "sqlite pragmas set {name} {value}"),
			Self::Save => f.write_str("sqlite pragmas save"),
			Self::Reset => f.write_str("sqlite pragmas reset"),
			Self::Refresh => f.write_str("sqlite pragmas refresh"),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::collections::HashMap;

	use stencil_sqlite::conn::{Conn, OpenOptions, Target};

	use super::{GROUPS, SAVE_ORDER, Script, normalize, ordered};

	#[test]
	fn the_form_holds_each_of_db4s_pragmas_once() {
		let mut names: Vec<&str> = GROUPS
			.iter()
			.flat_map(|(_, p)| p.iter().map(|p| p.name))
			.collect();
		names.sort_unstable();
		let mut order = SAVE_ORDER.to_vec();
		order.sort_unstable();
		assert_eq!(names, order);
	}

	#[test]
	fn edits_save_in_db4s_order_with_case_sensitive_like_last() {
		let edits: HashMap<&'static str, String> =
			[("case_sensitive_like", "1"), ("user_version", "7"), ("auto_vacuum", "1")]
				.into_iter()
				.map(|(k, v)| (k, v.to_owned()))
				.collect();
		let names: Vec<&str> = ordered(&edits).into_iter().map(|(n, _)| n).collect();
		assert_eq!(names, ["auto_vacuum", "user_version", "case_sensitive_like"]);
	}

	#[test]
	fn values_read_back_match_the_choices_after_saving() {
		let dir = tempfile::tempdir().unwrap();
		let mut c = Conn::new();
		c.open(Target::Create(dir.path().join("p.db")), &OpenOptions::default())
			.unwrap();
		c.set_pragma("main", "page_size", "8192").unwrap();
		c.set_pragma("main", "journal_mode", "WAL").unwrap();
		c.set_pragma("main", "user_version", "42").unwrap();
		let read = |name: &str| normalize(name, &c.pragma("main", name).unwrap());
		assert_eq!(read("journal_mode"), "WAL");
		assert_eq!(read("page_size"), "8192");
		assert_eq!(read("user_version"), "42");
		assert_eq!(read("locking_mode"), "NORMAL");
		assert_eq!(read("case_sensitive_like"), "0");
	}

	#[test]
	fn scripts_round_trip() {
		for text in
			["sqlite pragmas set journal_mode WAL", "sqlite pragmas save", "sqlite pragmas reset"]
		{
			let words: Vec<&str> = text.split(' ').skip(2).collect();
			assert_eq!(Script::parse(&words).unwrap().to_string(), text);
		}
	}
}
