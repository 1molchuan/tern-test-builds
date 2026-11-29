//! The search pill, the command palette's shape on the phone.
//!
//! It sits in the drawer under the host card (`Jump to tab, file,
//! action…`). A tap turns
//! it into a field with the keyboard up, and the drawer's list gives way to
//! the results in place: five scopes that fit (All, Tabs, Actions, Files,
//! Git) over the palette's own rows, ranked as the palette ranks them, so
//! desktop habits carry over. Commands that have a new name on the phone
//! show it, the desktop's dim under it (`was Split right`). Return runs the
//! top hit; a row runs on a tap; Cancel (or Esc) gives the list back.

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, Ui, ui};

use super::{
	Tern,
	commands::Command,
	palette::{self, Found, Scope},
	touch::{self, Haptic},
};

/// Most rows the results list.
const ROWS: usize = 40;

/// The search's state (a field of the phone shell).
#[derive(Default)]
pub struct Search {
	/// The field shows in the pill's place.
	on:    bool,
	/// `.dw-q`, the field's row.
	bar:   NodeId,
	/// The field.
	input: NodeId,
	/// The scope chosen.
	scope: Pick,
	/// What the results show: query, scope, the session's version and how
	/// many files the walk found.
	shown: Option<(String, Pick, u64, usize)>,
	/// The rows listed, in order.
	rows:  Vec<Found>,
}

/// A scope of the search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pick {
	/// Everything the palette lists.
	#[default]
	All,
	/// Tabs and sessions.
	Tabs,
	/// Commands.
	Actions,
	/// Files under the focused pane's directory.
	Files,
	/// The focused checkout's git rows.
	Git,
}

impl Pick {
	/// Every scope, in order.
	const ALL: [Self; 5] = [Self::All, Self::Tabs, Self::Actions, Self::Files, Self::Git];

	/// Its chip's label.
	fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::All => tr!("phone.search.all"),
			Self::Tabs => tr!("phone.search.tabs"),
			Self::Actions => tr!("phone.search.actions"),
			Self::Files => tr!("phone.search.files"),
			Self::Git => tr!("phone.search.git"),
		}
	}

	/// The palette scope it searches.
	const fn scope(self) -> Scope {
		match self {
			Self::All | Self::Tabs | Self::Git => Scope::All,
			Self::Actions => Scope::Commands,
			Self::Files => Scope::Files,
		}
	}

	/// Whether it lists `found`.
	const fn keeps(self, found: &Found) -> bool {
		match self {
			Self::Tabs => found.is_place(),
			Self::Git => found.is_git(),
			Self::All | Self::Actions | Self::Files => true,
		}
	}
}

/// A command's name on the phone, where it has one, and the desktop's it
/// stands for.
fn renamed(
	command: Command,
) -> Option<(std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>)> {
	match command {
		Command::SplitRight | Command::SplitDown => {
			Some((tr!("phone.search.add_pane_to_this_tab"), tr!("phone.search.split")))
		},
		Command::Pip => {
			Some((tr!("phone.search.watch_in_corner"), tr!("phone.search.picture_in_picture")))
		},
		Command::ParkedPanes => {
			Some((tr!("phone.search.parked_for_later"), tr!("phone.search.parked_panes")))
		},
		Command::MissionControl | Command::Peek => {
			Some((tr!("phone.search.show_tabs_as_cards"), tr!("phone.search.overview")))
		},
		Command::Inbox => Some((tr!("phone.search.needs_you"), tr!("phone.search.inbox"))),
		_ => None,
	}
}

/// Turns the pill into the field, the drawer open, the keyboard up.
pub fn open(app: &mut Tern) {
	if !super::phone::on(app) {
		return;
	}
	super::phone::open(app);
	if app.phone_ui.bar.search.on {
		let input = app.phone_ui.bar.search.input;
		app.ui.focus(input);
		return;
	}
	palette::prepare(app);
	let d = super::phone::drawer_parts(app);
	let ui = &mut app.ui;
	let r = ui!(ui, d.find =>
		<div class="dw-q">
			<i:search/>
			<input ref=input type="search" class="dw-qi" placeholder={tr!("phone.search.search_tabs_files_actions")}
				spellcheck="false" aria-label={tr!("phone.search.search")} autocomplete="off"
				on:input={|app: &mut Tern, _| list(app)} on:keydown={key}/>
			<button class="dw-qx tp-press" type="button" on:click={|app: &mut Tern, _| end(app)}>{tr!("phone.search.cancel")}</button>
		</div>
	);
	ui.add_class(d.find, "searching");
	ui.set_attr(d.nav, "hidden", true);
	ui.remove_attr(d.results, "hidden");
	ui.focus(r.input);
	let s = &mut app.phone_ui.bar.search;
	s.on = true;
	s.bar = r.root;
	s.input = r.input;
	s.scope = Pick::All;
	s.shown = None;
	list(app);
}

/// Gives the drawer its list back.
pub fn end(app: &mut Tern) {
	if !app.phone_ui.bar.search.on {
		return;
	}
	let d = super::phone::drawer_parts(app);
	let s = &mut app.phone_ui.bar.search;
	s.on = false;
	s.shown = None;
	s.rows.clear();
	let bar = s.bar;
	let ui = &mut app.ui;
	ui.remove(bar);
	ui.remove_class(d.find, "searching");
	ui.remove_attr(d.nav, "hidden");
	ui.set_attr(d.results, "hidden", true);
	ui.clear_children(d.results);
}

/// Whether the field shows.
pub const fn is_open(app: &Tern) -> bool {
	app.phone_ui.bar.search.on
}

/// Lists again when the session changed or the walk found more files.
pub fn sync(app: &mut Tern) {
	if app.phone_ui.bar.search.on {
		list(app);
	}
}

