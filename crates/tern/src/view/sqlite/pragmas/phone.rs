//! The Pragmas page on the phone (`styles/sqlite-phone-query.css`): a
//! settings stack over the desktop form, which hides.
//!
//! Each group is a heading over rows: the label in words with the pragma's
//! name under it, the value at the trailing edge, the explanation at full
//! width under the row. A yes/no pragma is a switch; a choice shows its
//! value and a chevron that pushes a picker page (checkmark rows, a
//! selection tick); a number edits inline on the number pad, the whole row
//! its field. A changed row carries the warn dot. "Find a pragma" over the
//! stack keeps the rows whose label, pragma or explanation match. Pending
//! changes collect in the change capsule over the action pill: the count,
//! Reset (it confirms, naming how many) and Save (the batch; a success
//! notification once they are read back).

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{Control, GROUPS, pragma};
use crate::view::{
	Tern,
	block_pill::{self, Capsule, Pill},
	sqlite::{SqliteView, phone_query},
	touch::{self, Haptic},
};

/// The page's phone parts.
pub struct Phone {
	/// `.sqq-pr`: the page.
	root:        NodeId,
	/// "Find a pragma", over the rows in the settings stack.
	find:        NodeId,
	/// The groups and their rows.
	rows:        NodeId,
	/// `.sqq-pr-pick`: the picker page of a choice.
	picker:      NodeId,
	/// The action pill (its capsule holds the pending changes).
	pill:        Pill,
	/// The choice whose picker page shows.
	pub picking: Option<&'static str>,
	/// Save was pressed: the success tick plays once the edits are read
	/// back.
	pub saving:  bool,
	/// What the page last showed: version, writable, picker, count, find.
	shown:       Option<(u64, bool, Option<&'static str>, usize, String)>,
}

/// Mounts block `id`'s page into the Pragmas area `area`.
pub fn mount(ui: &mut Ui<Tern>, area: NodeId, id: u64) -> Phone {
	phone_query::pushable(ui, area);
	let r = ui!(ui, area =>
		<div class="sqq-pr">
			<div class="sqq-pr-list">
				<label class="sqp-filter sqq-pr-find">
					<i:search/>
					<input ref=find type="search" spellcheck="false" placeholder={tr!("sqlite.pragmas_phone.find_a_pragma")}
						aria-label={tr!("sqlite.pragmas_phone.find_a_pragma")} on:input={move |app: &mut Tern, _| app.render()}/>
				</label>
				<div ref=rows class="sqq-pr-rows"/>
			</div>
			<div ref=picker class="sqq-pr-pick" hidden=""/>
		</div>
	);
	let head = phone_query::head(ui, r.root, "Pragmas", "main");
	let first = ui.children(r.root).first().copied();
	ui.insert_before(r.root, head.root, first);
	let pill = block_pill::mount(ui, r.root);
	// No actions of its own: only the change capsule shows, while edits wait.
	block_pill::set(ui, pill, Vec::new());
	let _ = id;
	Phone {
		root: r.root,
		find: r.find,
		rows: r.rows,
		picker: r.picker,
		pill,
		picking: None,
		saving: false,
		shown: None,
	}
}

/// The value as the page shows it: a choice's label, a number as typed.
fn shown_value(control: Control, value: &str) -> String {
	match control {
		Control::Choice(choices) => choices
			.iter()
			.find(|(v, _)| *v == value)
			.map_or_else(|| value.to_owned(), |(_, l)| super::choice_label(l).into_owned()),
		Control::Check | Control::Number { .. } => value.to_owned(),
	}
}

/// Brings the page up to date with the values and edits.
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView) {
	let id = view.id;
	let writable = view.writable();
	let p = &mut view.pragmas;
	let find = ui.input_value(p.phone.find).trim().to_lowercase();
	let key = (p.version, writable, p.phone.picking, p.edits.len(), find.clone());
	if p.phone.shown.as_ref() == Some(&key) {
		return;
	}
	p.phone.shown = Some(key);
	if p.phone.saving && p.edits.is_empty() && p.pending.is_none() {
		p.phone.saving = false;
		ui.after(0.0, |app: &mut Tern| touch::haptic(app, Haptic::Success));
	}
	let value_of = |name: &str| {
		p.edits
			.get(name)
			.or_else(|| p.loaded.get(name))
			.cloned()
			.unwrap_or_default()
	};
	// The picker page.
	let picking = p.phone.picking.and_then(pragma);
	ui.clear_children(p.phone.picker);
	ui.toggle_class(p.phone.root, "picking", picking.is_some());
	if let Some(pr) = picking {
		ui.remove_attr(p.phone.picker, "hidden");
		ui.add_class(p.phone.picker, "sqq-push");
		let head = phone_query::head(ui, p.phone.picker, &(pr.label)(), pr.name);
		let _ = head;
		let current = value_of(pr.name);
		let g =
			ui!(ui, p.phone.picker => <div class="sqq-pr-g" role="radiogroup" aria-label={(pr.label)()}/>)
				.root;
		if let Control::Choice(choices) = pr.control {
			for (value, label) in choices {
				let on = *value == current;
				let name = pr.name;
				let v = (*value).to_owned();
				ui!(ui, g =>
					<button class="sqq-pr-opt tp-press" type="button" role="radio"
						aria-checked={if on { "true" } else { "false" }} data-key={format!("pick-{value}")}
						on:click={move |app: &mut Tern, _| pick(app, id, name, v.clone())}>
						<span class="sqq-pr-ol">{super::choice_label(label)}</span>
						<span class="sqq-pr-ck" class:on={on} aria-hidden="true"><i:check/></span>
					</button>
				);
			}
		}
		ui!(ui, p.phone.picker => <p class="sqq-pr-help">{(pr.help)()}</p>);
	} else {
		ui.set_attr(p.phone.picker, "hidden", "");
	}
	// The stack.
	let list = p.phone.rows;
	ui.clear_children(list);
	if !writable {
		ui!(ui, list => <p class="sqq-pr-note">{tr!("sqlite.pragmas_phone.opened_read_only_pragmas_can_t_be")}</p>);
	}
	let hit = |pr: &super::Pragma| {
		find.is_empty()
			|| [(pr.label)().as_ref(), pr.name, (pr.help)().as_ref()]
				.iter()
				.any(|t| t.to_lowercase().contains(&find))
	};
	let mut found = false;
	for (title, pragmas) in GROUPS {
		let hits: Vec<_> = pragmas.iter().filter(|pr| hit(pr)).collect();
		if hits.is_empty() {
			continue;
		}
		found = true;
		ui!(ui, list => <h3 class="sqq-pr-gt">{title()}</h3>);
		let g = ui!(ui, list => <div class="sqq-pr-g" role="group" aria-label={title()}/>).root;
		for pr in hits {
			let value = value_of(pr.name);
			let changed = p.edits.contains_key(pr.name);
			let name = pr.name;
			let row = ui!(ui, g =>
				<div class="sqq-pr-row" class:changed={changed} data-key={format!("pr-{name}")}>
					<div ref=main class="sqq-pr-main">
						<span class="sqq-pr-l">
							<span class="sqq-pr-t"><i class="sqq-pr-dot" aria-hidden="true"/>{(pr.label)()}</span>
							<span class="sqq-pr-n">{pr.name}</span>
						</span>
						<span ref=trail class="sqq-pr-v"/>
					</div>
					<p class="sqq-pr-help">{(pr.help)()}</p>
				</div>
			);
			match pr.control {
				Control::Check => {
					let on = value == "1";
					ui.add_class(row.main, "tp-press");
					ui.set_attr(row.main, "role", "switch");
					ui.set_attr(row.main, "tabindex", "0");
					ui.set_attr(row.main, "aria-checked", if on { "true" } else { "false" });
					ui!(ui, row.trail => <span class="sqq-sw" class:on={on} aria-hidden="true"><i/></span>);
					if writable {
						ui.on(row.main, EventKind::Click, move |app: &mut Tern, _| {
							touch::haptic(app, Haptic::Selection);
							let to = if on { "0" } else { "1" };
							super::edit(app, id, name, String::from(to));
						});
					}
				},
				Control::Choice(_) => {
					ui.add_class(row.main, "tp-press");
					ui.set_attr(row.main, "role", "button");
					ui.set_attr(row.main, "tabindex", "0");
					ui!(ui, row.trail =>
						<span class="sqq-pr-val">{shown_value(pr.control, &value)}</span>
					);
					ui!(ui, row.trail => <span class="sqq-chev" aria-hidden="true"><i:chev-r/></span>);
					if writable {
						ui.on(row.main, EventKind::Click, move |app: &mut Tern, _| {
							open_picker(app, id, name);
						});
					}
				},
				Control::Number { .. } => {
					// The whole row is the field: a tap anywhere on it opens
					// the number pad.
					ui.add_class(row.main, "num");
					let input = ui!(ui, row.trail =>
						<input class="sqq-pr-num" type="text" inputmode="numeric" aria-label={(pr.label)()}
							on:blur={move |app: &mut Tern, ev: &mut Event| {
								let v = app.ui.input_value(ev.current).trim().to_owned();
								if v.parse::<i64>().is_ok() {
									super::edit(app, id, name, v);
								}
							}}/>
					)
					.root;
					ui.set_input_value(input, &value);
					if writable {
						ui.on(row.main, EventKind::Click, move |app: &mut Tern, _| app.ui.focus(input));
					} else {
						ui.set_attr(input, "disabled", "");
					}
				},
			}
		}
	}
	if !found {
		ui!(ui, list => <p class="sqq-pr-note">{tr!("sqlite.pragmas_phone.no_pragma_matches_find", find = stencil_i18n::Arg::display(&(find)))}</p>);
	}
	// The capsule: the pending changes.
	let n = p.edits.len();
	let cap = (n > 0 && writable).then(|| {
		let text = tr!("sqlite.pragmas_phone.n_pragmas_changed", count = n);
		Capsule::new(text)
			.sub(tr!("sqlite.pragmas_phone.not_saved_yet"))
			.undo(tr!("sqlite.pragmas_phone.reset"), move |app| ask_reset(app, id))
			.commit(tr!("sqlite.pragmas_phone.save"), move |app| {
				if let Some(v) = app.stage.sqlite_mut(id) {
					v.pragmas.phone.saving = true;
				}
				super::save(app, id);
			})
			.busy(p.pending.is_some() && p.phone.saving)
	});
	block_pill::capsule(ui, p.phone.pill, cap);
}

