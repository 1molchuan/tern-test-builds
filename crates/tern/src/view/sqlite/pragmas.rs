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

mod phone;

use std::borrow::Cow;

use stencil_i18n::tr;
use std::{collections::HashMap, hash::BuildHasher};

use stencil_db::sqlite::{
	Value,
	conn::{JOURNAL_MODES, LOCKING_MODES},
	ops::{Op, Reply, Ticket},
};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_kit::{
	CheckState, Checkbox, CheckboxHandle, NumberField, NumberHandle, NumberRange, Select,
	SelectHandle, SelectOption,
};
use stencil_system::{MessageBox, MessageKind};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};
use stencil_window::grammar::Grammar;

use super::{Inbox, Reload, SqliteView, tools};
use crate::{
	session::sqlite::{Area, SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{
		Tern,
		keymap::{self, SqliteChord, sqlite::pragmas::Key as Chord},
	},
};

type CopyText = fn() -> Cow<'static, str>;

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
		unit: CopyText,
	},
}

/// One pragma of the form.
struct Pragma {
	/// Its name in `PRAGMA name`.
	name:    &'static str,
	/// Its label.
	label:   CopyText,
	/// What it does, in a line.
	help:    CopyText,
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

fn choice_label(label: &str) -> Cow<'_, str> {
	match label {
		"1 KiB" => tr!("sqlite.pragmas.1_kib"),
		"16 KiB" => tr!("sqlite.pragmas.16_kib"),
		"2 KiB" => tr!("sqlite.pragmas.2_kib"),
		"32 KiB" => tr!("sqlite.pragmas.32_kib"),
		"4 KiB" => tr!("sqlite.pragmas.4_kib"),
		"512 bytes" => tr!("sqlite.pragmas.512_bytes"),
		"64 KiB" => tr!("sqlite.pragmas.64_kib"),
		"8 KiB" => tr!("sqlite.pragmas.8_kib"),
		"Default" => tr!("sqlite.pragmas.default"),
		"Delete" => tr!("sqlite.pragmas.delete"),
		"Exclusive" => tr!("sqlite.pragmas.exclusive"),
		"Extra" => tr!("sqlite.pragmas.extra"),
		"File" => tr!("sqlite.pragmas.file"),
		"Full" => tr!("sqlite.pragmas.full"),
		"Incremental" => tr!("sqlite.pragmas.incremental"),
		"Memory" => tr!("sqlite.pragmas.memory"),
		"None" => tr!("sqlite.pragmas.none"),
		"Normal" => tr!("sqlite.pragmas.normal"),
		"Off" => tr!("sqlite.pragmas.off"),
		"Persist" => tr!("sqlite.pragmas.persist"),
		"Truncate" => tr!("sqlite.pragmas.truncate"),
		"WAL" => tr!("sqlite.pragmas.wal"),
		_ => Cow::Borrowed(label),
	}
}

