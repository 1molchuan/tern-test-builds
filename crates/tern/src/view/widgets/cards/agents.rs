//! The Agents widget's card: every agent pane across every tab and session,
//! grouped by what it asks of you — waiting on you, failed, working, done
//! with a result unseen, then idle — so the bar's three counts become the
//! agents themselves.
//!
//! The head counts them all; a tally under it splits that count by state as
//! one segmented bar with a legend. Each row is the pane's app icon (its
//! deck tile, wearing the same state pip as its tab), its title, what its
//! program says it does or waits on (a waiting agent's blocker as a tag:
//! approval, question, sign-in), how long it has been at it
//! ([`Pane::state_since`]) and where it lives (its tab, its session when
//! another, or parked). A click on a row goes to that pane and puts the
//! card away; the foot opens a new agent block. With no agent anywhere the
//! card says so and offers the same.
//!
//! The widget's own click keeps going to the agent that most needs you
//! (`face::agents`): the card, which shows on a rest, lists the rest.
//!
//! Reading compares a small model ([`Model`]) built from the session's panes
//! (no background work); painting updates rows in place while the same
//! agents keep the same groups (the elapsed times tick each minute without
//! remounting the tiles, whose working pips keep breathing), and rebuilds
//! the list when one comes, goes or changes group.

use std::fmt::Write as _;

use jiff::Timestamp;
use stencil_kit::Kbds;
use stencil_term::status::{Blocker, State};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, NodeId, Ui,
	css::{Property, Value},
	ui,
};

use super::{Card, Cx, Tern};
use crate::{
	session::{Alert, Pane, Session},
	view::{
		commands::Command,
		deck::{self, Deck, Mark},
		stage,
	},
};

/// The Agents widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Agents::default())
}

/// What an agent asks of you: the card's sections, most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Group {
	/// Its program waits on you.
	Waiting,
	/// It failed or exited failing, unseen.
	Failed,
	/// It works.
	Working,
	/// It finished a piece of work you have not seen.
	Done,
	/// It rests between turns (or its program ended).
	Idle,
}

impl Group {
	/// Every group, in the card's order.
	const ALL: [Self; 5] = [Self::Waiting, Self::Failed, Self::Working, Self::Done, Self::Idle];

	/// Pane `p`'s group, the more pressing of what its program says now
	/// ([`Pane::state`], as the widget counts it) and what its icon says
	/// about it ([`Mark::of`]: also what happened there unseen, as its tab
	/// shows it).
	fn of(p: &Pane) -> Self {
		let said = match p.state() {
			Some(State::Blocked) => Some(Self::Waiting),
			Some(State::Error) => Some(Self::Failed),
			Some(State::Working) => Some(Self::Working),
			Some(State::Done) => Some(Self::Done),
			Some(State::Idle) | None => None,
		};
		let marked = match Mark::of(p) {
			Some(Mark::Waiting) => Some(Self::Waiting),
			Some(Mark::Failed) => Some(Self::Failed),
			Some(Mark::Working) => Some(Self::Working),
			Some(Mark::Done) => Some(Self::Done),
			Some(Mark::Bell) | None => None,
		};
		said.into_iter().chain(marked).min().unwrap_or(Self::Idle)
	}

	/// Its `data-group` value (`cards/agents.css`).
	const fn key(self) -> &'static str {
		match self {
			Self::Waiting => "waiting",
			Self::Failed => "failed",
			Self::Working => "working",
			Self::Done => "done",
			Self::Idle => "idle",
		}
	}

	/// Its section's heading.
	const fn heading(self) -> &'static str {
		match self {
			Self::Waiting => "Needs you",
			Self::Failed => "Failed",
			Self::Working => "Working",
			Self::Done => "Done",
			Self::Idle => "Idle",
		}
	}

	/// How the tally's legend counts it (`2 working`).
	const fn word(self) -> &'static str {
		match self {
			Self::Waiting => "need you",
			Self::Failed => "failed",
			Self::Working => "working",
			Self::Done => "done",
			Self::Idle => "idle",
		}
	}

	/// Whether its time is how long it has been at it (`4m`) rather than
	/// how long ago it stopped (`4m ago`).
	const fn under_way(self) -> bool {
		matches!(self, Self::Waiting | Self::Working)
	}
}