/// Lists what the query finds in the scope, unless it shows already.
fn list(app: &mut Tern) {
	let s = &app.phone_ui.bar.search;
	let query = app.ui.input_value(s.input).to_owned();
	let key = (query.clone(), s.scope, app.session.version, palette::files_found(app));
	if s.shown.as_ref() == Some(&key) {
		return;
	}
	let pick = s.scope;
	let mut rows: Vec<Found> = palette::find(app, pick.scope(), &query)
		.into_iter()
		.filter(|f| pick.keeps(f))
		.take(ROWS)
		.collect();
	for row in &mut rows {
		if let Some((name, was)) = row.command().and_then(renamed) {
			row.sub = tr!("phone.search.previous_name", name = was);
			row.label = name.into_owned();
			row.marks.clear();
		}
	}
	// Split right and Split down are one action here: list it once.
	let mut seen: Vec<String> = Vec::new();
	rows.retain(|row| {
		if row.command().and_then(renamed).is_none() {
			return true;
		}
		let fresh = !seen.contains(&row.label);
		seen.push(row.label.clone());
		fresh
	});
	let results = super::phone::drawer_parts(app).results;
	let ui = &mut app.ui;
	ui.clear_children(results);
	let chips =
		ui!(ui, results => <div class="dw-scopes" role="tablist" aria-label={tr!("phone.search.search_in")}/>).root;
	for p in Pick::ALL {
		let on = p == pick;
		ui!(ui, chips =>
			<button class="dw-scope tp-press tp-btn" class:on={on} role="tab" type="button"
				aria-selected={if on { "true" } else { "false" }}
				on:click={move |app: &mut Tern, _| scope(app, p)}>{p.label()}</button>
		);
	}
	let mut group = String::new();
	for (i, row) in rows.iter().enumerate() {
		if row.group != group {
			group.clone_from(&row.group);
			ui!(ui, results => <h3 class="dw-rg">{group.clone()}</h3>);
		}
		hit(ui, results, row, i);
	}
	if rows.is_empty() {
		let text = if query.trim().is_empty() {
			tr!("phone.search.type_to_find_a_tab_a_file_an")
		} else {
			tr!("phone.search.nothing_matches")
		};
		ui!(ui, results => <p class="dw-rnone">{text}</p>);
	}
	app.phone_ui.bar.search.rows = rows;
	app.phone_ui.bar.search.shown = Some(key);
}

/// Mounts result `row` (the `i`th) into `parent`: its icon, its label with
/// the matched characters marked, the line under it.
fn hit(ui: &mut Ui<Tern>, parent: NodeId, row: &Found, i: usize) {
	let r = ui!(ui, parent =>
		<button class="dw-hit tp-press" class:top={i == 0} type="button"
			on:click={move |app: &mut Tern, _| run(app, i)}>
			<span ref=icon class="dw-hi" aria-hidden="true"/>
			<span class="dw-tx"><span ref=label class="dw-tt"/><span ref=sub class="dw-sub"/></span>
		</button>
	);
	Component::<Tern>::mount(row.icon, ui, r.icon);
	let mut run_text = String::new();
	let mut marked = false;
	for (n, ch) in row.label.chars().enumerate() {
		let m = row.marks.contains(&n);
		if m != marked && !run_text.is_empty() {
			piece(ui, r.label, &run_text, marked);
			run_text.clear();
		}
		marked = m;
		run_text.push(ch);
	}
	if !run_text.is_empty() {
		piece(ui, r.label, &run_text, marked);
	}
	ui.set_text(r.sub, &row.sub);
	ui.set_attr(r.sub, "hidden", row.sub.is_empty());
	let label = if row.sub.is_empty() {
		row.label.clone()
	} else {
		tr!("phone.search.result_description", label = &row.label, description = &row.sub)
	};
	ui.set_attr(r.root, "aria-label", label);
}

/// Appends `text` to `label`, marked as a match when `marked`.
fn piece(ui: &mut Ui<Tern>, label: NodeId, text: &str, marked: bool) {
	if marked {
		ui!(ui, label => <mark>{text.to_owned()}</mark>);
	} else {
		ui.append_text(label, text);
	}
}

/// Chooses scope `pick`, with a selection tick.
fn scope(app: &mut Tern, pick: Pick) {
	if app.phone_ui.bar.search.scope == pick {
		return;
	}
	app.phone_ui.bar.search.scope = pick;
	touch::haptic(app, Haptic::Selection);
	list(app);
	let input = app.phone_ui.bar.search.input;
	app.ui.focus(input);
}

/// Runs result `i`: the drawer closes and the row runs as the palette's
/// would (Watch in corner watches the focused pane).
fn run(app: &mut Tern, i: usize) {
	let query = app.ui.input_value(app.phone_ui.bar.search.input).to_owned();
	let Some(found) =
		(i < app.phone_ui.bar.search.rows.len()).then(|| app.phone_ui.bar.search.rows.swap_remove(i))
	else {
		return;
	};
	end(app);
	super::phone::close(app);
	match found.command() {
		Some(Command::Pip) => {
			if let Some(pane) = app.session.focus_id() {
				super::phone_watch::watch(app, pane);
			}
		},
		Some(Command::MissionControl | Command::Peek) => super::phone::show_cards(app),
		Some(Command::SplitRight | Command::SplitDown) => super::phone_new::open_in_tab(app),
		Some(Command::ParkedPanes) => super::phone_switch::open_parked(app),
		_ => palette::run_found(app, &found, &query),
	}
}

/// The field's keys: Return runs the top hit, Esc gives the list back.
fn key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			list(app);
			run(app, 0);
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			end(app);
		},
		_ => {},
	}
}