/// Reset: confirms with the count, then drops the edits.
fn ask_reset(app: &mut Tern, id: u64) {
	let n = app.stage.sqlite(id).map_or(0, |v| v.pragmas.edits.len());
	let what = tr!("sqlite.pragmas_phone.reset_n_pragmas", count = n);
	let message = stencil_system::MessageBox {
		kind:     stencil_system::MessageKind::Warning,
		title:    Some(format!("{what}?")),
		message:  tr!("sqlite.pragmas_phone.the_values_go_back_to_what_the").into_owned(),
		detail:   None,
		buttons:  vec![what, tr!("sqlite.pragmas_phone.cancel").into_owned()],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	};
	super::tools::confirm(app, message, move |app| {
		super::reset(app, id);
		touch::haptic(app, Haptic::Success);
	});
}

/// A choice row: its picker page slides in.
fn open_picker(app: &mut Tern, id: u64, name: &'static str) {
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.pragmas.phone.picking = Some(name);
	}
	app.render();
}

/// A picker row: the value changes (selection tick); the page stays so
/// the check moves.
fn pick(app: &mut Tern, id: u64, name: &'static str, value: String) {
	touch::haptic(app, Haptic::Selection);
	super::edit(app, id, name, value);
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.pragmas.phone.shown = None;
	}
	app.render();
}

/// Whether `view`'s picker page shows.
pub const fn picking(view: &SqliteView) -> bool {
	view.pragmas.phone.picking.is_some()
}

/// Back from the picker page; whether one showed.
pub fn pop(app: &mut Tern, id: u64) -> bool {
	let Some(v) = app.stage.sqlite_mut(id) else {
		return false;
	};
	if v.pragmas.phone.picking.take().is_none() {
		return false;
	}
	app.render();
	true
}