/// One agent's row.
#[derive(Clone, Debug, PartialEq)]
struct Row {
	/// The pane.
	pane:  u64,
	/// Its section.
	group: Group,
	/// Its icon: the pane's deck tile.
	tile:  deck::Card,
	/// What to call it, without the session icon its tile wears.
	title: String,
	/// A waiting agent's blocker, as a tag before the line.
	tag:   Option<&'static str>,
	/// What it does, waits on or finished; else where it works.
	line:  String,
	/// The line is a machine string (a directory), set in mono.
	mono:  bool,
	/// How long it has been at it, or how long ago it stopped; progress
	/// first when its program reports one (`45% · 4m`).
	at:    String,
	/// Where it lives: its tab (and session when another), `Parked`, or
	/// `Here` for the pane in front of you.
	place: String,
}

impl Row {
	/// Whether `other` sits in the same place of the list with the same icon,
	/// so painting it is updating the texts of the row drawn for this one.
	fn same_slot(&self, other: &Self) -> bool {
		self.pane == other.pane && self.group == other.group && self.tile == other.tile
	}
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// Every agent, grouped in [`Group::ALL`]'s order.
	rows: Vec<Row>,
	/// The New agent block chord's keycaps.
	keys: Vec<&'static str>,
}

impl Model {
	/// How many agents are in `group`.
	fn count(&self, group: Group) -> usize {
		self.rows.iter().filter(|r| r.group == group).count()
	}
}

/// The parts of a drawn row updated in place.
struct Drawn {
	/// The row as drawn.
	row:   Row,
	/// The row's button.
	root:  NodeId,
	/// The title.
	title: NodeId,
	/// The tag.
	tag:   NodeId,
	/// The line.
	line:  NodeId,
	/// The time.
	at:    NodeId,
	/// The place.
	place: NodeId,
}

/// The card's skeleton, mounted on the first paint.
struct Skeleton {
	/// The head's count.
	count:  NodeId,
	/// The tally: the segmented bar and its legend.
	tally:  NodeId,
	/// The bar.
	bar:    NodeId,
	/// The legend.
	legend: NodeId,
	/// The sections.
	list:   NodeId,
	/// What the card says with no agent.
	empty:  NodeId,
	/// The foot's New agent button's keycaps.
	keys:   NodeId,
}

/// The Agents card.
#[derive(Default)]
struct Agents {
	/// What the last read took.
	model: Model,
	/// The skeleton, once painted.
	skel:  Option<Skeleton>,
	/// The rows drawn, in order.
	drawn: Vec<Drawn>,
	/// The counts the tally shows.
	tally: Vec<(Group, usize)>,
	/// The keycaps the foot shows.
	keys:  Vec<&'static str>,
}

impl Card for Agents {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model =
			Model { rows: rows(&cx.app.session, cx.now), keys: Command::NewAgentBlock.keys() };
		let changed = model != self.model;
		if changed {
			self.model = model;
		}
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let skel = match self.skel.take() {
			Some(skel) => skel,
			None => mount(ui, body),
		};
		let total = self.model.rows.len();
		ui.set_text(skel.count, &total.to_string());
		ui.toggle_class(body, "wgc-agents-none", total == 0);
		ui.toggle_class(skel.empty, "off", total != 0);
		self.paint_tally(ui, &skel);
		self.paint_rows(ui, skel.list);
		if self.keys != self.model.keys {
			ui.clear_children(skel.keys);
			let keys = self.model.keys.clone();
			ui!(ui, skel.keys => <Kbds keys={&keys}/>);
			self.keys = keys;
		}
		self.skel = Some(skel);
	}
}

