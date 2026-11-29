//! The Plugin segments widget's card: everything the plugins'
//! `tern.chrome.status` formatters say about the focused pane, grouped by
//! the plugin that said it, so a segment in the bar can be traced to its
//! plugin and its command read (and run) before clicking.
//!
//! - The head names the pane the segments are for (its program and directory):
//!   formatters answer for the focused pane only.
//! - One section per plugin with segments, headed by its icon and name; each
//!   segment a row: its icon on a tile in its tone, its text, and when it has a
//!   command, the command's palette label and keys. A click on such a row runs
//!   the command, as a click on the segment in the bar does.
//! - Plugins with a formatter that said nothing for this pane fold into one
//!   quiet line; one whose formatter is paused for running over its budget
//!   keeps its section, saying so.
//! - The foot says what a click does and leads to Settings › Plugins.
//!
//! With no segments at all the widget is blank, hidden from the bar, and its
//! card closes, so the card has no empty state of its own.
//!
//! The data is the formatters' cached answers ([`crate::plugins`]), so
//! reading it costs a lookup; the card rebuilds its sections only when
//! they change. Styles: `styles/cards/status.css`.

use stencil_i18n::tr;
use std::{borrow::Cow, path::Path};

use stencil_kit::Kbds;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, Ui, ui};

use super::{
	super::draw::{Act, Glyph},
	Card, Cx, glyph_into,
};
use crate::{
	plugins::{PaneInput, Segment, StatusSource},
	view::{
		Tern,
		keymap::{self, Action},
		prefs,
	},
};

/// The Plugin segments widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Status::default())
}

/// The status card: what it shows, and the nodes it shows it in.
#[derive(Default)]
struct Status {
	/// What the last read took.
	model:   Model,
	/// The view the sections were last built for.
	painted: Option<View>,
	/// The mounted skeleton.
	nodes:   Option<Nodes>,
}

/// The card's skeleton, mounted on the first paint.
struct Nodes {
	/// The head's line under the title (the pane the segments are for).
	sub:  NodeId,
	/// Everything under the head, rebuilt when the view changes.
	main: NodeId,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// The focused pane's program and directory leaf, when a pane is focused.
	pane: Option<(String, String)>,
	/// The sections.
	view: View,
}

/// What shows under the head: the plugins' segments for the focused pane.
#[derive(Clone, Debug, Default, PartialEq)]
struct View {
	/// The plugins with segments (or a paused formatter), in plugin order.
	groups: Vec<Group>,
	/// The names of the plugins whose formatter said nothing.
	quiet:  Vec<String>,
}

/// One plugin's segments.
#[derive(Clone, Debug, PartialEq)]
struct Group {
	/// The plugin's name.
	name:   String,
	/// Its icon.
	icon:   Option<String>,
	/// Its formatter is paused for running over its budget.
	paused: bool,
	/// Its segments.
	rows:   Vec<Row>,
}

/// A segment as the card shows it.
#[derive(Clone, Debug, PartialEq)]
struct Row {
	/// Its text.
	text:    String,
	/// Its icon's name.
	icon:    Option<String>,
	/// Its tone (`data-tone`).
	tone:    Option<String>,
	/// The command a click runs, with its label and keycaps.
	command: Option<Run>,
}

/// A segment's command.
#[derive(Clone, Debug, PartialEq)]
struct Run {
	/// The action name ([`Act::Command`]).
	action: String,
	/// What it does, as the palette names it (else the action name).
	label:  String,
	/// The keys that run it, empty when none does.
	keys:   Vec<Cow<'static, str>>,
}

impl Card for Status {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = Model { pane: cx.pane.as_ref().map(pane), view: view(cx) };
		let changed = model != self.model || self.nodes.is_none();
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let nodes = self.nodes.get_or_insert_with(|| mount(ui, body));
		let (sub, main) = (nodes.sub, nodes.main);
		ui.clear_children(sub);
		match &self.model.pane {
			Some((program, place)) => {
				ui.append_text(sub, &tr!("widgets.cards_status.for"));
				ui!(ui, sub => <span class="wgc-status-m">{program.clone()}</span>);
				if !place.is_empty() {
					ui.append_text(sub, &tr!("widgets.cards_status.in_place"));
					ui!(ui, sub => <span class="wgc-status-m">{place.clone()}</span>);
				}
			},
			None => {
				ui.append_text(sub, &tr!("widgets.cards_status.for_focused_pane"));
			},
		}
		if self.painted.as_ref() == Some(&self.model.view) {
			return;
		}
		ui.clear_children(main);
		sections(ui, main, &self.model.view);
		self.painted = Some(self.model.view.clone());
	}
}