/// The form's groups: a title and its pragmas, in the order they show.
const GROUPS: [(CopyText, &[Pragma]); 4] = [
	(|| tr!("sqlite.pragmas.storage"), &[
		Pragma {
			name:    "page_size",
			label:   || tr!("sqlite.pragmas.page_size"),
			help:    || tr!("sqlite.pragmas.the_size_of_each_database_page_changing"),
			control: Control::Choice(PAGE_SIZES),
		},
		Pragma {
			name:    "auto_vacuum",
			label:   || tr!("sqlite.pragmas.auto_vacuum"),
			help:    || tr!("sqlite.pragmas.whether_freed_pages_go_back_to_the"),
			control: Control::Choice(AUTO_VACUUM),
		},
		Pragma {
			name:    "max_page_count",
			label:   || tr!("sqlite.pragmas.max_page_count"),
			help:    || tr!("sqlite.pragmas.the_most_pages_the_database_file_may"),
			control: Control::Number {
				min:  0,
				max:  4_294_967_294,
				unit: || tr!("sqlite.pragmas.pages"),
			},
		},
		Pragma {
			name:    "temp_store",
			label:   || tr!("sqlite.pragmas.temp_store"),
			help:    || tr!("sqlite.pragmas.where_temporary_tables_and_indices_live_as"),
			control: Control::Choice(TEMP_STORE),
		},
		Pragma {
			name:    "secure_delete",
			label:   || tr!("sqlite.pragmas.secure_delete"),
			help:    || tr!("sqlite.pragmas.overwrite_deleted_content_with_zeros"),
			control: Control::Check,
		},
	]),
	(|| tr!("sqlite.pragmas.journal_and_durability"), &[
		Pragma {
			name:    "journal_mode",
			label:   || tr!("sqlite.pragmas.journal_mode"),
			help:    || tr!("sqlite.pragmas.how_transactions_stay_atomic_a_rollback_journal"),
			control: Control::Choice(JOURNAL),
		},
		Pragma {
			name:    "journal_size_limit",
			label:   || tr!("sqlite.pragmas.journal_size_limit"),
			help:    || tr!("sqlite.pragmas.the_most_a_journal_or_wal_file"),
			control: Control::Number { min: -1, max: I32_MAX, unit: || tr!("sqlite.pragmas.bytes") },
		},
		Pragma {
			name:    "wal_autocheckpoint",
			label:   || tr!("sqlite.pragmas.wal_auto_checkpoint"),
			help:    || tr!("sqlite.pragmas.checkpoint_the_write_ahead_log_once_it"),
			control: Control::Number { min: 0, max: I32_MAX, unit: || tr!("sqlite.pragmas.pages") },
		},
		Pragma {
			name:    "synchronous",
			label:   || tr!("sqlite.pragmas.synchronous"),
			help:    || tr!("sqlite.pragmas.how_often_sqlite_waits_for_data_to"),
			control: Control::Choice(SYNCHRONOUS),
		},
		Pragma {
			name:    "locking_mode",
			label:   || tr!("sqlite.pragmas.locking_mode"),
			help:    || tr!("sqlite.pragmas.exclusive_keeps_the_file_locked_from_the"),
			control: Control::Choice(LOCKING),
		},
		Pragma {
			name:    "fullfsync",
			label:   || tr!("sqlite.pragmas.full_fsync"),
			help:    || tr!("sqlite.pragmas.use_f_fullfsync_for_every_sync_on"),
			control: Control::Check,
		},
		Pragma {
			name:    "checkpoint_fullfsync",
			label:   || tr!("sqlite.pragmas.checkpoint_full_fsync"),
			help:    || tr!("sqlite.pragmas.use_f_fullfsync_while_checkpointing_on_macos"),
			control: Control::Check,
		},
	]),
	(|| tr!("sqlite.pragmas.behavior"), &[
		Pragma {
			name:    "foreign_keys",
			label:   || tr!("sqlite.pragmas.foreign_keys"),
			help:    || tr!("sqlite.pragmas.enforce_foreign_key_constraints"),
			control: Control::Check,
		},
		Pragma {
			name:    "recursive_triggers",
			label:   || tr!("sqlite.pragmas.recursive_triggers"),
			help:    || tr!("sqlite.pragmas.let_triggers_fire_other_triggers_themselves_included"),
			control: Control::Check,
		},
		Pragma {
			name:    "ignore_check_constraints",
			label:   || tr!("sqlite.pragmas.ignore_check_constraints"),
			help:    || tr!("sqlite.pragmas.skip_check_constraints_when_writing"),
			control: Control::Check,
		},
		Pragma {
			name:    "case_sensitive_like",
			label:   || tr!("sqlite.pragmas.case_sensitive_like"),
			help:    || tr!("sqlite.pragmas.make_like_match_letter_case_exactly"),
			control: Control::Check,
		},
		Pragma {
			name:    "automatic_index",
			label:   || tr!("sqlite.pragmas.automatic_index"),
			help:    || tr!("sqlite.pragmas.let_sqlite_build_temporary_indices_for_queries"),
			control: Control::Check,
		},
	]),
	(|| tr!("sqlite.pragmas.application"), &[Pragma {
		name:    "user_version",
		label:   || tr!("sqlite.pragmas.user_version"),
		help:    || tr!("sqlite.pragmas.a_number_for_the_application_s_own"),
		control: Control::Number { min: -I32_MAX - 1, max: I32_MAX, unit: || Cow::Borrowed("") },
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
	pending:  Option<Ticket>,
	/// Bumped when values or edits change (the form repaints).
	version:  u64,
	/// What the form last showed: version, writable.
	shown:    Option<(u64, bool)>,
	/// The phone's page.
	phone:    phone::Phone,
}

impl PragmasView {
	/// Whether it waits for a job of its own.
	pub const fn busy(&self) -> bool {
		self.pending.is_some()
	}

	/// Takes its read from `inbox`; whether it landed.
	pub fn poll(&mut self, inbox: &mut Inbox) -> bool {
		let Some(reply) = inbox.take(&mut self.pending) else {
			return false;
		};
		let read: Read = match reply {
			Reply::Values(Ok(values)) => Ok(SAVE_ORDER
				.iter()
				.zip(&values)
				.map(|(&name, value)| (name, normalize(name, value)))
				.collect()),
			Reply::Values(Err(e)) => Err(e),
			other => Err(tr!("sqlite.pragmas.unexpected_reply_other", other = format!("{:?}", other))),
		};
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
		<section class="sq-area sq-pragmas" aria-label={tr!("sqlite.pragmas.edit_pragmas")}>
			<div class="sq-pr-scroll">
				<div class="sq-pr-page">
					<div class="sq-pr-top">
						<div class="sq-pr-title">{tr!("sqlite.pragmas.pragmas")}</div>
						<div class="sq-pr-sub">{tr!("sqlite.pragmas.settings_of_the_main_database_changes_apply")}</div>
					</div>
					<div ref=ro class="sq-note">
						<i:lock/><span>{tr!("sqlite.pragmas.opened_read_only_pragmas_can_t_be")}</span>
					</div>
					<div ref=skeleton class="sq-pr-skel" aria-hidden="true"/>
					<div ref=err class="sq-pr-err">
						<span class="sq-ring bad"><i:warn/></span>
						<div class="sq-empty-t">{tr!("sqlite.pragmas.couldn_t_read_the_pragmas")}</div>
						<div ref=err_msg class="sq-err-msg"/>
						<button class="btn sm" on:click={move |app: &mut Tern, _| refresh(app, id)}>{tr!("sqlite.pragmas.try_again")}</button>
					</div>
					<div ref=form class="sq-pr-form"/>
				</div>
			</div>
			<div class="sq-pr-foot">
				<span ref=count class="sq-pr-count"/>
				<span class="sq-sp"/>
				<button ref=reset class="btn sm quiet" on:click={move |app: &mut Tern, _| reset(app, id)}>{tr!("sqlite.pragmas.reset")}</button>
				<button ref=save class="btn sm" on:click={move |app: &mut Tern, _| save(app, id)}>
					{tr!("sqlite.pragmas.save")}<span ref=save_k class="kbd"/>
				</button>
			</div>
		</section>
	);
	let phone = phone::mount(ui, r.root, id);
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
				<div class="sq-pr-gt">{title()}</div>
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
		phone,
	}
}

/// Whether block `id`'s Pragmas page shows a choice's picker page (the
/// phone).
pub fn phone_picking(app: &Tern, id: u64) -> bool {
	app.stage.sqlite(id).is_some_and(phone::picking)
}

/// Back from block `id`'s picker page (the phone); whether one showed.
pub fn phone_pop(app: &mut Tern, id: u64) -> bool {
	phone::pop(app, id)
}

/// How many pragma changes wait in `view` (the database sheet's count).
pub fn phone_pending(view: &SqliteView) -> usize {
	view.pragmas.edits.len()
}

/// A chord's tooltip.
fn chord_title(chord: Chord) -> String {
	let caps =
		keymap::label(&keymap::shown_caps(&keymap::Action::Sqlite(SqliteChord::Pragmas(chord))));
	if caps.is_empty() {
		chord.label().into_owned()
	} else {
		format!("{}  {caps}", chord.label())
	}
}

/// One pragma's row: label, its name and what it does; the control.
fn mount_row(ui: &mut Ui<Tern>, list: NodeId, p: &'static Pragma, id: u64) -> RowUi {
	let r = ui!(ui, list =>
		<div class="sq-pr-row">
			<div class="sq-pr-l">
				<div class="sq-pr-lt"><span class="sq-pr-dot"/><span class="sq-pr-label">{(p.label)()}</span><span class="sq-pr-n">{p.name}</span></div>
				<div class="sq-pr-help">{(p.help)()}</div>
			</div>
			<div ref=ctl class="sq-pr-c"/>
		</div>
	);
	let name = p.name;
	let handle = match p.control {
		Control::Check => Handle::Check(Component::mount(
			Checkbox::<Tern>::default()
				.aria_label((p.label)())
				.on_change(move |app: &mut Tern, &on| {
					edit(app, id, name, String::from(if on { "1" } else { "0" }));
				}),
			ui,
			r.ctl,
		)),
		Control::Choice(choices) => Handle::Choice(Component::mount(
			Select::<Tern, String>::default()
				.sm(true)
				.label((p.label)())
				.placeholder("—")
				.options(options(choices, None))
				.on_change(move |app: &mut Tern, v: &String| edit(app, id, name, v.clone())),
			ui,
			r.ctl,
		)),
		Control::Number { min, max, unit } => Handle::Number(Component::mount(
			NumberField::<Tern>::default()
				.sm(true)
				.label((p.label)())
				.empty()
				.unit(unit())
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
		.map(|(v, l)| SelectOption::new((*v).to_owned(), choice_label(l)))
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
		let names = SAVE_ORDER.iter().map(|&name| name.to_owned()).collect();
		p.pending = Some(db.submit(Op::Pragmas { names }));
	}
	if super::phone_query::on(ui) {
		phone::sync(ui, view);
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
		0 if writable => tr!("sqlite.pragmas.no_changes").into_owned(),
		0 => String::new(),
		n => tr!("sqlite.pragmas.n_changes", count = n),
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
		0 => tr!("sqlite.pragmas.no_changes").into_owned(),
		n => tr!("sqlite.pragmas.n_changes", count = n),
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
	let message = MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(tr!("sqlite.pragmas.commit_your_changes").into_owned()),
		message:  tr!("sqlite.pragmas.setting_pragma_values_will_commit_your_current").into_owned(),
		detail:   Some(tr!("sqlite.pragmas.every_change_since_the_last_write_is").into_owned()),
		buttons:  vec![
			tr!("sqlite.pragmas.commit_and_save").into_owned(),
			tr!("sqlite.pragmas.cancel").into_owned(),
		],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	tools::confirm(app, message, move |app| save_now(app, id));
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
		tr!("sqlite.pragmas.saved_pragmas").into_owned(),
		tr!("sqlite.pragmas.couldn_t_save_the_pragmas").into_owned(),
		Reload::Schema,
		Op::SetPragmas {
			changes: changes
				.into_iter()
				.map(|(name, value)| (name.to_owned(), value))
				.collect(),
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
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Edits a pragma as its control would.
	#[op("sqlite pragmas set {name} {value}")]
	Set(String, String),
	/// Saves the edits.
	#[op("sqlite pragmas save")]
	Save,
	/// Drops the edits.
	#[op("sqlite pragmas reset")]
	Reset,
	/// Reads the values again.
	#[op("sqlite pragmas refresh")]
	Refresh,
}

impl Script {
	/// Runs it on block `id`.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Set(name, value) => {
				let p = pragma(name).ok_or_else(|| {
					CommandError::Failed(tr!(
						"sqlite.pragmas.no_pragma_name_in_the_form",
						name = stencil_i18n::Arg::display(&(name))
					))
				})?;
				if !app.stage.sqlite(id).is_some_and(SqliteView::writable) {
					return Err(CommandError::Failed(
						tr!("sqlite.pragmas.the_database_is_read_only").into_owned(),
					));
				}
				let value = match p.control {
					Control::Choice(choices) => choices
						.iter()
						.find(|(v, l)| v.eq_ignore_ascii_case(value) || l.eq_ignore_ascii_case(value))
						.map(|(v, _)| (*v).to_owned())
						.ok_or_else(|| {
							CommandError::Failed(tr!(
								"sqlite.pragmas.name_takes_one_of_its_choices",
								name = stencil_i18n::Arg::display(&(name))
							))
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

#[cfg(test)]
mod tests {
	use std::collections::HashMap;

	use stencil_db::sqlite::conn::{Conn, OpenOptions, Target};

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
		for text in [
			"sqlite pragmas set journal_mode WAL",
			"sqlite pragmas set foreign_keys off",
			"sqlite pragmas save",
			"sqlite pragmas reset",
			"sqlite pragmas refresh",
		] {
			assert_eq!(text.parse::<Script>().unwrap().to_string(), text);
		}
	}
}