impl Agents {
	/// Brings the tally (bar and legend) to the model's counts.
	fn paint_tally(&mut self, ui: &mut Ui<Tern>, skel: &Skeleton) {
		let tally: Vec<(Group, usize)> = Group::ALL
			.into_iter()
			.map(|g| (g, self.model.count(g)))
			.filter(|&(_, n)| n > 0)
			.collect();
		if tally == self.tally {
			return;
		}
		ui.clear_children(skel.bar);
		ui.clear_children(skel.legend);
		for &(group, n) in &tally {
			let seg = ui!(ui, skel.bar => <span class="wgc-agents-seg"/>).root;
			ui.set_attr(seg, "data-group", group.key());
			ui.style(seg)
				.set(Property::FlexGrow, Value::Number(n as f32));
			let item = ui!(ui, skel.legend =>
				<span class="wgc-agents-lg">
					<span class="wgc-agents-dot" aria-hidden="true"/>
					<span class="wgc-agents-n">{n.to_string()}</span>
					{group.word()}
				</span>
			)
			.root;
			ui.set_attr(item, "data-group", group.key());
		}
		ui.toggle_class(skel.tally, "none", tally.is_empty());
		self.tally = tally;
	}

	/// Brings the sections to the model's rows: in place while every row
	/// keeps its slot, else drawn again.
	fn paint_rows(&mut self, ui: &mut Ui<Tern>, list: NodeId) {
		let rows = &self.model.rows;
		let same = rows.len() == self.drawn.len()
			&& rows
				.iter()
				.zip(&self.drawn)
				.all(|(r, d)| r.same_slot(&d.row));
		if same {
			for (row, drawn) in rows.iter().zip(&mut self.drawn) {
				if *row != drawn.row {
					fill(ui, drawn, row);
				}
			}
			return;
		}
		ui.clear_children(list);
		self.drawn.clear();
		for group in Group::ALL {
			let n = self.model.count(group);
			if n == 0 {
				continue;
			}
			let sec = ui!(ui, list =>
				<div class="wgc-sec wgc-agents-sec" role="group" aria-label={group.heading()}>
					<div class="wgc-sh">
						<span>{group.heading()}</span>
						<span class="wgc-agents-shn">{n.to_string()}</span>
					</div>
				</div>
			)
			.root;
			ui.set_attr(sec, "data-group", group.key());
			for row in rows.iter().filter(|r| r.group == group) {
				self.drawn.push(mount_row(ui, sec, row));
			}
		}
	}
}

/// Mounts the card's skeleton into `body`: head, tally, list, empty state
/// and foot.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Skeleton {
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span class="wgc-ico" aria-hidden="true"><i:sparkle/></span>
			<span class="wgc-title">"Agents"</span>
			<span ref=count class="wgc-meta"/>
		</div>
	);
	let tally = ui!(ui, body =>
		<div class="wgc-agents-tally">
			<div ref=bar class="wgc-agents-bar" aria-hidden="true"/>
			<div ref=legend class="wgc-agents-legend"/>
		</div>
	);
	let list = ui!(ui, body => <div class="wgc-agents-list"/>).root;
	let empty = ui!(ui, body =>
		<div class="wgc-empty wgc-agents-empty">
			<span class="wgc-agents-et">"No agents in any tab"</span>
			<span class="wgc-agents-es">"Agent blocks, and omp or Claude started in a shell, show here with what they do and wait on."</span>
		</div>
	)
	.root;
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span class="wgc-hint">"Click an agent to go to it"</span>
			<button ref=new class="wgc-btn" type="button">
				<i:plus/>
				<span>"New agent"</span>
				<span ref=keys class="wgc-agents-keys"/>
			</button>
		</div>
	);
	ui.on(foot.new, EventKind::Click, |app: &mut Tern, _| {
		super::close(app);
		Command::NewAgentBlock.run(app);
	});
	Skeleton {
		count: head.count,
		tally: tally.root,
		bar: tally.bar,
		legend: tally.legend,
		list,
		empty,
		keys: foot.keys,
	}
}