/// Mounts the head and the region under it in `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Nodes {
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span class="wgc-ico" aria-hidden="true"><i:puzzle/></span>
			<div class="wgc-name">
				<span class="wgc-title">{tr!("widgets.cards_status.plugin_segments")}</span>
				<span ref=sub class="wgc-sub"/>
			</div>
		</div>
	);
	let main = ui!(ui, body => <div class="wgc-status-main"/>).root;
	Nodes { sub: h.sub, main }
}

/// The pane's program (else its title, else its kind) and its directory's
/// leaf (`~` for the home directory).
fn pane(pane: &PaneInput) -> (String, String) {
	let program = [pane.program.as_str(), pane.title.as_str(), pane.kind]
		.into_iter()
		.find(|s| !s.is_empty())
		.unwrap_or_default()
		.to_owned();
	let home = std::env::var("HOME").ok();
	let place = if pane.cwd.is_empty() {
		String::new()
	} else if home.as_deref() == Some(pane.cwd.trim_end_matches('/')) {
		String::from("~")
	} else {
		Path::new(&pane.cwd)
			.file_name()
			.map_or_else(|| pane.cwd.clone(), |leaf| leaf.to_string_lossy().into_owned())
	};
	(program, place)
}

/// What shows under the head now (nothing without a focused pane).
fn view(cx: &Cx<'_>) -> View {
	let Some(pane) = &cx.pane else {
		return View::default();
	};
	let app = cx.app;
	let segments = app.plugins.status(pane);
	let mut groups = Vec::new();
	let mut quiet = Vec::new();
	for source in &app.plugins.status_sources() {
		let rows: Vec<Row> = segments
			.iter()
			.filter(|s| s.plugin == source.id)
			.map(|s| row(app, s))
			.collect();
		if rows.is_empty() && !source.paused {
			quiet.push(source.name.clone());
		} else {
			groups.push(group(source, rows));
		}
	}
	View { groups, quiet }
}

/// `source`'s section of `rows`.
fn group(source: &StatusSource, rows: Vec<Row>) -> Group {
	Group { name: source.name.clone(), icon: source.icon.clone(), paused: source.paused, rows }
}

/// Segment `s` as a row, its command labeled as the palette labels it.
fn row(app: &Tern, s: &Segment) -> Row {
	let command = s.command.as_ref().map(|action| {
		let (label, keys) = match action.parse::<Action>() {
			Ok(parsed) => {
				let label = match &parsed {
					Action::Run(command) => command.label_in(app).into_owned(),
					Action::Plugin(name) => app
						.plugins
						.commands()
						.iter()
						.find(|c| c.action == **name)
						.map_or_else(|| action.clone(), |c| c.title.clone()),
					_ => action.clone(),
				};
				(label, keymap::shown_caps(&parsed))
			},
			Err(_) => (action.clone(), Vec::new()),
		};
		Run { action: action.clone(), label, keys }
	});
	Row { text: s.text.clone(), icon: s.icon.clone(), tone: s.tone.clone(), command }
}