/// Mounts `row` at the end of section `sec`; a click goes to its pane.
fn mount_row(ui: &mut Ui<Tern>, sec: NodeId, row: &Row) -> Drawn {
	let r = ui!(ui, sec =>
		<button class="wgc-agents-row" type="button">
			<span ref=ic class="wgc-agents-ic" aria-hidden="true"/>
			<span class="wgc-agents-tx">
				<span class="wgc-agents-l1">
					<span ref=title class="wgc-agents-t"/>
					<span ref=at class="wgc-agents-at"/>
				</span>
				<span class="wgc-agents-l2">
					<span ref=tag class="wgc-agents-tag"/>
					<span ref=line class="wgc-agents-line"/>
					<span ref=place class="wgc-agents-where"/>
				</span>
			</span>
		</button>
	);
	ui.set_attr(r.root, "data-group", row.group.key());
	deck::mount(ui, r.ic, &Deck { cards: vec![row.tile], ..Deck::default() }, None);
	let pane = row.pane;
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| go(app, pane));
	let mut drawn = Drawn {
		row:   row.clone(),
		root:  r.root,
		title: r.title,
		tag:   r.tag,
		line:  r.line,
		at:    r.at,
		place: r.place,
	};
	fill(ui, &mut drawn, row);
	drawn
}

/// Writes `row`'s texts into the row drawn as `drawn`.
fn fill(ui: &mut Ui<Tern>, drawn: &mut Drawn, row: &Row) {
	ui.set_text(drawn.title, &row.title);
	ui.set_text(drawn.tag, row.tag.unwrap_or_default());
	ui.toggle_class(drawn.tag, "none", row.tag.is_none());
	ui.set_text(drawn.line, &row.line);
	ui.toggle_class(drawn.line, "mono", row.mono);
	ui.set_text(drawn.at, &row.at);
	ui.set_text(drawn.place, &row.place);
	let mut label = format!("{}, {}", row.title, row.group.heading().to_lowercase());
	for part in [row.tag.unwrap_or_default(), &row.line, &row.at, &row.place] {
		if !part.is_empty() {
			let _ = write!(label, ", {part}");
		}
	}
	ui.set_attr(drawn.root, "aria-label", label);
	drawn.row = row.clone();
}

/// Goes to agent pane `pane` (switching tab and session), putting the card
/// away.
fn go(app: &mut Tern, pane: u64) {
	super::close(app);
	app.session.focus(pane);
	stage::focus_grid(app);
	app.render();
}

/// Every agent pane of session `s` as a row, grouped, at `now`.
///
/// Within a group: the longest at it first while under way, the most recent
/// first once stopped, then in the order of the panes.
fn rows(s: &Session, now: Timestamp) -> Vec<Row> {
	let focused = s.focus_id();
	let mut rows: Vec<(Row, Option<Timestamp>, usize)> = s
		.panes
		.iter()
		.enumerate()
		.filter(|(_, p)| p.is_agent())
		.map(|(at, p)| (row(s, p, now, focused == Some(p.id)), p.state_since, at))
		.collect();
	rows.sort_by(|(a, sa, ia), (b, sb, ib)| {
		let by_time = if a.group.under_way() {
			sa.cmp(sb)
		} else {
			sb.cmp(sa)
		};
		a.group.cmp(&b.group).then(by_time).then(ia.cmp(ib))
	});
	rows.into_iter().map(|(row, ..)| row).collect()
}

/// Agent pane `p`'s row in session `s` at `now`; `here`: it is the pane in
/// front of you.
fn row(s: &Session, p: &Pane, now: Timestamp, here: bool) -> Row {
	let group = Group::of(p);
	let tile = deck::Card::of(s, p);
	let title = tile.beside(p.label());
	let record = p.status();
	let msg = record
		.and_then(|r| r.msg.as_deref().or(r.title.as_deref()))
		.map(str::trim)
		.filter(|m| !m.is_empty())
		.map(str::to_owned);
	let tag = (group == Group::Waiting)
		.then(|| record.and_then(|r| r.blocker))
		.flatten()
		.map(|b| match b {
			Blocker::Permission => "Approval",
			Blocker::Question => "Question",
			Blocker::Auth => "Sign-in",
		});
	let said = |fallback: &str| msg.clone().unwrap_or_else(|| fallback.to_owned());
	let (line, mono) = match group {
		Group::Waiting => (said(if tag.is_some() { "" } else { "Waiting for you" }), false),
		Group::Failed => (msg.clone().unwrap_or_else(|| failed(p)), false),
		Group::Done => (said("Finished"), false),
		Group::Working | Group::Idle => match (&msg, p.exited) {
			(Some(msg), None) if group == Group::Working => (msg.clone(), false),
			(_, Some(status)) => (format!("Exited with {status}"), false),
			_ => (s.place(p).label, true),
		},
	};
	let progress = record
		.filter(|r| r.state.under_way())
		.and_then(|r| r.progress);
	let elapsed = p.state_since.map(|since| span(group, since, now));
	let at = [progress.map(|n| format!("{n}%")), elapsed]
		.into_iter()
		.flatten()
		.collect::<Vec<_>>()
		.join(" · ");
	Row { pane: p.id, group, tile, title, tag, line, mono, at, place: place(s, p, here) }
}

/// What a failed agent pane's line says without a message from its
/// program: how it exited, else that it failed.
fn failed(p: &Pane) -> String {
	match (p.exited, p.alert) {
		(Some(status), _) | (_, Some(Alert::Exited(status) | Alert::Done(status))) => {
			format!("Exited with {status}")
		},
		_ => String::from("Failed"),
	}
}

/// Where pane `p` lives in session `s`: `Here` in front of you, else its tab
/// (its name, else `Tab 2`) and its session's name when another, else
/// `Parked`.
fn place(s: &Session, p: &Pane, here: bool) -> String {
	if here {
		return String::from("Here");
	}
	let Some(tab) = s.pane_tab(p.id) else {
		return String::from("Parked");
	};
	let mut out = tab.name.clone().unwrap_or_else(|| {
		let n = s
			.tabs
			.iter()
			.filter(|t| t.space == tab.space)
			.position(|t| t.id == tab.id)
			.map_or(1, |at| at + 1);
		format!("Tab {n}")
	});
	if tab.space != s.space
		&& let Some(space) = s.space_of(tab.space)
	{
		out.push_str(" · ");
		out.push_str(&space.name);
	}
	out
}

/// How long since `since` at `now`, as group `group` tells it: how long it
/// has been at it while under way (`<1m`, `4m`, `1h 05m`), else how long
/// ago it stopped (`just now`, `4m ago`, `2h ago`); days past a day.
fn span(group: Group, since: Timestamp, now: Timestamp) -> String {
	let mins = (now.as_second() - since.as_second()).max(0) / 60;
	let (h, m) = (mins / 60, mins % 60);
	let length = match mins {
		0 => None,
		1..60 => Some(format!("{m}m")),
		60..1440 if group.under_way() => Some(format!("{h}h {m:02}m")),
		60..1440 => Some(format!("{h}h")),
		_ => Some(format!("{}d", h / 24)),
	};
	match (length, group.under_way()) {
		(None, true) => String::from("<1m"),
		(None, false) => String::from("just now"),
		(Some(length), true) => length,
		(Some(length), false) => format!("{length} ago"),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn spans_tell_time_at_it_or_since() {
		let t = |s: i64| Timestamp::from_second(s).expect("a time");
		let at = |g, secs| span(g, t(0), t(secs));
		assert_eq!(at(Group::Working, 30), "<1m");
		assert_eq!(at(Group::Waiting, 4 * 60 + 59), "4m");
		assert_eq!(at(Group::Working, 65 * 60), "1h 05m");
		assert_eq!(at(Group::Done, 10), "just now");
		assert_eq!(at(Group::Done, 4 * 60), "4m ago");
		assert_eq!(at(Group::Idle, 125 * 60), "2h ago");
		assert_eq!(at(Group::Done, 50 * 3600), "2d ago");
		assert_eq!(span(Group::Working, t(60), t(0)), "<1m");
	}
}