/// Draws `view`'s sections, the quiet plugins' line and the footer in
/// `host`.
fn sections(ui: &mut Ui<Tern>, host: NodeId, view: &View) {
	let View { groups, quiet } = view;
	for group in groups {
		let sec = ui!(ui, host =>
			<div class="wgc-sec wgc-status-group">
				<div class="wgc-sh">
					<span ref=who class="wgc-status-who">
						<span ref=ico class="wgc-status-pico" aria-hidden="true"/>
						<span class="wgc-status-name">{group.name.clone()}</span>
					</span>
				</div>
			</div>
		);
		let icon = group
			.icon
			.as_deref()
			.and_then(stencil_surface::icons::named);
		glyph_into(ui, sec.ico, &Glyph::Icon(icon.unwrap_or(Icon::Puzzle)));
		if group.paused {
			ui!(ui, sec.who => <span class="wgc-status-paused">{tr!("widgets.cards_status.paused")}</span>);
			ui!(ui, sec.root =>
				<div class="wgc-status-note">
					{tr!("widgets.cards_status.its_formatter_ran_over_its_4_ms_budget_it_resumes_short")}
				</div>
			);
		}
		for r in &group.rows {
			segment(ui, sec.root, r);
		}
	}
	if !groups.is_empty() && !quiet.is_empty() {
		let verb = if quiet.len() == 1 { "has" } else { "have" };
		let line = tr!(
			"widgets.cards_status.nothing_for_this_pane",
			value = stencil_i18n::Arg::display(&(names(quiet))),
			verb = stencil_i18n::Arg::display(&verb),
		);
		ui!(ui, host => <div class="wgc-sec wgc-status-quiet">{line}</div>);
	}
	let runs = groups
		.iter()
		.flat_map(|g| &g.rows)
		.any(|r| r.command.is_some());
	let hint = if runs {
		tr!("widgets.cards_status.click_a_segment_to_run_it")
	} else {
		tr!("widgets.cards_status.updates_as_the_pane_changes")
	};
	let f = ui!(ui, host =>
		<div class="wgc-foot">
			<span class="wgc-hint">{hint.to_owned()}</span>
			<button ref=more class="wgc-btn" title={tr!("widgets.cards_status.settings_plugins")}>
				"Plugins"<i:chev-r/>
			</button>
		</div>
	);
	ui.on(f.more, EventKind::Click, |app: &mut Tern, ev| {
		ev.stop();
		settings(app);
	});
}

/// Draws segment `r` as a row in `host`: a button running its command when
/// it has one.
fn segment(ui: &mut Ui<Tern>, host: NodeId, r: &Row) {
	let (root, tile) = if r.command.is_some() {
		let s = ui!(ui, host =>
			<button class="wgc-status-seg run">
				<span ref=tile class="wgc-status-tile" aria-hidden="true"/>
				<span class="wgc-status-text">{r.text.clone()}</span>
			</button>
		);
		(s.root, s.tile)
	} else {
		let s = ui!(ui, host =>
			<div class="wgc-status-seg">
				<span ref=tile class="wgc-status-tile" aria-hidden="true"/>
				<span class="wgc-status-text">{r.text.clone()}</span>
			</div>
		);
		(s.root, s.tile)
	};
	if let Some(tone) = &r.tone {
		ui.set_attr(root, "data-tone", tone.clone());
	}
	match r.icon.as_deref().and_then(stencil_surface::icons::named) {
		Some(icon) => glyph_into(ui, tile, &Glyph::Icon(icon)),
		None => {
			ui!(ui, tile => <span class="wgc-status-dot"/>);
		},
	}
	let Some(run) = &r.command else {
		return;
	};
	let c = ui!(ui, root =>
		<span class="wgc-status-cmd">
			<span class="wgc-status-label">{run.label.clone()}</span>
		</span>
	);
	if !run.keys.is_empty() {
		ui!(ui, c.root => <Kbds keys={&run.keys}/>);
	}
	ui!(ui, c.root => <span class="wgc-status-chev" aria-hidden="true"><i:chev-r/></span>);
	ui.set_attr(root, "title", format!("{} · {}", run.label, run.action));
	let action = run.action.clone();
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::close(app);
		super::super::act(app, &Act::Command(action.clone()));
	});
}

/// Hides the card and opens Settings › Plugins.
fn settings(app: &mut Tern) {
	super::close(app);
	prefs::open(app, Some(prefs::Page::Plugins));
}

/// `names` as a phrase: `A`, `A and B`, `A, B and 2 more`.
fn names(names: &[String]) -> String {
	match names {
		[] => String::new(),
		[one] => one.clone(),
		[a, b] => tr!(
			"widgets.cards_status.and",
			a = stencil_i18n::Arg::display(&a),
			b = stencil_i18n::Arg::display(&b),
		),
		[a, b, rest @ ..] => tr!(
			"widgets.cards_status.and_more",
			a = stencil_i18n::Arg::display(&a),
			b = stencil_i18n::Arg::display(&b),
			value = stencil_i18n::Arg::display(&(rest.len())),
		),
	}
}

#[cfg(test)]
mod tests {
	use super::names;

	#[test]
	fn quiet_plugins_read_as_a_phrase() {
		let n = |list: &[&str]| names(&list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
		assert_eq!(n(&["Hello"]), "Hello");
		assert_eq!(n(&["Hello", "Workspaces"]), "Hello and Workspaces");
		assert_eq!(n(&["A", "B", "C", "D"]), "A, B and 2 more");
	}
}
